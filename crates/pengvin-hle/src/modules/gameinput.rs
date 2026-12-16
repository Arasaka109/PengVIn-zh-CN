#![allow(non_snake_case)]
// Title code calls these through the objects, passing pointers the real API
// would trust.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, PoisonError};
use pengvin_probe::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::xasync::{E_INVALIDARG, E_NOTIMPL};
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleExport, HleModule};

pub(super) mod mouse;

pub(crate) const DEVICE_DISCONNECTED: HRESULT = 0x838A_0001_u32 as i32;
pub(crate) const DEVICE_NOT_FOUND: HRESULT = 0x838A_0002_u32 as i32;
pub(crate) const READING_NOT_FOUND: HRESULT = 0x838A_0003_u32 as i32;
pub(crate) const REFERENCE_TOO_OLD: HRESULT = 0x838A_0004_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;

const KEYBOARD_KIND: u32 = 0x10;
pub type ModPadHook = fn(u32, f32, f32, f32, f32, f32, f32, bool) -> bool;
pub type ModKeyHook = fn(&[u8]) -> bool;

static MOD_PAD_HOOKS: std::sync::RwLock<Vec<ModPadHook>> = std::sync::RwLock::new(Vec::new());
static HAS_MOD_PAD_HOOKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MOD_KEY_HOOKS: std::sync::RwLock<Vec<ModKeyHook>> = std::sync::RwLock::new(Vec::new());
static HAS_MOD_KEY_HOOKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MOD_MOUSE_CAPTURE_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Ref-counted mouse capture for mod overlays: each mod calls `true` once when opening
/// and `false` once when closing so overlapping mod UIs do not release each other's cursor.
pub fn set_mod_captures_mouse(captures: bool) {
    use std::sync::atomic::Ordering;
    if captures {
        MOD_MOUSE_CAPTURE_COUNT.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = MOD_MOUSE_CAPTURE_COUNT.try_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
}

pub(crate) fn mod_captures_mouse() -> bool {
    MOD_MOUSE_CAPTURE_COUNT.load(std::sync::atomic::Ordering::Acquire) > 0
}

/// Register a mod gamepad hook. Multiple mods may register concurrently; duplicate function
/// pointers are ignored, and game pad input is suppressed if any hook returns `true`.
pub fn set_mod_pad_hook(hook: ModPadHook) {
    let mut list = MOD_PAD_HOOKS.write().unwrap_or_else(|e| e.into_inner());
    if !list.iter().any(|&h| std::ptr::fn_addr_eq(h, hook)) {
        list.push(hook);
        HAS_MOD_PAD_HOOKS.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Register a mod keyboard hook. Multiple mods may register concurrently; duplicate function
/// pointers are ignored, and game key input is suppressed if any hook returns `true`.
pub fn set_mod_key_hook(hook: ModKeyHook) {
    let mut list = MOD_KEY_HOOKS.write().unwrap_or_else(|e| e.into_inner());
    if !list.iter().any(|&h| std::ptr::fn_addr_eq(h, hook)) {
        list.push(hook);
        HAS_MOD_KEY_HOOKS.store(true, std::sync::atomic::Ordering::Release);
    }
}

const GAMEPAD_KIND: u32 = 0x4_0000;
const STATUS_CONNECTED: u32 = 0x3;
const ASYNC_ENUMERATION: u32 = 1;

const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

const PADS: usize = 4;
const FALLBACK: usize = PADS;
const KEYBOARD: usize = PADS + 1;
const DEVICES: usize = PADS + 2;

const HISTORY: usize = 256;
const POLL: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAcceptInput {
    Enter,
    PadA,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsAcceptTarget {
    pub page: u64,
    pub tab: u32,
    pub row: u32,
    pub action: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsAcceptPress {
    pub input: SettingsAcceptInput,
    pub target: SettingsAcceptTarget,
}

type SettingsAcceptFocus = fn() -> Result<SettingsAcceptTarget, &'static str>;

#[derive(Clone, Copy, Default)]
struct SettingsAcceptCapture {
    enter: bool,
    pad_a: bool,
}

impl SettingsAcceptCapture {
    fn filter(self, keys: &mut Vec<KeyState>, pads: &mut [Option<PadState>; PADS]) {
        if self.enter {
            keys.retain(|key| key.virtual_key != LANDING_ACCEPT_KEY);
        }
        if self.pad_a {
            for pad in pads.iter_mut().flatten() {
                pad.buttons &= !A;
            }
        }
    }
}

#[derive(Default)]
struct SettingsAccept {
    down: [bool; 2],
    captured: SettingsAcceptCapture,
    focus: Option<SettingsAcceptFocus>,
    pending: VecDeque<SettingsAcceptPress>,
}

impl SettingsAccept {
    fn set_capture(&mut self, focus: Option<SettingsAcceptFocus>) {
        self.focus = focus;
        for SettingsAcceptPress { input, target } in self.pending.drain(..) {
            tracing::info!(
                target: "pengvin_menu",
                ?input,
                ?target,
                reason = "page_detached",
                "PengVIn settings accept dropped"
            );
        }
    }

    fn poll(&mut self, keys: &[KeyState], pad_buttons: [u32; PADS]) -> SettingsAcceptCapture {
        let down = [
            keys.iter().any(|key| key.virtual_key == LANDING_ACCEPT_KEY),
            pad_buttons.iter().any(|buttons| buttons & A != 0),
        ];
        let previous = std::mem::replace(&mut self.down, down);
        self.captured.enter &= down[0];
        self.captured.pad_a &= down[1];

        if let Some(focus) = self.focus
            && down.iter().zip(previous).any(|(&held, was_held)| held && !was_held)
        {
            match focus() {
                Ok(target) => {
                    for (device, input, captured) in [
                        (0, SettingsAcceptInput::Enter, &mut self.captured.enter),
                        (1, SettingsAcceptInput::PadA, &mut self.captured.pad_a),
                    ] {
                        if down[device] && !previous[device] {
                            *captured = true;
                            self.pending.push_back(SettingsAcceptPress { input, target });
                        }
                    }
                }
                Err(reason) => tracing::debug!(target: "pengvin_menu", reason, "PengVIn settings accept passed to title"),
            }
        }
        self.captured
    }
}

static SETTINGS_ACCEPT: LazyLock<Mutex<SettingsAccept>> =
    LazyLock::new(|| Mutex::new(SettingsAccept::default()));

pub fn capture_settings_accept(focus: Option<SettingsAcceptFocus>) {
    lock(&SETTINGS_ACCEPT).set_capture(focus);
}

/// Back (Esc, Backspace, pad B) on the settings page, held from the title while `hold` says so: the menu asks
/// first. `release_settings_back` then sends the title one scripted Esc.
#[derive(Default)]
struct SettingsBack {
    hold: Option<fn() -> bool>,
    down: bool,
    held: bool,
    presses: u32,
    release: u8,
}

const BACK_KEYS: [u8; 2] = [0x1B, 0x08];
/// Polls the scripted Esc stays down for, about as long as a tap (`POLL` apart).
const BACK_RELEASE_POLLS: u8 = 9;

impl SettingsBack {
    /// Whether this poll's Back is held from the title.
    fn poll(&mut self, back_key: bool, pad_buttons: [u32; PADS]) -> bool {
        let down = back_key || pad_buttons.iter().any(|buttons| buttons & B != 0);
        let was_down = std::mem::replace(&mut self.down, down);
        if down && !was_down && self.hold.is_some_and(|hold| hold()) {
            self.held = true;
            self.presses += 1;
        }
        self.held &= down;
        self.held
    }
}

static SETTINGS_BACK: LazyLock<Mutex<SettingsBack>> = LazyLock::new(|| Mutex::new(SettingsBack::default()));

pub fn capture_settings_back(hold: Option<fn() -> bool>) {
    let mut back = lock(&SETTINGS_BACK);
    back.hold = hold;
    back.presses = 0;
}

/// Whether Back was held since the last call.
pub fn take_settings_back_press() -> bool {
    std::mem::take(&mut lock(&SETTINGS_BACK).presses) > 0
}

pub fn release_settings_back() {
    lock(&SETTINGS_BACK).release = BACK_RELEASE_POLLS;
}

pub fn pop_settings_accept_press() -> Option<SettingsAcceptPress> {
    lock(&SETTINGS_ACCEPT).pending.pop_front()
}

const FALLBACK_BUTTONS: [(u8, u32); 14] = [
    (0x1B, MENU),
    (0x09, VIEW),
    (0x0D, A),
    (0x08, B),
    (b'X', X),
    (b'Y', Y),
    (0x26, UP),
    (0x28, DOWN),
    (0x25, LEFT),
    (0x27, RIGHT),
    (b'Q', LEFT_SHOULDER),
    (b'E', RIGHT_SHOULDER),
    (b'F', LEFT_STICK),
    (b'H', RIGHT_STICK),
];

const PC_BUTTONS: [(u8, u32); 26] = [
    (0x1B, MENU),
    (b'P', MENU),
    (b'V', VIEW),
    (0xA0, A),
    (0xA1, A),
    (0x0D, A),
    (0x20, X),
    (b'X', X),
    (b'R', B),
    (0x08, B),
    (b'F', Y),
    (0x09, LEFT_SHOULDER),
    (b'Q', RIGHT_SHOULDER),
    (0xA2, LEFT_STICK),
    (0xA3, LEFT_STICK),
    (b'C', RIGHT_STICK),
    (0x14, RIGHT_STICK),
    (b'H', RIGHT_STICK),
    (b'E', RIGHT),
    (0x27, RIGHT),
    (0x26, UP),
    (b'M', UP),
    (0x28, DOWN),
    (b'Z', DOWN),
    (0x25, LEFT),
    (b'G', LEFT),
];

fn exit_keys(bound: &[u8]) -> Vec<u8> {
    if !bound.is_empty() {
        return bound.to_vec();
    }
    PC_BUTTONS
        .iter()
        .filter(|&&(_, bit)| bit & MENU != 0)
        .map(|&(vk, _)| vk)
        .collect()
}

/// Callers pass the host's own pads, before any script is merged in.
fn exit_trigger<'a>(
    down: &[u8],
    pause: &[u8],
    host_pads: impl IntoIterator<Item = &'a PadState>,
) -> bool {
    pause.iter().any(|vk| down.contains(vk))
        || host_pads
            .into_iter()
            .any(|pad| pad.buttons & (MENU | VIEW) == (MENU | VIEW))
}

#[derive(Default)]
struct HoldExit {
    since: Option<Instant>,
    fired: bool,
}

impl HoldExit {
    const HOLD: Duration = pengvin_core::exit_sign::HOLD;

    fn update(&mut self, down: bool, now: Instant) -> bool {
        if !down {
            *self = Self::default();
            return false;
        }
        if self.fired {
            return false;
        }
        match self.since {
            None => {
                self.since = Some(now);
                false
            }
            Some(since) if now.saturating_duration_since(since) >= Self::HOLD => {
                self.fired = true;
                true
            }
            Some(_) => false,
        }
    }
}

fn pc_keyboard(keys: &[KeyState], driving: bool) -> PadState {
    let down = |vk| keys.iter().any(|key| key.virtual_key == vk);
    let axis = |positive, negative| {
        f32::from(u8::from(down(positive))) - f32::from(u8::from(down(negative)))
    };
    let mut pad = PadState {
        left_trigger: f32::from(u8::from(driving && down(b'S'))),
        right_trigger: f32::from(u8::from(driving && down(b'W'))),
        left_x: f32::from(u8::from(down(b'D') || down(0x66)))
            - f32::from(u8::from(down(b'A') || down(0x64))),
        left_y: f32::from(u8::from(down(0x68) || !driving && down(b'W')))
            - f32::from(u8::from(down(0x62) || !driving && down(b'S'))),
        right_x: axis(b'L', b'J'),
        right_y: axis(b'I', b'K'),
        ..PadState::default()
    };
    for key in keys {
        pad.buttons |= match key.virtual_key {
            0x1B | b'P' => MENU,
            b'V' => VIEW,
            0x0D | 0xA0 | 0xA1 => A,
            0x20 if driving => RIGHT_SHOULDER,
            0x20 | b'X' => X,
            0x08 | b'R' => B,
            b'F' | b'Y' => Y,
            0x09 => LEFT_SHOULDER,
            b'Q' => RIGHT_SHOULDER,
            0xA2 | 0xA3 => LEFT_STICK,
            b'E' if driving => LEFT_STICK,
            b'E' => RIGHT,
            b'H' if driving => RIGHT,
            b'C' | 0x14 | b'H' => RIGHT_STICK,
            0x26 | b'M' => UP,
            0x28 | b'Z' => DOWN,
            0x25 | b'G' => LEFT,
            0x27 => RIGHT,
            _ => 0,
        };
    }
    pad
}

use pengvin_loader::mods::Pad as PadState;

/// One key held down: scan code (0xE0xx when extended), character, key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeyState {
    scan_code: u32,
    code_point: u32,
    virtual_key: u8,
    dead_key: bool,
}

/// Keep the host representation separate from the public mod/GameInput ABI.
fn title_pad(state: pengvin_linux::input::ControllerState) -> PadState {
    use pengvin_linux::input as host;
    let buttons = [(host::MENU, MENU), (host::VIEW, VIEW), (host::A, A), (host::B, B),
        (host::X, X), (host::Y, Y), (host::UP, UP), (host::DOWN, DOWN),
        (host::LEFT, LEFT), (host::RIGHT, RIGHT), (host::LEFT_SHOULDER, LEFT_SHOULDER),
        (host::RIGHT_SHOULDER, RIGHT_SHOULDER), (host::LEFT_STICK, LEFT_STICK),
        (host::RIGHT_STICK, RIGHT_STICK)].into_iter()
        .filter(|(source, _)| state.buttons & source != 0)
        .fold(0, |all, (_, target)| all | target);
    PadState { buttons, left_trigger: state.left_trigger, right_trigger: state.right_trigger,
        left_x: state.left_x, left_y: state.left_y, right_x: state.right_x, right_y: state.right_y }
}

const _: () = assert!(size_of::<KeyState>() == 12 && size_of::<PadState>() == 28);

trait Source: Send {
    fn pads(&mut self) -> [Option<PadState>; PADS];
    fn keys(&mut self) -> Vec<KeyState>;
    fn rumble(&mut self, slot: usize, low: u16, high: u16);
    fn marked(&mut self) -> Vec<u8> {
        Vec::new()
    }

    fn landing_shortcut_down(&self) -> bool {
        false
    }

    fn sony_slots(&mut self) -> [bool; PADS] {
        [false; PADS]
    }

    /// The slots whose pad is labelled as a Nintendo Switch pad is.
    fn nintendo_slots(&mut self) -> [bool; PADS] {
        [false; PADS]
    }

    fn own_buttons(&mut self) -> [u32; PADS];
}

static SONY_SLOTS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static NINTENDO_SLOTS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

#[derive(Clone, Copy, Debug)]
struct PadSeen {
    last: Option<PadState>,
    anchor: [f32; 4],
}

impl PadSeen {
    const NONE: Self = Self {
        last: None,
        anchor: [0.0; 4],
    };
}

/// A host pad's button down, said at most once a second: tells a pad the title ignores from one we never read.
fn say_pad_press(slot: usize, down: u32) {
    static SAID: pengvin_probe::Mutex<Option<Instant>> = pengvin_probe::Mutex::new(None);
    let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
    if said.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
        return;
    }
    *said = Some(Instant::now());
    tracing::info!(
        slot,
        buttons = format_args!("{down:#x}"),
        "input: a host pad's button went down"
    );
}

const TRIGGER_PULLED: f32 = 0.25;
const STICK_PUSHED: f32 = 0.25;
const STICK_MOVED: f32 = 0.3;

fn pad_claims(seen: &mut PadSeen, now: Option<&PadState>) -> bool {
    let Some(now) = now else {
        seen.last = None;
        return false;
    };
    let before = seen.last.unwrap_or_default();
    let sticks = [now.left_x, now.left_y, now.right_x, now.right_y];
    let was = [before.left_x, before.left_y, before.right_x, before.right_y];
    let pressed = now.buttons & !before.buttons != 0;
    let pulled = [
        (now.left_trigger, before.left_trigger),
        (now.right_trigger, before.right_trigger),
    ]
    .iter()
    .any(|&(n, b)| n > TRIGGER_PULLED && b <= TRIGGER_PULLED);
    let pushed = sticks
        .iter()
        .zip(was)
        .any(|(&n, b)| n.abs() > STICK_PUSHED && b.abs() <= STICK_PUSHED);
    let moved = [0, 2].iter().any(|&k| {
        let stick = &sticks[k..k + 2];
        stick.iter().any(|v| v.abs() > STICK_PUSHED)
            && stick
                .iter()
                .zip(&seen.anchor[k..k + 2])
                .any(|(&n, &a)| (n - a).abs() > STICK_MOVED)
    });
    seen.last = Some(*now);
    let claims = pressed || pulled || pushed || moved;
    if claims {
        seen.anchor = sticks;
    }
    claims
}

fn with_held_axes(pad: PadState, [lx, ly, rx, ry, lt, rt]: [f32; 6]) -> PadState {
    let further = |a: f32, b: f32| if b.abs() > a.abs() { b } else { a };
    PadState {
        left_x: further(pad.left_x, lx),
        left_y: further(pad.left_y, ly),
        right_x: further(pad.right_x, rx),
        right_y: further(pad.right_y, ry),
        left_trigger: pad.left_trigger.max(lt),
        right_trigger: pad.right_trigger.max(rt),
        ..pad
    }
}

/// How long the last wheel notch holds the d-pad with the phone up. Notches do not add up: while
/// the wheel turns the d-pad stays held, and it lets go this long after the last notch (added up,
/// a quick spin kept the camera zooming for seconds after the wheel stopped).
const PHONE_WHEEL_NOTCH_US: u64 = 150_000;

fn phone_zoom(held: (u32, u64), active: bool, wheel: i32, now: u64) -> (u32, u64) {
    if !active {
        return (0, 0);
    }
    if wheel == 0 {
        return if now < held.1 { held } else { (0, 0) };
    }
    (if wheel > 0 { UP } else { DOWN }, now + PHONE_WHEEL_NOTCH_US)
}

fn arrows_dpad(keys: &[KeyState]) -> u32 {
    [(0x25u8, LEFT), (0x26, UP), (0x27, RIGHT), (0x28, DOWN)]
        .into_iter()
        .filter(|&(vk, _)| !pengvin_loader::keyboard_events::move_key(vk))
        .filter(|&(vk, _)| keys.iter().any(|k| k.virtual_key == vk))
        .fold(0, |bits, (_, bit)| bits | bit)
}

#[repr(C)]
struct Table<const N: usize>([*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

#[repr(C)]
pub(crate) struct Object {
    vtable: &'static Table<22>,
    hub: *const Hub,
}

#[repr(C)]
pub(crate) struct Device {
    vtable: &'static Table<21>,
    hub: *const Hub,
    index: usize,
    info: DeviceInfo,
}

/// What a device says about itself. The title reads `id` (+0x20); the rest
/// follows the public layout and is zero where we have nothing to say.
#[repr(C)]
#[derive(Default)]
struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    rest: [u64; 26],
}

const _: () = assert!(std::mem::offset_of!(DeviceInfo, id) == 0x20);

fn kind(index: usize) -> u32 {
    if index == KEYBOARD {
        KEYBOARD_KIND
    } else {
        GAMEPAD_KIND
    }
}

impl Device {
    fn new(index: usize) -> Device {
        let mut id = [0; 32];
        id[..7].copy_from_slice(b"pengvin");
        id[31] = index as u8 + 1;
        let info = DeviceInfo {
            size: size_of::<DeviceInfo>() as u32,
            id,
            root_id: id,
            supported_input: kind(index),
            rumble_motors: if index <= FALLBACK { 0x3 } else { 0 },
            ..Default::default()
        };
        Device {
            vtable: &DEVICE,
            hub: std::ptr::null(),
            index,
            info,
        }
    }

    fn hub(&self) -> &'static Hub {
        // SAFETY: set by `Hub::with`; hubs are never freed.
        unsafe { &*self.hub }
    }
}

#[derive(PartialEq)]
enum Value {
    Pad(PadState),
    Keys(Vec<KeyState>),
}

#[repr(C)]
pub(crate) struct Reading {
    vtable: &'static Table<25>,
    refs: AtomicU32,
    device: *const Device,
    sequence: u64,
    timestamp: u64,
    value: Value,
}

impl Reading {
    fn kind(&self) -> u32 {
        match self.value {
            Value::Pad(_) => GAMEPAD_KIND,
            Value::Keys(_) => KEYBOARD_KIND,
        }
    }
}

struct Ref(NonNull<Reading>);

impl Ref {
    fn new(reading: Reading) -> Ref {
        Ref(NonNull::from(Box::leak(Box::new(reading))))
    }

    fn share(&self) -> *const Reading {
        reading_add_ref(self.0.as_ptr());
        self.0.as_ptr()
    }
}

impl Deref for Ref {
    type Target = Reading;
    fn deref(&self) -> &Reading {
        // SAFETY: we hold a reference, so it is alive.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        reading_release(self.0.as_ptr());
    }
}

type DeviceCallback = extern "win64" fn(u64, *mut c_void, *const Device, u64, u32, u32);

#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    device: usize,
    kind: u32,
    status: u32,
    context: usize,
    callback: DeviceCallback,
}

impl Registration {
    fn matches(&self, devices: &[Device; DEVICES], index: usize) -> bool {
        kind(index) & self.kind != 0
            && (self.device == 0 || self.device == &devices[index] as *const Device as usize)
    }

    fn event(&self, device: usize, timestamp: u64, current: u32, previous: u32) -> Event {
        Event {
            registration: *self,
            device,
            timestamp,
            current,
            previous,
        }
    }
}

struct Event {
    registration: Registration,
    device: usize,
    timestamp: u64,
    current: u32,
    previous: u32,
}

const READING_IDLE_US: u64 = 1_000_000;

#[derive(Default)]
struct Slot {
    connected: bool,
    sequence: u64,
    history: VecDeque<Ref>,
    seen: u64,
    read_at: Option<u64>,
    told: u64,
    benchmark_escape: bool,
    landing_accept: bool,
}

impl Slot {
    fn read(&mut self, sequence: u64, now: u64) {
        self.seen = self.seen.max(sequence);
        self.read_at = Some(now);
    }

    fn keep_unseen(&mut self, index: usize, value: Value, now: u64) -> Value {
        let Some(last) = self.history.back().filter(|r| r.sequence > self.seen) else {
            return value;
        };
        if !self.read_at.is_some_and(|at| now.saturating_sub(at) < READING_IDLE_US) {
            return value;
        }
        let sequence = last.sequence;
        let (kept, added) = match (value, &last.value) {
            (Value::Pad(mut pad), Value::Pad(old)) => {
                let added = old.buttons & !pad.buttons != 0;
                pad.buttons |= old.buttons;
                (Value::Pad(pad), added)
            }
            (Value::Keys(mut keys), Value::Keys(old)) => {
                // A synthetic transition key expires even if the title missed the down sample.
                let more: Vec<KeyState> = old
                    .iter()
                    .filter(|k| !(self.benchmark_escape && k.virtual_key == PAUSE_DISMISS_KEY))
                    .filter(|k| !(self.landing_accept && k.virtual_key == LANDING_ACCEPT_KEY))
                    .filter(|k| !keys.iter().any(|n| n.virtual_key == k.virtual_key))
                    .copied()
                    .collect();
                let added = !more.is_empty();
                keys.extend(more);
                (Value::Keys(keys), added)
            }
            (value, _) => return value,
        };
        if cfg!(feature = "diagnostics") && added && self.told != sequence {
            self.told = sequence;
            tracing::info!(device = index, sequence, "input: a press the title has not read is kept until it does");
        }
        kept
    }
}

/// Milliseconds for keyboard left-stick X to ramp to full lock; it returns to center twice as fast.
const KEY_STEER_MS: u64 = if cfg!(test) { 0 } else { 250 };

#[derive(Default)]
struct Steer {
    x: f32,
    at: u64,
}

impl Steer {
    fn smooth(&mut self, pad: PadState, now: u64) -> PadState {
        let target = pad.left_x;
        let elapsed = now.saturating_sub(self.at).min(100_000);
        self.at = now;
        if KEY_STEER_MS == 0 {
            self.x = target;
            return pad;
        }
        let mut step = elapsed as f32 / (KEY_STEER_MS as f32 * 1000.0);
        if target.abs() < self.x.abs() || target * self.x < 0.0 {
            step *= 2.0;
        }
        let gap = target - self.x;
        self.x = if gap.abs() <= step {
            target
        } else {
            self.x + step * gap.signum()
        };
        PadState {
            left_x: self.x,
            ..pad
        }
    }
}

struct State {
    slots: [Slot; DEVICES],
    callbacks: Vec<Registration>,
    pending: Vec<Event>,
    running: Vec<(u64, ThreadId)>,
    steer: Steer,
    menu_stepper: mouse::MenuStepper,
    wheel_stick: mouse::WheelStick,
    /// Latched scroll wheel key (0x81 up / 0x82 down) and expiry timestamp (us).
    wheel_hold: (u8, u64),
    /// With the phone up, the d-pad button the wheel holds (UP / DOWN) and until when.
    phone_wheel: (u32, u64),
    zoom_hold: (u8, u64),
    radio_tabs: (i32, f32, u64, u64),
}

pub(crate) struct Hub {
    object: Object,
    devices: [Device; DEVICES],
    source: Mutex<Box<dyn Source>>,
    state: Mutex<State>,
    returned: Condvar,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// SAFETY: the back pointers are set before the hub is shared and never
// change; what changes sits behind the mutex or is atomic.
unsafe impl Send for Hub {}
// SAFETY: as above.
unsafe impl Sync for Hub {}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Microseconds, the clock of every timestamp we hand out.
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}

impl Hub {
    fn with(source: Box<dyn Source>) -> &'static Hub {
        let hub = Box::into_raw(Box::new(Hub {
            object: Object {
                vtable: &INPUT,
                hub: std::ptr::null(),
            },
            devices: std::array::from_fn(Device::new),
            source: Mutex::new(source),
            state: Mutex::new(State {
                slots: Default::default(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                running: Vec::new(),
                steer: Steer::default(),
                menu_stepper: mouse::MenuStepper::default(),
                wheel_stick: mouse::WheelStick::default(),
                wheel_hold: (0, 0),
                phone_wheel: (0, 0),
                zoom_hold: (0, 0),
                radio_tabs: (0, 0.0, 0, 0),
            }),
            returned: Condvar::new(),
        }));
        // SAFETY: just allocated and never freed; nothing else sees it yet.
        unsafe {
            (*hub).object.hub = hub;
            for device in &mut (*hub).devices {
                device.hub = hub;
            }
            &*hub
        }
    }

    fn start(source: Box<dyn Source>) -> &'static Hub {
        let hub = Hub::with(source);
        hub.poll();
        let polling = crate::title_thread::spawn("pengvin-input-poll", move || {
            loop {
                std::thread::sleep(POLL);
                hub.poll();
            }
        });
        if let Err(e) = polling {
            tracing::error!("input: no thread to poll the host's input: {e}");
        }
        hub
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn poll(&self) {
        let (mut pads, own, mut keys, mut marked, landing_key) = {
            let mut source = lock(&self.source);
            let pads = source.pads();
            let own = source.own_buttons();
            let keys = source.keys();
            let marked = source.marked();
            let sony = source
                .sony_slots()
                .iter()
                .enumerate()
                .fold(0u8, |bits, (slot, &s)| bits | (u8::from(s) << slot));
            SONY_SLOTS.store(sony, Ordering::Relaxed);
            let nintendo = source
                .nintendo_slots()
                .iter()
                .enumerate()
                .fold(0u8, |bits, (slot, &n)| bits | (u8::from(n) << slot));
            NINTENDO_SLOTS.store(nintendo, Ordering::Relaxed);
            (pads, own, keys, marked, source.landing_shortcut_down())
        };
        let captured = lock(&SETTINGS_ACCEPT).poll(&keys, own);
        captured.filter(&mut keys, &mut pads);
        {
            let mut back = lock(&SETTINGS_BACK);
            if back.poll(keys.iter().any(|key| BACK_KEYS.contains(&key.virtual_key)), own) {
                keys.retain(|key| !BACK_KEYS.contains(&key.virtual_key));
                for pad in pads.iter_mut().flatten() {
                    pad.buttons &= !B;
                }
            }
            if back.release > 0 {
                back.release -= 1;
                keys.push(KeyState {
                    scan_code: pengvin_win32::keys::scan_code(PAUSE_DISMISS_KEY),
                    virtual_key: PAUSE_DISMISS_KEY,
                    ..KeyState::default()
                });
                marked.push(PAUSE_DISMISS_KEY);
            }
        }
        if cfg!(feature = "diagnostics") {
            static OWN_WAS: pengvin_probe::Mutex<[u32; PADS]> =
                pengvin_probe::Mutex::new([0; PADS]);
            let mut was = OWN_WAS.lock().unwrap_or_else(|p| p.into_inner());
            for (slot, (&now, &before)) in own.iter().zip(was.iter()).enumerate() {
                let down = now & !before;
                if down != 0 {
                    say_pad_press(slot, down);
                }
            }
            *was = own;
        }
        let in_menu = pengvin_loader::keyboard_events::IN_MENU.load(Ordering::Relaxed);
        pengvin_gpu::splash::first_screen(in_menu);
        report_frontend_menu(in_menu);
        let landing = poll_landing_benchmark(landing_key, in_menu, &keys, &pads);
        let landing_accept = landing.apply_keys(&mut keys, &mut marked);
        {
            static CONFIRM_WAS: pengvin_probe::Mutex<[bool; PADS + 1]> =
                pengvin_probe::Mutex::new([false; PADS + 1]);
            let mut was = CONFIRM_WAS.lock().unwrap_or_else(|p| p.into_inner());
            let mut now = [false; PADS + 1];
            now[0] = keys.iter().any(|k| k.virtual_key == 0x0d);
            for (slot, pad) in now[1..].iter_mut().zip(pads.iter()) {
                *slot = pad.is_some_and(|p| p.buttons & A != 0);
            }
            if !pengvin_gpu::splash::modal_open()
                && now.iter().zip(was.iter()).any(|(&n, &w)| n && !w)
            {
                pengvin_gpu::splash::dismiss();
            }
            *was = now;
        }
        let dismissal = benchmark_pause_dismissal(&keys);
        let benchmark_escape = dismissal.apply_key(&mut keys, &mut marked);
        let polled = Polled { pads, keys, marked: &marked, benchmark_escape, landing_accept };
        let events = self.state().poll(&self.devices, polled);
        dismissal.finish(
            pengvin_loader::keyboard_events::IN_MENU.load(Ordering::Relaxed),
            pengvin_loader::script_hook::request_benchmark,
        );
        self.deliver(events);
    }

    /// Runs callbacks, never under our lock: they call back into us. One
    /// unregistered since the event was taken does not run, and
    /// `UnregisterCallback` waits for one that runs.
    fn deliver(&self, events: Vec<Event>) {
        let me = std::thread::current().id();
        for e in events {
            let r = e.registration;
            {
                let mut state = self.state();
                if !state.callbacks.iter().any(|c| c.token == r.token) {
                    continue;
                }
                state.running.push((r.token, me));
            }
            (r.callback)(
                r.token,
                r.context as *mut c_void,
                &self.devices[e.device],
                e.timestamp,
                e.current,
                e.previous,
            );
            let mut state = self.state();
            if let Some(i) = state.running.iter().position(|&x| x == (r.token, me)) {
                state.running.swap_remove(i);
            }
            self.returned.notify_all();
        }
    }

    fn index(&self, device: *const Device) -> Option<usize> {
        self.devices.iter().position(|d| std::ptr::eq(d, device))
    }
}

struct Polled<'a> {
    pads: [Option<PadState>; PADS],
    keys: Vec<KeyState>,
    marked: &'a [u8],
    benchmark_escape: bool,
    landing_accept: bool,
}

