//! Retain the previous motion field through the submission that reads it.
use super::*;

pub(super) struct History<T = Inputs> {
    pub(super) inputs: Option<Arc<T>>,
    retained: Vec<Option<Arc<T>>>,
    last: Option<(u64, Params)>,
    pub(super) pending: Option<(u64, Params)>,
}

fn follows(last: Option<(u64, Params)>, frame: u64, params: Params) -> bool {
    last.is_some_and(|(id, previous)| {
        id.checked_add(1) == Some(frame)
            && (0..2).all(|i| params.scale[i].signum() == previous.scale[i].signum())
            && Params {
                scale: previous.scale,
                ..params
            } == previous
    })
}

impl<T> History<T> {
    pub(super) fn new(slots: usize) -> Self {
        Self {
            inputs: None,
            retained: vec![None; slots],
            last: None,
            pending: None,
        }
    }

    pub(super) fn scale(&self, frame: u64, params: Params) -> Option<[f32; 2]> {
        let (_, previous) = self.last?;
        follows(self.last, frame, params).then_some(previous.scale)
    }

    pub(super) fn release(&mut self, slot: usize) {
        if let Some(entry) = self.retained.get_mut(slot) {
            *entry = None;
        }
    }

    pub(super) fn discard(&mut self) {
        self.pending = None;
        self.last = None;
    }

    // Called after the submission using the current backbuffer. The generator
    // reuses this slot only after its fence. Keep the *previous* input Arc
    // until then, even if the preceding slot has already retired.
    // A skipped/reset generation has no pending correction and breaks history.
    pub(super) fn finish(&mut self, slot: usize, inputs: &Arc<T>) {
        self.retained[slot] = self.inputs.take();
        self.last = self.pending.take();
        if self.last.is_some() {
            self.inputs = Some(Arc::clone(inputs));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_consecutive_matching_frames_can_use_history() {
        let p = Params::checked([1920, 1080], [1472, 816], [1472, 816], 0, [1.; 2]).unwrap();
        let prev = Some((41, p));
        assert!(follows(prev, 42, p));
        assert!(follows(
            prev,
            42,
            Params {
                scale: [1., 1.],
                ..p
            }
        ));
        for id in [0, 40, 41, 43] {
            assert!(!follows(prev, id, p));
        }
        assert!(!follows(None, 42, p));
        assert!(!follows(Some((u64::MAX, p)), 0, p));
        assert!(!follows(
            prev,
            42,
            Params {
                active: [1280, 720],
                ..p
            }
        ));
        assert!(!follows(
            prev,
            42,
            Params {
                scale: [-1., 1.],
                ..p
            }
        ));
        assert!(!follows(
            prev,
            42,
            Params {
                depth: Depth {
                    inverted: 1,
                    ..p.depth
                },
                ..p
            }
        ));
    }

    #[test]
    fn failed_submission_discard_prevents_skipped_frame_from_promoting_pending_history() {
        let p = Params::checked([1920, 1080], [1472, 816], [1472, 816], 0, [1.; 2]).unwrap();
        let mut h: History<u64> = History::new(2);
        let f10 = Arc::new(10);
        let f11 = Arc::new(11);
        let f12 = Arc::new(12);

        // Frame 10 succeeds on slot 0.
        h.pending = Some((10, p));
        h.finish(0, &f10);
        assert_eq!(h.scale(11, p), Some(p.scale));

        // Frame 11 records into slot 1 (setting pending), then submit fails before finish().
        h.pending = Some((11, p));
        h.discard();
        assert_eq!(h.scale(12, p), None);
        assert!(h.pending.is_none());

        // Frame 12 is skipped/reset: finish() runs with no record_frame() and must not
        // promote the failed frame 11 into last or pair it with frame 12's inputs.
        h.finish(1, &f12);
        assert_eq!(h.scale(12, p), None);
        assert_eq!(h.scale(13, p), None);
        assert!(h.inputs.is_none());

        // Slot 1 retains the previous valid inputs (f10) until slot 1 is released.
        assert_eq!(Arc::strong_count(&f10), 2);
        assert_eq!(Arc::strong_count(&f11), 1);
        h.release(1);
        assert_eq!(Arc::strong_count(&f10), 1);
    }
}
