//! Holding the world still: Freeze world (`SET_TIME_SCALE` + `SET_WIND_SPEED`),
//! Empty streets (density multipliers + `CLEAR_AREA`), and Hide player (`SET_ENTITY_VISIBLE`).

use crate::natives::World;

/// Radius around the player cleared when emptying streets.
pub(crate) const CLEAR_RADIUS: f32 = 300.0;
/// Hidden player re-check cadence in ticks.
const HIDE_TICKS: u32 = 60;
/// Maximum ticks spent asking to re-show the player (the title tracks per-script hides).
const SHOW_TICKS: u32 = 600;

#[derive(Debug, Default)]
pub(crate) struct Hold {
    frozen: bool,
    frozen_applied: bool,
    empty: bool,
    cleared: bool,
    hidden: bool,
    hidden_applied: bool,
    showing: u32,
    ticks: u32,
}

impl Hold {
    pub(crate) fn frozen(&self) -> bool {
        self.frozen
    }

    pub(crate) fn empty(&self) -> bool {
        self.empty
    }

    pub(crate) fn hidden(&self) -> bool {
        self.hidden
    }

    pub(crate) fn set_frozen(&mut self, on: bool) {
        self.frozen = on;
    }

    /// Turning it on clears the area around the player again on the next tick.
    pub(crate) fn set_empty(&mut self, on: bool) {
        self.empty = on;
        self.cleared = false;
    }

    pub(crate) fn set_hidden(&mut self, on: bool) {
        self.hidden = on;
    }

    /// One script tick with the player's ped up.
    pub(crate) fn tick(&mut self, world: &dyn World) {
        self.ticks = self.ticks.wrapping_add(1);
        if self.frozen != self.frozen_applied {
            if self.frozen {
                world.wind_speed(0.0);
            } else {
                world.time_scale(1.0);
                world.wind_speed(-1.0);
            }
            self.frozen_applied = self.frozen;
        }
        if self.frozen {
            world.time_scale(0.0);
        }
        if self.hidden != self.hidden_applied {
            self.hidden_applied = self.hidden;
            self.showing = if self.hidden { 0 } else { SHOW_TICKS };
            if self.hidden {
                world.player_visible(world.player(), false);
            }
        } else if self.hidden && self.ticks.is_multiple_of(HIDE_TICKS) {
            let player = world.player();
            if world.player_shown(player) {
                world.player_visible(player, false);
            }
        }
        if self.showing > 0 {
            let player = world.player();
            if world.player_shown(player) {
                self.showing = 0;
            } else {
                world.player_visible(player, true);
                self.showing -= 1;
            }
        }
        if self.empty {
            world.no_population();
            if !self.cleared {
                let at = world.coords(world.player());
                world.clear_area(at, CLEAR_RADIUS);
                self.cleared = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::natives::Ped;

    #[derive(Default)]
    struct Calls(RefCell<Vec<String>>, Cell<u32>);

    impl World for Calls {
        fn player(&self) -> Ped {
            [1, 0]
        }
        fn coords(&self, _: Ped) -> [f32; 3] {
            [1.0, 2.0, 3.0]
        }
        fn freeze(&self, _: Ped, _: bool) {}
        fn request_collision(&self, _: [f32; 3]) {}
        fn max_wanted_level(&self, _: i32) {}
        fn invincible(&self, _: Ped, _: bool) {}
        fn time_scale(&self, scale: f32) {
            self.0.borrow_mut().push(format!("scale {scale}"));
        }
        fn wind_speed(&self, speed: f32) {
            self.0.borrow_mut().push(format!("wind {speed}"));
        }
        fn player_visible(&self, _: Ped, on: bool) {
            self.0.borrow_mut().push(format!("visible {on}"));
            self.1.set(if on {
                self.1.get().saturating_sub(1)
            } else {
                self.1.get() + 1
            });
        }
        fn player_shown(&self, _: Ped) -> bool {
            self.1.get() == 0
        }
        fn no_population(&self) {
            self.0.borrow_mut().push("no population".into());
        }
        fn clear_area(&self, _: [f32; 3], _: f32) {
            self.0.borrow_mut().push("clear".into());
        }
    }

    fn tick(hold: &mut Hold) -> Vec<String> {
        let world = Calls::default();
        hold.tick(&world);
        world.0.take()
    }

    #[test]
    fn freeze_stops_time_every_tick_and_restores_time_and_wind_once() {
        let mut hold = Hold::default();
        assert!(tick(&mut hold).is_empty());
        hold.set_frozen(true);
        assert_eq!(tick(&mut hold), ["wind 0", "scale 0"]);
        assert_eq!(tick(&mut hold), ["scale 0"]);
        hold.set_frozen(false);
        assert_eq!(tick(&mut hold), ["scale 1", "wind -1"]);
        assert!(tick(&mut hold).is_empty());
    }

    #[test]
    fn empty_streets_clears_once_per_enable_and_suppresses_population_every_tick() {
        let mut hold = Hold::default();
        hold.set_empty(true);
        assert_eq!(tick(&mut hold), ["no population", "clear"]);
        assert_eq!(tick(&mut hold), ["no population"]);
        hold.set_empty(true);
        assert_eq!(tick(&mut hold), ["no population", "clear"]);
    }

    #[test]
    fn hidden_player_is_asked_to_show_until_visible() {
        let world = Calls::default();
        let mut hold = Hold::default();
        hold.set_hidden(true);
        hold.tick(&world);
        assert_eq!(world.1.get(), 1);
        for _ in 0..HIDE_TICKS {
            hold.tick(&world);
        }
        assert_eq!(world.1.get(), 1, "still hidden is not hidden again");
        world.1.set(2);
        world.0.take();
        hold.set_hidden(false);
        hold.tick(&world);
        hold.tick(&world);
        assert_eq!(world.0.take(), ["visible true", "visible true"]);
        assert!(world.player_shown([1, 0]));
    }
}