impl State {
    fn poll(&mut self, devices: &[Device; DEVICES], polled: Polled<'_>) -> Vec<Event> {
        let Polled { pads, keys, marked, benchmark_escape, landing_accept } = polled;
        let now = now();
        let mut events = std::mem::take(&mut self.pending);
        let mut keys = keys;
        // Marked scripted keys reach the keyboard only: the stand-in pad never sees them.
        let pad_keys: Vec<KeyState> =
            keys.iter().copied().filter(|k| !marked.contains(&k.virtual_key)).collect();
        let stand_in = if mouse::native_input() {
            const WHEEL_HOLD_US: u64 = 55_000;
            let mut nm = mouse::read_native();
            if pengvin_loader::mods::is_active() {
                if pengvin_loader::mods::mouse(nm.buttons, nm.raw, nm.wheel) {
                    nm.buttons = 0;
                    nm.raw = (0, 0);
                    nm.stick = [0.0; 2];
                    nm.wheel = 0;
                } else if pengvin_loader::mods::wheel(nm.wheel) {
                    nm.wheel = 0;
                }
            }
            let in_menu = pengvin_loader::keyboard_events::IN_MENU.load(Ordering::Relaxed);
            let in_map = pengvin_loader::keyboard_events::IN_MAP.load(Ordering::Relaxed);
            let in_wheel = pengvin_loader::keyboard_events::IN_WHEEL.load(Ordering::Relaxed);

            for (bit, (vk, scan)) in [
                (0x7cu8, 0x64u32),
                (0x7d, 0x65),
                (0x7e, 0x66),
                (0x7f, 0x67),
                (0x80, 0x68),
            ]
            .into_iter()
            .enumerate()
            {
                if nm.buttons & (1u8 << bit) != 0 && !keys.iter().any(|k| k.virtual_key == vk) {
                    keys.push(KeyState {
                        scan_code: scan,
                        virtual_key: vk,
                        ..Default::default()
                    });
                }
            }

            let minigame = pengvin_loader::keyboard_events::IN_MINIGAME.load(Ordering::Relaxed);
            let alt = if in_menu || in_wheel || minigame { None } else { pengvin_loader::turn::alt_view_stick() };
            let phone = !in_map && !in_menu && !in_wheel && !minigame && alt.is_none()
                && !pengvin_loader::keyboard_events::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
                && (nm.wheel != 0 || self.phone_wheel.0 != 0 || self.wheel_hold.0 != 0)
                && pengvin_loader::keyboard_events::phone_up();
            self.phone_wheel = phone_zoom(self.phone_wheel, phone, nm.wheel, now);
            // Latched briefly so 20-30 FPS polls never miss notches (0x81/0x82 outside map).
            if !in_map && !phone {
                if nm.wheel > 0 {
                    self.wheel_hold = (0x81, now + WHEEL_HOLD_US);
                } else if nm.wheel < 0 {
                    self.wheel_hold = (0x82, now + WHEEL_HOLD_US);
                }
                if self.wheel_hold.0 != 0 && now <= self.wheel_hold.1 {
                    let vk = self.wheel_hold.0;
                    let scan = if vk == 0x81 { 0x69 } else { 0x6a };
                    if !keys.iter().any(|k| k.virtual_key == vk) {
                        keys.push(KeyState {
                            scan_code: scan,
                            virtual_key: vk,
                            ..Default::default()
                        });
                    }
                } else {
                    self.wheel_hold = (0, 0);
                }
            } else {
                self.wheel_hold = (0, 0);
            }

            let mut zoom = (0.0f32, 0.0f32);
            if in_menu && in_map {
                if nm.wheel > 0 {
                    self.zoom_hold = (1, now + WHEEL_HOLD_US);
                } else if nm.wheel < 0 {
                    self.zoom_hold = (2, now + WHEEL_HOLD_US);
                }
                if self.zoom_hold.0 == 1 && now <= self.zoom_hold.1 {
                    zoom.1 = 1.0;
                } else if self.zoom_hold.0 == 2 && now <= self.zoom_hold.1 {
                    zoom.0 = 1.0;
                } else {
                    self.zoom_hold = (0, 0);
                }
            } else {
                self.zoom_hold = (0, 0);
            }

            let mut pad = PadState::default();
            if in_wheel {
                self.menu_stepper.clear();
                // The radio menu: the mouse moves nothing (as a stick it scrolled the stations and
                // flipped the tabs while off centre); Q / E step the stations (R turns the radio off), the scroll wheel the tabs.
                let radio = pengvin_loader::keyboard_events::radio_wheel_open();
                let (wx, wy) = if radio {
                    self.wheel_stick.clear();
                    (0.0, 0.0)
                } else if pengvin_loader::rico_enabled() {
                    let entering = self.wheel_stick.is_clear();
                    let w = mouse::wheel_pointer_stick(entering);
                    self.wheel_stick.mark_open();
                    w
                } else {
                    self.wheel_stick.step(nm.raw, mouse::sensitivity())
                };
                pad.right_x = wx;
                pad.right_y = wy;
                if pengvin_loader::rico_enabled() && (wx != 0.0 || wy != 0.0) {
                    pengvin_loader::keyboard_events::claim_pad_device();
                }
                if radio {
                    if let Some(y) = self.radio_tab_stick(nm.wheel, now) {
                        pad.right_x = 0.0;
                        pad.right_y = y;
                        if pengvin_loader::rico_enabled() {
                            pengvin_loader::keyboard_events::claim_pad_device();
                        }
                    }
                } else {
                    self.radio_tabs = (0, 0.0, 0, 0);
                }
            } else if in_menu {
                self.wheel_stick.clear();
                if in_map {
                    self.menu_stepper.clear();
                    pad.left_x = nm.stick[0];
                    pad.left_y = nm.stick[1];
                    if pengvin_loader::rico_enabled()
                        && (nm.stick[0] != 0.0 || nm.stick[1] != 0.0)
                    {
                        pengvin_loader::keyboard_events::claim_pad_device();
                    }
                    pad.left_trigger = zoom.0;
                    pad.right_trigger = zoom.1;
                } else if mouse::menu_mouse_step() {
                    pad.buttons |= self.menu_stepper.step(now, nm.raw);
                } else {
                    self.menu_stepper.clear();
                }
            } else if minigame {
                self.menu_stepper.clear();
                self.wheel_stick.clear();
                let (x, y) = mouse::minigame_stick();
                pad.right_x = x;
                pad.right_y = y;
                let (lx, ly) = pengvin_loader::keyboard_events::minigame_left();
                if x != 0.0 || y != 0.0 || lx != 0.0 || ly != 0.0 {
                    if pengvin_loader::rico_enabled() {
                        pengvin_loader::keyboard_events::claim_pad_device();
                    }
                    if cfg!(feature = "diagnostics") {
                        static SAID: pengvin_probe::Mutex<Option<Instant>> =
                            pengvin_probe::Mutex::new(None);
                        let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
                        if said.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                            *said = Some(Instant::now());
                            tracing::info!(
                                x,
                                y,
                                lx,
                                ly,
                                paired = !pengvin_loader::keyboard_events::pair_tap_active(),
                                "minigame: the mouse's right stick, the taps' left stick"
                            );
                        }
                    }
                }
            } else if let Some((x, y)) = alt {
                // The Alt view: the mouse's motion also goes on the right stick, which the icon picker reads.
                self.menu_stepper.clear();
                self.wheel_stick.clear();
                pad.right_x = x;
                pad.right_y = y;
                // The pad is taken for the device in use only while the stick is pushed: locked
                // on, the stick at rest comes every poll.
                if pengvin_loader::rico_enabled() && (x != 0.0 || y != 0.0) {
                    pengvin_loader::keyboard_events::claim_pad_device();
                }
            } else {
                self.menu_stepper.clear();
                self.wheel_stick.clear();
                pengvin_loader::keyboard_events::give_back_pad_device();
                pad.right_x = nm.stick[0];
                pad.right_y = nm.stick[1];
                if pengvin_loader::keyboard_events::arrows_are_dpad() {
                    pad.buttons |= arrows_dpad(&keys);
                }
                pad.buttons |= self.phone_wheel.0;
            }
            if pengvin_loader::keyboard_events::pair_tap_active() {
                pad.buttons |= RIGHT_STICK;
            }
            // A radio key in a vehicle: tapped, its d-pad button (one also on the HUD view: down; else left, the
            // next station); held, d-pad left (the radio menu).
            let (tap, radio) = pengvin_loader::keyboard_events::radio_key_buttons();
            pad.buttons |= match tap {
                Some(0x3000) => UP,
                Some(0x3001) => RIGHT,
                Some(0x3002) => DOWN,
                Some(0x3003) => LEFT,
                _ => 0,
            };
            if radio {
                pad.buttons |= LEFT;
            }
            // The camera key tapped in a vehicle: the camera change's inputs go up when the tap is over.
            pengvin_loader::keyboard_events::camera_key_poll();
            with_held_axes(pad, pengvin_loader::keyboard_events::held_axes())
        } else {
            self.phone_wheel = (0, 0);
            self.steer.smooth(mouse::read(&pad_keys), now)
        };
        {
            static SEEN: pengvin_probe::Mutex<[PadSeen; PADS]> =
                pengvin_probe::Mutex::new([PadSeen::NONE; PADS]);
            let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
            let sony = SONY_SLOTS.load(Ordering::Relaxed);
            let nintendo = NINTENDO_SLOTS.load(Ordering::Relaxed);
            let mut claimed = None;
            for (index, (slot, pad)) in seen.iter_mut().zip(pads.iter()).enumerate() {
                if pad_claims(slot, pad.as_ref()) {
                    use pengvin_loader::keyboard_events::PadKind;
                    claimed = Some(if sony & (1 << index) != 0 {
                        PadKind::PlayStation
                    } else if nintendo & (1 << index) != 0 {
                        PadKind::Nintendo
                    } else {
                        PadKind::Xbox
                    });
                }
            }
            if let Some(kind) = claimed {
                pengvin_loader::keyboard_events::pad_used(kind);
            }
        }
        let pad = pads.into_iter().flatten().fold(stand_in, merged);
        self.update(devices, FALLBACK, Some(Value::Pad(pad)), now, &mut events);
        self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
        self.slots[KEYBOARD].benchmark_escape = benchmark_escape;
        self.slots[KEYBOARD].landing_accept = landing_accept;
        events
    }

    fn radio_tab_stick(&mut self, wheel: i32, now: u64) -> Option<f32> {
        const RADIO_TAB_PUSH_US: u64 = 90_000;
        const RADIO_TAB_GAP_US: u64 = 70_000;
        let (pending, dir, push_end, gap_end) = &mut self.radio_tabs;
        *pending = (*pending + wheel).clamp(-4, 4);
        if now < *push_end {
            return Some(*dir);
        }
        if now < *gap_end || *pending == 0 {
            return None;
        }
        *dir = if *pending > 0 { 1.0 } else { -1.0 };
        *pending -= pending.signum();
        *push_end = now + RADIO_TAB_PUSH_US;
        *gap_end = *push_end + RADIO_TAB_GAP_US;
        if cfg!(feature = "diagnostics") {
            tracing::info!(
                up = *dir > 0.0,
                "radio wheel: a scroll notch steps its tabs"
            );
        }
        Some(*dir)
    }

    fn update(
        &mut self,
        devices: &[Device; DEVICES],
        index: usize,
        value: Option<Value>,
        now: u64,
        events: &mut Vec<Event>,
    ) {
        let slot = &mut self.slots[index];
        let was = slot.connected;
        slot.connected = value.is_some();
        let value = value.map(|v| if was { slot.keep_unseen(index, v, now) } else { v });
        if let Some(value) = value
            && (!was || slot.history.back().is_none_or(|r| r.value != value))
        {
            slot.sequence += 1;
            if slot.history.len() == HISTORY {
                slot.history.pop_front();
            }
            slot.history.push_back(Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: &devices[index],
                sequence: slot.sequence,
                timestamp: now,
                value,
            }));
        }
        if was != slot.connected {
            tracing::info!(device = index, connected = !was, "input device");
            let (current, previous) = if was {
                (0, STATUS_CONNECTED)
            } else {
                (STATUS_CONNECTED, 0)
            };
            events.extend(
                self.callbacks
                    .iter()
                    .filter(|r| r.matches(devices, index) && r.status & STATUS_CONNECTED != 0)
                    .map(|r| r.event(index, now, current, previous)),
            );
        }
    }
}

