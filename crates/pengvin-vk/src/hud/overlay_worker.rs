use std::sync::{Arc, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use pengvin_canvas::DrawList;

use super::mod_layer::Drawn;
use super::{ModCanvas, OverlayDraw};

/// A list drawn for a request this long ago is no longer shown.
const MAX_AGE: Duration = Duration::from_millis(250);

struct Ready {
    requested: Instant,
    list: DrawList,
}

struct Surface {
    output: (u32, u32),
    ready: ArcSwapOption<Ready>,
}

struct Request {
    surface: Weak<Surface>,
    draw: OverlayDraw,
    requested: Instant,
}

/// The mods' drawing, on a worker: a present asks for a list and takes the latest one drawn, without waiting.
#[derive(Default)]
pub(super) struct Queue {
    worker: OnceLock<Option<mpsc::SyncSender<Request>>>,
    surface: Option<Arc<Surface>>,
    /// When the list shown last was asked for; `None` when none is shown.
    shown: Option<Instant>,
}

impl Queue {
    fn start() -> Option<mpsc::SyncSender<Request>> {
        let (tx, rx) = mpsc::sync_channel::<Request>(1);
        let started = pengvin_win32::thread::spawn_title_thread("mod overlay", 0, move || {
            let mut canvas = ModCanvas::default();
            while let Ok(request) = rx.recv() {
                let Some(surface) = request.surface.upgrade() else { continue };
                if request.requested.elapsed() > MAX_AGE {
                    continue;
                }
                let list = {
                    // With `run --profiling`: the cpu the mods' overlay callbacks take, a list.
                    let _drawing = pengvin_probe::span!("mod overlay: the mods draw");
                    canvas.collect(surface.output, request.draw.as_ref())
                };
                surface.ready.store(Some(Arc::new(Ready { requested: request.requested, list })));
            }
        });
        if let Err(error) = started {
            tracing::warn!(%error, "mod overlay worker could not start");
            return None;
        }
        Some(tx)
    }

    pub(super) fn request(&mut self, output: (u32, u32), draw: Option<&OverlayDraw>) {
        let Some(draw) = draw else {
            self.surface = None;
            self.shown = None;
            return;
        };
        let Some(worker) = self.worker.get_or_init(Self::start) else { return };
        if self.surface.as_ref().is_some_and(|s| s.output != output) {
            // What was shown was drawn for another output.
            self.surface = None;
            self.shown = None;
        }
        let surface = self.surface.get_or_insert_with(|| Arc::new(Surface { output, ready: ArcSwapOption::empty() }));
        let _ = worker.try_send(Request {
            surface: Arc::downgrade(surface),
            draw: Arc::clone(draw),
            requested: Instant::now(),
        });
    }

    /// What a present on `output` shows: the latest list drawn for it since the last one taken, else that one again
    /// while it is recent.
    pub(super) fn take(&mut self, output: (u32, u32)) -> Drawn {
        let Some(surface) = self.surface.as_ref().filter(|s| s.output == output) else {
            self.shown = None;
            return Drawn::Nothing;
        };
        // Only this thread takes from `ready`; the worker holds no `Ready` once it is stored.
        if let Some(ready) = surface.ready.swap(None).and_then(Arc::into_inner)
            && ready.requested.elapsed() <= MAX_AGE
        {
            self.shown = Some(ready.requested);
            return Drawn::List(ready.list);
        }
        if self.shown.is_some_and(|requested| requested.elapsed() <= MAX_AGE) {
            return Drawn::Same;
        }
        self.shown = None;
        Drawn::Nothing
    }
}
