//! The state shared between the UI side (sends inputs, reads the snapshot) and the title thread (the
//! frame hook runs the studio). Built once by the worker thread after the title is found.
//!
//! The UI never touches the studio or the title. It pushes `TryOnInput`s into an inbox and reads a
//! snapshot; the frame thread drains the inbox, runs `Studio::frame` (debounce clock, prefetch, one
//! job step, finished jobs) and publishes the snapshot. A frame thread never waits for a lock.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use cac_core::{Appearance, Catalog, Piece, SlotBook, Studio, TryOnInput, TryOnStatus};

use crate::live::LiveGame;

/// Inputs kept waiting for the next frame; older ones are dropped first.
const INBOX_MAX: usize = 256;

/// What the UI may read. Replaced whole by the frame thread after every frame that changed it.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub status: TryOnStatus,
    pub preview: Option<Piece>,
    pub safe_to_save: bool,
    pub commit_lost: bool,
}

/// `catalog`, `slots`, `send` and `snapshot` are the UI's side; the menu that uses them comes later.
#[allow(dead_code)]
pub struct Runtime {
    pub catalog: Arc<Catalog>,
    pub slots: Mutex<SlotBook>,
    inbox: Mutex<Vec<TryOnInput>>,
    studio: Mutex<Studio>,
    game: Mutex<LiveGame>,
    snapshot: Mutex<Snapshot>,
    clock: Instant,
    /// Set by a fault or a panic: the title is not called again this session.
    off: AtomicBool,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn start(catalog: Catalog, slots: SlotBook) -> &'static Runtime {
    let catalog = Arc::new(catalog);
    RUNTIME.get_or_init(|| {
        // The live game is not wired yet, so the committed look is empty: nothing is known to be worn.
        let studio = Studio::new(catalog.clone(), Appearance::new());
        let snapshot = Snapshot {
            status: studio.status(),
            preview: studio.preview_piece(),
            safe_to_save: studio.session().safe_to_save(),
            commit_lost: false,
        };
        Runtime {
            catalog,
            slots: Mutex::new(slots),
            inbox: Mutex::new(Vec::new()),
            studio: Mutex::new(studio),
            game: Mutex::new(LiveGame::UNWIRED),
            snapshot: Mutex::new(snapshot),
            clock: Instant::now(),
            off: AtomicBool::new(false),
        }
    })
}

pub fn get() -> Option<&'static Runtime> {
    RUNTIME.get()
}

#[allow(dead_code)]
impl Runtime {
    /// UI side: queue an input for the next frame. Dropped once the creator is switched off.
    pub fn send(&self, input: TryOnInput) {
        if self.is_off() {
            return;
        }
        let mut inbox = self.inbox.lock().unwrap_or_else(|p| p.into_inner());
        if inbox.len() >= INBOX_MAX {
            inbox.remove(0);
        }
        inbox.push(input);
    }

    /// UI side: the latest published state.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn is_off(&self) -> bool {
        self.off.load(Relaxed)
    }

    /// Stops all title calls for this session; returns how many inputs were dropped.
    pub fn switch_off(&self) -> usize {
        self.off.store(true, Relaxed);
        let mut inbox = self.inbox.lock().unwrap_or_else(|p| p.into_inner());
        let n = inbox.len();
        inbox.clear();
        n
    }

    fn now_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    /// Game side: one frame of the studio. Call inside `guard::guarded`.
    pub fn pump(&self) {
        if self.is_off() {
            return;
        }
        // A frame thread never waits: if another thread holds the studio or the title, this frame is skipped.
        let Ok(mut studio) = self.studio.try_lock() else { return };
        let Ok(mut game) = self.game.try_lock() else { return };
        let now = self.now_ms();
        let inputs: Vec<TryOnInput> = match self.inbox.try_lock() {
            Ok(mut inbox) => std::mem::take(&mut *inbox),
            Err(_) => Vec::new(), // the UI is writing; its input is read next frame
        };
        for input in inputs {
            studio.input(input, now);
        }
        studio.frame(&mut *game, now);
        let snap = Snapshot {
            status: studio.status(),
            preview: studio.preview_piece(),
            safe_to_save: studio.session().safe_to_save(),
            commit_lost: studio.take_commit_lost(),
        };
        if let Ok(mut cur) = self.snapshot.try_lock() {
            // commit_lost is a one-shot flag: keep it set until the UI reads a snapshot carrying it.
            let keep = cur.commit_lost && !snap.commit_lost;
            if *cur != snap || keep {
                let lost = snap.commit_lost || keep;
                *cur = Snapshot { commit_lost: lost, ..snap };
            }
        }
        if studio.is_off() {
            self.off.store(true, Relaxed);
        }
    }
}