fn host() -> Box<dyn Source> {
    Box::new(x11_host::Host::default())
}

static HUB: LazyLock<&'static Hub> = LazyLock::new(|| Hub::start(host()));

type This = *const Object;
type Out = *mut *const c_void;

pub(crate) extern "win64" fn GameInputCreate(out: *mut This) -> HRESULT {
    tracing::info!("GameInputCreate");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes room for a pointer.
    unsafe { out.write(&HUB.object) };
    S_OK
}

fn hub(this: This) -> &'static Hub {
    // SAFETY: `this` is a hub's object; hubs are never freed.
    unsafe { &*(*this).hub }
}

fn fail(out: Out, hr: HRESULT) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    hr
}

fn hand(out: Out, reading: Option<&Ref>) -> HRESULT {
    match reading {
        _ if out.is_null() => E_INVALIDARG,
        Some(reading) => {
            // SAFETY: checked non-null; the title passes room for a pointer.
            unsafe { out.write(reading.share().cast()) };
            S_OK
        }
        None => fail(out, READING_NOT_FOUND),
    }
}

extern "win64" fn no_interface(_: *const c_void, _iid: *const c_void, out: Out) -> HRESULT {
    tracing::warn!("input QueryInterface not implemented");
    fail(out, E_NOINTERFACE)
}
extern "win64" fn add_ref(_: *const c_void) -> u32 {
    1
}

extern "win64" fn timestamp(_: This) -> u64 {
    now()
}

extern "win64" fn current_reading(
    this: This,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let mut state = hub.state();
    if kind & GAMEPAD_KIND != 0
        && state.slots[FALLBACK].connected
    {
        let base = state.slots[FALLBACK]
            .history
            .back()
            .and_then(|r| match r.value {
                Value::Pad(p) => Some(p),
                Value::Keys(_) => None,
            });
        if let Some(base) = base {
            let pad = mouse::sample_for_frame(base);
            if pad != base {
                let mut ignored = Vec::new();
                state.update(
                    &hub.devices,
                    FALLBACK,
                    Some(Value::Pad(pad)),
                    now(),
                    &mut ignored,
                );
            }
        }
    }
    let newest = |i: usize| {
        state.slots[i]
            .history
            .back()
            .filter(|r| r.kind() & kind != 0)
    };
    let found = if device.is_null() {
        (0..DEVICES)
            .filter(|&i| state.slots[i].connected)
            .filter_map(newest)
            .max_by_key(|r| r.timestamp)
    } else {
        match hub.index(device) {
            None => return fail(out, E_INVALIDARG),
            Some(i) if !state.slots[i].connected => return fail(out, DEVICE_DISCONNECTED),
            Some(i) => newest(i),
        }
    };
    tracing::trace!(
        kind = format_args!("{kind:#x}"),
        device = ?hub.index(device),
        sequence = found.map(|r| r.sequence),
        "current reading"
    );
    let read = found.map(|r| (r.device, r.sequence));
    let hr = hand(out, found);
    if hr == S_OK
        && let Some((device, sequence)) = read
        && let Some(i) = hub.index(device)
    {
        state.slots[i].read(sequence, now());
    }
    hr
}

fn relative(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
    forward: bool,
) -> HRESULT {
    if reference.is_null() {
        return fail(out, E_INVALIDARG);
    }
    let hub = hub(this);
    // SAFETY: a reading we handed out and the title still holds.
    let reference = unsafe { &*reference };
    let Some(index) = hub.index(reference.device) else {
        return fail(out, E_INVALIDARG);
    };
    if !device.is_null() && !std::ptr::eq(device, reference.device) {
        return fail(out, E_INVALIDARG);
    }
    let mut state = hub.state();
    let history = &state.slots[index].history;
    if history
        .front()
        .is_none_or(|oldest| reference.sequence < oldest.sequence)
    {
        return fail(out, REFERENCE_TOO_OLD);
    }
    let wanted = |r: &&Ref| r.kind() & kind != 0;
    let found = if forward {
        history
            .iter()
            .filter(|r| r.sequence > reference.sequence)
            .find(wanted)
    } else {
        history
            .iter()
            .rev()
            .filter(|r| r.sequence < reference.sequence)
            .find(wanted)
    };
    let read = found.map(|r| r.sequence);
    let hr = hand(out, found);
    if hr == S_OK && let Some(sequence) = read {
        state.slots[index].read(sequence, now());
    }
    hr
}
extern "win64" fn next_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, true)
}
extern "win64" fn previous_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, false)
}
extern "win64" fn temporal_reading(
    this: This,
    time: u64,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let Some(index) = hub.index(device) else {
        return fail(out, E_INVALIDARG);
    };
    let mut state = hub.state();
    let history = &state.slots[index].history;
    let found = history.iter().rev().find(|r| r.timestamp <= time);
    let read = found.map(|r| r.sequence);
    let hr = hand(out, found);
    if hr == S_OK && let Some(sequence) = read {
        state.slots[index].read(sequence, now());
    }
    hr
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn token(out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
    }
    S_OK
}

// shortcut: reading callbacks never run; the title registers none
// (it polls).
extern "win64" fn register_reading(
    _: This,
    _device: *const c_void,
    _kind: u32,
    _threshold: f32,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    tracing::warn!("input reading callbacks are never called");
    token(out)
}

/// Enumeration blocks on the caller's thread before returning (the title registers holding a lock its callback retakes),
/// or runs asynchronously on the next poll.
extern "win64" fn register_device(
    this: This,
    device: *const Device,
    kind: u32,
    status: u32,
    enumeration: u32,
    context: *mut c_void,
    callback: Option<DeviceCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let hub = hub(this);
    let registration = Registration {
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        device: device as usize,
        kind,
        status,
        context: context as usize,
        callback,
    };
    let mut found = Vec::new();
    {
        let mut state = hub.state();
        if enumeration != 0 && status & STATUS_CONNECTED != 0 {
            let now = now();
            found = (0..DEVICES)
                .filter(|&i| state.slots[i].connected && registration.matches(&hub.devices, i))
                .map(|i| registration.event(i, now, STATUS_CONNECTED, 0))
                .collect();
        }
        tracing::info!(
            kind = format_args!("{kind:#x}"),
            enumeration,
            devices = found.len(),
            "input device callback"
        );
        state.callbacks.push(registration);
        if enumeration == ASYNC_ENUMERATION {
            state.pending.append(&mut found);
        }
    }
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(registration.token) };
    }
    hub.deliver(found);
    S_OK
}
/// Guide button and keyboard layout callbacks: neither ever changes here.
extern "win64" fn register_other(
    _: This,
    _device: *const c_void,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    token(out)
}

fn forget(this: This, token: u64) {
    let mut state = hub(this).state();
    state.callbacks.retain(|r| r.token != token);
    state.pending.retain(|e| e.registration.token != token);
}
extern "win64" fn stop_callback(this: This, token: u64) {
    forget(this, token);
}
/// Stops the callback, then waits up to `timeout` µs for a call of it that
/// is running; false on time-out, or from inside that callback (it cannot
/// wait for itself), as documented. Either way it is never called again.
extern "win64" fn unregister_callback(this: This, token: u64, timeout: u64) -> bool {
    forget(this, token);
    let hub = hub(this);
    let me = std::thread::current().id();
    let deadline = Instant::now().checked_add(Duration::from_micros(timeout));
    let mut state = hub.state();
    loop {
        let running = state.running.iter().filter(|r| r.0 == token);
        if running.clone().any(|r| r.1 == me) {
            return false;
        }
        if running.count() == 0 {
            return true;
        }
        state = match deadline {
            None => hub
                .returned
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
            Some(deadline) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let waited = hub.returned.wait_timeout(state, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
    }
}

extern "win64" fn create_dispatcher(_: This, out: Out) -> HRESULT {
    tracing::warn!("input dispatcher not implemented");
    fail(out, E_NOTIMPL)
}
extern "win64" fn create_aggregate(_: This, _kind: u32, out: Out) -> HRESULT {
    tracing::warn!("aggregate input device not implemented");
    fail(out, E_NOTIMPL)
}
extern "win64" fn find_by_id(this: This, id: *const [u8; 32], out: Out) -> HRESULT {
    if id.is_null() || out.is_null() {
        return fail(out, E_INVALIDARG);
    }
    // SAFETY: checked non-null; the title passes a device id.
    let id = unsafe { &*id };
    match hub(this).devices.iter().find(|d| d.info.id == *id) {
        Some(device) => {
            // SAFETY: checked non-null.
            unsafe { out.write((device as *const Device).cast()) };
            S_OK
        }
        None => fail(out, DEVICE_NOT_FOUND),
    }
}
extern "win64" fn find_device(_: This, _value: *const c_void, out: Out) -> HRESULT {
    fail(out, DEVICE_NOT_FOUND)
}
extern "win64" fn enable_oem_device(
    _: This,
    _vendor: u16,
    _product: u16,
    _interface: u8,
    _collection: u8,
) -> HRESULT {
    S_OK
}
extern "win64" fn set_focus_policy(_: This, _policy: u32) {}

static INPUT: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    timestamp as *const (),           // 0x18
    current_reading as *const (),     // 0x20
    next_reading as *const (),        // 0x28
    previous_reading as *const (),    // 0x30
    temporal_reading as *const (),    // 0x38
    register_reading as *const (),    // 0x40
    register_device as *const (),     // 0x48
    register_other as *const (),      // 0x50 guide button
    register_other as *const (),      // 0x58 keyboard layout
    stop_callback as *const (),       // 0x60
    unregister_callback as *const (), // 0x68
    create_dispatcher as *const (),   // 0x70
    create_aggregate as *const (),    // 0x78
    find_by_id as *const (),          // 0x80
    find_device as *const (),         // 0x88 by object
    find_device as *const (),         // 0x90 by platform handle
    find_device as *const (),         // 0x98 by platform string
    enable_oem_device as *const (),   // 0xa0
    set_focus_policy as *const (),    // 0xa8
]);

extern "win64" fn device_info(this: *const Device) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { &(*this).info }
}
extern "win64" fn device_status(this: *const Device) -> u32 {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.hub().state().slots[device.index].connected {
        STATUS_CONNECTED
    } else {
        0
    }
}
// shortcut: trigger motors are dropped (XInput has none); the title sends trigger levels in slot 0x50.
extern "win64" fn set_rumble(this: *const Device, params: *const [f32; 4]) {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.index != FALLBACK {
        return;
    }
    let [low, high, ..] = if params.is_null() {
        [0.0; 4]
    } else {
        // SAFETY: checked non-null; four motor levels.
        unsafe { *params }
    };
    let speed = |level: f32| (level.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let mut source = lock(&device.hub().source);
    for (slot, pad) in source.pads().into_iter().enumerate() {
        if pad.is_some() {
            source.rumble(slot, speed(low), speed(high));
        }
    }
}
extern "win64" fn unsupported<const SLOT: usize>(_: *const c_void) -> HRESULT {
    tracing::warn!(
        slot = format_args!("{SLOT:#x}"),
        "input device method not implemented"
    );
    E_NOTIMPL
}

static DEVICE: Table<21> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    device_info as *const (),         // 0x18
    device_status as *const (),       // 0x20
    unsupported::<0x28> as *const (),
    unsupported::<0x30> as *const (),
    unsupported::<0x38> as *const (),
    unsupported::<0x40> as *const (),
    unsupported::<0x48> as *const (),
    set_rumble as *const (),          // 0x50
    unsupported::<0x58> as *const (),
    unsupported::<0x60> as *const (),
    unsupported::<0x68> as *const (),
    unsupported::<0x70> as *const (),
    unsupported::<0x78> as *const (),
    unsupported::<0x80> as *const (),
    unsupported::<0x88> as *const (),
    unsupported::<0x90> as *const (),
    unsupported::<0x98> as *const (),
    unsupported::<0xa0> as *const (),
]);

fn reading<'a>(this: *const Reading) -> &'a Reading {
    // SAFETY: a reading we handed out and the title still holds.
    unsafe { &*this }
}
extern "win64" fn reading_add_ref(this: *const Reading) -> u32 {
    reading(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
extern "win64" fn reading_release(this: *const Reading) -> u32 {
    let left = reading(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference is gone; `Ref::new` boxed it.
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}
extern "win64" fn input_kind(this: *const Reading) -> u32 {
    reading(this).kind()
}
extern "win64" fn sequence_number(this: *const Reading, kind: u32) -> u64 {
    let reading = reading(this);
    if reading.kind() & kind != 0 {
        reading.sequence
    } else {
        0
    }
}
extern "win64" fn reading_timestamp(this: *const Reading) -> u64 {
    reading(this).timestamp
}
extern "win64" fn reading_device(this: *const Reading, out: *mut *const Device) {
    if !out.is_null() {
        // SAFETY: checked non-null; devices need no reference.
        unsafe { out.write(reading(this).device) };
    }
}
extern "win64" fn key_count(this: *const Reading) -> u32 {
    match &reading(this).value {
        Value::Keys(keys) => keys.len() as u32,
        Value::Pad(_) => 0,
    }
}
extern "win64" fn key_state(this: *const Reading, count: u32, out: *mut KeyState) -> u32 {
    let Value::Keys(keys) = &reading(this).value else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let n = keys.len().min(count as usize);
    // SAFETY: the title passes room for `count` keys.
    unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), out, n) };
    n as u32
}
extern "win64" fn gamepad_state(this: *const Reading, out: *mut PadState) -> bool {
    if out.is_null() {
        return false;
    }
    let Value::Pad(state) = &reading(this).value else {
        // SAFETY: the caller provides a writable PadState even for a keyboard reading.
        unsafe { out.write(PadState::default()) };
        return false;
    };
    // SAFETY: the caller provides a writable PadState.
    unsafe { out.write(*state) };
    true
}
extern "win64" fn nothing(_: *const c_void) -> usize {
    0
}

static READING: Table<25> = Table([
    no_interface as *const (),      // 0x00
    reading_add_ref as *const (),   // 0x08
    reading_release as *const (),   // 0x10
    input_kind as *const (),        // 0x18
    sequence_number as *const (),   // 0x20
    reading_timestamp as *const (), // 0x28
    reading_device as *const (),    // 0x30
    nothing as *const (),           // 0x38 raw report
    nothing as *const (),           // 0x40 controller axes, buttons, switches
    nothing as *const (),           // 0x48
    nothing as *const (),           // 0x50
    nothing as *const (),           // 0x58
    nothing as *const (),           // 0x60
    nothing as *const (),           // 0x68
    key_count as *const (),         // 0x70
    key_state as *const (),         // 0x78
    nothing as *const (),           // 0x80 mouse
    nothing as *const (),           // 0x88 touch
    nothing as *const (),           // 0x90
    nothing as *const (),           // 0x98 motion
    nothing as *const (),           // 0xa0 arcade stick
    nothing as *const (),           // 0xa8 flight stick
    gamepad_state as *const (),     // 0xb0
    nothing as *const (),           // 0xb8 racing wheel
    nothing as *const (),           // 0xc0 UI navigation
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "gameinput",
        dlls: &["gameinput.dll"],
        exports: vec![HleExport {
            name: "#1",
            address: GameInputCreate as *const () as usize,
        }],
    }
}

fn seat_host_pads(
    mut pads: [Option<PadState>; PADS],
    hid_slots: &mut [Option<u64>; PADS],
    connected: &[(u64, PadState)],
    scripts: bool,
) -> [Option<PadState>; PADS] {
    for (id, pad) in hid_slots.iter_mut().zip(&pads) {
        if pad.is_some() || !connected.iter().any(|(c, _)| Some(*c) == *id) {
            *id = None;
        }
    }
    for (slot, pad) in pads.iter_mut().enumerate() {
        if pad.is_some() {
            continue;
        }
        let hid = match hid_slots[slot] {
            Some(id) => connected.iter().find(|(c, _)| *c == id),
            None => connected.iter().find(|(c, _)| !hid_slots.contains(&Some(*c))),
        };
        if let Some(&(id, state)) = hid {
            hid_slots[slot] = Some(id);
            *pad = Some(state);
        }
    }
    if scripts && pads[0].is_none() {
        pads[0] = Some(PadState::default());
    }
    pads
}

// Keep connected slots even when the overlay consumes all their input. Settings use
// physical button presses separately, so a consumed press must disappear there too.
fn filter_pads(
    mut pads: [Option<PadState>; PADS],
    mut own: [u32; PADS],
    mask: u32,
) -> ([Option<PadState>; PADS], [u32; PADS]) {
    if mask != 0 {
        for pad in pads.iter_mut().flatten() {
            if mask == u32::MAX {
                *pad = PadState::default();
            } else {
                pad.buttons &= !mask;
            }
        }
        own = own.map(|buttons| buttons & !mask);
    }
    (pads, own)
}

fn script_slot_zero(
    mut pads: [Option<PadState>; PADS],
    drop_pads: bool,
    mirror_scripted: bool,
    scripted: impl FnOnce() -> Vec<(u8, bool)>,
    touring: Option<pengvin_loader::TourPad>,
    downtown_nudge: bool,
) -> ([Option<PadState>; PADS], [u32; PADS]) {
    if drop_pads {
        pads = pads.map(|pad| pad.map(|_| PadState::default()));
    }
    let own = pads.map(|pad| pad.map_or(0, |p| p.buttons));
    if let Some(pad) = &mut pads[0] {
        if mirror_scripted {
            mirror(pad, &scripted());
        }
        if let Some(t) = touring.filter(|t| *t != pengvin_loader::TourPad::default()) {
            pad.right_x = t.right_x;
            pad.right_y = t.right_y;
            pad.left_trigger = pad.left_trigger.max(t.left_trigger);
            pad.right_trigger = pad.right_trigger.max(t.right_trigger);
            if t.left_shoulder {
                pad.buttons |= LEFT_SHOULDER;
            }
        } else if downtown_nudge && pad.right_x.abs() < 0.1 {
            pad.right_x = 0.5;
        }
    }
    (pads, own)
}

