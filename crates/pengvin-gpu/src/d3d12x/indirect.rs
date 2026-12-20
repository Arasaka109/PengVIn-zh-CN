
use super::descriptors::native::{available_bytes, records_within};
use crate::d3d12x::list::CommandList;
use crate::object::This;
use crate::{resource, signature};

pub(crate) const ARG_DRAW: u32 = 0;
pub(crate) const ARG_DRAW_INDEXED: u32 = 1;
pub(crate) const ARG_DISPATCH: u32 = 2;
pub(crate) const ARG_DISPATCH_MESH: u32 = 10;
pub(crate) const ARG_DISPATCH_SINGLE: u32 = 105;
const USE_THREAD_DIMENSIONS: u32 = 0x20;

thread_local! {
    static SEEN_HERE: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn source(buffer: This, offset: u64, bytes: u64) -> Option<(u64, u64)> {
    let made = resource::made(buffer)?;
    if made.address == 0 || made.desc.dimension != 1 {
        return None;
    }
    let va = made.address.checked_add(offset)?;
    let remaining = made.desc.width.checked_sub(offset)?;
    let available = remaining.min(available_bytes("indirect arguments", va, bytes, &[]));
    (available >= bytes).then_some((va, available))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_indirect(
    list: &mut CommandList,
    sig: This,
    max_count: u32,
    arg_buffer: This,
    arg_offset: u64,
    count_buffer: This,
    count_offset: u64,
) {
    if max_count == 0 {
        return;
    }
    let Some((stride, arguments)) = signature::layout(sig) else {
        return;
    };
    if cfg!(feature = "diagnostics") && !SEEN_HERE.with(|seen| seen.borrow().contains(&(sig as usize))) {
        SEEN_HERE.with(|seen| seen.borrow_mut().push(sig as usize));
        static SEEN: pengvin_probe::Mutex<Vec<usize>> = pengvin_probe::Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&(sig as usize)) {
            seen.push(sig as usize);
            tracing::info!(stride, ?arguments, max_count, counted = !count_buffer.is_null(), "indirect execution (first time for this signature)");
        }
    }
    let kind = match arguments {
        [[ARG_DISPATCH_SINGLE, flags, ..]] if flags & USE_THREAD_DIMENSIONS == 0 => ARG_DISPATCH_SINGLE,
        [[ARG_DISPATCH_SINGLE, ..]] => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| tracing::warn!("ExecuteIndirect of dispatches counted in threads is not supported: not run"));
            return;
        }
        [[kind @ (ARG_DRAW | ARG_DRAW_INDEXED | ARG_DISPATCH | ARG_DISPATCH_MESH), ..]] => *kind,
        _ => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    kinds = ?arguments.iter().map(|a| a[0]).collect::<Vec<_>>(),
                    "ExecuteIndirect with a signature that changes state is not supported: not run"
                );
            });
            return;
        }
    };
    if stride == 0 {
        return;
    }
    let bytes = match kind {
        ARG_DRAW => 16,
        ARG_DRAW_INDEXED => 20,
        _ => 12,
    };
    let Some((base_va, available)) = source(arg_buffer, arg_offset, bytes) else {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| tracing::warn!("ExecuteIndirect without a complete argument record is not run"));
        return;
    };
    let count_va = if count_buffer.is_null() {
        0
    } else if let Some((address, _)) = source(count_buffer, count_offset, 4) {
        address
    } else {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| tracing::warn!("ExecuteIndirect without a readable count is not run"));
        return;
    };
    let max_count = records_within(available, stride, bytes, max_count);
    list.record_indirect(kind, base_va, stride, max_count, count_va);
}
