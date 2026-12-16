use super::{
    backend::{
        self, QueueKind, VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, VkBackend, VkCommandBuffer,
        VkQueryPool,
    },
    first_use,
    pipeline::PipelineState,
    shipped::Shipped,
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use pengvin_core::measurement::{ComputePath, instruments};

pub struct Timing {
    pub row: [u64; 6],
    pub path: ComputePath,
}
struct Program {
    code: Vec<u8>,
    index: u32,
    used: u32,
    seen: u64,
}
struct State {
    programs: HashMap<u32, Vec<Program>>,
    pending: Vec<(u32, Timing)>,
    samples: u32,
    stride: u32,
    pool: Option<VkQueryPool>,
    count: u32,
    limit: u32,
}
static STUDY: OnceLock<Mutex<State>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static POSITION: AtomicU32 = AtomicU32::new(0);

pub fn progress(permille: u32) {
    POSITION.fetch_max(permille.min(999), Ordering::Relaxed);
}

pub fn select(game: &Path, indices: &[u32]) -> Result<(), String> {
    if indices.is_empty() || indices.len() > 128 {
        return Err("select 1 to 128 compute shaders".into());
    }
    let db = Shipped::open(game)?;
    let roots = first_use::roots();
    let mut programs = HashMap::<u32, Vec<Program>>::new();
    for &index in indices {
        let e = db.compute(index as usize)?;
        let flags = roots.get(&e.source()).copied().flatten();
        let code = pengvin_shader::fspx_compute_slices(e.packet, e.hash, e.code, e.meta, flags)
            .map_err(|why| why.to_string())?
            .code;
        let items = programs
            .entry(pengvin_shader::spirv::program_id(&code))
            .or_default();
        if items.iter().any(|p| p.code == code) {
            return Err(format!(
                "compute {index} duplicates another selected program"
            ));
        }
        items.push(Program {
            index,
            code,
            used: 0,
            seen: 0,
        });
    }
    let study = instruments::inputs();
    let samples = study.and_then(|i| i.dispatch_samples).unwrap_or(64);
    let stride = study.and_then(|i| i.dispatch_stride).unwrap_or(1);
    if !(1..=4096).contains(&samples)
        || !(1..=10000).contains(&stride)
        || indices.len() * samples as usize > 8192
    {
        return Err("invalid dispatch sampling plan".into());
    }
    STUDY
        .set(Mutex::new(State {
            programs,
            pool: None,
            pending: vec![],
            count: 0,
            limit: indices.len() as u32 * samples,
            samples,
            stride,
        }))
        .map_err(|_| "compute selection already set".to_string())
}
pub(super) fn studying() -> bool {
    STUDY.get().is_some()
}

pub fn start() {
    if STUDY.get().is_some() {
        ACTIVE.store(true, Ordering::Relaxed)
    }
}
#[inline]
pub(super) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub(super) fn binding(bound: &super::objects::Bound) -> (u32, ComputePath) {
    let path = if bound.variant().is_some() {
        ComputePath::Merged
    } else if bound.native_compute {
        ComputePath::Native
    } else {
        ComputePath::Translated
    };
    (bound.programs()[0], path)
}

pub(super) fn begin(
    vk: &VkBackend,
    cmd: VkCommandBuffer,
    kind: u32,
    pso: &PipelineState,
    (program, path): (u32, ComputePath),
    groups: [u32; 3],
) -> Option<(VkQueryPool, u32)> {
    let mut state = STUDY.get()?.lock().ok()?;
    let (samples, stride) = (state.samples, state.stride);
    let allowed = (POSITION.load(Ordering::Relaxed) * samples / 1000 + 1).min(samples);
    let choices = state.programs.get_mut(&program)?;
    if choices.iter().all(|p| p.used >= allowed)
        || !vk.supports_clock_query(vk.queue_family(QueueKind::from_d3d12(kind)?))
    {
        return None;
    }
    let code = pso.compute_program()?.code;
    let selected = choices
        .iter_mut()
        .find(|p| p.used < allowed && p.code == code)?;
    selected.seen += 1;
    if !(selected.seen - 1).is_multiple_of(u64::from(stride)) {
        return None;
    }
    selected.used += 1;
    let index = selected.index;
    let pool = match state.pool {
        Some(p) => p,
        None => {
            let p = vk.create_query_pool(backend::VK_QUERY_TYPE_TIMESTAMP, state.limit * 2, 0)?;
            state.pool = Some(p);
            p
        }
    };
    let slot = state.count * 2;
    state.count += 1;
    if state.count == state.limit {
        ACTIVE.store(false, Ordering::Relaxed);
    }
    unsafe { (vk.ctx.dev.cmd_reset_query_pool)(cmd, pool, slot, 2) };
    vk.write_timestamp(cmd, VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, pool, slot);
    state.pending.push((
        slot,
        Timing {
            path,
            row: [
                index.into(),
                crate::light::at_us(),
                0,
                groups[0].into(),
                groups[1].into(),
                groups[2].into(),
            ],
        },
    ));
    Some((pool, slot + 1))
}
pub(super) fn end(vk: &VkBackend, cmd: VkCommandBuffer, (pool, slot): (VkQueryPool, u32)) {
    vk.write_timestamp(cmd, VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, pool, slot);
}
pub fn drain() -> Vec<Timing> {
    let mut rows = vec![];
    let Some(study) = STUDY.get() else {
        return rows;
    };
    let Ok(mut state) = study.lock() else {
        return rows;
    };
    let Some(&(first, _)) = state.pending.first() else {
        return rows;
    };
    let Some(pool) = state.pool else { return rows };
    let Some(vk) = backend::get() else {
        return rows;
    };
    use crate::vk::ffi;
    let count = state.count * 2 - first;
    let mut values = vec![[0u64; 2]; count as usize];
    let result = unsafe {
        (vk.ctx.dev.get_query_pool_results)(
            vk.device,
            pool,
            first,
            count,
            size_of_val(&values[..]),
            values.as_mut_ptr().cast(),
            16,
            ffi::VK_QUERY_RESULT_64_BIT | ffi::VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
        )
    };
    if !matches!(result, ffi::VK_SUCCESS | ffi::VK_NOT_READY) {
        return rows;
    }
    state.pending.retain(|(slot, timing)| {
        let i = (*slot - first) as usize;
        let mut row = timing.row;
        let [a, start_ready] = values[i];
        let [b, end_ready] = values[i + 1];
        if start_ready == 0 || end_ready == 0 {
            return true;
        }
        row[2] =
            (b.saturating_sub(a) as f64 * f64::from(vk.ctx.timestamp_period_ns)).round() as u64;
        if row[2] > 0 {
            rows.push(Timing {
                row,
                path: timing.path,
            })
        }
        false
    });
    rows
}