type Keys = Vec<(Duration, Duration, u8, bool)>;

#[derive(Debug, Clone, PartialEq)]
pub struct KeyScript {
    text: String,
    keys: Keys,
}

pengvin_core::text!(KeyScript);

impl serde::Serialize for KeyScript {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl KeyScript {
    pub fn parse(text: &str) -> Result<Self, String> {
        let (keys, unread) = parse_keys(text);
        if !unread.is_empty() {
            let at: Vec<String> = unread.iter().map(usize::to_string).collect();
            return Err(format!(
                "entry {} of `{text}` is not SECONDS[-SECONDS]:KEY, like 3:Enter or 4-5:!Down",
                at.join(", ")
            ));
        }
        Ok(Self { text: text.to_owned(), keys })
    }
}

impl<'de> serde::Deserialize<'de> for KeyScript {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

fn parse_entry(entry: &str) -> Option<(Duration, Duration, u8, bool)> {
    let (at, key) = entry.split_once(':')?;
    let key = key.trim();
    let (key, marked) = match key.strip_prefix('!') {
        Some(key) => (key, true),
        None => (key, false),
    };
    let vk = match key {
        "Enter" => 0x0D,
        "Esc" => 0x1B,
        "Tab" => 0x09,
        "Back" => 0x08,
        "Up" => 0x26,
        "Down" => 0x28,
        "Left" => 0x25,
        "Right" => 0x27,
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
            k.as_bytes()[0].to_ascii_uppercase()
        }
        _ => return None,
    };
    let time = |t: &str| Duration::try_from_secs_f64(t.trim().parse().ok()?).ok();
    let (from, to) = match at.split_once('-') {
        Some((from, to)) => (time(from)?, time(to)?),
        None => (time(at)?, time(at)? + Duration::from_millis(200)),
    };
    Some((from, to, vk, marked))
}

fn parse_keys(list: &str) -> (Keys, Vec<usize>) {
    let mut keys = Keys::new();
    let mut unread = Vec::new();
    for (i, entry) in list.split(',').enumerate() {
        match parse_entry(entry) {
            Some(key) => keys.push(key),
            None if entry.trim().is_empty() => {}
            None => unread.push(i + 1),
        }
    }
    (keys, unread)
}

fn held(keys: &Keys, now: Duration) -> Vec<(u8, bool)> {
    keys.iter()
        .filter(|&&(from, to, ..)| (from..to).contains(&now))
        .map(|&(_, _, vk, marked)| (vk, marked))
        .collect()
}

fn mirror(pad: &mut PadState, down: &[(u8, bool)]) {
    for &(vk, marked) in down {
        if marked {
            continue;
        }
        if let Some(&(_, button)) = FALLBACK_BUTTONS.iter().find(|(key, _)| *key == vk) {
            pad.buttons |= button;
        }
    }
}

fn keyboard_only(down: &[(u8, bool)], real: impl Fn(u8) -> bool) -> Vec<u8> {
    let mut only: Vec<u8> = down.iter().filter(|&&(_, marked)| marked).map(|&(vk, _)| vk).collect();
    only.retain(|&vk| !down.iter().any(|&(v, marked)| v == vk && !marked) && !real(vk));
    only
}

fn title_keys(scripted: &[(u8, bool)], real: &[u8], keyboard_mouse: bool) -> (Vec<u8>, Vec<u8>) {
    let real = if keyboard_mouse { real } else { &[] };
    let marked = keyboard_only(scripted, |vk| real.contains(&vk));
    let mut down: Vec<u8> = scripted.iter().map(|&(vk, _)| vk).collect();
    for &vk in real {
        if !down.contains(&vk) {
            down.push(vk);
        }
    }
    (marked, down)
}

fn mirrors(lists: [&Keys; 3]) -> bool {
    lists.iter().any(|keys| keys.iter().any(|&(.., marked)| !marked))
}

const RESULTS_STICK_PRESS: f32 = 0.5;
const RESULTS_STICK_RELEASE: f32 = 0.3;

/// The results screen's held keys from a pad: d-pad or left stick moves, A confirms, B goes back.
#[derive(Default)]
struct ResultsNav {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
}

fn latch_direction(held: &mut bool, pressed: bool, amount: f32) -> bool {
    *held = pressed
        || if *held {
            amount >= RESULTS_STICK_RELEASE
        } else {
            amount >= RESULTS_STICK_PRESS
        };
    *held
}

impl ResultsNav {
    fn keys(&mut self, pad: PadState) -> Vec<u8> {
        let mut keys = Vec::new();
        let up = latch_direction(&mut self.up, pad.buttons & UP != 0, pad.left_y);
        let down = latch_direction(&mut self.down, pad.buttons & DOWN != 0, -pad.left_y);
        let left = latch_direction(&mut self.left, pad.buttons & LEFT != 0, -pad.left_x);
        let right = latch_direction(&mut self.right, pad.buttons & RIGHT != 0, pad.left_x);
        for (held, key) in [
            (left, 0x25),
            (up, 0x26),
            (right, 0x27),
            (down, 0x28),
            (pad.buttons & A != 0, 0x0d),
            (pad.buttons & B != 0, 0x08),
        ] {
            if held {
                keys.push(key);
            }
        }
        keys
    }
}

/// Keyboard keys plus the pad's: the results screen takes both, the title sees only the keyboard's.
fn results_keys(real: &[u8], pad: PadState, nav: &mut ResultsNav) -> Vec<u8> {
    let mut keys = real.to_vec();
    keys.extend(nav.keys(pad));
    keys
}

#[derive(Default)]
struct BenchmarkInputLatch {
    buttons: [u32; PADS],
    keys: Vec<u8>,
}

impl BenchmarkInputLatch {
    fn pads(&mut self, pads: &mut [Option<PadState>; PADS], results_open: bool, dismissing_pause: bool) {
        let captured = if results_open {
            u32::MAX
        } else if dismissing_pause {
            A
        } else {
            0
        };
        for (blocked, pad) in self.buttons.iter_mut().zip(pads) {
            let down = pad.as_ref().map_or(0, |pad| pad.buttons);
            *blocked = (*blocked | captured) & down;
            if let Some(pad) = pad {
                pad.buttons &= !*blocked;
            }
        }
    }

    fn keys(&mut self, keys: &mut Vec<u8>, focused: bool, results_open: bool, dismissing_pause: bool) {
        if focused {
            self.keys.retain(|key| keys.contains(key));
            for &key in keys.iter() {
                let captured = (results_open && pengvin_loader::script_hook::benchmark_results_key(key))
                    || (dismissing_pause && key == LANDING_ACCEPT_KEY);
                if captured && !self.keys.contains(&key) {
                    self.keys.push(key);
                }
            }
        }
        keys.retain(|key| !self.keys.contains(key));
    }
}

/// Log target of the "scripted key in the title" lines of the scripted keys.
const HOST_LOG: &str = "pengvin_hle::modules::gameinput::host";

/// The title's frontend menu (the landing page, then the pause menus) as the last poll saw it.
struct FrontendMenu {
    in_menu: bool,
    n: u64,
}

impl FrontendMenu {
    const fn new() -> Self {
        Self {
            in_menu: false,
            n: 0,
        }
    }

    /// The state this observation changed to, or `None` when the menu stayed as it was.
    fn observe(&mut self, in_menu: bool) -> Option<(bool, u64)> {
        if self.in_menu == in_menu {
            return None;
        }
        self.in_menu = in_menu;
        self.n += 1;
        Some((in_menu, self.n))
    }
}

static FRONTEND_MENU: Mutex<FrontendMenu> = Mutex::new(FrontendMenu::new());

/// Reports each frontend menu transition on a plain run, with no benchmark armed.
fn report_frontend_menu(in_menu: bool) {
    let Some((in_menu, n)) = lock(&FRONTEND_MENU).observe(in_menu) else {
        return;
    };
    tracing::info!(
        target: HOST_LOG,
        event = "frontend_menu",
        in_menu,
        focused = pengvin_win32::window::focused(),
        n,
        "the title's frontend menu changed"
    );
}

const LANDING_SHORTCUT_KEY: u8 = 0x75;
const LANDING_ACCEPT_KEY: u8 = 0x0d;
const LANDING_ACCEPT_HOLD: Duration = Duration::from_millis(200);
const LANDING_START_LIMIT: Duration = Duration::from_secs(120);
const LANDING_REASON: &str = "benchmark_landing_shortcut";

#[derive(Default)]
struct LandingBenchmark {
    page: Option<usize>,
    shortcut_held: bool,
    shortcut_captured: bool,
    pending: Option<LandingRequest>,
}

struct LandingRequest {
    deadline: Instant,
    accept: LandingAccept,
    left_menu: bool,
}

#[derive(PartialEq, Eq)]
enum LandingAccept {
    Waiting,
    Holding(Instant),
    Sent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LandingEvent {
    #[default]
    Idle,
    Armed,
    Pulse,
    Holding,
    Start,
    Cancelled(&'static str),
}

struct LandingInput {
    now: Instant,
    shortcut_down: bool,
    focused: bool,
    in_menu: bool,
    back: bool,
    native_accept: bool,
}

struct LandingPoll {
    capture_shortcut: bool,
    event: LandingEvent,
}

impl LandingPoll {
    fn apply_keys(&self, keys: &mut Vec<KeyState>, marked: &mut Vec<u8>) -> bool {
        if self.capture_shortcut {
            keys.retain(|key| key.virtual_key != LANDING_SHORTCUT_KEY);
        }
        self.event.apply_key(keys, marked)
    }
}

impl LandingBenchmark {
    /// Nothing armed or held: outside the menu, a poll without the shortcut changes nothing.
    fn idle(&self) -> bool {
        self.pending.is_none() && !self.shortcut_held && !self.shortcut_captured
    }

    fn attach(&mut self, page: usize) -> LandingEvent {
        if self.page.replace(page) != Some(page) {
            let reason = match &self.pending {
                Some(pending) if pending.accept == LandingAccept::Waiting => {
                    "landing_changed_before_accept"
                }
                _ => "back_out",
            };
            self.cancel(reason)
        } else {
            LandingEvent::Idle
        }
    }

    fn detach(&mut self, page: usize) -> LandingEvent {
        if self.page != Some(page) {
            return LandingEvent::Idle;
        }
        self.page = None;
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.accept == LandingAccept::Waiting)
        {
            self.cancel("landing_detached_before_accept")
        } else {
            if let Some(pending) = &mut self.pending {
                pending.accept = LandingAccept::Sent;
            }
            LandingEvent::Idle
        }
    }

    fn cancel(&mut self, reason: &'static str) -> LandingEvent {
        if self.pending.take().is_some() {
            LandingEvent::Cancelled(reason)
        } else {
            LandingEvent::Idle
        }
    }

    fn poll(
        &mut self,
        input: LandingInput,
        availability: impl FnOnce() -> pengvin_loader::script_hook::BenchmarkAvailability,
    ) -> LandingPoll {
        use pengvin_loader::script_hook::BenchmarkAvailability;

        let at_landing = self.page.is_some() && input.in_menu;
        self.shortcut_captured = input.shortcut_down && (at_landing || self.shortcut_captured);
        let held = std::mem::replace(&mut self.shortcut_held, input.shortcut_down);
        let event = if self.pending.is_none()
            && input.shortcut_down
            && !held
            && at_landing
            && input.focused
            && !input.back
            && !input.native_accept
            && availability() == BenchmarkAvailability::Available
        {
            self.pending = Some(LandingRequest {
                deadline: input.now + LANDING_START_LIMIT,
                accept: LandingAccept::Waiting,
                left_menu: false,
            });
            LandingEvent::Armed
        } else {
            self.poll_pending(input)
        };
        LandingPoll {
            capture_shortcut: at_landing || self.shortcut_captured,
            event,
        }
    }

    fn poll_pending(&mut self, input: LandingInput) -> LandingEvent {
        let Some(pending) = &mut self.pending else {
            return LandingEvent::Idle;
        };
        if input.now >= pending.deadline {
            return self.cancel("timeout");
        }
        if input.back || (input.in_menu && pending.left_menu && self.page.is_some()) {
            return self.cancel("back_out");
        }
        if !input.in_menu {
            if pending.accept == LandingAccept::Waiting {
                return self.cancel("menu_left_before_accept");
            }
            pending.left_menu = true;
            pending.accept = LandingAccept::Sent;
            return LandingEvent::Idle;
        }
        match pending.accept {
            LandingAccept::Waiting if input.focused && !input.native_accept => {
                pending.accept = LandingAccept::Holding(input.now + LANDING_ACCEPT_HOLD);
                LandingEvent::Pulse
            }
            LandingAccept::Holding(until)
                if input.focused && !input.native_accept && input.now < until =>
            {
                LandingEvent::Holding
            }
            LandingAccept::Holding(_) => {
                pending.accept = LandingAccept::Sent;
                LandingEvent::Idle
            }
            _ => LandingEvent::Idle,
        }
    }

    fn gameplay(&mut self, now: Instant, in_menu: bool, ready: bool) -> LandingEvent {
        let Some(pending) = &self.pending else {
            return LandingEvent::Idle;
        };
        if now >= pending.deadline {
            return self.cancel("timeout");
        }
        if in_menu || !ready || !pending.left_menu {
            return LandingEvent::Idle;
        }
        self.pending = None;
        LandingEvent::Start
    }
}

impl LandingEvent {
    fn apply_key(self, keys: &mut Vec<KeyState>, marked: &mut Vec<u8>) -> bool {
        if !matches!(self, Self::Pulse | Self::Holding) {
            return false;
        }
        keys.push(KeyState {
            scan_code: pengvin_win32::keys::scan_code(LANDING_ACCEPT_KEY),
            virtual_key: LANDING_ACCEPT_KEY,
            ..KeyState::default()
        });
        marked.push(LANDING_ACCEPT_KEY);
        true
    }

    fn finish(
        self,
        request: impl FnOnce(pengvin_loader::script_hook::BenchmarkOrigin) -> Result<(), String>,
    ) {
        match self {
            Self::Idle | Self::Holding => {}
            Self::Armed => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, "armed the landing benchmark request");
                pengvin_loader::script_hook::arm_benchmark();
            }
            Self::Pulse => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, "scripted Enter on the landing page")
            }
            Self::Start => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, "landing departure reached gameplay");
                if let Err(why) = request(pengvin_loader::script_hook::BenchmarkOrigin::Landing) {
                    tracing::warn!(target: HOST_LOG, reason = LANDING_REASON, %why, "landing benchmark request refused");
                }
            }
            Self::Cancelled(stop) => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, stop, "cancelled the landing benchmark request")
            }
        }
    }
}

static LANDING_BENCHMARK: LazyLock<Mutex<LandingBenchmark>> = LazyLock::new(Mutex::default);
/// `LandingBenchmark::idle` after the last poll, so gameplay input skips the lock.
static LANDING_IDLE: AtomicBool = AtomicBool::new(true);

pub fn benchmark_landing_attached(page: usize) {
    use pengvin_loader::script_hook::{benchmark_availability, observe_landing_gameplay};

    observe_landing_gameplay(
        landing_benchmark_armed,
        landing_benchmark_awaits_gameplay,
        confirm_landing_benchmark_gameplay,
    );
    let mut landing = lock(&LANDING_BENCHMARK);
    let event = landing.attach(page);
    pengvin_gpu::hud::set_landing_hint(Some(benchmark_availability()));
    event.finish(pengvin_loader::script_hook::request_benchmark_from);
}

pub fn benchmark_landing_detached(page: usize) {
    let mut landing = lock(&LANDING_BENCHMARK);
    if landing.page != Some(page) {
        return;
    }
    let event = landing.detach(page);
    pengvin_gpu::hud::set_landing_hint(None);
    event.finish(pengvin_loader::script_hook::request_benchmark_from);
}

fn landing_benchmark_armed() -> bool {
    lock(&LANDING_BENCHMARK).pending.is_some()
}

fn landing_benchmark_awaits_gameplay() -> bool {
    lock(&LANDING_BENCHMARK)
        .pending
        .as_ref()
        .is_some_and(|pending| pending.left_menu)
}

fn confirm_landing_benchmark_gameplay(ready: bool) {
    let event = lock(&LANDING_BENCHMARK).gameplay(
        Instant::now(),
        pengvin_loader::keyboard_events::IN_MENU.load(Ordering::Acquire),
        ready,
    );
    event.finish(pengvin_loader::script_hook::request_benchmark_from);
}

fn poll_landing_benchmark(
    shortcut_down: bool,
    in_menu: bool,
    keys: &[KeyState],
    pads: &[Option<PadState>; PADS],
) -> LandingPoll {
    use pengvin_loader::script_hook::{benchmark_availability, request_benchmark_from};

    if !in_menu && !shortcut_down && LANDING_IDLE.load(Ordering::Relaxed) {
        return LandingPoll { capture_shortcut: false, event: LandingEvent::Idle };
    }
    let key_held = |vk| keys.iter().any(|key| key.virtual_key == vk);
    let pad_held = |button| pads.iter().flatten().any(|pad| pad.buttons & button != 0);
    let mut landing = lock(&LANDING_BENCHMARK);
    let poll = landing.poll(
        LandingInput {
            now: Instant::now(),
            shortcut_down,
            focused: pengvin_win32::window::focused(),
            in_menu,
            back: key_held(PAUSE_DISMISS_KEY) || pad_held(B),
            native_accept: key_held(LANDING_ACCEPT_KEY) || pad_held(A),
        },
        || {
            let availability = benchmark_availability();
            pengvin_gpu::hud::set_landing_hint(Some(availability.clone()));
            availability
        },
    );
    LANDING_IDLE.store(landing.idle(), Ordering::Relaxed);
    drop(landing);
    poll.event.finish(request_benchmark_from);
    poll
}

const PAUSE_DISMISS_KEY: u8 = 0x1B;
const PAUSE_DISMISS_HOLD: Duration = Duration::from_millis(70);
const PAUSE_DISMISS_INTERVAL: Duration = Duration::from_millis(400);
const PAUSE_DISMISS_LIMIT: Duration = Duration::from_secs(3);
const PAUSE_DISMISS_PULSES: u8 = 4;

#[derive(Default)]
struct PauseDismissal(Option<PauseDismissalAttempt>);

struct PauseDismissalAttempt {
    armed_at: Instant,
    next_pulse: Instant,
    release_at: Option<Instant>,
    pulses: u8,
    pages_open: fn() -> bool,
}

#[derive(Debug, PartialEq, Eq)]
enum PauseDismissalEvent {
    Idle,
    Pulse(u8),
    Holding,
    Ready,
    Cancelled(&'static str),
}

impl PauseDismissal {
    fn arm(&mut self, now: Instant, pages_open: fn() -> bool) {
        self.0.get_or_insert(PauseDismissalAttempt {
            armed_at: now,
            next_pulse: now,
            release_at: None,
            pulses: 0,
            pages_open,
        });
    }

    fn poll(
        &mut self,
        now: Instant,
        focused: bool,
        escape_held: bool,
        in_menu: bool,
        pages_open: bool,
    ) -> PauseDismissalEvent {
        let Some(attempt) = &mut self.0 else {
            return PauseDismissalEvent::Idle;
        };
        let event = if now.saturating_duration_since(attempt.armed_at) >= PAUSE_DISMISS_LIMIT {
            PauseDismissalEvent::Cancelled("time_limit")
        } else if attempt.pulses >= PAUSE_DISMISS_PULSES && now >= attempt.next_pulse {
            PauseDismissalEvent::Cancelled("pulse_limit")
        } else if !in_menu && !pages_open {
            PauseDismissalEvent::Ready
        } else if !pages_open || !in_menu || !focused || escape_held {
            attempt.release_at = None;
            return PauseDismissalEvent::Idle;
        } else if attempt.release_at.is_some_and(|release_at| now < release_at) {
            return PauseDismissalEvent::Holding;
        } else if now >= attempt.next_pulse {
            attempt.pulses += 1;
            attempt.next_pulse = now + PAUSE_DISMISS_INTERVAL;
            attempt.release_at = Some(now + PAUSE_DISMISS_HOLD);
            return PauseDismissalEvent::Pulse(attempt.pulses);
        } else {
            return PauseDismissalEvent::Idle;
        };
        self.0 = None;
        event
    }
}

impl PauseDismissalEvent {
    fn apply_key(&self, keys: &mut Vec<KeyState>, marked: &mut Vec<u8>) -> bool {
        if !matches!(self, Self::Pulse(_) | Self::Holding) {
            return false;
        }
        keys.push(KeyState {
            scan_code: pengvin_win32::keys::scan_code(PAUSE_DISMISS_KEY),
            virtual_key: PAUSE_DISMISS_KEY,
            ..KeyState::default()
        });
        marked.push(PAUSE_DISMISS_KEY);
        true
    }

