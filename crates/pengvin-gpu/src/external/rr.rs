use super::{constants, dlss::guides, words};
use crate::d3d12x::{backend, release_slots, sync, textures};
use crate::host_rt::{
    self,
    parts::{self, Part},
};
use crate::vk::{NativeImage, dlssg, ffi::*};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Light {
    radiance: u64,
    view: u64,
    checkerboard: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Rays(Part),
    Reflections,
    RawReflections,
    Light(Light),
    Shadows,
}

impl Role {
    pub(crate) fn of(program: u32) -> Option<Self> {
        let light = |radiance, view, checkerboard| Self::Light(Light { radiance, view, checkerboard });
        Some(match program {
            0xf5ac_780e | 0x7530_5ff8 | 0x7aeb_02d1 | 0x8654_95e4 | 0xa550_0c72 | 0xc1c1_0d9b => Self::Rays(Part::Reflections),
            0xffe0_c0cb => Self::Reflections,
            0x0fd6_e973 | 0xebd6_852d | 0xec00_f895 | 0x106b_e9ce | 0x49fe_ac3c | 0x7092_fb0d | 0x6214_2fc4
            | 0x07a7_2baf => Self::Rays(Part::Lighting),
            0x845c_3237 | 0x20bf_e5a6 => light(15, 27, false),
            0xbae8_096a | 0x33f4_6662 => light(15, 27, true),
            0xde16_4000 | 0x052d_394a => light(16, 28, true),
            0x3a87_e43f | 0xddbc_f64c | 0xc7dc_d663 | 0x6fcc_4cb0 => Self::Shadows,
            _ => return None,
        })
    }

    fn part(self) -> Part {
        match self {
            Self::Rays(part) => part,
            Self::Reflections | Self::RawReflections => Part::Reflections,
            Self::Light(_) => Part::Lighting,
            Self::Shadows => Part::Shadows,
        }
    }
}

pub(super) struct Traced {
    pub light: Arc<NativeImage>,
    pub rays: Arc<NativeImage>,
    pub distance: Arc<NativeImage>,
    pub output: Arc<NativeImage>,
    pub exposure: u64,
}

struct Trace {
    bytes: usize,
    digest: [u8; 32],
    history: &'static [usize],
}

const TRACES: [Trace; 4] = [
    Trace {
        bytes: 23528,
        digest: [
            0xbb, 0xdc, 0x07, 0x3f, 0xc8, 0xe1, 0xa6, 0x2b, 0xd3, 0x15, 0xa4, 0xff, 0x4a, 0xac, 0xa3, 0x9d,
            0x41, 0xa4, 0xf9, 0xf8, 0x79, 0x81, 0x2d, 0x6c, 0x4a, 0xcc, 0xf5, 0xae, 0xaf, 0x7f, 0xfa, 0x86,
        ],
        history: &[0x3bf8, 0x4490, 0x4d04, 0x5550],
    },
    Trace {
        bytes: 19880,
        digest: [
            0x23, 0x17, 0xa7, 0x1c, 0x7f, 0x34, 0xc2, 0xd6, 0x25, 0x26, 0xbd, 0x6b, 0xf2, 0x0c, 0x04, 0x53,
            0x61, 0x37, 0xb3, 0x9a, 0x7d, 0xa0, 0xd7, 0x9a, 0x66, 0xbc, 0x43, 0xc3, 0xf0, 0x74, 0x50, 0x7b,
        ],
        history: &[0x2dec, 0x3670, 0x3ee4, 0x4728],
    },
    Trace {
        bytes: 25448,
        digest: [
            0x8d, 0x51, 0xe4, 0xde, 0xaa, 0xe1, 0xcd, 0xbd, 0x7c, 0x15, 0xf9, 0xc8, 0x31, 0xe6, 0xb8, 0x52,
            0x4c, 0x90, 0xbc, 0xd9, 0x9b, 0x8b, 0xd9, 0x54, 0xb9, 0xea, 0x4a, 0xc7, 0x89, 0xd1, 0xfe, 0xe9,
        ],
        history: &[0x5d8c],
    },
    Trace {
        bytes: 21992,
        digest: [
            0x96, 0x71, 0xdb, 0x26, 0xca, 0xac, 0xa8, 0xb3, 0x83, 0x8e, 0x24, 0xc0, 0x87, 0xd3, 0x78, 0x81,
            0xdb, 0x6d, 0x0a, 0x21, 0xc9, 0x2e, 0xbb, 0x99, 0xd2, 0x11, 0x93, 0x11, 0xfe, 0xea, 0xc0, 0x69,
        ],
        history: &[0x4ff4],
    },
];

