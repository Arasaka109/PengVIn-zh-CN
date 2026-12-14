use opus_pure::OpusDecoder;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

const SLOTS: usize = 128;
const PROBES: usize = 8;
const PACKETS: usize = 8;
const MAX_FRAMES: usize = 960;

struct Packet {
    data: Box<[u8]>,
    pcm: Box<[f32]>,
    frames: usize,
}

#[derive(Default)]
pub(super) struct Clip {
    channels: usize,
    packets: Vec<Packet>,
}

#[derive(Default)]
enum Slot {
    #[default]
    Empty,
    Recording(Clip),
    Ready(Rc<Clip>),
}

#[derive(Default)]
pub(super) enum History {
    #[default]
    Start,
    Recording(usize),
    Playing(Rc<Clip>, usize),
    Live,
}

pub(super) struct Clips(Vec<Slot>);

impl Clips {
    pub(super) fn new() -> Self {
        Self((0..SLOTS).map(|_| Slot::Empty).collect())
    }

    pub(super) fn finish(&mut self, history: &mut History) {
        if let History::Recording(i) = std::mem::take(history)
            && let Slot::Recording(clip) = std::mem::take(&mut self.0[i])
        {
            self.0[i] = Slot::Ready(Rc::new(clip));
        }
    }

    fn start(&mut self, channels: usize, data: &[u8]) -> History {
        let mut h = DefaultHasher::new();
        (channels, data).hash(&mut h);
        let first = h.finish() as usize % SLOTS;
        let mut empty = None;
        let mut victim = None;
        for distance in 0..PROBES {
            let i = (first + distance) % SLOTS;
            match &self.0[i] {
                Slot::Ready(clip)
                    if clip.channels == channels && clip.packets[0].data.as_ref() == data =>
                {
                    return History::Playing(clip.clone(), 0);
                }
                Slot::Ready(clip) if victim.is_none() && Rc::strong_count(clip) == 1 => {
                    victim = Some(i);
                }
                Slot::Empty if empty.is_none() => empty = Some(i),
                _ => {}
            }
        }
        let Some(i) = empty.or(victim) else {
            return History::Live;
        };
        self.0[i] = Slot::Recording(Clip {
            channels,
            packets: Vec::with_capacity(PACKETS),
        });
        History::Recording(i)
    }

    pub(super) fn decode(
        &mut self,
        history: &mut History,
        decoder: &mut OpusDecoder,
        data: &[u8],
        frames: usize,
        out: &mut [f32],
    ) -> opus_pure::Result<usize> {
        let eligible = frames <= MAX_FRAMES && data.len() <= 1276 && !data.is_empty();
        if matches!(history, History::Start) {
            *history = if eligible {
                self.start(decoder.channels(), data)
            } else {
                History::Live
            };
        }
        if let History::Playing(clip, pos) = history {
            if let Some(p) = clip.packets.get(*pos)
                && p.frames == frames
                && p.data.as_ref() == data
            {
                out[..p.pcm.len()].copy_from_slice(&p.pcm);
                *pos += 1;
                return Ok(frames);
            }
            let clip = clip.clone();
            let count = *pos;
            *history = History::Live;
            restore(decoder, &clip.packets[..count])?;
        }
        let result = decoder.decode(data, frames, out);
        if let History::Recording(i) = *history {
            if eligible
                && result.as_ref().is_ok_and(|&n| n == frames)
                && let Slot::Recording(clip) = &mut self.0[i]
                && clip.packets.len() < PACKETS
            {
                clip.packets.push(Packet {
                    data: data.into(),
                    pcm: out[..frames * decoder.channels()].into(),
                    frames,
                });
            } else {
                self.0[i] = Slot::Empty;
                *history = History::Live;
            }
        }
        result
    }
}

#[inline(never)]
fn restore(decoder: &mut OpusDecoder, packets: &[Packet]) -> opus_pure::Result<()> {
    let mut scratch = [0.; MAX_FRAMES * 2];
    for packet in packets {
        decoder.decode(
            &packet.data,
            packet.frames,
            &mut scratch[..packet.pcm.len()],
        )?;
    }
    Ok(())
}