    fn finish(self, in_menu: bool, request: impl FnOnce() -> Result<(), String>) {
        match self {
            Self::Idle | Self::Holding => {}
            Self::Pulse(pulse) => {
                tracing::info!(target: HOST_LOG, reason = "benchmark_pause_dismissal", pulse, "scripted Escape in the title's pause menu");
            }
            Self::Ready if !in_menu => {
                tracing::info!(target: HOST_LOG, reason = "benchmark_pause_dismissal", stop = "gameplay", "pause dismissal reached gameplay");
                if let Err(why) = request() {
                    tracing::warn!(target: HOST_LOG, %why, "Pause menu benchmark request refused");
                }
            }
            Self::Ready => Self::log_cancelled("menu_reopened"),
            Self::Cancelled(reason) => Self::log_cancelled(reason),
        }
    }

    fn log_cancelled(stop: &str) {
        tracing::warn!(target: HOST_LOG, reason = "benchmark_pause_dismissal", stop, "cancelled the pause menu benchmark request");
    }
}

static BENCHMARK_PAUSE_DISMISSAL: Mutex<PauseDismissal> = Mutex::new(PauseDismissal(None));

pub fn dismiss_benchmark_pause(pages_open: fn() -> bool) {
    lock(&BENCHMARK_PAUSE_DISMISSAL).arm(Instant::now(), pages_open);
}

fn benchmark_pause_dismissal(keys: &[KeyState]) -> PauseDismissalEvent {
    let mut dismissal = lock(&BENCHMARK_PAUSE_DISMISSAL);
    let Some(attempt) = &dismissal.0 else {
        return PauseDismissalEvent::Idle;
    };
    let pages_open = (attempt.pages_open)();
    dismissal.poll(
        Instant::now(),
        pengvin_win32::window::focused(),
        keys.iter().any(|key| key.virtual_key == PAUSE_DISMISS_KEY),
        pengvin_loader::keyboard_events::IN_MENU.load(Ordering::Relaxed),
        pages_open,
    )
}

static SCRIPT: LazyLock<(Instant, Keys, Keys, Keys)> = LazyLock::new(|| {
    let keys = |script: &Option<KeyScript>| script.as_ref().map_or_else(Keys::new, |script| script.keys.clone());
    let asked = &crate::settings::settings().keys;
    (Instant::now(), keys(&asked.always), keys(&asked.menu), keys(&asked.world))
});

fn scripts(benchmark_accept: bool) -> bool {
    let (_, boot, menu, world) = &*SCRIPT;
    mirrors([boot, menu, world]) || benchmark_accept
}

static MENU_SCRIPT: Mutex<(Option<Instant>, bool, bool)> = Mutex::new((None, false, false));

fn menu_clock(first_key: Duration) -> Option<Duration> {
    let mut menu = MENU_SCRIPT.lock().unwrap_or_else(PoisonError::into_inner);
    let (since, pressed, over) = &mut *menu;
    if *over {
        return None;
    }
    let in_menu = pengvin_loader::keyboard_events::IN_MENU.load(Ordering::Relaxed);
    match (*since, in_menu) {
        (None, false) => None,
        (None, true) => {
            *since = Some(Instant::now());
            Some(Duration::ZERO)
        }
        (Some(from), true) => {
            let shown = from.elapsed();
            *pressed |= shown >= first_key;
            Some(shown)
        }
        (Some(_), false) => {
            if *pressed {
                *over = true;
            } else {
                *since = None;
            }
            None
        }
    }
}

fn scripted(benchmark_accept: bool) -> Vec<(u8, bool)> {
    let (start, boot, menu, world) = &*SCRIPT;
    let mut down = match pengvin_gpu::frame::scripted_world() {
        Some(t) if !world.is_empty() => held(world, t),
        _ => held(boot, start.elapsed()),
    };
    if let Some(first_key) = menu.iter().map(|&(from, ..)| from).min()
        && let Some(t) = menu_clock(first_key)
    {
        let pressed = held(menu, t);
        if !pressed.is_empty() {
            static TOLD: AtomicU32 = AtomicU32::new(0);
            let slot = menu.iter().position(|&(from, to, ..)| (from..to).contains(&t)).unwrap_or(0) as u32 + 1;
            if TOLD.swap(slot, Ordering::Relaxed) != slot {
                let keys: Vec<u8> = pressed.iter().map(|&(vk, _)| vk).collect();
                tracing::info!(target: HOST_LOG, ?keys, after = ?t, "scripted key in the title's menu");
            }
        }
        down.extend(pressed);
    }
    if benchmark_accept {
        down.push((0x0D, false));
    }
    down
}

const MOD_MENU_CHORD: u32 = DOWN | Y;
/// Hold back a lone D-pad down or Y briefly so a staggered D-pad down + Y chord never leaks
/// either button to the title; quick taps released earlier are replayed cleanly.
const MOD_MENU_CHORD_WINDOW: Duration = Duration::from_millis(80);
const MOD_MENU_TAP_REPLAY: Duration = Duration::from_millis(50);

fn mod_menu_pad_bits(buttons: u32) -> u32 {
    use pengvin_core::menu::{PAD_A, PAD_B, PAD_DOWN, PAD_LEFT, PAD_RIGHT, PAD_UP, PAD_Y};
    [
        (A, PAD_A),
        (B, PAD_B),
        (Y, PAD_Y),
        (UP, PAD_UP),
        (DOWN, PAD_DOWN),
        (LEFT, PAD_LEFT),
        (RIGHT, PAD_RIGHT),
    ]
    .into_iter()
    .filter(|(src, _)| buttons & src != 0)
    .fold(0, |acc, (_, dst)| acc | dst)
}

/// The buttons the open mod menu reads (D-pad, A, B) and Y of its open/close chord.
const MOD_MENU_BUTTONS: u32 = UP | DOWN | LEFT | RIGHT | A | B | Y;

#[derive(Clone, Copy, Debug, Default)]
struct ModMenuPadSlot {
    latched: u32,
    pending: Option<(u32, Instant)>,
    replay: Option<(u32, Instant)>,
    prev_phys: u32,
}

#[derive(Default)]
struct ModMenuPadFilter {
    slots: [ModMenuPadSlot; PADS],
    was_open: bool,
}

impl ModMenuPadFilter {
    fn apply(
        &mut self,
        pads: &mut [Option<PadState>; PADS],
        own: &mut [u32; PADS],
        active: bool,
        noclip: bool,
        now: Instant,
        poll_menu: impl FnOnce(u32, bool) -> pengvin_core::menu::PadMenuState,
    ) -> pengvin_core::menu::NoclipInput {
        let raw: [u32; PADS] = std::array::from_fn(|i| {
            if active && pads[i].is_some() { own[i] } else { 0 }
        });
        let any_buttons = raw.iter().fold(0u32, |acc, &b| acc | b);
        let any_chord = raw.iter().any(|&b| b & MOD_MENU_CHORD == MOD_MENU_CHORD);
        let menu = poll_menu(mod_menu_pad_bits(any_buttons), any_chord);
        let moving = active && !menu.suspended && noclip;
        // Read movement before the open menu masks buttons and triggers.
        let motion = if moving {
            let deadzone = |v: f32, dz: f32| {
                if v.abs() <= dz {
                    0.0
                } else {
                    ((v.abs() - dz) / (1.0 - dz)).copysign(v)
                }
            };
            let (mut fwd, mut right, mut up, mut fast) = (0.0f32, 0.0f32, 0.0f32, false);
            for i in 0..PADS {
                let Some(pad) = &pads[i] else { continue };
                let py = deadzone(pad.left_y, 0.15);
                let px = deadzone(pad.left_x, 0.15);
                let pu = deadzone(pad.right_trigger, 0.05) - deadzone(pad.left_trigger, 0.05);
                if py.abs() > fwd.abs() { fwd = py; }
                if px.abs() > right.abs() { right = px; }
                if pu.abs() > up.abs() { up = pu; }
                if pad.buttons & RIGHT_SHOULDER != 0 {
                    fast = true;
                }
            }
            pengvin_core::menu::NoclipInput { forward: fwd, right, up, fast }
        } else {
            pengvin_core::menu::NoclipInput::default()
        };

        let closed_this_poll = self.was_open && !menu.open;
        self.was_open = menu.open;

        for i in 0..PADS {
            let slot = &mut self.slots[i];
            if pads[i].is_none() {
                *slot = ModMenuPadSlot::default();
                continue;
            }
            let phys = raw[i];
            let prev_phys = std::mem::replace(&mut slot.prev_phys, phys);

            if menu.open || closed_this_poll {
                slot.pending = None;
                slot.replay = None;
                if active && menu.passthrough && !moving {
                    slot.latched = phys & MOD_MENU_BUTTONS;
                    if let Some(pad) = &mut pads[i] {
                        pad.buttons &= !MOD_MENU_BUTTONS;
                    }
                    own[i] &= !MOD_MENU_BUTTONS;
                    continue;
                }
                slot.latched = phys;
                if let Some(pad) = &mut pads[i] {
                    pad.buttons = 0;
                    pad.left_trigger = 0.0;
                    pad.right_trigger = 0.0;
                }
                own[i] = 0;
                continue;
            }

            slot.latched &= phys;
            if !active || menu.suspended {
                slot.pending = None;
                slot.replay = None;
                if slot.latched != 0 {
                    if let Some(pad) = &mut pads[i] {
                        pad.buttons &= !slot.latched;
                    }
                    own[i] &= !slot.latched;
                }
                continue;
            }

            if let Some((rbtn, until)) = slot.replay
                && (now >= until || phys & rbtn != 0)
            {
                slot.replay = None;
            }

            let unlatched = phys & !slot.latched;
            if let Some((pbtn, since)) = slot.pending {
                if unlatched & pbtn == 0 {
                    slot.pending = None;
                    slot.replay = Some((pbtn, now + MOD_MENU_TAP_REPLAY));
                } else if now.saturating_duration_since(since) >= MOD_MENU_CHORD_WINDOW {
                    slot.pending = None;
                }
            }
            if slot.pending.is_none() {
                let rising_chord = (unlatched & !prev_phys) & MOD_MENU_CHORD;
                if rising_chord == DOWN || rising_chord == Y {
                    slot.pending = Some((rising_chord, now));
                }
            }

            let mask = slot.latched | slot.pending.map_or(0, |(b, _)| b);
            if mask != 0 {
                if let Some(pad) = &mut pads[i] {
                    pad.buttons &= !mask;
                }
                own[i] &= !mask;
            }
            if let Some((rbtn, _)) = slot.replay {
                if let Some(pad) = &mut pads[i] {
                    pad.buttons |= rbtn;
                }
                own[i] |= rbtn;
            }
        }

        if moving {
            for i in 0..PADS {
                if let Some(pad) = &mut pads[i] {
                    pad.left_x = 0.0;
                    pad.left_y = 0.0;
                    pad.left_trigger = 0.0;
                    pad.right_trigger = 0.0;
                    pad.buttons &= !RIGHT_SHOULDER;
                    own[i] &= !RIGHT_SHOULDER;
                }
            }
        }
        motion
    }
}

mod x11_host {
    use std::time::Instant;

    use pengvin_win32::window;

    use super::*;

    #[derive(Default)]
    pub(super) struct Host {
        pads: pengvin_linux::input::Controllers,
        pad_slots: [Option<u64>; PADS],
        own: [u32; PADS],
        results_pad: PadState,
        results_nav: ResultsNav,
        benchmark_input: BenchmarkInputLatch,
        mod_menu_pad: ModMenuPadFilter,
        marked: Vec<u8>,
        injected_keys: Vec<u8>,
        mark_held: bool,
        benchmark_accept: bool,
        landing_key: bool,
        exit: HoldExit,
    }

    const MARK_KEY: u8 = 0x7B;

    impl Host {
        fn held_exit(&mut self, connected: &[(u64, PadState)]) {
            let focused = window::focused();
            let down = if focused { window::keys_down() } else { Vec::new() };
            let pause = exit_keys(&pengvin_loader::keyboard_events::pause_keys());
            static TOLD: std::sync::Once = std::sync::Once::new();
            TOLD.call_once(|| {
                tracing::info!(target: HOST_LOG, ?pause, "the exit hold is on: the pause menu's keys and View+Menu");
            });
            let trigger = focused
                && exit_trigger(&down, &pause, connected.iter().map(|(_, pad)| pad));
            if trigger && self.exit.since.is_none() {
                tracing::info!(target: HOST_LOG, ?pause, "the exit is held: the title ends in 2 s unless it is let go");
            }
            let fired = self.exit.update(trigger, Instant::now());
            pengvin_core::exit_sign::held(self.exit.since);
            if fired {
                tracing::info!(target: HOST_LOG, ?pause, "the exit was held; ending the title");
                pengvin_win32::psm::end_title("the exit was held");
            }
        }
    }

    impl Source for Host {
        fn pads(&mut self) -> [Option<PadState>; PADS] {
            let focused = window::focused();
            let pad_active = focused || crate::settings::try_settings().is_some_and(|s| s.background_gamepad);
            let connected: Vec<_> = self.pads.connected(pad_active).into_iter()
                .map(|(id, state)| (id, title_pad(state))).collect();
            self.held_exit(&connected);
            let touring = pengvin_loader::tour_pad();
            let downtown_nudge = pengvin_loader::route::downtown::camera_nudge();
            self.results_pad = if focused {
                connected
                    .iter()
                    .fold(PadState::default(), |all, (_, pad)| merged(all, *pad))
            } else {
                PadState::default()
            };
            self.benchmark_accept = pengvin_loader::script_hook::benchmark_menu_accept(focused);
            let mut pads = seat_host_pads(
                [None; PADS],
                &mut self.pad_slots,
                &connected,
                scripts(self.benchmark_accept) || touring.is_some() || downtown_nudge,
            );
            let results = pengvin_gpu::hud::benchmark_results_visible();
            let dismissing_pause = lock(&BENCHMARK_PAUSE_DISMISSAL).0.is_some();
            self.benchmark_input.pads(&mut pads, results, dismissing_pause);
            let mods_active = pengvin_loader::mods::is_active();
            if mods_active {
                for slot in 0..PADS {
                    let vendor = match self.pad_slots[slot] {
                        Some(id) if self.pads.is_sony(id) => pengvin_loader::mods::PadVendor::PlayStation,
                        Some(id) if self.pads.is_nintendo(id) => pengvin_loader::mods::PadVendor::Switch,
                        Some(_) => pengvin_loader::mods::PadVendor::Xbox,
                        None => pengvin_loader::mods::PadVendor::Generic,
                    };
                    pengvin_loader::mods::set_pad_vendor(slot, vendor);
                }
                if !results {
                    for (slot, pad) in pads.iter_mut().enumerate() {
                        let mut input = pad.filter(|_| pad_active && self.pad_slots[slot].is_some());
                        let mask = pengvin_loader::mods::gamepad_mut(slot, &mut input);
                        if let (Some(state), Some(updated)) = (pad.as_mut(), input) {
                            *state = updated;
                        }
                        if let Some(state) = pad {
                            if mask == u32::MAX {
                                *state = PadState::default();
                            } else {
                                state.buttons &= !mask;
                            }
                        }
                    }
                }
            }
            let drop_pads = !pad_active && touring.is_none();
            let mirror_scripted = focused || touring.is_some();
            let (pads, own) = script_slot_zero(
                pads,
                drop_pads,
                mirror_scripted,
                || scripted(self.benchmark_accept),
                touring,
                downtown_nudge,
            );
            let (mut filtered, mut own) = if mods_active {
                let input = self.results_pad;
                let has_pad = self.pad_slots.iter().any(Option::is_some);
                pengvin_loader::mods::pad_snapshot((pad_active && !results && has_pad).then_some(input));
                let mask = if results {
                    u32::MAX
                } else {
                    pengvin_loader::mods::pad(input.buttons, input.left_trigger, input.right_trigger)
                };
                filter_pads(pads, own, mask)
            } else if results {
                filter_pads(pads, own, u32::MAX)
            } else {
                (pads, own)
            };
            if pengvin_core::menu::ready() {
                let motion = self.mod_menu_pad.apply(
                    &mut filtered,
                    &mut own,
                    pad_active && !results,
                    pengvin_core::menu::noclip_on(),
                    Instant::now(),
                    pengvin_core::menu::poll_pad,
                );
                pengvin_core::menu::set_noclip_pad(motion.forward, motion.right, motion.up, motion.fast);
            }
            self.own = own;
            let out = if !results && HAS_MOD_PAD_HOOKS.load(std::sync::atomic::Ordering::Acquire) {
                let hooks = MOD_PAD_HOOKS.read().unwrap_or_else(|e| e.into_inner());
                let sony_slots: [bool; PADS] =
                    std::array::from_fn(|slot| self.pad_slots[slot].is_some_and(|id| self.pads.is_sony(id)));
                let mut swallow = false;
                for &hook in hooks.iter() {
                    for (i, pad) in filtered.iter().enumerate() {
                        if let Some(p) = pad {
                            if hook(
                                p.buttons,
                                p.left_trigger,
                                p.right_trigger,
                                p.left_x,
                                p.left_y,
                                p.right_x,
                                p.right_y,
                                sony_slots[i],
                            ) {
                                swallow = true;
                            }
                        }
                    }
                }
                if swallow {
                    filtered.map(|pad| pad.map(|_| PadState::default()))
                } else {
                    filtered
                }
            } else {
                filtered
            };
            if pengvin_win32::xinput::is_active() {
                for (slot, pad) in out.iter().take(4).enumerate() {
                    let snap = pad
                        .filter(|_| pad_active && self.pad_slots[slot].is_some())
                        .map(|p| {
                            pengvin_win32::xinput::from_gameinput(
                                p.buttons,
                                p.left_trigger,
                                p.right_trigger,
                                p.left_x,
                                p.left_y,
                                p.right_x,
                                p.right_y,
                            )
                        });
                    pengvin_win32::xinput::set_pad_state(slot, snap);
                }
            }
            out
        }

        fn own_buttons(&mut self) -> [u32; PADS] {
            self.own
        }

        fn marked(&mut self) -> Vec<u8> {
            self.marked.clone()
        }

        fn landing_shortcut_down(&self) -> bool {
            self.landing_key
        }

        fn sony_slots(&mut self) -> [bool; PADS] {
            std::array::from_fn(|slot| self.pad_slots[slot].is_some_and(|id| self.pads.is_sony(id)))
        }

        fn nintendo_slots(&mut self) -> [bool; PADS] {
            std::array::from_fn(|slot| self.pad_slots[slot].is_some_and(|id| self.pads.is_nintendo(id)))
        }

