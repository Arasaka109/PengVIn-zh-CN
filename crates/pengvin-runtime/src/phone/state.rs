//! What the phone's home screen is doing and what PengVIn does about it: plain state, no title
//! memory. The title layer reads the phone, hands what it saw here and carries out the answer.

/// The first tile id of PengVIn's apps; the title's own ids are text hashes far from these.
pub(super) const FIRST_ID: u32 = 0x5056_4101;
/// The most folders.
pub(super) const MAX_FOLDERS: u32 = 8;
/// The tile id of folder 0; the others' follow it.
const FIRST_FOLDER: u32 = FIRST_ID - 0x10;
/// The app id of the window that changes the home screen, which has no tile.
pub(super) const EDIT_ID: u32 = FIRST_ID - 1;
/// The tile id of one made ahead and not in use.
pub(super) const SPARE_ID: u32 = FIRST_ID - 2;
/// The most apps PengVIn adds to the phone.
pub(super) const MAX_APPS: usize = 64;

/// The tile id of folder `number`.
pub(super) fn folder_id(number: u32) -> u32 {
    FIRST_FOLDER + number
}

/// The number of the folder whose tile id is `id`.
pub(super) fn folder_number(id: u32) -> Option<u32> {
    id.checked_sub(FIRST_FOLDER).filter(|&n| n < MAX_FOLDERS)
}

/// Whether app `id` is one of PengVIn's own windows, which show the home round them.
pub(super) fn is_window(id: u32) -> bool {
    id == EDIT_ID || folder_number(id).is_some()
}

/// The home's event kinds and parameters.
pub(super) const FOCUS: u32 = 0x9847_50E7;
pub(super) const FOCUS_LOST: u32 = 0xDA4D_50F6;
pub(super) const SELECT: u32 = 0xB841_988C;
pub(super) const LAUNCH: u32 = 0xE15D_E0A1;
pub(super) const EXIT: u32 = 0xDE4D_21CB;

/// The grid list's field in the home.
pub(super) const GRID_FIELD: u64 = 0x28;

/// One record of the home's event queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Event {
    pub kind: u32,
    pub index: u32,
    pub param: u32,
}

/// The home's name pill and Select state: the focused label, its narration, whether the name
/// shows and whether Select opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Pill(pub [u32; 4]);

impl Pill {
    /// What the pill shows while one of PengVIn's apps has the focus.
    pub(super) fn of(label: u32) -> Self {
        Self([label, label, 1, 1])
    }

    /// The same for an app that cannot be opened now: the title's own words for that.
    pub(super) const LOCKED: Self = Self([0x29A9_13F4, 0xFF45_52BE, 1, 0]);

    pub(super) fn label(self) -> u32 {
        self.0[0]
    }
}

/// One of PengVIn's apps holding the focus, and the pill the title had before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Focus {
    pub app: u32,
    pub slot: u32,
    pub shown: Pill,
    pub kept: Pill,
}

/// A tile of PengVIn's that took the focus: the title layer reads the pill, then calls
/// [`Phone::focused`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Take {
    pub app: u32,
    pub slot: u32,
    pub pill: Pill,
}

/// What an event asks of the title layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Reaction {
    /// The script must not see the event: its kind becomes 0.
    pub consume: bool,
    /// The pill goes back to what the title had.
    pub restore: Option<Focus>,
    /// One of PengVIn's tiles takes the focus.
    pub take: Option<Take>,
    /// The app the player opened.
    pub launched: Option<u32>,
    /// Back, for the app that is open.
    pub back: bool,
    /// The tile of the loan gets its own id back.
    pub settle: Option<Loan>,
}

/// One of the title's apps, opened from a tile of PengVIn's: that stands for it, and the script
/// gets the two events a tile of its own would have made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Loan {
    /// The id of the tile: a folder's, or that of an app that stands for the title's.
    pub tile: u32,
    /// The title's app.
    pub app: u32,
    /// The tile's place on the grid.
    pub slot: u32,
}

/// A grid whose view was built anew has the focus on its first tile, or on the one it was to land
/// on, which the title does not always tell.
#[derive(Clone, Copy, Debug)]
struct First {
    slot: u32,
    id: u32,
    /// The tile it was to land on, and whether it did.
    land: (u32, u32),
    landed: bool,
    /// As in [`Lent`].
    shown: bool,
    reads: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Focus,
    Launch,
    /// The script has both; `away` once the home took no input since.
    Open {
        away: bool,
    },
}

#[derive(Clone, Copy, Debug)]
struct Lent {
    loan: Loan,
    step: Step,
    /// The script's last read of the queue gave it an event of ours, which it has yet to pop.
    shown: bool,
    /// Reads of the queue in this step.
    reads: u32,
}

/// What an empty read of the event queue gives the script instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Made {
    /// The tile of the loan takes the focus as the title's app; first the pill goes back.
    Focus(Loan, Option<Focus>),
    Launch,
    /// The tile `id` at `slot`, one of the title's, has the focus; first the pill goes back.
    First {
        slot: u32,
        id: u32,
        restore: Option<Focus>,
    },
    /// Nobody told where the focus is: the pill goes back.
    Lost(Focus),
    /// It is over, and its tile has the focus again; `opened` when the app was there.
    Over {
        loan: Loan,
        take: Option<Take>,
        opened: bool,
    },
}

