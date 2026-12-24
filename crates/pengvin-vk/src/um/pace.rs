const REST: u32 = 8;
const REST_QUEUED: u32 = 4;
const REST_URGENT: u32 = 2;

#[derive(Clone, Copy)]
pub(super) struct Card {
    pub idle: bool,
    pub queues: bool,
    pub urgent: bool,
}

#[derive(Default)]
pub(super) struct Pace {
    refusals: u32,
    refused_at: u32,
    refused_idle: bool,
    fulls: u32,
    full_at: u32,
}

fn rested(times: u32, since: u32, tick: u32, most: u32) -> bool {
    times == 0 || tick.wrapping_sub(since) >= (1u32 << (times - 1).min(5)).min(most)
}

impl Pace {
    pub(super) fn asks(&self, tick: u32, card: Card) -> bool {
        let most = match card {
            Card { urgent: true, .. } => REST_URGENT,
            Card { queues: true, .. } => REST_QUEUED,
            _ => REST,
        };
        card.idle && !self.refused_idle || rested(self.refusals, self.refused_at, tick, most)
    }

    pub(super) fn moved(&mut self, onto_card: bool) {
        self.refusals = 0;
        self.refused_idle = false;
        if onto_card {
            self.fulls = 0;
        }
    }

    pub(super) fn refused(&mut self, tick: u32, card: Card) {
        self.refusals = self.refusals.saturating_add(1);
        self.refused_at = tick;
        self.refused_idle = card.idle;
    }

    pub(super) fn full(&mut self, tick: u32) {
        self.fulls = self.fulls.saturating_add(1);
        self.full_at = tick;
    }

    pub(super) fn may_grow(&self, tick: u32) -> bool {
        rested(self.fulls, self.full_at, tick, REST)
    }

    pub(super) fn refusals(&self) -> u32 {
        self.refusals
    }
}