        fn keys(&mut self) -> Vec<KeyState> {
            let scripted = scripted(self.benchmark_accept);
            let focused = window::focused();
            let mods_active = pengvin_loader::mods::is_active();
            if mods_active {
                pengvin_loader::mods::set_window_focused(focused);
            }
            let mut real = if focused { window::keys_down() } else { Vec::new() };
            pengvin_core::hud::poll_keys(&real);
            let results = results_keys(&real, self.results_pad, &mut self.results_nav);
            let report_open = pengvin_loader::script_hook::poll_benchmark_results_keys(&results);
            let mod_swallowed_keys = !report_open
                && HAS_MOD_KEY_HOOKS.load(std::sync::atomic::Ordering::Acquire)
                && {
                    let hooks = MOD_KEY_HOOKS.read().unwrap_or_else(|e| e.into_inner());
                    let mut swallowed = false;
                    for &hook in hooks.iter() {
                        if hook(&real) {
                            swallowed = true;
                        }
                    }
                    swallowed
                };
            if mod_swallowed_keys {
                real.clear();
            }
            let dismissing_pause = lock(&BENCHMARK_PAUSE_DISMISSAL).0.is_some();
            self.benchmark_input.keys(&mut real, focused, report_open, dismissing_pause);
            if mods_active {
                pengvin_loader::mods::keys(if report_open { &[] } else { &real });
                real.retain(|&vk| !pengvin_loader::mods::captures(vk));
                for (vk, down) in pengvin_loader::mods::drain_injected_keys() {
                    if down {
                        if !self.injected_keys.contains(&vk) {
                            self.injected_keys.push(vk);
                        }
                    } else {
                        self.injected_keys.retain(|&held| held != vk);
                    }
                }
                for &vk in &self.injected_keys {
                    if !real.contains(&vk) {
                        real.push(vk);
                    }
                }
            }
            self.landing_key = !mod_swallowed_keys && real.contains(&LANDING_SHORTCUT_KEY);
            if pengvin_core::menu::ready() {
                pengvin_core::menu::poll_keys(if report_open { &[] } else { &real });
            }
            if pengvin_probe::attached() {
                let pressed = real.contains(&MARK_KEY);
                if pressed && !std::mem::replace(&mut self.mark_held, true) {
                    pengvin_probe::emit!(Marked { frame: 0 });
                    pengvin_probe::DEEP_ASKED.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.mark_held = pressed;
                real.retain(|&vk| vk != MARK_KEY);
            }
            real.retain(|&vk| {
                vk >= 0x08 && !(0x10..=0x12).contains(&vk) && !pengvin_core::menu::captures(vk)
            });
            let (marked, down) =
                title_keys(&scripted, &real, crate::settings::settings().keyboard_mouse);
            self.marked = marked;
            down.into_iter()
                .map(|vk| KeyState {
                    scan_code: pengvin_win32::keys::scan_code(vk),
                    virtual_key: vk,
                    ..Default::default()
                })
                .collect()
        }

        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            if let Some(id) = self.pad_slots.get(slot).copied().flatten() {
                self.pads.rumble(id, low, high);
            }
        }
    }
}

#[cfg(test)]
mod host_snapshot_tests {
    use super::*;
    #[test]
    fn host_conversion_preserves_gameinput_and_mod_abi() {
        use pengvin_linux::input as host;
        // External GameInputGamepadState/Pad C layout: seven consecutive 32-bit fields.
        assert_eq!(size_of::<PadState>(), 28);
        assert_eq!(align_of::<PadState>(), 4);
        assert_eq!(std::mem::offset_of!(PadState, buttons), 0);
        assert_eq!(std::mem::offset_of!(PadState, right_y), 24);
        for (button, expected) in [(host::MENU, 1), (host::VIEW, 2), (host::A, 4), (host::B, 8),
            (host::X, 16), (host::Y, 32), (host::UP, 64), (host::DOWN, 128),
            (host::LEFT, 256), (host::RIGHT, 512), (host::LEFT_SHOULDER, 1024),
            (host::RIGHT_SHOULDER, 2048), (host::LEFT_STICK, 4096), (host::RIGHT_STICK, 8192)] {
            assert_eq!(title_pad(host::ControllerState { buttons: button, ..Default::default() }).buttons, expected);
        }
        let pad = title_pad(host::ControllerState { buttons: u32::MAX, left_trigger: 0.25, right_trigger: 0.75,
            left_x: -0.5, left_y: 0.5, right_x: -1.0, right_y: 1.0 });
        assert_eq!(pad.buttons, 0x3fff);
        assert_eq!([pad.left_trigger, pad.right_trigger, pad.left_x, pad.left_y, pad.right_x, pad.right_y], [0.25, 0.75, -0.5, 0.5, -1.0, 1.0]);
    }
}

#[cfg(test)]
mod tests {
    use pengvin_loader::script_hook::BenchmarkAvailability::Available;
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_mod_can_take_one_button_or_the_whole_pad_without_disconnects() {
        let pad = PadState {
            buttons: A | B,
            left_trigger: 0.5,
            right_x: -1.0,
            ..Default::default()
        };
        let mut pads = [None; PADS];
        pads[1] = Some(pad);
        let own = [0, A | B, 0, 0];
        let (partial, presses) = filter_pads(pads, own, B);
        let (full, hidden) = filter_pads(pads, own, u32::MAX);
        assert_eq!(partial[1], Some(PadState { buttons: A, ..pad }));
        assert_eq!(presses, [0, A, 0, 0]);
        assert_eq!(full, [None, Some(PadState::default()), None, None]);
        assert_eq!(hidden, [0; PADS]);
    }

    #[test]
    fn settings_accept_records_one_press_per_gesture_and_discards_it_on_detach() {
        const TARGET: SettingsAcceptTarget =
            SettingsAcceptTarget { page: 1, tab: 3, row: 5, action: 7 };
        let mut accept = SettingsAccept::default();
        let enter = [key(LANDING_ACCEPT_KEY)];
        let pad_a = [A, 0, 0, 0];
        let expected = |input| SettingsAcceptPress { input, target: TARGET };

        accept.poll(&enter, pad_a);
        assert!(accept.pending.is_empty());
        accept.set_capture(Some(|| Ok(TARGET)));
        accept.poll(&enter, pad_a);
        assert!(accept.pending.is_empty(), "held inputs used to enter settings");
        accept.poll(&[], [0; PADS]);

        accept.poll(&enter, pad_a);
        accept.poll(&enter, pad_a);
        assert_eq!(accept.pending.drain(..).collect::<Vec<_>>(), [
            expected(SettingsAcceptInput::Enter),
            expected(SettingsAcceptInput::PadA),
        ]);

        accept.poll(&[], [0; PADS]);
        accept.poll(&[], [A, A, 0, 0]);
        assert_eq!(
            accept.pending.drain(..).collect::<Vec<_>>(),
            [expected(SettingsAcceptInput::PadA)],
            "one press a second pad mirrors is still one accept",
        );
        accept.poll(&[], [A, 0, 0, 0]);
        accept.poll(&enter, [A, A, 0, 0]);
        assert_eq!(
            accept.pending.drain(..).collect::<Vec<_>>(),
            [expected(SettingsAcceptInput::Enter)],
            "another pad joining a held press is not a new press",
        );

        accept.poll(&[], [0; PADS]);
        accept.poll(&enter, pad_a);
        assert_eq!(accept.pending.len(), 2);
        accept.set_capture(None);
        assert!(accept.pending.is_empty(), "detach discards pending presses");
        accept.set_capture(Some(|| Ok(SettingsAcceptTarget { page: 2, ..TARGET })));
        accept.poll(&enter, pad_a);
        assert!(accept.pending.is_empty(), "reattaching does not replay held inputs");
    }

    #[test]
    fn captured_settings_press_is_hidden_from_title_reads_in_later_frames() {
        let mut accept = SettingsAccept::default();
        accept.set_capture(Some(|| Ok(SettingsAcceptTarget { page: 1, tab: 3, row: 2, action: 7 })));
        let poll = |accept: &mut SettingsAccept, held: bool| {
            let mut keys = if held { vec![key(LANDING_ACCEPT_KEY), key(b'W')] } else { Vec::new() };
            let buttons = if held { A | B } else { 0 };
            let mut pads = [Some(PadState { buttons, ..PadState::default() }); PADS];
            accept.poll(&keys, [buttons; PADS]).filter(&mut keys, &mut pads);
            (keys.iter().any(|key| key.virtual_key == LANDING_ACCEPT_KEY), pads[0].unwrap().buttons)
        };

        assert_eq!(poll(&mut accept, true), (false, B));
        assert_eq!(accept.pending.drain(..).count(), 2);

        accept.set_capture(None);
        assert_eq!(poll(&mut accept, true), (false, B));
        assert!(accept.pending.is_empty());

        assert_eq!(poll(&mut accept, false), (false, 0));
        assert_eq!(poll(&mut accept, true), (true, A | B));
    }

    #[test]
    fn results_nav_maps_the_dpad_and_left_stick_to_the_results_keys() {
        let mut nav = ResultsNav::default();
        let mut pad = PadState::default();
        let buttons = [(UP, 0x26), (DOWN, 0x28), (LEFT, 0x25), (RIGHT, 0x27), (A, 0x0d), (B, 0x08)];
        for (buttons, key) in buttons {
            pad.buttons = buttons;
            assert_eq!(nav.keys(pad), [key], "{buttons:#x}");
            assert!(nav.keys(PadState::default()).is_empty(), "{buttons:#x} released");
        }
        pad.buttons = 0;
        for (left_x, left_y, key) in [
            (0.9, 0.0, 0x27),
            (-0.9, 0.0, 0x25),
            (0.0, 0.9, 0x26),
            (0.0, -0.9, 0x28),
        ] {
            pad.left_x = left_x;
            pad.left_y = left_y;
            assert_eq!(nav.keys(pad), [key], "{left_x} {left_y}");
            pad.left_x = 0.0;
            pad.left_y = 0.0;
            assert!(nav.keys(pad).is_empty(), "centre");
        }
    }

    #[test]
    fn results_nav_holds_a_stick_direction_until_it_is_released() {
        let mut nav = ResultsNav::default();
        let held = PadState {
            left_x: 0.9,
            ..PadState::default()
        };
        assert_eq!(nav.keys(held), [0x27]);
        let between = PadState {
            left_x: 0.4,
            ..PadState::default()
        };
        assert_eq!(
            nav.keys(between),
            [0x27],
            "a direction held near the line does not chatter"
        );
        let released = PadState {
            left_x: 0.2,
            ..PadState::default()
        };
        assert!(nav.keys(released).is_empty());
        assert!(
            nav.keys(between).is_empty(),
            "the next press needs the press line again"
        );
        assert_eq!(nav.keys(held), [0x27]);
    }

    #[test]
    fn benchmark_keys_and_buttons_stay_hidden_until_each_is_released() {
        for (results_open, dismissing_pause, pad_button, key) in
            [(true, false, B, 0x08), (false, true, A, LANDING_ACCEPT_KEY)]
        {
            let mut latch = BenchmarkInputLatch::default();
            let mut poll = |results, dismissing, held, keys: &[u8]| {
                let mut pads = [None; PADS];
                pads[0] = Some(PadState { buttons: held, ..PadState::default() });
                let mut keys = keys.to_vec();
                latch.pads(&mut pads, results, dismissing);
                latch.keys(&mut keys, true, results, dismissing);
                (pads[0].unwrap().buttons, keys)
            };

            assert_eq!(poll(results_open, dismissing_pause, pad_button, &[key]), (0, vec![]));
            assert_eq!(poll(false, false, pad_button | X, &[key, b'W']), (X, vec![b'W']));
            assert_eq!(poll(false, false, 0, &[key]), (0, vec![]));
            assert_eq!(poll(false, false, pad_button, &[]), (pad_button, vec![]));
            assert_eq!(poll(false, false, pad_button, &[key]), (pad_button, vec![key]));
        }
    }

    #[test]
    fn results_keys_keep_every_keyboard_key_and_add_only_the_pads() {
        let mut nav = ResultsNav::default();
        assert_eq!(
            results_keys(&[0x26, 0x0d], PadState::default(), &mut nav),
            [0x26, 0x0d],
            "the keyboard's results keys are untouched"
        );
        let pad = PadState {
            buttons: A,
            ..PadState::default()
        };
        assert_eq!(results_keys(&[0x25], pad, &mut nav), [0x25, 0x0d]);
    }

    #[test]
    fn frontend_menu_reports_only_transitions() {
        let mut menu = FrontendMenu::new();
        assert_eq!(menu.observe(false), None);
        assert_eq!(menu.observe(false), None);
        assert_eq!(menu.observe(true), Some((true, 1)));
        assert_eq!(menu.observe(true), None);
        assert_eq!(menu.observe(false), Some((false, 2)));
        assert_eq!(menu.observe(false), None);
        assert_eq!(menu.observe(true), Some((true, 3)));
    }

    fn landing_input(now: Instant) -> LandingInput {
        LandingInput {
            now,
            shortcut_down: true,
            focused: true,
            in_menu: true,
            back: false,
            native_accept: false,
        }
    }

    #[test]
    fn an_idle_landing_polled_in_gameplay_without_the_shortcut_stays_idle() {
        // Arrange: an idle landing, polled as gameplay input without the shortcut.
        let mut landing = LandingBenchmark::default();
        landing.attach(1);
        let gameplay = LandingInput { shortcut_down: false, in_menu: false, ..landing_input(Instant::now()) };

        // Act
        let poll = landing.poll(gameplay, || panic!("no availability check without the shortcut"));

        // Assert: what the skipped poll returns, and still idle.
        assert_eq!(poll.event, LandingEvent::Idle);
        assert!(!poll.capture_shortcut);
        assert!(landing.idle());
    }

    #[test]
    fn a_held_or_armed_landing_is_not_idle() {
        // Arrange + Act: the shortcut held at the landing, then armed.
        let now = Instant::now();
        let mut landing = LandingBenchmark::default();
        landing.attach(1);
        landing.poll(LandingInput { focused: false, ..landing_input(now) }, || Available);
        let held = landing.idle();
        landing.poll(LandingInput { shortcut_down: false, ..landing_input(now) }, || Available);
        landing.poll(landing_input(now), || Available);

        // Assert
        assert!(!held, "a held shortcut is not idle");
        assert!(!landing.idle(), "an armed request is not idle");
    }

    #[test]
    fn landing_request_pulses_once_and_starts_once_after_loading() {
        let now = Instant::now();
        let mut landing = LandingBenchmark::default();
        landing.attach(1);
        assert_eq!(
            landing.poll(landing_input(now), || Available).event,
            LandingEvent::Armed
        );
        assert_eq!(landing.gameplay(now, true, true), LandingEvent::Idle);

        let pulse = landing.poll(landing_input(now), || panic!("already armed"));
        let mut keys = vec![key(LANDING_SHORTCUT_KEY)];
        let mut marked = Vec::new();
        assert_eq!(pulse.event, LandingEvent::Pulse);
        assert!(pulse.apply_keys(&mut keys, &mut marked));
        assert_eq!(
            keys.iter().map(|key| key.virtual_key).collect::<Vec<_>>(),
            [LANDING_ACCEPT_KEY]
        );
        assert_eq!(marked, [LANDING_ACCEPT_KEY]);
        assert_eq!(
            landing.poll(landing_input(now), || Available).event,
            LandingEvent::Holding
        );
        let released = now + LANDING_ACCEPT_HOLD;
        let key_up = LandingInput {
            shortcut_down: false,
            ..landing_input(released)
        };
        assert_eq!(landing.poll(key_up, || Available).event, LandingEvent::Idle);
        assert_eq!(
            landing
                .poll(landing_input(released), || panic!("already armed"))
                .event,
            LandingEvent::Idle
        );
        assert_eq!(landing.detach(1), LandingEvent::Idle);

        let loading = LandingInput {
            now: released,
            in_menu: false,
            ..landing_input(now)
        };
        assert_eq!(
            landing.poll(loading, || Available).event,
            LandingEvent::Idle
        );
        let starts = std::cell::Cell::new(0);
        for ready in [false, true, true] {
            landing.gameplay(released, false, ready).finish(|origin| {
                assert_eq!(origin, pengvin_loader::script_hook::BenchmarkOrigin::Landing);
                starts.set(starts.get() + 1);
                Ok(())
            });
            assert_eq!(starts.get(), u32::from(ready));
        }
    }

    #[test]
    fn landing_cancellation_discards_the_pending_request() {
        let now = Instant::now();
        for reason in [
            "landing_detached_before_accept",
            "menu_left_before_accept",
            "back_out",
            "timeout",
        ] {
            let mut landing = LandingBenchmark::default();
            landing.attach(1);
            assert_eq!(
                landing.poll(landing_input(now), || Available).event,
                LandingEvent::Armed
            );
            let cancelled = match reason {
                "landing_detached_before_accept" => landing.detach(1),
                "menu_left_before_accept" => {
                    landing
                        .poll(
                            LandingInput {
                                in_menu: false,
                                ..landing_input(now)
                            },
                            || Available,
                        )
                        .event
                }
                "back_out" => {
                    assert_eq!(
                        landing.poll(landing_input(now), || Available).event,
                        LandingEvent::Pulse
                    );
                    landing
                        .poll(
                            LandingInput {
                                back: true,
                                ..landing_input(now)
                            },
                            || Available,
                        )
                        .event
                }
                "timeout" => {
                    assert_eq!(
                        landing.poll(landing_input(now), || Available).event,
                        LandingEvent::Pulse
                    );
                    landing
                        .poll(landing_input(now + LANDING_START_LIMIT), || Available)
                        .event
                }
                _ => unreachable!(),
            };
            assert_eq!(cancelled, LandingEvent::Cancelled(reason));
            assert_eq!(landing.gameplay(now, false, true), LandingEvent::Idle);
            assert!(landing.pending.is_none());
        }
    }

    #[test]
    fn landing_ignores_unfocused_input_and_capture_blocks_unavailable_f6() {
        let now = Instant::now();
        let mut landing = LandingBenchmark::default();
        landing.attach(1);
        let unfocused = LandingInput {
            focused: false,
            ..landing_input(now)
        };
        assert_eq!(
            landing.poll(unfocused, || panic!("unfocused")).event,
            LandingEvent::Idle
        );
        landing.poll(
            LandingInput {
                shortcut_down: false,
                ..landing_input(now)
            },
            || Available,
        );

        let unavailable = landing.poll(landing_input(now), || {
            pengvin_loader::script_hook::BenchmarkAvailability::Unavailable("route missing".into())
        });
        let mut keys = vec![key(LANDING_SHORTCUT_KEY)];
        let mut marked = Vec::new();
        assert_eq!(unavailable.event, LandingEvent::Idle);
        assert!(!unavailable.apply_keys(&mut keys, &mut marked));
        assert!(keys.is_empty());
        assert!(marked.is_empty());
        assert!(landing.pending.is_none());
    }

    #[test]
    fn native_enter_passes_through_the_landing_page_without_arming() {
        let now = Instant::now();
        let mut landing = LandingBenchmark::default();
        landing.attach(1);
        let input = LandingInput {
            native_accept: true,
            shortcut_down: false,
            ..landing_input(now)
        };
        let polled = landing.poll(input, || panic!("no shortcut"));
        let mut keys = vec![key(LANDING_ACCEPT_KEY)];
        let mut marked = Vec::new();
        assert!(!polled.apply_keys(&mut keys, &mut marked));
        assert_eq!(keys, [key(LANDING_ACCEPT_KEY)]);
        assert!(marked.is_empty());
        assert!(landing.pending.is_none());
    }

    fn publish_benchmark_pause_keys(hub: &Hub, event: &PauseDismissalEvent) {
        let mut keys = Vec::new();
        let mut marked = Vec::new();
        let benchmark_escape = event.apply_key(&mut keys, &mut marked);
        let polled = Polled { pads: [None; PADS], keys, marked: &marked, benchmark_escape, landing_accept: false };
        hub.state().poll(&hub.devices, polled);
    }

    fn read_benchmark_pause_keys(hub: &Hub) -> Vec<u8> {
        let reading = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let keys = held_keys(reading);
        release(reading);
        keys
    }

    #[test]
    fn benchmark_dismissal_cancels_without_requesting_after_the_pulse_cap() {
        let (hub, _) = fake();
        assert!(read_benchmark_pause_keys(hub).is_empty());
        let start = Instant::now();
        let mut dismissal = PauseDismissal::default();
        dismissal.arm(start, || true);
        assert_eq!(
            dismissal.poll(start, true, false, true, true),
            PauseDismissalEvent::Pulse(1)
        );

        let next = start + Duration::from_millis(400);
        dismissal.arm(next, || false);
        for pulse in 2..=4 {
            let now = start + Duration::from_millis(400 * u64::from(pulse - 1));
            assert_eq!(
                dismissal.poll(now.checked_sub(Duration::from_millis(1)).unwrap(), true, false, true, true),
                PauseDismissalEvent::Idle
            );
            let event = dismissal.poll(now, true, false, true, true);
            assert_eq!(event, PauseDismissalEvent::Pulse(pulse));
            publish_benchmark_pause_keys(hub, &event);
        }
        let after = start + Duration::from_millis(1600);
        let cancelled = dismissal.poll(after, true, false, true, true);
        assert_eq!(cancelled, PauseDismissalEvent::Cancelled("pulse_limit"));
        publish_benchmark_pause_keys(hub, &cancelled);
        assert!(read_benchmark_pause_keys(hub).is_empty());
        cancelled.finish(true, || panic!("a cancelled attempt must never request the benchmark"));
        assert_eq!(
            dismissal.poll(after, true, false, false, false),
            PauseDismissalEvent::Idle
        );
    }