pub(crate) fn trace_only(code: &mut [u8]) -> Option<()> {
    let digest = Sha256::digest(&*code);
    let trace = TRACES.iter().find(|trace| trace.bytes == code.len() && trace.digest == digest[..])?;
    for at in trace.history {
        code[at + 2..at + 4].copy_from_slice(&0xbf82u16.to_le_bytes());
    }
    Some(())
}

pub(crate) fn installed() -> bool {
    PROVIDER.get().is_some()
}

pub(crate) fn wants(role: Role) -> bool {
    active(role.part()) && (installed() || role == Role::Reflections && guides::native_enabled())
}

pub(super) fn active(part: Part) -> bool {
    host_rt::ray_tracing() && parts::parts_off() & part.bit() == 0
}

const RAYS: u32 = 3;

type Refusal = Cow<'static, str>;

pub const DLL: &str = "amd_fidelityfx_denoiser_dx12.dll";
pub const LIB: &str = "libpengvin_rr.so";
pub const SHA: &str = "4ca5182d5c8a855441e0c82673716e4776f9afcfadfdb4225d2fc6113b0f853c";

pub fn verify(image: &[u8]) -> bool {
    format!("{:x}", Sha256::digest(image)) == SHA
}

pub type Api = [usize; 4];

type Create = unsafe extern "C" fn(
    VkPhysicalDevice,
    VkDevice,
    &Api,
    u32,
    u32,
    u32,
    u32,
    &mut usize,
) -> *const c_char;
type Plan = unsafe extern "C" fn(usize, &Frame, &mut u32) -> *const c_char;
type Record = unsafe extern "C" fn(usize, VkCommandBuffer, &Frame);
type Destroy = unsafe extern "C" fn(usize);
type Import = unsafe extern "C" fn(u32) -> usize;

pub struct Bridge {
    create: Create,
    plan: Plan,
    record: Record,
    destroy: Destroy,
    import: Import,
}

impl Bridge {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join(LIB);
        let symbol = super::dlss::symbols(&path)?;
        unsafe {
            Ok(Self {
                create: std::mem::transmute::<*mut c_void, Create>(symbol(c"rr_create")?),
                plan: std::mem::transmute::<*mut c_void, Plan>(symbol(c"rr_plan")?),
                record: std::mem::transmute::<*mut c_void, Record>(symbol(c"rr_record")?),
                destroy: std::mem::transmute::<*mut c_void, Destroy>(symbol(c"rr_destroy")?),
                import: std::mem::transmute::<*mut c_void, Import>(symbol(c"rr_import")?),
            })
        }
    }

    pub fn imports(&self) -> Result<[usize; 3], String> {
        let imports = std::array::from_fn(|i| unsafe { (self.import)(i as u32) });
        if imports.contains(&0) {
            return Err("Incomplete denoiser interface".into());
        }
        Ok(imports)
    }

    pub fn install(self, api: Api) -> Result<(), String> {
        let _ = crate::hud::RAY_REGENERATION.set(shown);
        PROVIDER
            .set(Mutex::new(Provider {
                bridge: self,
                effects: Part::ALL.map(|part| Effect::new(part, api)),
                measured: None,
                _tracking: guides::track(),
            }))
            .map_err(|_| "Denoiser already installed".into())
    }
}

