use std::sync::{Arc, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;

use super::{ModCanvas, ModFrame, OverlayDraw, SampledPanel};

const MAX_AGE: Duration = Duration::from_millis(250);

pub(super) enum Frame {
    Sampled(Arc<SampledPanel>),
    Copy(ModFrame),
}

impl Frame {
    pub(super) fn new(frame: ModFrame, output: (u32, u32), copy: bool) -> Self {
        if copy {
            Self::Copy(frame)
        } else {
            Self::Sampled(Arc::new(SampledPanel::from_frame(frame, output)))
        }
    }
}

struct Ready {
    requested: Instant,
    frame: Arc<Frame>,
}

struct Surface {
    output: (u32, u32),
    copy: bool,
    ready: ArcSwapOption<Ready>,
}

struct Request {
    surface: Weak<Surface>,
    draw: OverlayDraw,
    requested: Instant,
}

#[derive(Default)]
pub(super) struct Queue {
    worker: OnceLock<Option<mpsc::SyncSender<Request>>>,
    surface: Option<Arc<Surface>>,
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
                let frame = canvas.render(surface.output, request.draw.as_ref());
                surface.ready.store(frame.map(|frame| Arc::new(Ready {
                    requested: request.requested,
                    frame: Arc::new(Frame::new(frame, surface.output, surface.copy)),
                })));
            }
        });
        if let Err(error) = started {
            tracing::warn!(%error, "mod overlay worker could not start");
            return None;
        }
        Some(tx)
    }

    pub(super) fn request(&mut self, output: (u32, u32), copy: bool, draw: Option<&OverlayDraw>) {
        let Some(draw) = draw else {
            self.surface = None;
            return;
        };
        let Some(worker) = self.worker.get_or_init(Self::start) else { return };
        if self.surface.as_ref().is_some_and(|s| s.output != output || s.copy != copy) {
            self.surface = None;
        }
        let surface = self.surface.get_or_insert_with(|| Arc::new(Surface { output, copy, ready: ArcSwapOption::empty() }));
        let _ = worker.try_send(Request {
            surface: Arc::downgrade(surface),
            draw: Arc::clone(draw),
            requested: Instant::now(),
        });
    }

    pub(super) fn latest(&self, output: (u32, u32), copy: bool) -> Option<Arc<Frame>> {
        let surface = self.surface.as_ref().filter(|s| s.output == output && s.copy == copy)?;
        let ready = surface.ready.load();
        let ready = ready.as_ref()?;
        (ready.requested.elapsed() <= MAX_AGE).then(|| Arc::clone(&ready.frame))
    }
}