    #[test]
    fn benchmark_dismissal_closes_nested_pages_and_waits_for_confirmed_gameplay() {
        use PauseDismissalEvent::{Holding, Idle, Pulse, Ready};
        let (hub, _) = fake();
        let start = Instant::now();
        let mut dismissal = PauseDismissal::default();
        dismissal.arm(start, || true);
        let cases = [
            (0, 3, true, Pulse(1), &[0x1B][..]),
            (25, 3, true, Holding, &[0x1B]),
            (70, 2, true, Idle, &[]),
            (400, 2, true, Pulse(2), &[0x1B]),
            (470, 1, true, Idle, &[]),
            (720, 1, false, Idle, &[]),
            (800, 1, true, Pulse(3), &[0x1B]),
            (820, 0, true, Idle, &[]),
            (840, 0, false, Ready, &[]),
            (870, 0, false, Idle, &[]),
        ];
        let mut requests = Vec::new();
        for (ms, depth, in_menu, expected, keys) in cases {
            let event = dismissal.poll(start + Duration::from_millis(ms), true, false, in_menu, depth > 0);
            assert_eq!(event, expected, "pause depth {depth}, elapsed {ms} ms");
            publish_benchmark_pause_keys(hub, &event);
            assert_eq!(read_benchmark_pause_keys(hub), keys);
            event.finish(in_menu, || {
                requests.push((ms, depth, in_menu));
                Ok(())
            });
        }
        assert_eq!(requests, [(840, 0, false)]);
        Ready.finish(true, || panic!("gameplay confirmation must still hold when requesting"));
    }

    #[test]
    fn benchmark_dismissal_never_pulses_unfocused_and_timeout_releases_unread_escape() {
        let (hub, _) = fake();
        let start = Instant::now();
        let deadline = start + Duration::from_secs(3);
        let mut dismissal = PauseDismissal::default();
        dismissal.arm(start, || true);
        assert!(read_benchmark_pause_keys(hub).is_empty());

        assert_eq!(dismissal.poll(start, false, false, true, true), PauseDismissalEvent::Idle);
        assert_eq!(dismissal.poll(start, true, true, true, true), PauseDismissalEvent::Idle);
        let pulse = dismissal.poll(deadline.checked_sub(Duration::from_millis(5)).unwrap(), true, false, true, true);
        assert_eq!(pulse, PauseDismissalEvent::Pulse(1));
        publish_benchmark_pause_keys(hub, &pulse);

        let cancelled = dismissal.poll(deadline, false, false, true, true);
        assert_eq!(cancelled, PauseDismissalEvent::Cancelled("time_limit"));
        publish_benchmark_pause_keys(hub, &cancelled);
        assert!(read_benchmark_pause_keys(hub).is_empty());
        cancelled.finish(true, || panic!("a timed-out attempt must never request the benchmark"));
        assert_eq!(
            dismissal.poll(deadline, true, false, false, false),
            PauseDismissalEvent::Idle
        );
    }

    #[derive(Default)]
    struct FakeHost {
        pads: [Option<PadState>; PADS],
        own: [u32; PADS],
        keys: Vec<KeyState>,
        marked: Vec<u8>,
        rumble: Vec<(usize, u16, u16)>,
    }

    struct Fake(Arc<Mutex<FakeHost>>);

    impl Source for Fake {
        fn pads(&mut self) -> [Option<PadState>; PADS] {
            self.0.lock().unwrap().pads
        }
        fn own_buttons(&mut self) -> [u32; PADS] {
            self.0.lock().unwrap().own
        }
        fn keys(&mut self) -> Vec<KeyState> {
            self.0.lock().unwrap().keys.clone()
        }
        fn marked(&mut self) -> Vec<u8> {
            self.0.lock().unwrap().marked.clone()
        }
        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            self.0.lock().unwrap().rumble.push((slot, low, high));
        }
    }

    fn fake() -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        let host = Arc::new(Mutex::new(FakeHost::default()));
        let hub = Hub::with(Box::new(Fake(Arc::clone(&host))));
        hub.poll();
        (hub, host)
    }

    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            scan_code: u32::from(virtual_key) + 0x100,
            virtual_key,
            ..Default::default()
        }
    }

    fn slot<F: Copy, T>(object: *const T, offset: usize) -> F {
        // SAFETY: our objects start with their table, which has the slot.
        let f = unsafe { *(*(object as *const *const *const ())).add(offset / 8) };
        // SAFETY: the caller names the slot's signature.
        unsafe { std::mem::transmute_copy(&f) }
    }

    type Log = Mutex<Vec<(usize, u32, u32)>>;

    extern "win64" fn record(
        _token: u64,
        context: *mut c_void,
        device: *const Device,
        _timestamp: u64,
        current: u32,
        previous: u32,
    ) {
        // SAFETY: the test passes its log and one of the hub's devices.
        let (log, index) = unsafe { (&*(context as *const Log), (*device).index) };
        log.lock().unwrap().push((index, current, previous));
    }

    fn register(hub: &Hub, kind: u32, enumeration: u32, log: &Log) -> u64 {
        type Register = extern "win64" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let mut token = 0;
        let context = log as *const Log as *mut c_void;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let hr = register(
            &hub.object,
            std::ptr::null(),
            kind,
            1,
            enumeration,
            context,
            Some(record),
            &mut token,
        );
        assert_eq!(hr, S_OK);
        assert_ne!(token, 0);
        token
    }

    fn result(hr: HRESULT, out: *const c_void) -> Result<*const Reading, HRESULT> {
        if hr == S_OK {
            Ok(out.cast())
        } else {
            assert!(out.is_null());
            Err(hr)
        }
    }

    fn current(hub: &Hub, kind: u32, device: usize) -> Result<*const Reading, HRESULT> {
        type Current = extern "win64" fn(This, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let hr = slot::<Current, _>(&hub.object, 0x20)(
            &hub.object,
            kind,
            &hub.devices[device],
            &mut out,
        );
        result(hr, out)
    }

    fn walk(hub: &Hub, offset: usize, from: *const Reading) -> Result<*const Reading, HRESULT> {
        type Walk = extern "win64" fn(This, *const Reading, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let device = reading(from).device;
        let hr =
            slot::<Walk, _>(&hub.object, offset)(&hub.object, from, GAMEPAD_KIND, device, &mut out);
        result(hr, out)
    }

    fn pad(reading: *const Reading) -> PadState {
        let mut state = PadState::default();
        let get =
            slot::<extern "win64" fn(*const Reading, *mut PadState) -> bool, _>(reading, 0xb0);
        assert!(get(reading, &mut state));
        state
    }

    fn stamp(reading: *const Reading) -> (u64, u64) {
        let time = slot::<extern "win64" fn(*const Reading) -> u64, _>(reading, 0x28);
        let sequence = slot::<extern "win64" fn(*const Reading, u32) -> u64, _>(reading, 0x20);
        (time(reading), sequence(reading, GAMEPAD_KIND))
    }

    fn release(reading: *const Reading) {
        slot::<extern "win64" fn(*const Reading) -> u32, _>(reading, 0x10)(reading);
    }

    #[test]
    fn a_wheel_spin_holds_the_phone_d_pad_only_until_a_notch_after_it_stops() {
        let notch = PHONE_WHEEL_NOTCH_US;
        let mut held = (0, 0);
        for i in 0..20 {
            held = phone_zoom(held, true, 3, i * 10_000);
        }
        let stopped = 19 * 10_000;
        assert_eq!(held, (UP, stopped + notch), "a fast spin: held a notch past its last one");
        assert_eq!(phone_zoom(held, true, 0, stopped + notch), (0, 0), "then let go");

        let reversed = phone_zoom(held, true, -1, stopped + 1);
        assert_eq!(reversed, (DOWN, stopped + 1 + notch), "turned back: the other way at once");
        assert_eq!(phone_zoom(reversed, true, 0, stopped + 1 + notch), (0, 0), "and nothing of the spin after");
        assert_eq!(phone_zoom(held, false, 1, stopped), (0, 0), "phone down: nothing");
    }

    #[test]
    fn keys_feed_the_keyboard_and_the_stand_in_pad() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, KEYBOARD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(KEYBOARD, STATUS_CONNECTED, 0)]);

        let keys = vec![key(b'W'), key(0x0D), key(b'L'), key(b'C')];
        host.lock().unwrap().keys = keys.clone();
        hub.poll();
        let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let count = slot::<extern "win64" fn(*const Reading) -> u32, _>(r, 0x70);
        let state =
            slot::<extern "win64" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
        assert_eq!(count(r), 4);
        let mut got = [KeyState::default(); 8];
        assert_eq!(state(r, 8, got.as_mut_ptr()), 4);
        assert_eq!(got[..4], keys[..]);
        let get = slot::<extern "win64" fn(*const Reading, *mut PadState) -> bool, _>(r, 0xb0);
        let mut stale = PadState { buttons: A, left_y: 1.0, ..Default::default() };
        assert!(!get(r, &mut stale));
        assert_eq!(stale, PadState::default());
        assert!(!get(r, std::ptr::null_mut()));
        release(r);

        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(
            pad(r),
            PadState {
                buttons: A | RIGHT_STICK,
                left_y: 1.0,
                right_x: 1.0,
                ..Default::default()
            }
        );
        release(r);
        assert_eq!(current(hub, GAMEPAD_KIND, KEYBOARD), Err(READING_NOT_FOUND));
    }

    #[test]
    fn a_host_pad_feeds_the_one_pad_which_never_goes() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);
        let pad = |hub: &Hub| match &hub.state().slots[FALLBACK].history.back().unwrap().value {
            Value::Pad(p) => *p,
            Value::Keys(_) => unreachable!(),
        };
        host.lock().unwrap().keys = vec![key(b'D')];
        hub.poll();
        assert_eq!(pad(hub).left_x, 1.0);
        host.lock().unwrap().pads[2] = Some(PadState {
            buttons: A,
            left_y: -0.5,
            ..Default::default()
        });
        hub.poll();
        let p = pad(hub);
        assert_eq!((p.buttons, p.left_x, p.left_y), (A, 1.0, -0.5));
        let device: *const Device = &hub.devices[FALLBACK];
        set_rumble(device, &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(host.lock().unwrap().rumble, [(2, u16::MAX, 0)]);
        host.lock().unwrap().pads[2] = None;
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(!hub.state().slots[2].connected);
    }

    #[test]
    fn async_enumeration_waits_for_the_poll_and_unregistering_stops_callbacks() {
        let (hub, host) = fake();
        let log = Log::default();
        let token = register(hub, GAMEPAD_KIND, ASYNC_ENUMERATION, &log);
        assert!(log.lock().unwrap().is_empty());
        hub.poll();
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        let unregister = slot::<extern "win64" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(unregister(&hub.object, token, 5000));
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn unregistering_waits_for_a_running_callback() {
        use std::sync::mpsc;
        use pengvin_probe::Condvar;
        type Signal = (Mutex<bool>, Condvar);
        static INSIDE: Signal = (Mutex::new(false), Condvar::new());
        static LEAVE: Signal = (Mutex::new(false), Condvar::new());
        fn raise(signal: &Signal) {
            *signal.0.lock().unwrap() = true;
            signal.1.notify_all();
        }
        fn raised(signal: &Signal) -> bool {
            let up = signal.0.lock().unwrap();
            *signal.1.wait_timeout_while(up, Duration::from_secs(5), |up| !*up).unwrap().0
        }
        static FROM_INSIDE: AtomicU32 = AtomicU32::new(0);
        extern "win64" fn slow(
            token: u64,
            context: *mut c_void,
            _: *const Device,
            _: u64,
            _: u32,
            _: u32,
        ) {
            let unregister = slot::<extern "win64" fn(This, u64, u64) -> bool, _>(context, 0x68);
            if !unregister(context.cast(), token, 0) {
                FROM_INSIDE.fetch_add(1, Ordering::SeqCst);
            }
            raise(&INSIDE);
            raised(&LEAVE);
        }
        let hub = Hub::with(Box::new(Fake(Arc::default())));
        type Register = extern "win64" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let mut token = 0;
        let context = (&raw const hub.object).cast_mut().cast();
        assert_eq!(
            register(
                &hub.object,
                std::ptr::null(),
                GAMEPAD_KIND,
                1,
                0,
                context,
                Some(slow),
                &mut token
            ),
            S_OK
        );
        let poller = std::thread::spawn(|| hub.poll());
        assert!(raised(&INSIDE), "the callback never ran");
        let unregister = slot::<extern "win64" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(
            !unregister(&hub.object, token, 5000),
            "times out while it runs"
        );
        let (done, unregistered) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let unregister = slot::<extern "win64" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
            done.send(unregister(&hub.object, token, u64::MAX)).unwrap();
        });
        assert!(
            unregistered.recv_timeout(Duration::from_millis(50)).is_err(),
            "returned while the callback ran"
        );
        raise(&LEAVE);
        assert_eq!(unregistered.recv_timeout(Duration::from_secs(5)), Ok(true), "waits for it");
        assert_eq!(FROM_INSIDE.load(Ordering::SeqCst), 1);
        poller.join().unwrap();
        waiter.join().unwrap();
    }

    #[test]
    fn devices_are_found_by_id_and_rumble_reaches_the_host() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let device = &hub.devices[FALLBACK] as *const Device;
        let info = slot::<extern "win64" fn(*const Device) -> *const u8, _>(device, 0x18);
        // SAFETY: the info has the id at +0x20.
        let id = unsafe { *(info(device).add(0x20) as *const [u8; 32]) };
        assert_ne!(id, [0; 32]);

        type Find = extern "win64" fn(This, *const [u8; 32], Out) -> HRESULT;
        let find = slot::<Find, _>(&hub.object, 0x80);
        let mut out = std::ptr::null();
        assert_eq!(find(&hub.object, &id, &mut out), S_OK);
        assert_eq!(out, device.cast());
        assert_eq!(find(&hub.object, &[1; 32], &mut out), DEVICE_NOT_FOUND);
        assert!(out.is_null());

        type Rumble = extern "win64" fn(*const Device, *const [f32; 4]);
        let rumble = slot::<Rumble, _>(device, 0x50);
        rumble(device, &[0.5, 1.0, 1.0, 1.0]);
        rumble(&hub.devices[2], &[1.0; 4]);
        rumble(device, std::ptr::null());
        assert_eq!(host.lock().unwrap().rumble, [(2, 32767, 65535), (2, 0, 0)]);
    }

    #[test]
    fn marked_enter_clears_the_pad_when_the_unmarked_overlap_ends() {
        fn read(hub: &Hub) -> (bool, u32, u64) {
            let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
            let pad_a = pad(r).buttons & A != 0;
            let (_, seq) = stamp(r);
            release(r);
            let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
            let count = slot::<extern "win64" fn(*const Reading) -> u32, _>(r, 0x70);
            let state =
                slot::<extern "win64" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
            let n = count(r) as usize;
            let mut got = vec![KeyState::default(); n];
            state(r, n as u32, got.as_mut_ptr());
            let enter = got[..n].iter().filter(|k| k.virtual_key == 0x0D).count() as u32;
            release(r);
            (pad_a, enter, seq)
        }

        let marked = [(0x0D, true)];
        let overlap = [(0x0D, true), (0x0D, false)];
        let polls: [(&str, &[(u8, bool)]); 7] = [
            ("0 neutral", &[]),
            ("1 marked", &marked),
            ("2 marked", &marked),
            ("3 +unmarked", &overlap),
            ("4 +unmarked", &overlap),
            ("5 unmarked ends", &marked),
            ("6 marked ends", &[]),
        ];
        let (hub, host) = fake();
        let mut rows: Vec<(bool, bool)> = Vec::new();
        println!("PV584LEG poll label         pad_A Enter pad_seq");
        for (i, (label, down)) in polls.into_iter().enumerate() {
            let keys: Vec<KeyState> = down.iter().map(|&(vk, _)| key(vk)).collect();
            let marked = keyboard_only(down, |_| false);
            {
                let mut h = host.lock().unwrap();
                h.keys = keys;
                h.marked = marked;
            }
            hub.poll();
            let (pad_a, enter, seq) = read(hub);
            println!("PV584LEG {i:<4} {label:<12}  {}     {enter:<5}  {seq}", u8::from(pad_a));
            rows.push((pad_a, enter > 0));
        }
        assert!(rows[3].0 && rows[3].1, "overlap: pad A and keyboard Enter");
        assert!(rows[4].0 && rows[4].1, "overlap: pad A and keyboard Enter");
        assert!(rows[5].1, "keyboard Enter stays held after the unmarked entry ends");
        assert!(!rows[5].0, "pad A clears when the unmarked entry ends");
        assert!(!rows[6].0 && !rows[6].1, "both neutral after the marked entry ends");
    }

    fn held_keys(reading: *const Reading) -> Vec<u8> {
        let count = slot::<extern "win64" fn(*const Reading) -> u32, _>(reading, 0x70);
        let state =
            slot::<extern "win64" fn(*const Reading, u32, *mut KeyState) -> u32, _>(reading, 0x78);
        let n = count(reading) as usize;
        let mut got = vec![KeyState::default(); n];
        state(reading, n as u32, got.as_mut_ptr());
        got.iter().map(|k| k.virtual_key).collect()
    }

    fn tap_enter_between_title_reads(host: &Mutex<FakeHost>, hub: &Hub) {
        release(current(hub, GAMEPAD_KIND, FALLBACK).unwrap());
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(0x0D)];
        hub.poll();
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
    }

    #[test]
    fn a_failed_current_read_does_not_ack_the_unseen_press() {
        let (hub, host) = fake();
        tap_enter_between_title_reads(&host, hub);
        assert_eq!(
            current_reading(
                &hub.object,
                GAMEPAD_KIND,
                &hub.devices[FALLBACK],
                std::ptr::null_mut(),
            ),
            E_INVALIDARG,
        );
        hub.poll();
        let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(reading).buttons, A);
        release(reading);
    }

    #[test]
    fn a_failed_relative_read_does_not_ack_the_unseen_press() {
        let (hub, host) = fake();
        let before = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        tap_enter_between_title_reads(&host, hub);
        assert_eq!(
            next_reading(
                &hub.object,
                before,
                GAMEPAD_KIND,
                &hub.devices[FALLBACK],
                std::ptr::null_mut(),
            ),
            E_INVALIDARG,
        );
        release(before);
        hub.poll();
        let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(reading).buttons, A);
        release(reading);
    }

    #[test]
    fn a_successful_temporal_read_acks_the_unseen_press() {
        let (hub, host) = fake();
        tap_enter_between_title_reads(&host, hub);
        let mut out = std::ptr::null();
        let hr = temporal_reading(&hub.object, u64::MAX, &hub.devices[FALLBACK], &mut out);
        let tapped = result(hr, out).unwrap();
        assert_eq!(pad(tapped).buttons, A);
        release(tapped);
        hub.poll();
        let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(reading).buttons, 0);
        release(reading);
    }

    #[test]
    fn a_press_released_before_a_poll_looks_makes_no_reading() {
        let (hub, host) = fake();
        let before = stamp(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()).1;
        host.lock().unwrap().keys = vec![key(0x0D)];
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(stamp(r).1, before);
        assert_eq!(pad(r).buttons, 0);
    }

    #[test]
    fn the_history_keeps_a_tap_after_the_title_has_read_it() {
        let (hub, host) = fake();
        tap_enter_between_title_reads(&host, hub);
        let tapped = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(tapped).buttons, A);
        hub.poll();
        let now = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(now).buttons, 0);
        let before = walk(hub, 0x30, now).unwrap();
        assert_eq!(pad(before).buttons, A);
        assert_eq!(stamp(before), stamp(tapped));
    }

    #[test]
    fn a_tap_waits_for_its_read_and_goes_at_the_poll_after() {
        for polls in [0, 5] {
            let (hub, host) = fake();
            tap_enter_between_title_reads(&host, hub);
            for _ in 0..polls {
                hub.poll();
            }
            for (keys, buttons) in [(&[0x0D][..], A), (&[][..], 0)] {
                let keyboard = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
                assert_eq!(held_keys(keyboard), keys, "extra polls: {polls}");
                release(keyboard);
                let gamepad = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
                assert_eq!(pad(gamepad).buttons, buttons, "extra polls: {polls}");
                release(gamepad);
                hub.poll();
            }
        }
    }

    #[test]
    fn a_press_the_title_has_read_is_not_made_longer() {
        let (hub, host) = fake();
        release(current(hub, GAMEPAD_KIND, FALLBACK).unwrap());
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(0x0D)];
        hub.poll();
        for _ in 0..3 {
            assert_eq!(pad(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()).buttons, A);
            assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [0x0D]);
        }
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
        assert_eq!(pad(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()).buttons, 0);
        assert!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()).is_empty());
    }

    #[test]
    fn two_taps_between_reads_are_one_press_and_a_third_after_a_read_is_another() {
        let (hub, host) = fake();
        tap_enter_between_title_reads(&host, hub);
        host.lock().unwrap().keys = vec![key(0x0D)];
        hub.poll();
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [0x0D]);
        hub.poll();
        assert!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()).is_empty());
        tap_enter_between_title_reads(&host, hub);
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [0x0D]);
    }

    #[test]
    fn a_tap_beside_a_held_key_is_kept_and_the_held_key_is_not_changed() {
        let (hub, host) = fake();
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(b'W')];
        hub.poll();
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(b'W'), key(0x0D)];
        hub.poll();
        host.lock().unwrap().keys = vec![key(b'W')];
        hub.poll();
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [b'W', 0x0D]);
        hub.poll();
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [b'W']);
    }

    #[test]
    fn sticks_and_triggers_are_not_kept_but_the_button_beside_them_is() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        release(current(hub, GAMEPAD_KIND, FALLBACK).unwrap());
        host.lock().unwrap().pads[0] = Some(PadState {
            buttons: B,
            left_x: 1.0,
            left_trigger: 1.0,
            ..Default::default()
        });
        hub.poll();
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(
            pad(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()),
            PadState {
                buttons: B,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_device_the_title_does_not_read_keeps_nothing() {
        let (hub, host) = fake();
        host.lock().unwrap().keys = vec![key(0x0D)];
        hub.poll();
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
        assert!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()).is_empty());

        let mut slot = Slot::default();
        let reading = |sequence, key: Option<KeyState>| {
            Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: std::ptr::null(),
                sequence,
                timestamp: 0,
                value: Value::Keys(key.into_iter().collect()),
            })
        };
        slot.history.push_back(reading(1, Some(key(0x0D))));
        slot.read_at = Some(10);
        let none = || Value::Keys(Vec::new());
        assert!(slot.keep_unseen(KEYBOARD, none(), 10 + READING_IDLE_US - 1) == Value::Keys(vec![key(0x0D)]));
        assert!(slot.keep_unseen(KEYBOARD, none(), 10 + READING_IDLE_US) == none());
    }

    #[test]
    fn title_keys_drops_real_keys_when_keyboard_mouse_is_off() {
        let cases = [
            (
                "off_drops_real_only",
                &[][..],
                &[b'W', 0x0D][..],
                false,
                &[][..],
                &[][..],
            ),
            (
                "off_keeps_scripted_and_marks",
                &[(0x0D, true)][..],
                &[b'W', 0x0D][..],
                false,
                &[0x0D][..],
                &[0x0D][..],
            ),
            (
                "on_merges_real_and_deduplicates",
                &[(0x0D, true)][..],
                &[b'W', 0x0D][..],
                true,
                &[][..],
                &[0x0D, b'W'][..],
            ),
        ];
        for (name, scripted, real, keyboard_mouse, want_marked, want_down) in cases {
            let (marked, down) = title_keys(scripted, real, keyboard_mouse);
            assert_eq!(marked, want_marked, "case {name}: marked");
            assert_eq!(down, want_down, "case {name}: down");
        }
    }
}

