//! The mouse, as the old runtime's `pv_capture_mouse` / `pv_mouse_down` / `pv_take_wheel`
//! gave it. PengVIn reports it only in its native mouse mode.

/// `VK_LBUTTON` and `VK_RBUTTON` are also the bits of PengVIn's button mask.
const LEFT_AND_RIGHT: u8 = 0b11;
const WHEEL_LIMIT: i32 = 32;

#[derive(Default)]
pub struct Mouse {
    held: u8,
    /// Pressed since the last frame: a click that ends between two frames still counts.
    edges: u8,
    frame: u8,
    wheel: i32,
    capture: bool,
}

impl Mouse {
    pub const fn new() -> Self {
        Self { held: 0, edges: 0, frame: 0, wheel: 0, capture: false }
    }

    /// One sample. True: the title must not get it.
    pub fn sample(&mut self, buttons: u8, wheel: i32, focus: bool) -> bool {
        if !focus {
            return false;
        }
        self.edges |= buttons & !self.held;
        self.held = buttons;
        if self.capture {
            let notches = wheel.clamp(-WHEEL_LIMIT, WHEEL_LIMIT);
            self.wheel = (self.wheel + notches).clamp(-WHEEL_LIMIT, WHEEL_LIMIT);
        }
        self.capture
    }

    /// A script frame: the buttons it sees.
    pub fn frame(&mut self, focus: bool) {
        if !focus {
            *self = Self::new();
            return;
        }
        self.frame = self.held | self.edges;
        self.edges = 0;
    }

    pub fn set_capture(&mut self, on: bool, focus: bool) {
        self.capture = on && focus;
        if !self.capture {
            self.wheel = 0;
        }
    }

    pub fn captured(&self) -> bool {
        self.capture
    }

    pub fn down(&self, vk: i32) -> bool {
        matches!(vk, 1 | 2) && self.frame & LEFT_AND_RIGHT & vk as u8 != 0
    }

    pub fn take_wheel(&mut self) -> i32 {
        std::mem::take(&mut self.wheel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_between_frames_is_seen_by_the_next_frame_only() {
        let mut m = Mouse::new();
        m.frame(true);
        m.sample(1, 0, true);
        m.sample(0, 0, true);
        m.frame(true);
        assert!(m.down(1) && !m.down(2), "the click");
        m.frame(true);
        assert!(!m.down(1), "gone the frame after");
    }

    #[test]
    fn only_the_left_and_right_buttons_are_keys() {
        let mut m = Mouse::new();
        m.sample(0b111, 0, true);
        m.frame(true);
        let cases = [(1, true), (2, true), (4, false), (3, false), (0, false), (-1, false), (257, false)];
        for (vk, want) in cases {
            assert_eq!(m.down(vk), want, "vk {vk}");
        }
    }

    #[test]
    fn the_wheel_adds_up_only_while_captured_and_within_bounds() {
        let mut m = Mouse::new();
        assert!(!m.sample(0, 3, true), "not captured: the title keeps it");
        assert_eq!(m.take_wheel(), 0);
        m.set_capture(true, true);
        assert!(m.sample(0, 100, true), "captured: taken from the title");
        m.sample(0, 5, true);
        assert_eq!(m.take_wheel(), 32);
        assert_eq!(m.take_wheel(), 0);
        m.sample(0, -2, true);
        m.set_capture(false, true);
        assert_eq!(m.take_wheel(), 0, "released: the rest is dropped");
    }

    #[test]
    fn without_focus_nothing_is_captured_or_held() {
        let mut m = Mouse::new();
        m.set_capture(true, false);
        assert!(!m.sample(1, 1, true));
        m.set_capture(true, true);
        assert!(!m.sample(1, 1, false), "unfocused samples pass");
        m.sample(1, 0, true);
        m.frame(false);
        m.frame(true);
        assert!(!m.down(1), "focus loss lets go");
    }
}