struct Context {
    handle: usize,
    destroy: Destroy,
    signal: u32,
    size: [u32; 2],
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.handle) };
    }
}

struct Provider {
    bridge: Bridge,
    effects: [Effect; 3],
    measured: Option<[Tally; 3]>,
    _tracking: guides::Tracking,
}

static PROVIDER: OnceLock<Mutex<Provider>> = OnceLock::new();

fn provider() -> Option<MutexGuard<'static, Provider>> {
    PROVIDER.get().map(|provider| provider.lock().unwrap_or_else(|e| e.into_inner()))
}

const PATIENCE: u64 = 60;

#[derive(Clone, Copy, Debug, Default)]
struct Tally {
    traced: u64,
    seen: u64,
    filtered: u64,
}

impl Tally {
    fn since(self, start: Self) -> Self {
        Self {
            traced: self.traced - start.traced,
            seen: self.seen - start.seen,
            filtered: self.filtered - start.filtered,
        }
    }

    fn missed(self) -> bool {
        if self.seen == 0 {
            return self.traced > PATIENCE;
        }
        self.filtered + 2 < self.seen && self.filtered * 100 < self.seen * 99
    }
}

fn stamp(last: &AtomicU64) -> bool {
    let now = crate::frame::current() + 1;
    last.swap(now, Ordering::Relaxed) != now
}

fn recent(last: &AtomicU64) -> bool {
    let last = last.load(Ordering::Relaxed);
    last != 0 && (crate::frame::current() + 1).saturating_sub(last) <= PATIENCE
}

static TRACED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static FILTERED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);
static SHORTFALL: Mutex<Option<String>> = Mutex::new(None);

struct Effect {
    api: Result<Api, Refusal>,
    part: Part,
    current: Option<Arc<Context>>,
    previous: Option<Camera>,
    tally: Tally,
    unresolved: u64,
    refused: u64,
    why: Option<Refusal>,
    reported: Option<Refusal>,
}

fn named(part: Part) -> &'static str {
    match part {
        Part::Reflections => "reflections",
        Part::Lighting => "indirect light",
        Part::Shadows => "distant shadows",
    }
}

pub fn unavailable() {
    UNAVAILABLE.store(true, Ordering::Relaxed);
    let _ = crate::hud::RAY_REGENERATION.set(shown);
}

fn shown() -> Option<(&'static str, &'static str)> {
    if PROVIDER.get().is_none() {
        return UNAVAILABLE.load(Ordering::Relaxed).then_some(("Unavailable", ""));
    }
    let traced = Part::ALL.map(|part| active(part) && recent(&TRACED[part as usize]));
    let filtered = Part::ALL.map(|part| traced[part as usize] && recent(&FILTERED[part as usize]));
    let state = match (traced, filtered) {
        ([false, false, false], _) => "Idle",
        (_, [false, false, false]) => "Unavailable",
        _ if traced == filtered => "On",
        _ => "Partial",
    };
    let parts = match filtered {
        [true, true, true] => "Refl \u{b7} Light \u{b7} Shadow",
        [true, true, false] => "Refl \u{b7} Light",
        [true, false, true] => "Refl \u{b7} Shadow",
        [false, true, true] => "Light \u{b7} Shadow",
        [true, false, false] => "Refl",
        [false, true, false] => "Light",
        [false, false, true] => "Shadow",
        [false, false, false] => "",
    };
    Some((state, parts))
}

pub fn begin_measurement() {
    *SHORTFALL.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(mut state) = provider() {
        state.measured = Some(state.effects.each_ref().map(|effect| effect.tally));
    }
}