#[cfg(test)]
mod settings_back_tests {
    use super::*;

    #[test]
    fn back_is_held_only_on_a_new_press_while_the_menu_asks() {
        fn asks() -> bool { true }
        fn lets_go() -> bool { false }
        // (hold, key down this poll, pad B down this poll, held this poll, presses so far)
        let cases: [(&str, Option<fn() -> bool>, &[(bool, bool, bool)], u32); 4] = [
            ("asked: Esc tap is held for as long as it is down", Some(asks), &[(true, false, true), (true, false, true), (false, false, false)], 1),
            ("asked: pad B is held too", Some(asks), &[(false, true, true), (false, false, false)], 1),
            ("not asked: Back reaches the title", Some(lets_go), &[(true, false, false), (false, false, false)], 0),
            ("no capture: Back reaches the title", None, &[(true, false, false)], 0),
        ];
        for (case, hold, polls, presses) in cases {
            let mut back = SettingsBack { hold, ..SettingsBack::default() };
            for (at, &(key, pad, held)) in polls.iter().enumerate() {
                let mut buttons = [0; PADS];
                if pad { buttons[0] = B; }
                assert_eq!(back.poll(key, buttons), held, "{case}: poll {at}");
            }
            assert_eq!(back.presses, presses, "{case}");
        }
    }

    #[test]
    fn a_press_already_down_when_the_menu_starts_asking_stays_with_the_title() {
        fn asks() -> bool { true }
        let mut back = SettingsBack::default();
        assert!(!back.poll(true, [0; PADS]));
        back.hold = Some(asks);
        assert!(!back.poll(true, [0; PADS]), "still the same press");
        assert!(!back.poll(false, [0; PADS]));
        assert!(back.poll(true, [0; PADS]), "a new press");
    }
}

#[cfg(test)]
mod mod_menu_pad_tests {
    use super::*;
    use pengvin_core::menu::{PAD_B, PadMenuState};

    #[derive(Default)]
    struct FakeMenu {
        open: bool,
        suspended: bool,
        prev_chord: bool,
        prev_buttons: u32,
    }

    impl FakeMenu {
        fn poll(&mut self, buttons: u32, chord: bool) -> PadMenuState {
            let prev_buttons = std::mem::replace(&mut self.prev_buttons, buttons);
            let prev_chord = std::mem::replace(&mut self.prev_chord, chord);
            if self.suspended {
                return PadMenuState { open: false, suspended: true, passthrough: false };
            }
            if chord && !prev_chord {
                self.open = !self.open;
            } else if self.open && (buttons & !prev_buttons) & PAD_B != 0 {
                self.open = false;
            }
            PadMenuState { open: self.open, suspended: false, passthrough: false }
        }
    }

    fn full_pad(buttons: u32) -> PadState {
        PadState {
            buttons,
            left_trigger: 0.75,
            right_trigger: 0.5,
            left_x: -0.6,
            left_y: 0.8,
            right_x: 0.4,
            right_y: -0.25,
        }
    }

    #[test]
    fn noclip_keeps_movement_while_open_without_leaking_it_to_the_title() {
        for open in [false, true] {
            let mut filter = ModMenuPadFilter::default();
            let mut pads = [Some(full_pad(RIGHT_SHOULDER)), None, None, None];
            let mut own = [RIGHT_SHOULDER, 0, 0, 0];
            let motion = filter.apply(&mut pads, &mut own, true, true, Instant::now(), |_, _| {
                PadMenuState { open, suspended: false, passthrough: false }
            });
            assert!((motion.forward - 0.7647059).abs() < 0.00001);
            assert!((motion.right + 0.5294118).abs() < 0.00001);
            assert!((motion.up + 0.2631579).abs() < 0.00001);
            assert!(motion.fast);
            let pad = pads[0].unwrap();
            assert_eq!([pad.left_x, pad.left_y, pad.left_trigger, pad.right_trigger], [0.0; 4]);
            assert_eq!(pad.buttons & RIGHT_SHOULDER, 0);
            assert_eq!(own[0] & RIGHT_SHOULDER, 0);
            assert_eq!([pad.right_x, pad.right_y], [0.4, -0.25], "camera stays live");
        }
        for (active, suspended, noclip) in [(false, false, true), (true, true, true), (true, false, false)] {
            let mut pads = [Some(full_pad(RIGHT_SHOULDER)), None, None, None];
            let mut own = [RIGHT_SHOULDER, 0, 0, 0];
            let motion = ModMenuPadFilter::default().apply(&mut pads, &mut own, active, noclip, Instant::now(), |_, _| {
                PadMenuState { open: false, suspended, passthrough: false }
            });
            assert_eq!(motion, pengvin_core::menu::NoclipInput::default());
        }
    }

    #[test]
    fn chord_opens_without_leaking_and_blocks_everything_except_both_analog_sticks() {
        let mut filter = ModMenuPadFilter::default();
        let mut menu = FakeMenu::default();
        let t0 = Instant::now();

        // Simultaneous D-pad down + Y opens the menu and leaks neither button; sticks stay live.
        let mut pads = [Some(full_pad(DOWN | Y | A | LEFT_SHOULDER | MENU)), None, None, None];
        let mut own = [DOWN | Y | A | LEFT_SHOULDER | MENU, 0, 0, 0];
        filter.apply(&mut pads, &mut own, true, false, t0, |b, c| menu.poll(b, c));
        assert!(menu.open);
        assert_eq!(own[0], 0);
        assert_eq!(
            pads[0].unwrap(),
            PadState {
                buttons: 0,
                left_trigger: 0.0,
                right_trigger: 0.0,
                left_x: -0.6,
                left_y: 0.8,
                right_x: 0.4,
                right_y: -0.25,
            }
        );

        // While open, every button and trigger stays blocked while sticks keep passing through.
        let all_buttons = MENU | VIEW | A | B | X | Y | UP | DOWN | LEFT | RIGHT
            | LEFT_SHOULDER | RIGHT_SHOULDER | LEFT_STICK | RIGHT_STICK;
        let mut pads = [Some(full_pad(all_buttons & !Y)), None, None, None];
        let mut own = [all_buttons & !Y, 0, 0, 0];
        filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(16), |b, c| {
            // Keep open (skip FakeMenu's B close for this check).
            menu.prev_buttons = b;
            menu.prev_chord = c;
            PadMenuState { open: true, suspended: false, passthrough: false }
        });
        assert_eq!(own[0], 0);
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert_eq!(pads[0].unwrap().left_trigger, 0.0);
        assert_eq!(pads[0].unwrap().right_trigger, 0.0);
        assert_eq!(
            [pads[0].unwrap().left_x, pads[0].unwrap().left_y, pads[0].unwrap().right_x, pads[0].unwrap().right_y],
            [-0.6, 0.8, 0.4, -0.25]
        );
    }

    #[test]
    fn passthrough_blocks_only_the_menu_buttons_and_keeps_triggers_live() {
        let mut filter = ModMenuPadFilter::default();
        let t0 = Instant::now();
        let open = |_: u32, _: bool| PadMenuState { open: true, suspended: false, passthrough: true };
        let closed = |_: u32, _: bool| PadMenuState { open: false, suspended: false, passthrough: true };
        let held = A | B | UP | RIGHT_SHOULDER | X;

        let mut pads = [Some(full_pad(held)), None, None, None];
        let mut own = [held, 0, 0, 0];
        filter.apply(&mut pads, &mut own, true, false, t0, open);
        let pad = pads[0].unwrap();
        assert_eq!(pad.buttons, RIGHT_SHOULDER | X, "only D-pad, A, B and Y are taken");
        assert_eq!(own[0], RIGHT_SHOULDER | X);
        assert_eq!((pad.left_trigger, pad.right_trigger), (0.75, 0.5), "triggers stay live");

        // The B that closed the menu stays held back until released; the rest keeps passing.
        let mut pads = [Some(full_pad(held)), None, None, None];
        let mut own = [held, 0, 0, 0];
        filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(16), closed);
        let mut pads = [Some(full_pad(held)), None, None, None];
        let mut own = [held, 0, 0, 0];
        filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(32), closed);
        assert_eq!(pads[0].unwrap().buttons, RIGHT_SHOULDER | X, "menu buttons held across close stay latched");
    }

    #[test]
    fn staggered_chord_in_either_order_opens_without_leaking_either_button() {
        for (name, first, second) in [
            ("down then y", DOWN, Y),
            ("y then down", Y, DOWN),
        ] {
            let mut filter = ModMenuPadFilter::default();
            let mut menu = FakeMenu::default();
            let t0 = Instant::now();

            // Press first button alone (alongside A, which must keep passing through).
            let mut pads = [Some(full_pad(first | A)), None, None, None];
            let mut own = [first | A, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t0, |b, c| menu.poll(b, c));
            assert!(!menu.open, "{name}: first alone does not open");
            assert_eq!(pads[0].unwrap().buttons, A, "{name}: first button held back, A passes");
            assert_eq!(own[0], A, "{name}: own strips first button");

            // Join second button within the chord window: menu opens with zero leak of either.
            let mut pads = [Some(full_pad(first | second | A)), None, None, None];
            let mut own = [first | second | A, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(40), |b, c| {
                menu.poll(b, c)
            });
            assert!(menu.open, "{name}: chord opened menu");
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: nothing leaks on open");
            assert_eq!(own[0], 0, "{name}: own cleared on open");
        }
    }

    #[test]
    fn standalone_down_or_y_tap_and_hold_still_reach_the_title() {
        for (name, button) in [("dpad down", DOWN), ("y", Y)] {
            let mut filter = ModMenuPadFilter::default();
            let mut menu = FakeMenu::default();
            let t0 = Instant::now();

            // Quick tap released before the chord window replays the button to the title.
            let mut pads = [Some(PadState { buttons: button, ..Default::default() }), None, None, None];
            let mut own = [button, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t0, |b, c| menu.poll(b, c));
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: held back during window");

            let mut pads = [Some(PadState::default()), None, None, None];
            let mut own = [0; PADS];
            filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(30), |b, c| {
                menu.poll(b, c)
            });
            assert_eq!(pads[0].unwrap().buttons, button, "{name}: quick tap replayed on release");
            assert_eq!(own[0], button, "{name}: own reflects replayed tap");

            let mut pads = [Some(PadState::default()), None, None, None];
            let mut own = [0; PADS];
            filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(90), |b, c| {
                menu.poll(b, c)
            });
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: replay ends cleanly");

            // Holding past the chord window passes through continuously.
            let t1 = t0 + Duration::from_millis(200);
            let mut pads = [Some(PadState { buttons: button, ..Default::default() }), None, None, None];
            let mut own = [button, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t1, |b, c| menu.poll(b, c));
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: hold suppressed initially");

            let mut pads = [Some(PadState { buttons: button, ..Default::default() }), None, None, None];
            let mut own = [button, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t1 + MOD_MENU_CHORD_WINDOW, |b, c| {
                menu.poll(b, c)
            });
            assert_eq!(pads[0].unwrap().buttons, button, "{name}: hold passes through after window");
            assert!(!menu.open, "{name}: never opened menu");
        }
    }

    #[test]
    fn closing_by_chord_or_b_latches_held_buttons_until_released() {
        for (name, close_buttons, linger) in [
            ("chord release stagger", DOWN | Y, Y),
            ("b close held", B, B),
        ] {
            let mut filter = ModMenuPadFilter::default();
            let mut menu = FakeMenu { open: true, ..Default::default() };
            let t0 = Instant::now();

            // Prime filter in open state with no buttons held.
            let mut pads = [Some(PadState::default()), None, None, None];
            let mut own = [0; PADS];
            filter.apply(&mut pads, &mut own, true, false, t0, |b, c| menu.poll(b, c));
            assert!(menu.open);

            // Close the menu: close buttons must not leak on the close poll.
            let mut pads = [Some(full_pad(close_buttons)), None, None, None];
            let mut own = [close_buttons, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(16), |b, c| {
                menu.poll(b, c)
            });
            assert!(!menu.open, "{name}: menu closed");
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: close poll does not leak");
            assert_eq!(own[0], 0, "{name}: own cleared on close");

            // While one close button lingers held, it stays suppressed.
            let mut pads = [Some(PadState { buttons: linger, ..Default::default() }), None, None, None];
            let mut own = [linger, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(120), |b, c| {
                menu.poll(b, c)
            });
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: lingering button stays latched");

            // Once released, a fresh press passes through again.
            let mut pads = [Some(PadState::default()), None, None, None];
            let mut own = [0; PADS];
            filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(140), |b, c| {
                menu.poll(b, c)
            });
            let mut pads = [Some(PadState { buttons: A, ..Default::default() }), None, None, None];
            let mut own = [A, 0, 0, 0];
            filter.apply(&mut pads, &mut own, true, false, t0 + Duration::from_millis(160), |b, c| {
                menu.poll(b, c)
            });
            assert_eq!(pads[0].unwrap().buttons, A, "{name}: fresh press works after release");
        }
    }

    #[test]
    fn split_pads_do_not_form_a_chord_and_suspended_passes_through_without_delay() {
        let mut filter = ModMenuPadFilter::default();
        let mut menu = FakeMenu::default();
        let t0 = Instant::now();

        // Pad 0 holds DOWN and Pad 1 holds Y: must not trigger a chord.
        let mut pads = [
            Some(PadState { buttons: DOWN, ..Default::default() }),
            Some(PadState { buttons: Y, ..Default::default() }),
            None,
            None,
        ];
        let mut own = [DOWN, Y, 0, 0];
        filter.apply(&mut pads, &mut own, true, false, t0, |b, c| menu.poll(b, c));
        assert!(!menu.open, "buttons on two different pads must not form a chord");

        // While suspended, DOWN and Y pass through immediately with no chord window.
        let mut filter = ModMenuPadFilter::default();
        let mut menu = FakeMenu { suspended: true, ..Default::default() };
        let mut pads = [Some(PadState { buttons: DOWN, ..Default::default() }), None, None, None];
        let mut own = [DOWN, 0, 0, 0];
        filter.apply(&mut pads, &mut own, true, false, t0, |b, c| menu.poll(b, c));
        assert!(!menu.open);
        assert_eq!(pads[0].unwrap().buttons, DOWN);
    }

    #[test]
    fn mod_menu_pad_bits_maps_all_menu_buttons_and_ignores_others() {
        use pengvin_core::menu::{PAD_A, PAD_B, PAD_DOWN, PAD_LEFT, PAD_RIGHT, PAD_UP, PAD_Y};
        let cases = [
            ("a", A, PAD_A),
            ("b", B, PAD_B),
            ("y", Y, PAD_Y),
            ("up", UP, PAD_UP),
            ("down", DOWN, PAD_DOWN),
            ("left", LEFT, PAD_LEFT),
            ("right", RIGHT, PAD_RIGHT),
            ("unmapped", X | MENU | VIEW | LEFT_SHOULDER | RIGHT_SHOULDER | LEFT_STICK | RIGHT_STICK, 0),
        ];
        for (name, input, want) in cases {
            assert_eq!(mod_menu_pad_bits(input), want, "case {name}");
        }
    }

    #[test]
    fn script_slot_zero_passes_physical_pad_unfocused_without_mirroring_keys() {
        let physical = PadState { buttons: B, left_x: 0.75, ..Default::default() };
        let pads = [Some(physical), None, None, None];
        let keys = || vec![(0x0D, false)];
        let (out, own) = script_slot_zero(pads, false, false, keys, None, false);
        assert_eq!(out[0].unwrap().buttons, B);
        assert_eq!(out[0].unwrap().left_x, 0.75);
        assert_eq!(own[0], B);
        let (out, own) = script_slot_zero(pads, false, true, keys, None, false);
        assert_eq!(out[0].unwrap().buttons, A | B);
        assert_eq!(own[0], B);
        let (out, own) = script_slot_zero(pads, true, false, keys, None, false);
        assert_eq!(out[0].unwrap().buttons, 0);
        assert_eq!(out[0].unwrap().left_x, 0.0);
        assert_eq!(own[0], 0);
    }

    #[test]
    fn multiple_mod_hooks_register_dedup_and_refcount_mouse_capture() {
        fn key_a(_: &[u8]) -> bool { false }
        fn key_b(_: &[u8]) -> bool { true }
        fn pad_a(_: u32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: bool) -> bool { false }
        fn pad_b(_: u32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: bool) -> bool { true }

        set_mod_key_hook(key_a);
        set_mod_key_hook(key_b);
        set_mod_key_hook(key_a);
        {
            let hooks = MOD_KEY_HOOKS.read().unwrap();
            assert!(hooks.len() >= 2);
            assert_eq!(hooks.iter().filter(|&&h| std::ptr::fn_addr_eq(h, key_a as ModKeyHook)).count(), 1);
            assert_eq!(hooks.iter().filter(|&&h| std::ptr::fn_addr_eq(h, key_b as ModKeyHook)).count(), 1);
        }

        set_mod_pad_hook(pad_a);
        set_mod_pad_hook(pad_b);
        set_mod_pad_hook(pad_a);
        {
            let hooks = MOD_PAD_HOOKS.read().unwrap();
            assert!(hooks.len() >= 2);
            assert_eq!(hooks.iter().filter(|&&h| std::ptr::fn_addr_eq(h, pad_a as ModPadHook)).count(), 1);
            assert_eq!(hooks.iter().filter(|&&h| std::ptr::fn_addr_eq(h, pad_b as ModPadHook)).count(), 1);
        }

        assert!(!mod_captures_mouse());
        set_mod_captures_mouse(true);
        set_mod_captures_mouse(true);
        assert!(mod_captures_mouse());
        set_mod_captures_mouse(false);
        assert!(mod_captures_mouse(), "second mod must still hold mouse capture");
        set_mod_captures_mouse(false);
        assert!(!mod_captures_mouse());
        set_mod_captures_mouse(false);
        assert!(!mod_captures_mouse());
    }
}
