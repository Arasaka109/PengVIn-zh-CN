//! Mod shutdown ("farewell") observer registry invoked during `mods::shutdown`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use pengvin_mod::session::FarewellFn;

struct Observer {
    handle: u64,
    callback: FarewellFn,
    user: usize,
}

#[derive(Default)]
struct State {
    observers: Vec<Observer>,
    fired: bool,
}

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
static HAS_OBSERVERS: AtomicBool = AtomicBool::new(false);
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

pub(super) fn register_farewell(callback: FarewellFn, user: usize) -> u64 {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.observers.push(Observer {
        handle,
        callback,
        user,
    });
    HAS_OBSERVERS.store(true, Ordering::Release);
    handle
}

pub(super) fn unregister_farewell(handle: u64) -> bool {
    if handle == 0 {
        return false;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let before = state.observers.len();
    state.observers.retain(|o| o.handle != handle);
    let removed = state.observers.len() != before;
    HAS_OBSERVERS.store(!state.observers.is_empty(), Ordering::Release);
    removed
}

pub(super) fn fire_farewell(reason: u32) {
    if !HAS_OBSERVERS.load(Ordering::Acquire) {
        return;
    }
    let snapshot: Vec<(FarewellFn, usize)> = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if state.fired {
            return;
        }
        state.fired = true;
        state.observers.iter().map(|o| (o.callback, o.user)).collect()
    };
    for (callback, user) in snapshot {
        callback(user, reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn farewell_observers_fire_once_and_respect_unregister() {
        static HITS: AtomicU32 = AtomicU32::new(0);
        extern "C" fn on_bye(_user: usize, reason: u32) {
            HITS.fetch_add(reason + 1, Ordering::Relaxed);
        }
        {
            let mut state = STATE.lock().unwrap();
            state.observers.clear();
            state.fired = false;
            HAS_OBSERVERS.store(false, Ordering::Release);
        }
        HITS.store(0, Ordering::Relaxed);

        let h1 = register_farewell(on_bye, 0);
        let h2 = register_farewell(on_bye, 0);
        assert!(unregister_farewell(h1));
        assert!(!unregister_farewell(h1));
        fire_farewell(2);
        fire_farewell(2);
        assert_eq!(HITS.load(Ordering::Relaxed), 3);
        assert!(unregister_farewell(h2));
    }
}
