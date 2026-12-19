use crate::vk::ffi::{DrawCommands, VkCommandBuffer, VK_STENCIL_FACE_BACK_BIT, VK_STENCIL_FACE_FRONT_BIT};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Face {
    pub ops: [u32; 4],
    pub read: u32,
    pub write: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Blend {
    pub count: usize,
    pub enabled: [u32; 8],
    pub equations: [[u32; 6]; 8],
    pub masks: [u32; 8],
}

impl Blend {
    fn changed(&self, was: Option<&Self>) -> Option<Range<usize>> {
        let mut changed = (0..self.count).filter(|&i| {
            was.is_none_or(|old| i >= old.count
                || self.enabled[i] != old.enabled[i]
                || self.equations[i] != old.equations[i]
                || self.masks[i] != old.masks[i])
        });
        let first = changed.next()?;
        Some(first..changed.next_back().unwrap_or(first) + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DrawState {
    pub depth_test: u32,
    pub depth_write: u32,
    pub depth_compare_op: u32,
    pub stencil_test: u32,
    pub stencil: [Face; 2],
    pub depth_bias: u32,
    pub polygon_mode: u32,
    pub depth_clamp: u32,
    /// `VkConservativeRasterizationModeEXT`: disabled 0, overestimate 1.
    pub conservative: u32,
    pub alpha_to_coverage: u32,
    pub logic_op_enable: u32,
    pub logic_op: u32,
    pub samples: u32,
    pub sample_mask: u32,
    pub blend: Blend,
}

impl DrawState {
    pub(super) fn can_expand_cables(&self) -> bool {
        self.depth_test != 0 && self.depth_write != 0 && self.conservative == 0
    }

    pub(super) fn apply(&self, fns: &DrawCommands, cmd: VkCommandBuffer, applied: &mut Option<Self>) {
        let was = applied.as_ref();
        if was == Some(self) {
            return;
        }
        macro_rules! set {
            ($field:ident, $call:expr) => {
                if was.is_none_or(|old| old.$field != self.$field) {
                    ($call)(cmd, self.$field);
                }
            };
        }
        unsafe {
            set!(depth_test, fns.cmd_set_depth_test_enable);
            set!(depth_write, fns.cmd_set_depth_write_enable);
            set!(depth_compare_op, fns.cmd_set_depth_compare_op);
            set!(stencil_test, fns.cmd_set_stencil_test_enable);
            for (i, bit) in [VK_STENCIL_FACE_FRONT_BIT, VK_STENCIL_FACE_BACK_BIT].into_iter().enumerate() {
                let face = self.stencil[i];
                let old = was.map(|s| &s.stencil[i]);
                if old.is_none_or(|f| f.ops != face.ops) {
                    let [fail, pass, depth_fail, compare] = face.ops;
                    (fns.cmd_set_stencil_op)(cmd, bit, fail, pass, depth_fail, compare);
                }
                if old.is_none_or(|f| f.read != face.read) {
                    (fns.cmd_set_stencil_compare_mask)(cmd, bit, face.read);
                }
                if old.is_none_or(|f| f.write != face.write) {
                    (fns.cmd_set_stencil_write_mask)(cmd, bit, face.write);
                }
            }
            set!(depth_bias, fns.cmd_set_depth_bias_enable);
            set!(polygon_mode, fns.cmd_set_polygon_mode);
            set!(depth_clamp, fns.cmd_set_depth_clamp_enable);
            // Without the extension the mode is not state at all, and every draw rasterizes as
            // disabled.
            if let Some(conservative) = fns.cmd_set_conservative_rasterization_mode {
                set!(conservative, conservative);
            }
            set!(alpha_to_coverage, fns.cmd_set_alpha_to_coverage_enable);
            set!(logic_op_enable, fns.cmd_set_logic_op_enable);
            if was.is_none_or(|s| s.samples != self.samples || s.sample_mask != self.sample_mask) {
                (fns.cmd_set_sample_mask)(cmd, self.samples, &self.sample_mask);
            }
            if let Some(span) = self.blend.changed(was.map(|s| &s.blend)) {
                let (i, n) = (span.start, span.len() as u32);
                (fns.cmd_set_color_blend_enable)(cmd, i as u32, n, self.blend.enabled[i..].as_ptr());
                (fns.cmd_set_color_blend_equation)(cmd, i as u32, n, self.blend.equations[i..].as_ptr());
                (fns.cmd_set_color_write_mask)(cmd, i as u32, n, self.blend.masks[i..].as_ptr());
            }
            set!(samples, fns.cmd_set_rasterization_samples);
            set!(logic_op, fns.cmd_set_logic_op);
            // With no pipeline the depth clip is the command buffer's own state, off until set.
            if was.is_none_or(|s| s.depth_clamp != self.depth_clamp) {
                (fns.cmd_set_depth_clip_enable)(cmd, u32::from(self.depth_clamp == 0));
            }
        }
        *applied = Some(*self);
    }
}

/// Sets the state a pipeline holds that is one value for every draw of this port; once after each reset of a command buffer's state is enough.
pub(super) fn set_fixed_state(fns: &DrawCommands, cmd: VkCommandBuffer) {
    unsafe {
        (fns.cmd_set_vertex_input)(cmd, 0, std::ptr::null(), 0, std::ptr::null());
        (fns.cmd_set_rasterizer_discard_enable)(cmd, 0);
        (fns.cmd_set_alpha_to_one_enable)(cmd, 0);
        (fns.cmd_set_line_width)(cmd, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::Blend;

    #[test]
    fn attachments_are_set_from_the_first_to_the_last_that_differs() {
        let was = Blend { count: 5, ..Blend::default() };
        let mut draw = was;
        draw.enabled[1] = 1;
        draw.masks[3] = 15;
        assert_eq!(draw.changed(Some(&was)), Some(1..4));
        draw.enabled[1] = 0;
        assert_eq!(draw.changed(Some(&was)), Some(3..4));
        draw.equations[4][5] = 2;
        assert_eq!(draw.changed(Some(&was)), Some(3..5));
    }

    #[test]
    fn attachments_a_state_between_did_not_have_are_set_again() {
        let three = Blend { count: 3, ..Blend::default() };
        let one = Blend { count: 1, ..three };
        assert_eq!(Blend::default().changed(None), None);
        assert_eq!(three.changed(None), Some(0..3));
        assert_eq!(one.changed(Some(&three)), None);
        assert_eq!(three.changed(Some(&one)), Some(1..3));
    }
}