pub fn end_measurement() -> Option<String> {
    let missed = match provider() {
        Some(mut state) => {
            let started = state.measured.take()?;
            let tallies: [_; 3] = std::array::from_fn(|i| state.effects[i].tally.since(started[i]));
            tracing::info!(reflections = ?tallies[0], lighting = ?tallies[1], shadows = ?tallies[2], "AMD Ray Regeneration: measured coverage");
            let missed: Vec<_> = state.effects.iter().zip(tallies)
                .filter(|(effect, tally)| active(effect.part) && tally.missed())
                .map(|(effect, tally)| {
                    let why = effect.why.as_deref().unwrap_or("no reason recorded");
                    format!("{} in {} of {} passes ({why})", named(effect.part), tally.filtered, tally.seen)
                })
                .collect();
            (!missed.is_empty()).then(|| format!("AMD Ray Regeneration filtered {}", missed.join(", ")))
        }
        None => UNAVAILABLE.load(Ordering::Relaxed).then(|| "AMD Ray Regeneration is unavailable".to_owned()),
    };
    (*SHORTFALL.lock().unwrap_or_else(|e| e.into_inner())).clone_from(&missed);
    missed
}

pub fn shortfall() -> Option<String> {
    SHORTFALL.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

type Matrix = [[f32; 4]; 4];
#[repr(C)]
struct Frame {
    inputs: [VkImageView; 7],
    output: VkImageView,
    view: Matrix,
    projection: Matrix,
    camera_delta: [f32; 3],
    jitter: [f32; 2],
    previous_z: [f32; 4],
    reset: u32,
    pattern: u32,
    exposure: u64,
}

const _: () = {
    assert!(size_of::<Frame>() == 248);
    assert!(std::mem::offset_of!(Frame, output) == 56);
    assert!(std::mem::offset_of!(Frame, view) == 64);
    assert!(std::mem::offset_of!(Frame, projection) == 128);
    assert!(std::mem::offset_of!(Frame, camera_delta) == 192);
    assert!(std::mem::offset_of!(Frame, jitter) == 204);
    assert!(std::mem::offset_of!(Frame, previous_z) == 212);
    assert!(std::mem::offset_of!(Frame, reset) == 228);
    assert!(std::mem::offset_of!(Frame, pattern) == 232);
    assert!(std::mem::offset_of!(Frame, exposure) == 240);
};

/// How far apart the frame counts of two consecutive passes may be. The count moves when the title starts a frame
/// on its own thread, while the pass is recorded later on another: one pass can read the count before it moves and
/// the next after it has moved twice. Asking for exactly one apart threw the history away many times a second, and
/// the indirect light jumped brighter with each reset and settled again over seconds.
const FRAME_JITTER: u64 = 2;

/// Whether a pass at frame count `next` can take on the history of the pass at `last`.
fn follows(last: u64, next: u64) -> bool {
    next.checked_sub(last).is_some_and(|gap| gap <= FRAME_JITTER)
}

struct Camera {
    number: u64,
    basis: [[f32; 3]; 4],
    scale: [f32; 2],
    near: f32,
    far: f32,
    jitter: [f32; 2],
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn bound(table: u32, slot: u64) -> Option<Arc<NativeImage>> {
    let (va, 0, id) = release_slots::view_of(&words(u64::from(table) + slot * 32)?)? else {
        return None;
    };
    textures::from_slot(va, id)
}

fn image(table: u32, slot: u64, format: u32, size: [u32; 2], what: &str) -> Result<Arc<NativeImage>, Refusal> {
    let native = bound(table, slot).ok_or_else(|| format!("its {what} is not bound"))?;
    let d = &native.desc;
    if d.dxgi_format != format
        || [d.width, d.height] != size
        || d.samples != 1
        || d.array_layers != 1
        || d.image_type != VK_IMAGE_TYPE_2D
        || native.default_view == 0
        || native.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT == 0
    {
        return Err(format!("its {what} is {}x{} in format {}, not {}x{} in format {format}", d.width, d.height, d.dxgi_format, size[0], size[1]).into());
    }
    Ok(native)
}

fn frame_parity(global: u32) -> Option<u32> {
    words::<1>(constants(global, 10)? + 0x5f0).map(|[frame]| frame & 1)
}

struct Inputs {
    signal: u32,
    size: [u32; 2],
    camera: Camera,
    images: [Arc<NativeImage>; 7],
    output: VkImageView,
    written: Option<Arc<NativeImage>>,
    pattern: u32,
    exposure: u64,
}

impl Inputs {
    fn read(global: u32, pass: u32, role: Role, traced: Option<Traced>) -> Result<Self, Refusal> {
        let (projection, view_slot) = match role {
            Role::Reflections => (1, 11),
            Role::RawReflections => (1, 18),
            Role::Light(light) => (0, light.view),
            Role::Shadows => (4, 12),
            Role::Rays(_) => return Err("it only traces".into()),
        };
        let cb = constants(pass, projection).and_then(words::<19>).ok_or("its projection is not bound")?.map(f32::from_bits);
        let [w, h] = [cb[17] as u32, cb[18] as u32];
        if cb[17] != w as f32
            || cb[18] != h as f32
            || w == 0
            || h == 0
            || !w.is_multiple_of(2)
            || !h.is_multiple_of(2)
            || !cb[0..=14].iter().all(|v| v.is_finite())
            || !(cb[0] > 0.0 && cb[1] > 0.0 && cb[13] > 0.0 && cb[14] > cb[13])
        {
            return Err(format!("its projection is not one of a {}x{} view", cb[17], cb[18]).into());
        }
        let full = [w, h];
        let size = if role == Role::RawReflections { full } else { [w / 2, h / 2] };
        let number = crate::frame::current();
        let (surface, velocity) = match role {
            Role::Light(_) => (Some(image(global, 86, 20, full, "scene depth")?), None),
            Role::Shadows => (None, Some(image(pass, 9, 34, full, "motion")?)),
            _ => (Some(image(global, 56, 20, full, "scene depth")?), Some(image(global, 66, 34, full, "motion")?)),
        };
        let [base, normal, specular, motion] = guides::lighting_materials(
            number,
            surface.as_ref().map(|s| s.image),
            velocity.as_ref().map(|v| v.image),
            full,
        )
        .ok_or("no materials were drawn with its depth and motion")?;
        let mut pattern = 0;
        let mut exposure = 0;
        let mut written = None;
        let images = match (role, surface) {
            (Role::RawReflections, Some(depth)) => {
                let Traced { light, rays, distance, output, exposure: scale } = traced.ok_or("its rays were not seen")?;
                if [light.desc.width, light.desc.height] != full {
                    return Err(format!("its rays are {}x{}, not {}x{}", light.desc.width, light.desc.height, full[0], full[1]).into());
                }
                (exposure, written) = (scale, Some(output));
                [rays, specular, depth, motion, normal, distance, light]
            }
            (Role::Light(light), Some(depth)) => {
                let radiance = match image(pass, light.radiance, 42, full, "light") {
                    Err(_) if light.checkerboard => image(pass, light.radiance, 42, [w, h / 2], "light")?,
                    other => other?,
                };
                pattern = u32::from(light.checkerboard);
                [radiance, specular, depth, motion, normal.clone(), base, normal]
            }
            (Role::Shadows, _) => {
                pattern = frame_parity(global).ok_or("its frame constants are not bound")?;
                let mask = image(pass, 10, 57, size, "mask")?;
                let depth = image(pass, 7, 41, full, "depth")?;
                [mask, specular, depth, motion, normal.clone(), base, normal]
            }
            _ => [
                image(pass, 8, 26, size, "light")?,
                image(pass, 2, 34, size, "hit distance")?,
                image(pass, 7, 41, size, "depth")?,
                motion,
                normal,
                specular,
                image(pass, 4, 42, size, "rays")?,
            ],
        };
        let output = written.as_ref().unwrap_or(&images[0]).typed_storage_view().map_err(|why| format!("its output cannot be written: {why}"))?;
        let view = constants(pass, view_slot).and_then(words::<12>).ok_or("its view is not bound")?.map(f32::from_bits);
        let right = [view[0], view[4], view[8]];
        let up = [view[1], view[5], view[9]];
        let forward = [-view[2], -view[6], -view[10]];
        let position = crate::frame::camera().ok_or("the camera is not known yet")?;
        if !position.iter().chain(view.iter()).all(|v| v.is_finite()) {
            return Err("its view is not finite".into());
        }
        let ray = [cb[6], cb[9], cb[12]];
        let jitter = [
            -dot(ray, right) * size[0] as f32 * 0.5 / cb[0],
            dot(ray, up) * size[1] as f32 * 0.5 / cb[1],
        ];
        if !jitter.iter().all(|j| j.is_finite()) {
            return Err("its jitter is not finite".into());
        }
        let camera = Camera {
            number,
            basis: [position, up, right, forward],
            scale: [cb[0], cb[1]],
            near: cb[13],
            far: cb[14],
            jitter,
        };
        Ok(Self {
            signal: if role == Role::RawReflections { RAYS } else { role.part() as u32 },
            size,
            camera,
            images,
            output,
            written,
            pattern,
            exposure,
        })
    }

    fn frame(&self, last: Option<&Camera>) -> Option<Frame> {
        let curr = &self.camera;
        let [position, up, right, forward] = curr.basis;
        let view = dlssg::invert(&dlssg::view_to_world(&curr.basis, [0.0; 3]))?;
        let projection = dlssg::view_to_clip(
            2.0 * curr.scale[1].atan(),
            curr.scale[0] / curr.scale[1],
            curr.near,
            curr.far,
            true,
            false,
        );
        if !view
            .as_flattened()
            .iter()
            .chain(projection.as_flattened())
            .all(|v| v.is_finite())
        {
            return None;
        }
        let last = last.filter(|p| {
            let delta = std::array::from_fn(|i| p.basis[0][i] - position[i]);
            follows(p.number, curr.number)
                && (curr.near / p.near - 1.0).abs() < 0.01
                && (curr.far / p.far - 1.0).abs() < 0.01
                && dot(delta, delta) < 25.0
                && dot(p.basis[3], forward) > 0.94
                && dot(p.basis[1], up) > 0.94
                && (0..2).all(|i| (curr.scale[i] / p.scale[i] - 1.0).abs() < 0.05)
        });
        let prev = last.unwrap_or(curr);
        let delta = std::array::from_fn(|i| prev.basis[0][i] - position[i]);
        let z = prev.basis[3];
        Some(Frame {
            inputs: self
                .images
                .each_ref()
                .map(|i| i.depth_view.unwrap_or(i.default_view)),
            output: self.output,
            view,
            projection,
            camera_delta: delta,
            jitter: curr.jitter,
            previous_z: [dot(right, z), dot(up, z), dot(forward, z), -dot(delta, z)],
            reset: u32::from(last.is_none()),
            pattern: self.pattern,
            exposure: self.exposure,
        })
    }
}

fn check(error: *const c_char) -> Result<(), Refusal> {
    if error.is_null() {
        Ok(())
    } else {
        Err(unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned().into())
    }
}

impl Effect {
    fn new(part: Part, api: Api) -> Self {
        Self {
            api: Ok(api),
            part,
            current: None,
            previous: None,
            tally: Tally::default(),
            unresolved: 0,
            refused: 0,
            why: None,
            reported: None,
        }
    }

    fn settle(&mut self, result: Result<(), Refusal>) {
        let part = named(self.part);
        match result {
            Ok(()) => {
                self.tally.filtered += 1;
                stamp(&FILTERED[self.part as usize]);
                self.refused = 0;
                if self.reported.take().is_some() {
                    tracing::info!(part, "AMD Ray Regeneration filters this signal again");
                }
            }
            Err(why) => {
                self.previous = None;
                self.refused += 1;
                if self.refused >= PATIENCE && self.reported.as_ref() != Some(&why) {
                    tracing::warn!(part, %why, "AMD Ray Regeneration does not filter this signal");
                    self.reported = Some(why.clone());
                }
                self.why = Some(why);
            }
        }
    }

    fn fail(&mut self, why: &Refusal) {
        self.api = Err(why.clone());
        self.current = None;
    }

    fn trace(&mut self) {
        if !stamp(&TRACED[self.part as usize]) {
            return;
        }
        self.tally.traced += 1;
        self.unresolved += 1;
        if self.unresolved > PATIENCE {
            self.settle(Err("the title resolves its rays in an unknown pass".into()));
        }
    }

    fn resolve(&mut self) {
        self.tally.seen += 1;
        self.unresolved = 0;
    }

    fn record(
        &mut self,
        bridge: &Bridge,
        cmd: VkCommandBuffer,
        input: Inputs,
        retrace: impl FnOnce(),
    ) -> Result<(), Refusal> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let part = self.part;
        let ctx = backend::get().ok_or("Vulkan device unavailable")?.ctx;
        let e = &ctx.extensions;
        let matrices = e.fp8_cooperative_matrix && e.dlss_matrix;
        if ctx.properties.vendor_id != pengvin_core::gpu::AMD
            || !(matrices || e.dlss_dot2 && ctx.vulkan_memory_model && ctx.subgroups.full)
            || !e.push_descriptor
            || !e.compute_derivative_groups[0]
            || !ctx.subgroups.control
        {
            return Err("it needs FP8 cooperative matrices or mixed dot products, linear derivatives, full subgroups of a chosen size and push descriptors".into());
        }
        let Inputs { size, signal, .. } = input;
        if self.current.as_ref().is_none_or(|c| c.size != size || c.signal != signal) {
            let mut handle = 0;
            tracing::info!(?size, ?part, matrices, "AMD Ray Regeneration: creating context");
            let created = check(unsafe {
                (bridge.create)(
                    ctx.physical_device,
                    ctx.device,
                    api,
                    size[0],
                    size[1],
                    signal,
                    u32::from(matrices),
                    &mut handle,
                )
            });
            if let Err(why) = created.and_then(|()| (handle != 0).then_some(()).ok_or("Missing denoiser context".into())) {
                self.fail(&why);
                return Err(why);
            }
            self.current = Some(Arc::new(Context { handle, destroy: bridge.destroy, signal, size }));
            self.previous = None;
        }
        let frame = input.frame(self.previous.as_ref()).ok_or("its camera cannot be inverted")?;
        let context = self.current.as_ref().ok_or("Missing denoiser context")?;
        let mut passes = 0;
        if let Err(why) = check(unsafe { (bridge.plan)(context.handle, &frame, &mut passes) }) {
            self.fail(&why);
            return Err(why);
        }
        retrace();
        unsafe { (bridge.record)(context.handle, cmd, &frame) };
        if self.previous.is_none() {
            tracing::info!(?size, ?part, passes, "AMD Ray Regeneration active");
        }
        sync::hold(cmd, (Arc::clone(context), input.images, input.written));
        self.previous = Some(input.camera);
        Ok(())
    }
}

fn capture_hit(cmd: VkCommandBuffer, global: u32, pass: u32) -> Option<()> {
    let cb = words::<19>(constants(pass, 1)?)?.map(f32::from_bits);
    let full = [cb[17] as u32, cb[18] as u32];
    if full.iter().any(|&d| d == 0 || d > 16384 || !d.is_multiple_of(2)) {
        return None;
    }
    let half = full.map(|d| d / 2);
    let motion = image(global, 66, 34, full, "motion").ok()?;
    let inputs = [
        image(pass, 2, 34, half, "hit distance").ok()?,
        image(pass, 4, 42, half, "rays").ok()?,
        image(pass, 7, 41, half, "depth").ok()?,
    ];
    guides::capture_hit(cmd, motion.image, full, inputs)
}

pub(super) fn rebuilds() -> bool {
    provider().is_some_and(|state| state.effects[Part::Reflections as usize].api.is_ok())
}

pub(super) fn rebuild(cmd: VkCommandBuffer, global: u32, pass: u32, traced: impl FnOnce() -> Result<Traced, &'static str>) -> bool {
    filter(cmd, Role::RawReflections, Ok(None::<fn()>), || Inputs::read(global, pass, Role::RawReflections, Some(traced()?)))
}

pub(crate) fn traced(part: Part) {
    if let Some(mut state) = provider() {
        state.effects[part as usize].trace();
    }
}

pub(crate) fn record(cmd: VkCommandBuffer, global: u32, pass: u32, role: Role, retrace: Result<Option<impl FnOnce()>, &'static str>) -> bool {
    if role == Role::Reflections && guides::native_enabled() {
        return capture_hit(cmd, global, pass).is_some();
    }
    filter(cmd, role, retrace, || Inputs::read(global, pass, role, None))
}

fn filter(cmd: VkCommandBuffer, role: Role, retrace: Result<Option<impl FnOnce()>, &'static str>, read: impl FnOnce() -> Result<Inputs, Refusal>) -> bool {
    let Some(mut state) = provider() else {
        return false;
    };
    let Provider { bridge, effects, .. } = &mut *state;
    let effect = &mut effects[role.part() as usize];
    if role == Role::Shadows {
        effect.trace();
    }
    effect.resolve();
    let result = retrace.map_err(Refusal::from).and_then(|retrace| {
        effect.record(bridge, cmd, read()?, || {
            if let Some(retrace) = retrace {
                retrace();
            }
        })
    });
    let filtered = result.is_ok();
    effect.settle(result);
    filtered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_tolerates_frame_counter_jitter_but_rejects_gaps_and_rewinds() {
        for (last, next, keep) in [
            (1725, 1725, true),
            (1725, 1726, true),
            (1725, 1727, true),
            (1725, 1728, false),
            (1725, 1724, false),
            (u64::MAX, 0, false),
        ] {
            assert_eq!(follows(last, next), keep, "{last} to {next}");
        }
    }

    #[test]
    fn a_part_is_filtered_only_while_its_rays_are_traced() {
        struct Restore(bool, u32);
        impl Drop for Restore {
            fn drop(&mut self) {
                host_rt::set_ray_tracing(self.0);
                parts::set_parts_off(self.1);
            }
        }
        let _restore = Restore(host_rt::ray_tracing(), parts::parts_off());
        for program in [0x845c_3237, 0x20bf_e5a6, 0xbae8_096a, 0x33f4_6662, 0xde16_4000, 0x052d_394a] {
            assert_eq!(Role::of(program).map(Role::part), Some(Part::Lighting), "{program:#x}");
        }
        for program in [0x3a87_e43f, 0xddbc_f64c, 0xc7dc_d663, 0x6fcc_4cb0] {
            assert_eq!(Role::of(program), Some(Role::Shadows), "{program:#x}");
        }
        assert_eq!(Role::of(0x1234_5678), None);

        let both = Part::Lighting.bit() | Part::Shadows.bit();
        for (name, on, off, lighting, shadows) in [
            ("rt off", false, 0, false, false),
            ("rt on, parts off", true, both, false, false),
            ("rt on", true, 0, true, true),
            ("rt on, lighting off", true, Part::Lighting.bit(), false, true),
            ("rt on, shadows off", true, Part::Shadows.bit(), true, false),
        ] {
            host_rt::set_ray_tracing(on);
            parts::set_parts_off(off);
            assert_eq!([Part::Lighting, Part::Shadows].map(active), [lighting, shadows], "{name}");
        }
    }
}