/// Reads of the queue the script may make before it pops an event of ours.
const MOST_READS: u32 = 64;
/// Reads after a launch the script made nothing of: a second or so.
const MOST_WAITS: u32 = 60;
/// Reads after the grid was built anew in which the title tells of the focus itself.
const FOCUS_WAITS: u32 = 30;
/// The same once the focus is known to have landed.
const LANDED_WAITS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Accept {
    record: u64,
    app: u32,
    index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct App {
    pub id: u32,
    pub label: u32,
    /// It cannot be opened now.
    pub locked: bool,
    /// On the grid the title shows now.
    pub added: bool,
}

impl App {
    /// What the pill shows while it has the focus.
    fn pill(&self) -> Pill {
        match self.locked {
            true => Pill::LOCKED,
            false => Pill::of(self.label),
        }
    }
}

#[derive(Debug)]
pub(super) struct Phone {
    home: u64,
    fill_open: bool,
    apps: Vec<App>,
    /// The id of the next app: one that is gone never comes back as another.
    next: u32,
    folders: [App; MAX_FOLDERS as usize],
    /// The tile that has the focus changed and the pill does not show it yet.
    changed: bool,
    /// The tile that has the focus, by its slot and id.
    at: Option<(u32, u32)>,
    lent: Option<Lent>,
    first: Option<First>,
    focus: Option<Focus>,
    accept: Option<Accept>,
    /// The Back an open app got, by record and index: the script peeks it until it pops it.
    back: Option<(u64, u32)>,
}

impl Phone {
    pub(super) fn new() -> Self {
        Self {
            home: 0,
            fill_open: false,
            apps: Vec::new(),
            next: FIRST_ID,
            folders: std::array::from_fn(|number| App {
                id: folder_id(number as u32),
                label: 0,
                locked: false,
                added: false,
            }),
            changed: false,
            at: None,
            lent: None,
            first: None,
            focus: None,
            accept: None,
            back: None,
        }
    }

    /// Every tile of PengVIn's.
    fn tiles(&self) -> impl Iterator<Item = &App> {
        self.apps.iter().chain(&self.folders)
    }

    /// A new app with text `label`; none past [`MAX_APPS`].
    pub(super) fn add(&mut self, label: u32) -> Option<u32> {
        if self.apps.len() >= MAX_APPS {
            return None;
        }
        let id = self.next;
        self.next += 1;
        self.apps.push(App {
            id,
            label,
            locked: false,
            added: false,
        });
        Some(id)
    }

    /// App `id` is no more. Its tile stays on the grid until that is changed, and does nothing.
    pub(super) fn remove(&mut self, id: u32) {
        self.apps.retain(|a| a.id != id);
        if self.accept.is_some_and(|a| a.app == id) {
            self.accept = None;
        }
    }

    /// Tile `id` has the text `label` from now on, and is `locked` or not.
    pub(super) fn change(&mut self, id: u32, label: u32, locked: bool) {
        let mut tiles = self.apps.iter_mut().chain(&mut self.folders);
        let Some(app) = tiles.find(|a| a.id == id) else {
            return;
        };
        (app.label, app.locked) = (label, locked);
        let pill = app.pill();
        if let Some(focus) = self.focus.as_mut().filter(|f| f.app == id) {
            focus.shown = pill;
            self.changed = true;
        }
    }

    pub(super) fn home(&self) -> u64 {
        self.home
    }

    pub(super) fn app(&self, id: u32) -> Option<App> {
        self.tiles().copied().find(|a| a.id == id)
    }

    /// The home object came up at `home`. A different home has none of the apps on its grid.
    pub(super) fn registered(&mut self, home: u64) -> bool {
        if self.home == home {
            return false;
        }
        self.home = home;
        self.forget_grid();
        true
    }

    /// The script let go of `object`; true when it was the home.
    pub(super) fn unregistered(&mut self, object: u64) -> bool {
        if self.home == 0 || object != self.home.wrapping_sub(8) {
            return false;
        }
        self.home = 0;
        self.fill_open = false;
        self.forget_grid();
        true
    }

    /// The script cleared the list at `field`. When it is the grid, the grid is about to be filled
    /// again: the answer is the focus whose pill goes back.
    pub(super) fn cleared(&mut self, field: u64) -> Option<Option<Focus>> {
        if self.home == 0 || field != self.home + GRID_FIELD {
            return None;
        }
        self.fill_open = true;
        let focus = self.focus.take();
        self.forget_grid();
        Some(focus)
    }

    /// The script's fill of the grid ends: true once after the grid was cleared.
    pub(super) fn filled(&mut self) -> bool {
        std::mem::take(&mut self.fill_open) && self.home != 0
    }

    /// The grid shows the tiles `ids`; `anew` when its view was built again, which then says where
    /// the focus is: it was to land on the tile at that place. The pill stays as it is until then.
    pub(super) fn shows(&mut self, ids: &[u32], anew: Option<usize>) {
        for app in self.apps.iter_mut().chain(&mut self.folders) {
            app.added = ids.contains(&app.id);
        }
        let Some(land) = anew else { return };
        self.accept = None;
        self.at = None;
        self.first = ids.first().map(|&id| First {
            slot: 0,
            id,
            land: ids.get(land).map_or((0, id), |&id| (land as u32, id)),
            landed: false,
            shown: false,
            reads: 0,
        });
    }

    /// The focus went to the tile it was to land on.
    pub(super) fn landed(&mut self) {
        if let Some(first) = self.first.as_mut().filter(|f| !f.landed) {
            (first.slot, first.id) = first.land;
            (first.landed, first.reads) = (true, 0);
        }
    }

    /// Where the focus is, or is about to land.
    fn on(&self) -> Option<(u32, u32)> {
        self.at.or(self.first.map(|f| f.land))
    }

    /// The id of the tile that has the focus.
    pub(super) fn selected(&self) -> Option<u32> {
        self.on().map(|(_, id)| id)
    }

    /// The place on the grid of the tile that has the focus.
    pub(super) fn slot(&self) -> Option<u32> {
        self.on().map(|(slot, _)| slot)
    }

    /// The event queue read empty: the next Accept is a new tap, even in the same record. The
    /// answer is what the pill must show from now on, if that changed.
    pub(super) fn queue_empty(&mut self) -> Option<Pill> {
        self.accept = None;
        self.back = None;
        let changed = std::mem::take(&mut self.changed);
        self.focus.filter(|_| changed).map(|f| f.shown)
    }

    /// The player opens the title's app `app` from tile `tile` of PengVIn's, else from the folder
    /// that has the focus; false when that tile has none.
    pub(super) fn lend(&mut self, app: u32, tile: Option<u32>) -> bool {
        let from = match tile {
            // After an app of the title's it can have the focus with the pill not its own yet.
            Some(tile) => self.at.filter(|&(_, id)| id == tile),
            None => self.focus.map(|f| (f.slot, f.app)),
        };
        let from = from.filter(|&(_, id)| tile.is_some() || folder_number(id).is_some());
        if let Some((slot, tile)) = from.filter(|_| self.lent.is_none()) {
            self.lent = Some(Lent {
                loan: Loan { tile, app, slot },
                step: Step::Focus,
                shown: false,
                reads: 0,
            });
            return true;
        }
        false
    }

    /// Whether one of the title's apps is open from a tile of PengVIn's, or about to be.
    pub(super) fn lending(&self) -> bool {
        self.lent.is_some()
    }

    /// Gives up the loan; the answer is the one there was.
    pub(super) fn settle(&mut self) -> Option<Loan> {
        self.lent.take().map(|l| l.loan)
    }

    /// The script read the queue and found it empty; `inputs` is whether the home takes input.
    pub(super) fn make(&mut self, inputs: bool) -> Option<Made> {
        let Some(mut lent) = self.lent else {
            return self.make_first(inputs);
        };
        lent.shown = false;
        let mut made = None;
        match &mut lent.step {
            // The home waits for the folder's window to go.
            Step::Focus | Step::Launch if !inputs => {}
            Step::Focus | Step::Launch => {
                lent.reads += 1;
                if lent.reads > MOST_READS {
                    self.lent = None;
                    return Some(Made::Over {
                        loan: lent.loan,
                        take: None,
                        opened: false,
                    });
                }
                lent.shown = true;
                made = Some(if lent.step == Step::Focus {
                    Made::Focus(lent.loan, self.focus.take())
                } else {
                    Made::Launch
                });
            }
            Step::Open { away } => {
                *away |= !inputs;
                lent.reads += u32::from(!*away);
                let opened = *away;
                if inputs && (opened || lent.reads > MOST_WAITS) {
                    self.lent = None;
                    let loan = lent.loan;
                    let take = self.at.and_then(|(slot, _)| self.take(slot, loan.tile));
                    return Some(Made::Over { loan, take, opened });
                }
            }
        }
        self.lent = Some(lent);
        made
    }

    /// The focus on the tile it landed on, once the title had its time to tell of it.
    fn make_first(&mut self, inputs: bool) -> Option<Made> {
        let mut first = self.first.take()?;
        first.reads += u32::from(inputs);
        let waits = if first.landed {
            LANDED_WAITS
        } else {
            FOCUS_WAITS
        };
        first.shown = inputs && first.reads > waits;
        if first.reads > waits + MOST_READS {
            return self.focus.take().map(Made::Lost);
        }
        if first.shown && self.take(first.slot, first.id).is_some() {
            // One of PengVIn's: [`Phone::missed`] has it.
            self.at = Some((first.slot, first.id));
            return None;
        }
        self.first = Some(first);
        first.shown.then(|| Made::First {
            slot: first.slot,
            id: first.id,
            restore: self.focus.take(),
        })
    }

    /// The tile of PengVIn's that has the focus and did not take it, as when the title told of it
    /// before the home took input.
    pub(super) fn missed(&self, inputs: bool) -> Option<Take> {
        let (slot, id) = self.at.filter(|_| inputs && self.lent.is_none())?;
        if self.focus.is_some_and(|f| (f.slot, f.app) == (slot, id)) {
            return None;
        }
        self.take(slot, id)
    }

    /// The script pops an event; true when it is one of ours, which the queue does not have.
    pub(super) fn popped(&mut self) -> bool {
        if let Some(first) = self.first.filter(|f| f.shown) {
            self.first = None;
            self.at = Some((first.slot, first.id));
            return true;
        }
        let Some(lent) = self.lent.as_mut().filter(|l| l.shown) else {
            return false;
        };
        lent.shown = false;
        lent.reads = 0;
        lent.step = match lent.step {
            Step::Focus => Step::Launch,
            _ => Step::Open { away: false },
        };
        true
    }

    /// The tile `id` of ours at `slot` taking the focus, if it is on the grid.
    fn take(&self, slot: u32, id: u32) -> Option<Take> {
        let app = self.tiles().find(|a| a.added && a.id == id)?;
        Some(Take {
            app: app.id,
            slot,
            pill: app.pill(),
        })
    }

    /// What `event` does to a loan: a new focus or tap ends it, and what the lent tile makes as the
    /// title's app is its own.
    fn event_of_loan(&mut self, event: &mut Event, r: &mut Reaction) {
        let Some(lent) = &self.lent else { return };
        let tap = event.kind == SELECT && event.param == LAUNCH;
        if tap && matches!(lent.step, Step::Open { .. }) {
            // The focus did not move since: the tap is on the tile that was lent.
            r.launched = Some(lent.loan.tile);
            r.consume = true;
        } else if event.kind != FOCUS && event.kind != FOCUS_LOST && event.param != EXIT && !tap {
            return;
        }
        if event.param == lent.loan.app {
            event.param = lent.loan.tile;
        }
        r.settle = self.settle();
    }

    /// The script read `event` from its queue into `record`; `inputs` is whether the home takes
    /// input, `open` whether one of PengVIn's apps is open over it.
    pub(super) fn event(
        &mut self,
        record: u64,
        mut event: Event,
        inputs: bool,
        open: bool,
    ) -> Reaction {
        let mut r = Reaction::default();
        // The script pops this one, not one of ours it read before.
        if let Some(lent) = &mut self.lent {
            lent.shown = false;
        }
        if let Some(first) = &mut self.first {
            first.shown = false;
        }
        if event.kind == FOCUS {
            self.first = None;
        }
        if inputs && event.kind != 0 {
            self.event_of_loan(&mut event, &mut r);
            if r.launched.is_some() {
                self.accept = None;
                return r;
            }
        }
        if inputs && event.param == EXIT {
            let back = Some((record, event.index));
            if open || self.back == back {
                r.consume = true;
                r.back = std::mem::replace(&mut self.back, back) != back;
                return r;
            }
        }
        if event.kind != 0 {
            self.back = None;
        }
        if !inputs || event.param == EXIT {
            self.accept = None;
            self.moved_unseen(event);
            r.restore = self.focus.take();
            return r;
        }
        if event.kind == SELECT && event.param == LAUNCH {
            let ours = self
                .focus
                .filter(|_| self.first.is_none())
                .and_then(|f| self.tiles().find(|a| a.added && a.id == f.app));
            let Some(app) = ours.map(|a| a.id) else {
                self.accept = None;
                // The script would open what had the focus before the grid was built anew, or before
                // an app that is gone.
                r.consume = open || self.first.is_some() || self.focus.is_some();
                return r;
            };
            r.consume = true;
            let tap = Accept {
                record,
                app,
                index: event.index,
            };
            // The script peeks one record again and again until it pops it: one tap.
            if self.accept != Some(tap) {
                self.accept = Some(tap);
                r.launched = Some(app);
            }
            return r;
        }
        if event.kind == 0 {
            return r;
        }
        let same_tile = event.kind == FOCUS
            && self.focus.is_some_and(|f| {
                f.slot == event.index
                    && f.app == event.param
                    && self.accept.is_some_and(|a| a.app == f.app)
            });
        if !same_tile {
            self.accept = None;
        }
        match event.kind {
            FOCUS_LOST => {
                if self.at == Some((event.index, event.param)) {
                    self.at = None;
                }
                if self
                    .focus
                    .is_some_and(|f| f.slot == event.index && f.app == event.param)
                {
                    r.restore = self.focus.take();
                }
            }
            FOCUS => {
                r.restore = self.focus.take();
                self.at = Some((event.index, event.param));
                r.take = self.take(event.index, event.param);
            }
            _ => {}
        }
        r
    }

    /// Where the focus is after `event`, which came while the home took no input or closes it.
    fn moved_unseen(&mut self, event: Event) {
        let id = match self.lent {
            Some(Lent { loan, .. }) if loan.app == event.param => loan.tile,
            _ => event.param,
        };
        match event.kind {
            _ if event.param == EXIT => self.at = None,
            FOCUS => self.at = Some((event.index, id)),
            FOCUS_LOST if self.at == Some((event.index, id)) => self.at = None,
            _ => {}
        }
    }

    /// `take` holds the focus; `kept` is the pill now, which is the title's when none held it.
    pub(super) fn focused(&mut self, take: Take, kept: Pill) -> Focus {
        let focus = Focus {
            app: take.app,
            slot: take.slot,
            shown: take.pill,
            kept: self.focus.map_or(kept, |f| f.kept),
        };
        self.focus = Some(focus);
        focus
    }

    pub(super) fn focus(&self) -> Option<Focus> {
        self.focus
    }

    /// Whether the focus is about to land on a tile, with the pill as it was before.
    pub(super) fn lands(&self) -> bool {
        self.first.is_some()
    }

    /// The script wrote pill field `which` as `value`
    /// while one of PengVIn's apps has the focus: that is what goes back later. The answer is what
    /// the pill must show, if it differs.
    pub(super) fn script_wrote(&mut self, which: usize, value: u32) -> Option<u32> {
        let focus = self.focus.as_mut()?;
        *focus.kept.0.get_mut(which)? = value;
        let shown = focus.shown.0[which];
        (value != shown).then_some(shown)
    }

    fn forget_grid(&mut self) {
        self.focus = None;
        self.accept = None;
        self.at = None;
        self.lent = None;
        self.first = None;
        for app in self.apps.iter_mut().chain(&mut self.folders) {
            app.added = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: u64 = 0x1000_0008;
    const LABEL: u32 = 0x5065_0000;
    const FOLDER: u32 = 0x5065_00FF;
    fn ev(kind: u32, index: u32, param: u32) -> Event {
        Event { kind, index, param }
    }

    /// A phone with one app on the grid of `HOME`.
    fn landed() -> (Phone, u32) {
        let mut phone = Phone::new();
        let id = phone.add(LABEL).unwrap();
        phone.registered(HOME);
        phone.cleared(HOME + GRID_FIELD);
        assert!(phone.filled());
        phone.shows(&[0x1234, id], None);
        (phone, id)
    }

    fn focused(phone: &mut Phone, id: u32, slot: u32) -> Focus {
        let r = phone.event(0x50, ev(FOCUS, slot, id), true, false);
        let take = r.take.expect("the tile takes the focus");
        phone.focused(take, Pill([7, 8, 0, 0]))
    }

    #[test]
    fn a_fill_ends_once_after_a_clear_of_the_grid() {
        let mut phone = Phone::new();
        let id = phone.add(LABEL).unwrap();
        assert!(!phone.filled(), "no home yet");
        phone.registered(HOME);
        assert!(!phone.filled(), "no fill open");
        assert_eq!(phone.cleared(HOME + 0x50), None, "another list of the home");
        assert!(!phone.filled());
        assert_eq!(phone.cleared(HOME + GRID_FIELD), Some(None));
        assert!(phone.filled());
        assert!(!phone.filled(), "the window closes once");
        phone.shows(&[id], None);
        phone.cleared(HOME + GRID_FIELD);
        assert!(!phone.app(id).unwrap().added, "a clear takes ours off too");
        assert!(phone.filled());
    }

    #[test]
    fn a_new_home_or_its_unregister_takes_the_apps_off() {
        for (case, change) in [
            (
                "another home",
                (|p: &mut Phone| assert!(p.registered(HOME + 0x100))) as fn(&mut Phone),
            ),
            ("unregistered", |p: &mut Phone| {
                assert!(p.unregistered(HOME - 8))
            }),
        ] {
            let (mut phone, id) = landed();
            focused(&mut phone, id, 14);
            assert!(
                !phone.registered(HOME),
                "{case}: the same home again changes nothing"
            );
            assert!(phone.focus().is_some(), "{case}");
            change(&mut phone);
            assert!(!phone.app(id).unwrap().added, "{case}");
            assert_eq!(phone.focus(), None, "{case}");
        }
        let (mut phone, _) = landed();
        assert!(
            !phone.unregistered(HOME),
            "the object, not its fields, is unregistered"
        );
    }

    #[test]
    fn a_tap_on_a_tile_of_ours_launches_it_once() {
        let (mut phone, id) = landed();
        focused(&mut phone, id, 14);
        let tap = ev(SELECT, 3, LAUNCH);
        let first = phone.event(0x90, tap, true, false);
        assert_eq!((first.consume, first.launched), (true, Some(id)));
        let again = phone.event(0x90, tap, true, false);
        assert_eq!(
            (again.consume, again.launched),
            (true, None),
            "the same record peeked again"
        );
        phone.queue_empty();
        assert_eq!(
            phone.event(0x90, tap, true, false).launched,
            Some(id),
            "a new tap after the queue ran dry"
        );
        assert_eq!(
            phone
                .event(0x90, ev(SELECT, 4, LAUNCH), true, false)
                .launched,
            Some(id),
            "another input"
        );
    }

    #[test]
    fn events_away_from_our_tiles_go_on_to_the_script() {
        let cases: [(&str, bool, Event); 4] = [
            ("a stock tile is selected", false, ev(SELECT, 0, LAUNCH)),
            ("a stock tile takes the focus", false, ev(FOCUS, 2, 0x1234)),
            ("another kind", false, ev(0x77, 0, 0)),
            ("a consumed record", true, ev(0, 0, 0)),
        ];
        for (case, ours, event) in cases {
            let (mut phone, id) = landed();
            if ours {
                focused(&mut phone, id, 14);
            }
            let r = phone.event(0x90, event, true, false);
            assert!(
                !r.consume && r.launched.is_none() && r.take.is_none(),
                "{case}: {r:?}"
            );
        }
    }

    #[test]
    fn our_focus_ends_and_its_pill_goes_back() {
        let lost = |phone: &mut Phone, id| phone.event(0x90, ev(FOCUS_LOST, 14, id), true, false);
        type Tap = fn(&mut Phone, u32) -> Reaction;
        let cases: [(&str, Tap, bool); 6] = [
            ("its focus is lost", lost, true),
            (
                "a stale loss",
                |p, id| p.event(0x90, ev(FOCUS_LOST, 3, id), true, false),
                false,
            ),
            (
                "another tile takes the focus",
                |p, _| p.event(0x90, ev(FOCUS, 2, 0x1234), true, false),
                true,
            ),
            (
                "Back",
                |p, _| p.event(0x90, ev(0x55, 0, EXIT), true, false),
                true,
            ),
            (
                "the home stops taking input",
                |p, _| p.event(0x90, ev(FOCUS, 2, 0x1234), false, false),
                true,
            ),
            (
                "the grid is cleared",
                |p, _| Reaction {
                    restore: p.cleared(HOME + GRID_FIELD).flatten(),
                    ..Default::default()
                },
                true,
            ),
        ];
        for (case, change, restores) in cases {
            let (mut phone, id) = landed();
            let focus = focused(&mut phone, id, 14);
            assert_eq!(focus.shown, Pill::of(LABEL), "{case}");
            let r = change(&mut phone, id);
            assert_eq!(r.restore, restores.then_some(focus), "{case}");
            assert_eq!(phone.focus().is_none(), restores, "{case}");
            assert!(r.launched.is_none(), "{case}");
        }
    }

    #[test]
    fn a_tap_after_our_focus_ended_opens_nothing() {
        let (mut phone, id) = landed();
        focused(&mut phone, id, 14);
        phone.event(0x90, ev(0x55, 0, EXIT), true, false);
        let r = phone.event(0x90, ev(SELECT, 0, LAUNCH), true, false);
        assert_eq!((r.consume, r.launched), (false, None));
    }

    #[test]
    fn the_script_writing_the_pill_keeps_its_value_for_later() {
        let (mut phone, id) = landed();
        assert_eq!(
            phone.script_wrote(0, 99),
            None,
            "no focus of ours: the script's own pill"
        );
        focused(&mut phone, id, 14);
        for (which, value, wanted) in [
            (0, 99, Some(LABEL)),
            (1, LABEL, None),
            (2, 0, Some(1)),
            (3, 1, None),
            (4, 5, None),
        ] {
            assert_eq!(phone.script_wrote(which, value), wanted, "field {which}");
        }
        let kept = phone.focus().unwrap().kept;
        assert_eq!(kept, Pill([99, LABEL, 0, 1]));
    }

    #[test]
    fn no_more_than_the_most_apps() {
        let mut phone = Phone::new();
        let ids: Vec<_> = (0..MAX_APPS)
            .map(|i| phone.add(i as u32).unwrap())
            .collect();
        assert_eq!(ids.len(), MAX_APPS);
        assert!(ids.windows(2).all(|w| w[0] != w[1]));
        assert_eq!(phone.add(0), None);
        phone.remove(ids[3]);
        let new = phone.add(0);
        assert!(new.is_some_and(|new| !ids.contains(&new)), "{new:x?}");
    }

    #[test]
    fn an_app_that_is_locked_or_gone_says_so_where_it_has_the_focus() {
        let mut phone = with_folder(FIRST_ID);
        phone.change(FIRST_ID, LABEL, true);
        assert_eq!(phone.queue_empty(), Some(Pill::LOCKED));
        let tap = ev(SELECT, 14, LAUNCH);
        let r = phone.event(0x70, tap, true, false);
        assert_eq!((r.consume, r.launched), (true, Some(FIRST_ID)));
        phone.queue_empty();
        phone.remove(FIRST_ID);
        let r = phone.event(0x70, tap, true, false);
        assert_eq!((r.consume, r.launched), (true, None), "the title's neither");
        let r = phone.event(0x70, ev(FOCUS, 14, FIRST_ID), true, false);
        assert_eq!(r.take, None);
        assert!(r.restore.is_some());
    }

    #[test]
    fn a_title_s_app_opens_from_an_app_that_stands_for_it() {
        let loan = Loan {
            tile: FIRST_ID,
            ..LOAN
        };
        let mut phone = with_folder(FIRST_ID);
        assert!(!phone.lend(STOCK, Some(loan.tile + 1)), "not the tile");
        assert!(phone.lend(STOCK, Some(loan.tile)));
        assert!(matches!(phone.make(true), Some(Made::Focus(l, Some(_))) if l == loan));
        assert!(phone.popped());
        assert_eq!(phone.make(true), Some(Made::Launch));
        assert!(phone.popped());
        // Back on the home, a tap comes before the tile has the focus again: it opens it once more.
        let r = phone.event(0x70, ev(SELECT, 14, LAUNCH), true, false);
        assert_eq!((r.launched, r.settle), (Some(loan.tile), Some(loan)));
        assert!(phone.lend(STOCK, Some(loan.tile)));
    }

    #[test]
    fn back_goes_to_an_open_app_once_and_the_script_never_sees_it() {
        let (mut phone, id) = landed();
        focused(&mut phone, id, 12);
        let exit = ev(SELECT, 12, EXIT);
        let back = Reaction {
            consume: true,
            back: true,
            ..Reaction::default()
        };
        assert_eq!(phone.event(0x50, exit, true, true), back);
        let again = Reaction {
            back: false,
            ..back
        };
        assert_eq!(phone.event(0x50, exit, true, true), again, "peeked again");
        assert_eq!(
            phone.event(0x50, exit, true, false),
            again,
            "and after the app closed"
        );
        assert!(phone.focus().is_some(), "its tile keeps the focus");
        phone.queue_empty();
        let left = phone.event(0x50, exit, true, false);
        assert!(!left.consume && !left.back && left.restore.is_some());
    }

    #[test]
    fn a_new_name_of_a_folder_shows_at_once_where_it_has_the_focus() {
        const NEW: u32 = FOLDER + 1;
        for (id, want) in [(folder_id(2), Some(Pill::of(NEW))), (FIRST_ID, None)] {
            let mut phone = with_folder(id);
            assert_eq!(phone.queue_empty(), None, "{id:#x}: no new name");
            phone.change(folder_id(2), NEW, false);
            assert_eq!(phone.queue_empty(), want, "{id:#x}");
            assert_eq!(phone.queue_empty(), None, "{id:#x}: once");
            let shown = focused(&mut phone, folder_id(2), 15).shown;
            assert_eq!(shown, Pill::of(NEW), "{id:#x}: when it has the focus again");
        }
    }

    /// A phone with one app and folder 2 on the grid, whose tile `focus` has the focus.
    fn with_folder(focus: u32) -> Phone {
        let mut phone = Phone::new();
        phone.add(LABEL);
        phone.change(folder_id(2), FOLDER, false);
        phone.registered(HOME);
        phone.shows(&[FIRST_ID, folder_id(2)], None);
        focused(&mut phone, focus, 14);
        phone
    }

    #[test]
    fn a_grid_built_anew_keeps_the_pill_until_the_focus_lands() {
        for (anew, to) in [(None, FIRST_ID), (Some(0), folder_id(2)), (Some(1), STOCK)] {
            let mut phone = with_folder(FIRST_ID);
            let focus = phone.focus();
            phone.shows(&[folder_id(2), STOCK], anew);
            assert_eq!((phone.focus(), phone.selected()), (focus, Some(to)));
            assert_eq!(phone.lands(), anew.is_some(), "{anew:?}");
            assert!(!phone.app(FIRST_ID).unwrap().added, "{anew:?}");
        }
    }

    const STOCK: u32 = 0xDE4C_1007;
    const LOAN: Loan = Loan {
        tile: FIRST_FOLDER + 2,
        app: STOCK,
        slot: 14,
    };

    /// A phone that opened the title's app `STOCK` from folder 2.
    fn lent() -> Phone {
        let mut phone = with_folder(LOAN.tile);
        let focus = phone.focus();
        assert!(phone.lend(STOCK, None));
        assert!(!phone.lend(STOCK, None), "one at a time");
        assert_eq!(phone.make(false), None, "the home takes no input yet");
        assert!(!phone.popped(), "nothing of ours was read");
        assert_eq!(phone.make(true), Some(Made::Focus(LOAN, focus)));
        assert_eq!(
            phone.make(true),
            Some(Made::Focus(LOAN, None)),
            "read again"
        );
        assert!(phone.popped());
        assert!(!phone.popped(), "the next pop is the title's");
        assert_eq!(phone.make(true), Some(Made::Launch));
        assert!(phone.popped());
        phone
    }

    #[test]
    fn a_title_s_app_opens_from_a_folder_which_then_has_the_focus_again() {
        let back = |opened| {
            let take = Some(Take {
                app: LOAN.tile,
                slot: 14,
                pill: Pill::of(FOLDER),
            });
            Some(Made::Over {
                loan: LOAN,
                take,
                opened,
            })
        };
        let mut phone = lent();
        assert_eq!(phone.make(true), None, "the home is still up");
        assert_eq!(phone.make(false), None);
        assert!(phone.lending());
        assert_eq!(phone.make(true), back(true));
        assert!(!phone.lending());

        let mut refused = lent();
        let made: Vec<_> = (0..=MOST_WAITS)
            .filter_map(|_| refused.make(true))
            .collect();
        assert_eq!(Some(made[0]), back(false), "the script opened nothing");

        let mut phone = with_folder(FIRST_ID);
        assert!(!phone.lend(STOCK, None), "no folder has the focus");
    }

    #[test]
    fn a_script_that_never_pops_is_not_fed_for_ever() {
        let mut phone = with_folder(LOAN.tile);
        phone.lend(STOCK, None);
        let last = (0..=MOST_READS).map(|_| phone.make(true)).last();
        assert_eq!(
            last,
            Some(Some(Made::Over {
                loan: LOAN,
                take: None,
                opened: false
            }))
        );
        assert_eq!(phone.make(true), None);
        assert!(!phone.popped());
    }

    #[test]
    fn events_while_a_title_s_app_is_open_from_a_folder() {
        // The event; whether the loan ends, the folder opens and the folder takes the focus.
        let cases = [
            ("a tap", ev(SELECT, 3, LAUNCH), true, true, false),
            (
                "the folder as the app",
                ev(FOCUS, 14, STOCK),
                true,
                false,
                true,
            ),
            ("another tile", ev(FOCUS, 2, 0x1234), true, false, false),
            ("back", ev(SELECT, 14, EXIT), true, false, false),
            ("another kind", ev(0x77, 0, 0), false, false, false),
        ];
        for (name, event, ends, opens, takes) in cases {
            let mut phone = lent();
            let r = phone.event(0x90, event, true, false);
            assert_eq!(r.settle, ends.then_some(LOAN), "{name}");
            assert_eq!(phone.lending(), !ends, "{name}");
            assert_eq!(r.launched, opens.then_some(LOAN.tile), "{name}");
            assert_eq!(r.take.map(|t| t.app), takes.then_some(LOAN.tile), "{name}");
            let mut app = lent();
            let r = app.event(0x90, event, false, false);
            assert_eq!(r.settle, None, "{name}: for the app's own screen");
        }
        let mut phone = lent();
        phone.cleared(HOME + GRID_FIELD);
        assert!(!phone.lending(), "a new grid has no tile lent");
    }

    #[test]
    fn a_folder_s_tile_opens_like_an_app_s() {
        let mut phone = Phone::new();
        phone.change(folder_id(1), FOLDER, false);
        phone.registered(HOME);
        let id = folder_id(1);
        let before = phone.event(0x50, ev(FOCUS, 15, id), true, false);
        assert_eq!(before.take, None, "it is not on the grid");
        phone.shows(&[id], None);
        let focus = focused(&mut phone, id, 15);
        assert_eq!(focus.shown.label(), FOLDER);
        let tap = phone.event(0x90, ev(SELECT, 15, LAUNCH), true, false);
        assert_eq!(tap.launched, Some(id));
        assert_eq!(folder_number(id), Some(1));
        for other in [EDIT_ID, SPARE_ID, FIRST_ID, STOCK] {
            assert_eq!(folder_number(other), None, "{other:#x}");
        }
    }

    #[test]
    fn the_focus_is_where_it_landed_when_the_title_does_not_tell() {
        // Whether it was seen to land on the second tile, or is on the first.
        for (lands, waits) in [(false, FOCUS_WAITS), (true, LANDED_WAITS)] {
            let slot = u32::from(lands);
            let built = |on_ours: bool| {
                let mut phone = with_folder(folder_id(2));
                let ids = match on_ours == lands {
                    true => [STOCK, FIRST_ID],
                    false => [FIRST_ID, STOCK],
                };
                phone.shows(&ids, Some(1));
                let tap = phone.event(0x90, ev(SELECT, 1, LAUNCH), true, false);
                assert!(tap.consume && tap.launched.is_none(), "nothing is opened");
                // It says so each frame.
                for _ in 0..waits {
                    if lands {
                        phone.landed();
                    }
                    assert_eq!(phone.missed(true), None);
                }
                phone
            };
            let before = with_folder(folder_id(2)).focus();
            let first = |restore| {
                Some(Made::First {
                    slot,
                    id: STOCK,
                    restore,
                })
            };
            let mut stock = built(false);
            for _ in 0..waits {
                assert_eq!(stock.make(true), None, "the title may tell of it yet");
            }
            assert_eq!(stock.make(false), None, "the home takes no input");
            assert_eq!(stock.make(true), first(before));
            assert_eq!(stock.make(true), first(None), "read again");
            assert!(stock.popped());
            assert_eq!((stock.make(true), stock.popped()), (None, false), "once");
            assert_eq!((stock.selected(), stock.slot()), (Some(STOCK), Some(slot)));

            let mut ours = built(true);
            assert!((0..=waits).all(|_| ours.make(true).is_none()));
            assert!(!ours.popped());
            let take = ours.missed(true).expect("it has the focus");
            assert_eq!((take.slot, take.app), (slot, FIRST_ID));
            let now = Pill::of(FOLDER);
            assert_eq!(ours.focused(take, now).kept, before.unwrap().kept);
            assert_eq!(ours.missed(true), None);

            // The script never asks what it is.
            let mut lost = with_folder(FIRST_ID);
            lost.shows(&[STOCK, STOCK], Some(1));
            let made = (0..FOCUS_WAITS + MOST_READS + 2).filter_map(|_| lost.make(true));
            let restored = made.filter(|m| {
                matches!(
                    m,
                    Made::First {
                        restore: Some(_),
                        ..
                    } | Made::Lost(_)
                )
            });
            assert_eq!(restored.count(), 1);
            assert!(!lost.lands());

            let mut told = with_folder(FIRST_ID);
            told.shows(&[STOCK, FIRST_ID], Some(0));
            told.event(0x90, ev(FOCUS, 1, FIRST_ID), true, false);
            assert!((0..2 * FOCUS_WAITS).all(|_| told.make(true).is_none()));
        }
    }

    #[test]
    fn a_focus_told_before_the_home_takes_input_is_taken_then() {
        let folder = folder_id(2);
        let cases = [
            ("the last one told", None, Some(folder)),
            ("lost again", Some(ev(FOCUS_LOST, 14, folder)), None),
            (
                "one of the title's after it",
                Some(ev(FOCUS, 1, STOCK)),
                None,
            ),
            ("the phone put away", Some(ev(SELECT, 14, EXIT)), None),
        ];
        for (name, then, want) in cases {
            let mut phone = with_folder(FIRST_ID);
            phone.event(0x90, ev(FOCUS, 14, folder), false, false);
            if let Some(event) = then {
                phone.event(0x90, event, false, false);
            }
            assert_eq!(phone.missed(false), None, "{name}");
            assert_eq!(phone.missed(true).map(|t| t.app), want, "{name}");
        }
    }

    #[test]
    fn the_script_pops_the_event_it_read_last() {
        for inputs in [true, false] {
            let mut phone = with_folder(LOAN.tile);
            phone.lend(STOCK, None);
            phone.make(true);
            phone.event(0x90, ev(0x77, 0, 0), inputs, false);
            assert!(!phone.popped(), "{inputs}: the title's own");
        }
    }
}
