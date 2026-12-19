use super::{TitleBatch, VkBackend, VkCommandBuffer, VkCommandBufferSubmitInfo, VkSubmitInfo2};
use crate::d3d12x::{list::stock, readback};
use crate::vk::{VkBufferAlloc, ffi, probe};

pub(super) struct Readback {
    family: u32,
    tails: Vec<VkCommandBuffer>,
    staging: Option<VkBufferAlloc>,
    runs: Vec<probe::QueryRun>,
    next: usize,
}

impl Readback {
    pub fn submitted(&mut self, recording: u64, list: u64, count: u32) {
        let remaining = &mut self.runs[self.next..];
        if let Some(index) = remaining.iter_mut().position(|run| run.submitted(recording, list, count)) {
            self.next += index + 1;
        } else {
            pengvin_probe::count!("card: unmatched timestamp readback", 1);
        }
    }

    fn tail(&mut self, vk: &VkBackend, group: &probe::QueryGroup) -> Option<VkCommandBuffer> {
        let buffer = self.staging.as_ref()?.buffer;
        let cmd = stock::take(self.family)?;
        self.tails.push(cmd);
        let begin = ffi::VkCommandBufferBeginInfo {
            sType: ffi::VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
            pNext: std::ptr::null(),
            flags: ffi::VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
            pInheritanceInfo: std::ptr::null(),
        };
        if unsafe { (vk.ctx.dev.begin_command_buffer)(cmd, &begin) } != ffi::VK_SUCCESS {
            return None;
        }
        unsafe { group.record(vk.ctx, cmd, buffer) };
        (unsafe { (vk.ctx.dev.end_command_buffer)(cmd) } == ffi::VK_SUCCESS).then_some(cmd)
    }
}

impl Drop for Readback {
    fn drop(&mut self) {
        if let Some(buffer) = self.staging.take() {
            for run in &self.runs {
                let Some((list, offset, count)) = run.ticks(buffer.size) else { continue };
                let ticks = unsafe { std::slice::from_raw_parts(buffer.mapped.cast::<u64>().add(offset), count) };
                pengvin_probe::emit!(Stamps { list, first: 0 }, ticks);
            }
            readback::recycle_staging(buffer, super::initialized().map(|vk| vk.ctx));
        }
        stock::give(self.family, std::mem::take(&mut self.tails));
    }
}

fn command(command_buffer: VkCommandBuffer) -> VkCommandBufferSubmitInfo {
    VkCommandBufferSubmitInfo {
        s_type: super::VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO,
        p_next: std::ptr::null(),
        command_buffer,
        device_mask: 0,
    }
}

pub(super) fn prepare(
    vk: &VkBackend,
    lane: usize,
    title: TitleBatch,
    batches: &[VkSubmitInfo2],
) -> Option<(Vec<VkCommandBufferSubmitInfo>, Readback)> {
    let batch = &batches[title.index];
    if batch.command_buffer_info_count == 0 {
        return None;
    }
    let cmds = unsafe {
        std::slice::from_raw_parts(batch.p_command_buffer_infos, batch.command_buffer_info_count as usize)
    };
    let copies = probe::query_copies(cmds.iter().map(|info| info.command_buffer))?;
    let mut pending = Readback {
        family: vk.lane_family(lane),
        tails: Vec::new(),
        staging: readback::acquire_staging(vk.ctx, copies.count * 8),
        runs: Vec::new(),
        next: 0,
    };
    let (commands, measured) = copies.commands(cmds, |group| pending.tail(vk, group), command);
    pending.runs = copies.runs;
    if !measured {
        pengvin_probe::count!("card: timestamp readback unavailable", 1);
        if let Some(buffer) = pending.staging.take() {
            readback::recycle_staging(buffer, Some(vk.ctx));
        }
    }
    Some((commands, pending))
}
