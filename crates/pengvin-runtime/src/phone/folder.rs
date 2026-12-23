//! PengVIn's windows on the phone: a folder with its apps and the pages that set it up, and the
//! one that changes the home screen. One app draws them all; which is open is what differs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use super::backgrounds::{self, Behind};
use super::draw;
use super::layout::Tile;
use super::lock;
use super::penguins::{COLORS, Look, PENGUINS};
use super::places::{Background, Place, Setup, USUAL_NAME, View};
use super::state::{MAX_FOLDERS, folder_number};
use super::{ACCEPT, App, BACK, DOWN, FIRST, Icon, LEFT, RIGHT, SCREEN, SECOND, UP, Why, files};

/// The longest name.
pub(super) const MOST_NAME: u32 = 24;
pub(super) const COLUMNS: usize = 3;
/// The rows that show at once.
pub(super) const APP_ROWS: usize = 3;
pub(super) const PICTURE_ROWS: usize = 2;
/// The icon page's colors and penguins across.
pub(super) const SWATCHES: usize = 6;
pub(super) const BIRDS: usize = 4;

/// The settings' rows.
const NAME_ROW: usize = 0;
const ICON_ROW: usize = 1;
const BACKGROUND_ROW: usize = 2;
/// Makes the folder when it is new, else takes it away.
const LAST_ROW: usize = 3;

/// The number of the folder the player is making, which no other has.
pub(super) const NEW: u32 = MAX_FOLDERS;

/// How far a press moves a picture, in percent of the way, and zooms it, in percent.
const STEP: i32 = 5;
const ZOOM: i32 = 20;
/// The windows kept drawn without what is in them, and the folders that are made ready.
const MOST_KEPT: usize = 4;
const READY: usize = 3;

/// The picture of an app in a folder.
#[derive(Clone)]
pub(super) enum Picture {
    None,
    Own(Arc<Icon>),
    /// The title's, by its key.
    Title(u64),
}

/// An app in a folder.
#[derive(Clone)]
pub(super) struct Entry {
    pub app: Tile,
    pub name: String,
    pub icon: Picture,
    /// Whether it can be opened now.
    pub enabled: bool,
}

/// What is selected in a grid, and the first row that shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Spot {
    pub at: usize,
    pub top: usize,
}

impl Spot {
    /// `press` among `count` things, `rows` rows of which show at once.
    fn moved(self, press: u8, count: usize, rows: usize) -> Self {
        let last = count.saturating_sub(1);
        let row = self.at / COLUMNS;
        let at = match press {
            LEFT => self.at.saturating_sub(1),
            RIGHT => self.at + 1,
            UP if row > 0 => self.at - COLUMNS,
            // The last row can be short: down goes to its end.
            DOWN if row < last / COLUMNS => self.at + COLUMNS,
            _ => self.at,
        }
        .min(last);
        let row = at / COLUMNS;
        Self {
            at,
            top: self.top.clamp((row + 1).saturating_sub(rows), row),
        }
    }
}

/// `press` from `at` on the icon page: rows of colors, then wider ones of penguins.
fn moved_on_icons(at: usize, press: u8) -> usize {
    let colors = COLORS.len();
    let last = colors + PENGUINS.len() - 1;
    // The nearest of `to` columns to column `column` of `from`.
    let across = |column: usize, from: usize, to: usize| (2 * column + 1) * to / (2 * from);
    match press {
        LEFT => at.saturating_sub(1),
        RIGHT => (at + 1).min(last),
        UP if at < colors => at.checked_sub(SWATCHES).unwrap_or(at),
        UP if at < colors + BIRDS => colors - SWATCHES + across(at - colors, BIRDS, SWATCHES),
        UP => at - BIRDS,
        DOWN if at + SWATCHES < colors => at + SWATCHES,
        DOWN if at < colors => colors + across(at % SWATCHES, SWATCHES, BIRDS),
        DOWN if at + BIRDS <= last => at + BIRDS,
        _ => at,
    }
}

/// `press` from row `at` of `count`.
fn moved_on_rows(at: usize, press: u8, count: usize) -> usize {
    match press {
        UP | LEFT => at.saturating_sub(1),
        DOWN | RIGHT => (at + 1).min(count.saturating_sub(1)),
        _ => at,
    }
}

/// What a background is behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Of {
    Folder(u32),
    /// The phone's home screen.
    Phone,
}

/// Whether an app can go to a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Free,
    Here,
    Full,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub place: Place,
    pub name: String,
    pub state: State,
}

/// The tile the window that changes the home screen was opened on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum On {
    Nothing,
    App(Tile, String),
    Folder(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Page {
    /// A folder's apps.
    Apps(u32),
    Settings {
        folder: u32,
        row: usize,
    },
    /// What is selected: a color, or past them a penguin.
    Icon {
        folder: u32,
        at: usize,
    },
    Backgrounds {
        of: Of,
        spot: Spot,
    },
    /// Which part of the background shows.
    Position {
        of: Of,
        background: Background,
        view: View,
    },
    /// Where an app goes.
    Move {
        app: Tile,
        name: String,
        targets: Vec<Target>,
        at: usize,
    },
    /// What to do on the home screen.
    Home {
        on: On,
        row: usize,
    },
}

impl Page {
    fn folder(&self) -> Option<u32> {
        match *self {
            Page::Apps(folder)
            | Page::Settings { folder, .. }
            | Page::Icon { folder, .. }
            | Page::Backgrounds {
                of: Of::Folder(folder),
                ..
            }
            | Page::Position {
                of: Of::Folder(folder),
                ..
            }
            | Page::Home {
                on: On::Folder(folder),
                ..
            } => Some(folder),
            _ => None,
        }
    }
}

/// What a press asks for beyond the picture.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Act {
    Nothing,
    Open(Tile),
    Rename(u32),
    Wear(u32, Look),
    /// The player's pictures may have changed.
    Look,
    Choose(Of, Background, View),
    /// Asks where the app is to go.
    Ask(Tile),
    Put(Tile, Place),
    /// Asks how a new folder for the app is to be.
    Start(Tile),
    Create(Tile, Setup),
    Remove(u32),
}

/// A folder as its window shows it.
#[derive(Clone)]
pub(super) struct Window {
    pub number: u32,
    pub name: String,
    pub setup: Setup,
    pub entries: Vec<Entry>,
    /// The app selected, kept from one opening to the next.
    pub spot: Spot,
    /// The settings button is selected rather than an app.
    pub gear: bool,
}

impl Window {
    pub(super) fn new(number: u32, name: String, setup: Setup, entries: Vec<Entry>) -> Self {
        Self {
            number,
            name,
            setup,
            entries,
            spot: Spot::default(),
            gear: false,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Inside {
    pub folders: Vec<Window>,
    /// The folder the player is making and the app it is for: there is none until it is created.
    new: Option<(Tile, Window)>,
    /// The page that shows is the last; Back goes to the one before.
    pages: Vec<Page>,
    /// The title's backgrounds and the player's pictures, by their names.
    pub titles: Vec<String>,
    pub files: Vec<String>,
    /// The key of the title's own picture on the phone's home screen, and the player's over it.
    pub title: Option<u64>,
    pub phone: Option<(String, View)>,
}

impl Inside {
    pub(super) fn page(&self) -> Option<&Page> {
        self.pages.last()
    }

    pub(super) fn folder(&self, number: u32) -> Option<&Window> {
        let new = self.new.iter().map(|(_, folder)| folder);
        self.folders.iter().chain(new).find(|f| f.number == number)
    }

    /// Background `at` of the page that has them: what there is without a picture, then the
    /// player's pictures and the title's. The phone's own Settings offer the title's for it.
    pub(super) fn background(&self, of: Of, at: usize) -> Option<Background> {
        let first: &[Background] = match of {
            Of::Folder(_) => &[Background::Plain, Background::Phone],
            Of::Phone => &[Background::Phone],
        };
        if let Some(background) = first.get(at) {
            return Some(background.clone());
        }
        let at = at - first.len();
        if let Some(name) = self.files.get(at) {
            return Some(Background::File(name.clone()));
        }
        let titles = self.titles.get(at - self.files.len());
        let title = titles.filter(|_| of != Of::Phone);
        title.map(|name| Background::Title(name.clone()))
    }

    pub(super) fn backgrounds(&self, of: Of) -> usize {
        match of {
            Of::Folder(_) => 2 + self.files.len() + self.titles.len(),
            Of::Phone => 1 + self.files.len(),
        }
    }

    /// The background there is, and the part of it that shows.
    pub(super) fn chosen(&self, of: Of) -> (Background, View) {
        match of {
            Of::Folder(number) => {
                let setup = self.folder(number).map(|f| &f.setup);
                setup.map_or_else(Default::default, |s| (s.background.clone(), s.view))
            }
            Of::Phone => self
                .phone
                .clone()
                .map_or_else(Default::default, |(name, view)| {
                    (Background::File(name), view)
                }),
        }
    }

    /// Where the picture of `background` is, if it has one.
    pub(super) fn behind(&self, background: &Background) -> Option<Behind> {
        match background {
            Background::Plain => None,
            Background::Phone => match &self.phone {
                Some((name, _)) => Some(Behind::File(name.clone())),
                None => self.title.filter(|&key| key != 0).map(Behind::Title),
            },
            Background::Title(name) => Some(Behind::Title(backgrounds::key_of(name))),
            Background::File(name) => Some(Behind::File(name.clone())),
        }
    }

    /// What is behind the page that shows, and whether it is the whole screen rather than a window.
    fn ground(&self) -> Ground {
        let page = self.page();
        // The home screen's own pages are plain, whatever they were opened on.
        let folder = page.filter(|p| !matches!(p, Page::Home { .. }));
        let folder = folder.and_then(Page::folder);
        let of = |background: &Background, view: View| {
            self.behind(background).map(|behind| (behind, view))
        };
        match page {
            Some(Page::Position {
                of: whose,
                background,
                view,
            }) => Ground {
                picture: of(background, *view),
                whole: *whose == Of::Phone,
            },
            _ => Ground {
                picture: folder.and_then(|number| {
                    let (background, view) = self.chosen(Of::Folder(number));
                    of(&background, view)
                }),
                whole: false,
            },
        }
    }

    fn back(&mut self) {
        if let Some(Page::Settings { folder: NEW, .. }) = self.pages.pop() {
            self.new = None;
        }
    }

    /// The player sets up a folder for `app`, which has the icon `icon` at first.
    fn start(&mut self, app: Tile, icon: Look) {
        let setup = Setup {
            icon,
            ..Setup::default()
        };
        self.new = Some((app, Window::new(NEW, USUAL_NAME.into(), setup, Vec::new())));
        self.pages.push(Page::Settings {
            folder: NEW,
            row: NAME_ROW,
        });
    }

    fn open_backgrounds(&mut self, of: Of) -> Act {
        let spot = self.spot_of(of);
        self.pages.push(Page::Backgrounds { of, spot });
        Act::Look
    }

    /// Where the background there is comes among those to choose from.
    fn spot_of(&self, of: Of) -> Spot {
        let (now, _) = self.chosen(of);
        let count = self.backgrounds(of);
        let at = (0..count).find(|&i| self.background(of, i).as_ref() == Some(&now));
        let spot = Spot {
            at: at.unwrap_or(0),
            top: 0,
        };
        spot.moved(0, count, PICTURE_ROWS)
    }

    /// The player's pictures are `files` now: a page that offers them starts over.
    fn set_files(&mut self, files: Vec<String>) {
        if self.files == files {
            return;
        }
        self.files = files;
        if let Some(&Page::Backgrounds { of, .. }) = self.page() {
            let now = self.spot_of(of);
            if let Some(Page::Backgrounds { spot, .. }) = self.pages.last_mut() {
                *spot = now;
            }
        }
    }

    fn press(&mut self, press: u8) -> Act {
        let Some(page) = self.pages.last_mut() else {
            return Act::Nothing;
        };
        if press == BACK {
            self.back();
            return Act::Nothing;
        }
        match page {
            Page::Apps(folder) => {
                let folder = *folder;
                return self.press_apps(folder, press);
            }
            Page::Settings { folder, row } => {
                let folder = *folder;
                if press != ACCEPT {
                    *row = moved_on_rows(*row, press, LAST_ROW + 1);
                    return Act::Nothing;
                }
                match *row {
                    NAME_ROW => return Act::Rename(folder),
                    ICON_ROW => {
                        let look = self.folder(folder).map(|f| f.setup.icon);
                        let at = COLORS.len() + look.unwrap_or_default().penguin;
                        self.pages.push(Page::Icon { folder, at });
                    }
                    BACKGROUND_ROW => return self.open_backgrounds(Of::Folder(folder)),
                    _ if folder == NEW => {
                        let new = self.new.as_ref();
                        return new.map_or(Act::Nothing, |(app, folder)| {
                            Act::Create(*app, folder.setup.clone())
                        });
                    }
                    _ => return Act::Remove(folder),
                }
            }
            Page::Icon { folder, at } => {
                if press != ACCEPT {
                    *at = moved_on_icons(*at, press);
                    return Act::Nothing;
                }
                let (folder, at) = (*folder, *at);
                let mut look = self
                    .folder(folder)
                    .map_or(Look::default(), |f| f.setup.icon);
                match at.checked_sub(COLORS.len()) {
                    Some(penguin) => look.penguin = penguin,
                    None => look.color = at,
                }
                return Act::Wear(folder, look);
            }
            Page::Backgrounds { of, spot } => {
                let (of, now) = (*of, *spot);
                if press != ACCEPT {
                    let moved = now.moved(press, self.backgrounds(of), PICTURE_ROWS);
                    if let Some(Page::Backgrounds { spot, .. }) = self.pages.last_mut() {
                        *spot = moved;
                    }
                    return Act::Nothing;
                }
                let Some(background) = self.background(of, now.at) else {
                    return Act::Nothing;
                };
                let (had, view) = self.chosen(of);
                let plain = match of {
                    Of::Folder(_) => Background::Plain,
                    Of::Phone => Background::Phone,
                };
                if background == plain {
                    self.back();
                    return Act::Choose(of, background, View::default());
                }
                self.pages.push(Page::Position {
                    of,
                    view: if had == background {
                        view
                    } else {
                        View::default()
                    },
                    background,
                });
            }
            Page::Position {
                of,
                background,
                view,
            } => {
                let (x, y, zoom) = match press {
                    LEFT => (-STEP, 0, 0),
                    RIGHT => (STEP, 0, 0),
                    UP => (0, -STEP, 0),
                    DOWN => (0, STEP, 0),
                    FIRST => (0, 0, -ZOOM),
                    SECOND => (0, 0, ZOOM),
                    ACCEPT => {
                        let act = Act::Choose(*of, background.clone(), *view);
                        // Past the page it was chosen on too.
                        self.back();
                        self.back();
                        return act;
                    }
                    _ => return Act::Nothing,
                };
                *view = view.moved(x, y, zoom);
            }
            Page::Move {
                app, targets, at, ..
            } => {
                if press != ACCEPT {
                    *at = moved_on_rows(*at, press, targets.len());
                    return Act::Nothing;
                }
                let target = targets.get(*at).filter(|t| t.state == State::Free);
                return target.map_or(Act::Nothing, |t| match t.place {
                    Place::NewFolder => Act::Start(*app),
                    place => Act::Put(*app, place),
                });
            }
            Page::Home { on, row } => {
                let rows = if *on == On::Nothing { 1 } else { 2 };
                if press != ACCEPT {
                    *row = moved_on_rows(*row, press, rows);
                    return Act::Nothing;
                }
                if *row + 1 == rows {
                    return self.open_backgrounds(Of::Phone);
                }
                match *on {
                    On::App(app, _) => return Act::Ask(app),
                    On::Folder(folder) => self.pages.push(Page::Settings { folder, row: 0 }),
                    On::Nothing => {}
                }
            }
        }
        Act::Nothing
    }

    fn press_apps(&mut self, number: u32, press: u8) -> Act {
        let mut folders = self.folders.iter_mut();
        let Some(folder) = folders.find(|f| f.number == number) else {
            return Act::Nothing;
        };
        let app = folder.entries.get(folder.spot.at);
        match press {
            ACCEPT if folder.gear => self.pages.push(Page::Settings {
                folder: number,
                row: NAME_ROW,
            }),
            ACCEPT => {
                return app
                    .filter(|e| e.enabled)
                    .map_or(Act::Nothing, |e| Act::Open(e.app));
            }
            SECOND if !folder.gear => return app.map_or(Act::Nothing, |e| Act::Ask(e.app)),
            FIRST | SECOND => {}
            DOWN | RIGHT if folder.gear => folder.gear = false,
            // The button is over the first row, and before the first app.
            UP if folder.spot.at < COLUMNS => folder.gear = true,
            LEFT if folder.spot.at == 0 => folder.gear = true,
            _ if folder.gear => {}
            _ => folder.spot = folder.spot.moved(press, folder.entries.len(), APP_ROWS),
        }
        Act::Nothing
    }

    /// The folders are these from now on. The app last chosen in each stays selected, if it is
    /// still there, and pages of folders that went go.
    fn set_folders(&mut self, folders: Vec<Window>) {
        let old = std::mem::replace(&mut self.folders, folders);
        for folder in &mut self.folders {
            if let Some(old) = old.iter().find(|f| f.number == folder.number) {
                folder.spot = old.spot.moved(0, folder.entries.len(), APP_ROWS);
                folder.gear = old.gear;
            }
        }
        let mut pages = std::mem::take(&mut self.pages);
        pages.retain(|p| p.folder().is_none_or(|n| self.folder(n).is_some()));
        self.pages = pages;
    }

    /// The player chose where an app goes: it went there, or is no more.
    fn answered(&mut self) {
        self.new = None;
        self.pages.retain(|p| {
            let asked = matches!(p, Page::Move { .. } | Page::Home { .. });
            !asked && p.folder() != Some(NEW)
        });
    }
}

/// What a page is drawn on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ground {
    picture: Option<(Behind, View)>,
    whole: bool,
}

/// The windows, as an app.
#[derive(Default)]
pub(super) struct Folder {
    inside: Mutex<Inside>,
    /// The id it was opened by: a folder's, or the home screen's window.
    door: Mutex<Option<u32>>,
    /// What pages were drawn on lately, the latest last.
    grounds: Mutex<Vec<(Ground, Arc<Vec<u8>>)>>,
    /// The player's pictures are to be looked for again.
    look: AtomicBool,
}

impl Folder {
    fn inside(&self) -> MutexGuard<'_, Inside> {
        lock(&self.inside)
    }

    fn door(&self) -> Option<u32> {
        *lock(&self.door)
    }

    /// The folders there are, and the player's picture on the phone.
    pub(super) fn set(&self, folders: Vec<Window>, phone: Option<(String, View)>) {
        let mut inside = self.inside();
        inside.set_folders(folders);
        inside.phone = phone;
    }

    /// The name of folder `number`.
    pub(super) fn name(&self, number: u32) -> Option<String> {
        self.inside().folder(number).map(|f| f.name.clone())
    }

    /// Changes how folder `number` is set up.
    pub(super) fn set_up(&self, number: u32, change: impl FnOnce(&mut Setup)) {
        if number != NEW {
            return super::set_up(number, change);
        }
        if let Some((_, folder)) = &mut self.inside().new {
            change(&mut folder.setup);
            folder.name = folder.setup.name().to_owned();
        }
        work_soon();
    }

    /// The window `id` is about to open: on a folder, or on the home screen with tile `on`.
    pub(super) fn enter(&self, id: u32, on: On) {
        let page = match folder_number(id) {
            Some(number) => Page::Apps(number),
            None => Page::Home { on, row: 0 },
        };
        self.inside().pages = vec![page];
        *lock(&self.door) = Some(id);
    }

    /// Whether no page is left to show.
    pub(super) fn left(&self) -> bool {
        self.inside().pages.is_empty()
    }

    /// Paints it when it is open; else only makes ready what takes long.
    pub(super) fn paint(&self) {
        if self.look.swap(false, Ordering::AcqRel) {
            self.look_for_files();
        }
        if let Some(shelf) = backgrounds::shelf() {
            let mut inside = self.inside();
            if inside.titles.is_empty() {
                inside.titles.clone_from(&shelf.names);
            }
            // The one the phone has can be one the title has no number for.
            let other = inside.title.and_then(|key| shelf.other(key));
            if let Some(other) = other.filter(|name| !inside.titles.contains(name)) {
                inside.titles.push(other);
            }
        }
        let open = || self.door().is_some_and(super::is_open);
        if !open() {
            let now = self.inside().clone();
            for folder in now.folders.iter().take(READY) {
                let (background, view) = now.chosen(Of::Folder(folder.number));
                self.ground(&Ground {
                    picture: now.behind(&background).map(|behind| (behind, view)),
                    whole: false,
                });
                draw::ready(folder);
            }
            return;
        }
        while let Some(id) = self.door().filter(|_| open()) {
            let now = self.inside().clone();
            if now.pages.is_empty() {
                return;
            }
            let ground = self.ground(&now.ground());
            super::paint(id, &draw::page(&ground, &now));
            // Small backgrounds are made one by one, each shown as it comes.
            let Some(missing) = missing(&now) else { return };
            backgrounds::make_small(&missing, draw::PICTURE);
        }
    }

    fn ground(&self, of: &Ground) -> Arc<Vec<u8>> {
        let find = |kept: &[(Ground, Arc<Vec<u8>>)]| {
            let found = kept.iter().find(|(ground, _)| ground == of);
            found.map(|(_, made)| made.clone())
        };
        let mut kept = lock(&self.grounds);
        if let Some(made) = find(&kept) {
            return made;
        }
        let size = if of.whole { SCREEN } else { draw::WINDOW };
        let picture = of.picture.as_ref().and_then(|(behind, view)| {
            backgrounds::source(behind).map(|p| backgrounds::backdrop(&p, size, *view))
        });
        let made = Arc::new(if of.whole {
            draw::whole(picture)
        } else {
            draw::window(picture.as_ref())
        });
        if kept.len() >= MOST_KEPT {
            kept.remove(0);
        }
        kept.push((of.clone(), made.clone()));
        made
    }

    fn look_for_files(&self) {
        backgrounds::forget_files();
        lock(&self.grounds).retain(|(of, _)| !matches!(of.picture, Some((Behind::File(_), _))));
        let files = files::list();
        self.inside().set_files(files);
    }
}

/// A small background the page shows that is not made yet.
fn missing(now: &Inside) -> Option<Behind> {
    let Some(&Page::Backgrounds { of, spot }) = now.page() else {
        return None;
    };
    let first = spot.top * COLUMNS;
    let shown = (first..first + PICTURE_ROWS * COLUMNS).filter_map(|at| now.background(of, at));
    shown
        .filter(|b| matches!(b, Background::Title(_) | Background::File(_)))
        .filter_map(|b| now.behind(&b))
        .find(|behind| backgrounds::small(behind).is_none())
}

/// Does what takes too long for the script thread: writing the places, reading and drawing
/// pictures.
static WORKER: LazyLock<Option<SyncSender<()>>> = LazyLock::new(|| {
    let (ask, asked) = sync_channel(1);
    let work = move || {
        for () in asked {
            // It reads files of the player's: whatever one does, the phone goes on.
            let done = std::panic::catch_unwind(|| {
                super::save();
                super::FOLDER.paint();
                super::wall::prepare();
            });
            if done.is_err() {
                tracing::warn!("phone: a window was not drawn");
            }
        }
    };
    std::thread::Builder::new()
        .name("phone-folder".into())
        .spawn(work)
        .inspect_err(|why| tracing::warn!(%why, "phone: windows cannot be drawn"))
        .ok()
        .map(|_| ask)
});

/// Has the worker look at everything again.
pub(super) fn work_soon() {
    // One that is asked for already will see this change too.
    if let Some(worker) = WORKER.as_ref() {
        let _ = worker.try_send(());
    }
}

impl App for Folder {
    fn opened(&self) {
        // The player may have changed it since the grid was filled.
        if let Some(title) = super::title_background() {
            self.inside().title = Some(title);
        }
        work_soon();
    }

    fn press(&self, press: u8, _: bool) -> bool {
        let act = self.inside().press(press);
        match act {
            Act::Nothing => {}
            Act::Open(Tile::App(id)) => {
                super::enter(id);
                return true;
            }
            Act::Open(Tile::Title(id)) => {
                super::open_title(id);
                return true;
            }
            Act::Open(Tile::Folder(_)) => {}
            Act::Rename(folder) => super::rename_folder(folder),
            Act::Wear(folder, look) => self.set_up(folder, |setup| setup.icon = look),
            Act::Look => self.look.store(true, Ordering::Release),
            Act::Choose(Of::Folder(folder), background, view) => {
                self.set_up(folder, |setup| {
                    (setup.background, setup.view) = (background, view);
                });
            }
            Act::Choose(Of::Phone, background, view) => super::set_phone(match background {
                Background::File(name) => Some((name, view)),
                _ => None,
            }),
            Act::Ask(app) => {
                if let Some((name, targets)) = super::targets(app) {
                    let at = targets.iter().position(|t| t.state == State::Free);
                    self.inside().pages.push(Page::Move {
                        app,
                        name,
                        at: at.unwrap_or(0),
                        targets,
                    });
                }
            }
            Act::Put(app, to) => {
                super::put(app, to);
                self.inside().answered();
            }
            Act::Start(app) => {
                let icon = super::new_look();
                self.inside().start(app, icon);
            }
            Act::Create(app, setup) => {
                super::create_folder(app, setup);
                self.inside().answered();
            }
            Act::Remove(folder) => super::remove_folder(folder),
        }
        work_soon();
        true
    }

    fn wheel(&self, notches: i32) {
        let (up, down) = match self.inside().page() {
            Some(Page::Position { .. }) => (SECOND, FIRST),
            _ => (LEFT, RIGHT),
        };
        let press = if notches > 0 { up } else { down };
        for _ in 0..notches.unsigned_abs().min(8) {
            self.inside().press(press);
        }
        work_soon();
    }

    fn closed(&self, _: Why) {
        let mut inside = self.inside();
        inside.pages.clear();
        inside.new = None;
        for folder in &mut inside.folders {
            folder.gear = false;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Folder 0 with `apps` of PengVIn's, the last of which cannot be opened.
    pub(crate) fn folder(apps: u32) -> Inside {
        let entries = (0..apps).map(|id| Entry {
            app: Tile::App(id),
            name: "An app with a very long name".into(),
            icon: Picture::None,
            enabled: id + 1 < apps,
        });
        Inside {
            folders: vec![Window::new(
                0,
                "Apps".into(),
                Setup::default(),
                entries.collect(),
            )],
            pages: vec![Page::Apps(0)],
            titles: (1..=4).map(|n| format!("picture_{n:02}")).collect(),
            files: vec!["cat.png".into(), "sea.jpg".into()],
            ..Inside::default()
        }
    }

    #[test]
    fn presses_move_over_the_apps_and_the_rows_follow() {
        let at = |at, top| Spot { at, top };
        let cases = [
            ("right", at(0, 0), RIGHT, 7, at(1, 0)),
            ("right at the end", at(6, 0), RIGHT, 7, at(6, 0)),
            ("left at the start", at(0, 0), LEFT, 7, at(0, 0)),
            ("right onto the next row", at(2, 0), RIGHT, 7, at(3, 0)),
            ("down", at(1, 0), DOWN, 7, at(4, 0)),
            ("down to a short row", at(5, 0), DOWN, 7, at(6, 0)),
            ("down on the last row", at(6, 0), DOWN, 7, at(6, 0)),
            ("up on the first row", at(1, 0), UP, 7, at(1, 0)),
            (
                "down past the rows that show",
                at(7, 0),
                DOWN,
                20,
                at(10, 1),
            ),
            ("up within them", at(10, 1), UP, 20, at(7, 1)),
            ("up past them", at(4, 1), UP, 20, at(1, 0)),
            ("apps that went", at(13, 2), 0, 2, at(1, 0)),
            ("no app", at(3, 0), DOWN, 0, at(0, 0)),
        ];
        for (name, from, press, count, want) in cases {
            assert_eq!(from.moved(press, count, 3), want, "{name}");
        }
    }

    /// What the last of `presses` asks; those before it ask nothing but to look for pictures.
    fn last(name: &str, inside: &mut Inside, presses: &[u8]) -> Act {
        let acts: Vec<Act> = presses.iter().map(|&p| inside.press(p)).collect();
        let (last, before) = acts.split_last().unwrap();
        let quiet = before.iter().all(|a| matches!(a, Act::Nothing | Act::Look));
        assert!(quiet, "{name}: {before:?}");
        last.clone()
    }

    #[test]
    fn presses_go_through_the_folder_s_pages() {
        use Background::{File, Phone, Plain, Title};
        let title = |n: u32| Title(format!("picture_{n:02}"));
        let of = Of::Folder(0);
        let usual = View::default();
        let part = View {
            zoom: 120,
            x: 55,
            y: 45,
        };
        let open = |id| Act::Open(Tile::App(id));
        let wear = |color, penguin| Act::Wear(0, Look { color, penguin });
        // The background it has, the presses, and what the last one asks.
        let cases: [(&str, Background, &[u8], Act); 19] = [
            ("the first app", Phone, &[ACCEPT], open(0)),
            ("another app", Phone, &[DOWN, RIGHT, ACCEPT], open(4)),
            (
                "one that cannot be opened",
                Phone,
                &[DOWN, DOWN, ACCEPT],
                Act::Nothing,
            ),
            (
                "an app's place",
                Phone,
                &[RIGHT, SECOND],
                Act::Ask(Tile::App(1)),
            ),
            (
                "up to the button",
                Phone,
                &[RIGHT, UP, ACCEPT, ACCEPT],
                Act::Rename(0),
            ),
            (
                "left to the button",
                Phone,
                &[LEFT, ACCEPT, ACCEPT],
                Act::Rename(0),
            ),
            (
                "down from the button",
                Phone,
                &[RIGHT, UP, DOWN, ACCEPT],
                open(1),
            ),
            (
                "the settings' first row again",
                Phone,
                &[UP, ACCEPT, DOWN, UP, ACCEPT],
                Act::Rename(0),
            ),
            (
                "back from the settings",
                Phone,
                &[UP, ACCEPT, BACK, DOWN, ACCEPT],
                open(0),
            ),
            (
                "it goes",
                Phone,
                &[UP, ACCEPT, DOWN, DOWN, DOWN, DOWN, ACCEPT],
                Act::Remove(0),
            ),
            (
                "the background it has",
                title(3),
                &[UP, ACCEPT, DOWN, DOWN, ACCEPT, ACCEPT, ACCEPT],
                Act::Choose(of, title(3), part),
            ),
            (
                "the player's picture",
                Phone,
                &[UP, ACCEPT, DOWN, DOWN, ACCEPT, RIGHT, ACCEPT, ACCEPT],
                Act::Choose(of, File("cat.png".into()), usual),
            ),
            (
                "a part of another",
                Plain,
                &[
                    UP, ACCEPT, DOWN, DOWN, ACCEPT, RIGHT, ACCEPT, SECOND, RIGHT, UP, ACCEPT,
                ],
                Act::Choose(of, Phone, part),
            ),
            (
                "none",
                Phone,
                &[UP, ACCEPT, DOWN, DOWN, ACCEPT, LEFT, ACCEPT],
                Act::Choose(of, Plain, usual),
            ),
            (
                "one that is gone",
                title(40),
                &[UP, ACCEPT, DOWN, DOWN, ACCEPT, ACCEPT],
                Act::Choose(of, Plain, usual),
            ),
            (
                "a color",
                Phone,
                &[UP, ACCEPT, DOWN, ACCEPT, UP, RIGHT, ACCEPT],
                wear(7, 0),
            ),
            (
                "a penguin",
                Phone,
                &[UP, ACCEPT, DOWN, ACCEPT, DOWN, RIGHT, ACCEPT],
                wear(0, 5),
            ),
            (
                "back from the icon",
                Phone,
                &[UP, ACCEPT, DOWN, ACCEPT, BACK, UP, ACCEPT],
                Act::Rename(0),
            ),
            (
                "back from the backgrounds",
                Phone,
                &[
                    UP, ACCEPT, DOWN, DOWN, ACCEPT, ACCEPT, BACK, BACK, UP, UP, ACCEPT,
                ],
                Act::Rename(0),
            ),
        ];
        for (name, background, presses, want) in cases {
            let mut inside = folder(7);
            let setup = &mut inside.folders[0].setup;
            (setup.background, setup.view) = (background, part);
            if name == "a part of another" {
                setup.view = usual;
            }
            assert_eq!(last(name, &mut inside, presses), want, "{name}");
        }
        let mut inside = folder(1);
        inside.press(BACK);
        assert_eq!(inside.page(), None, "back from the apps leaves");
    }

    #[test]
    fn presses_go_through_the_home_screen_s_pages() {
        let app = Tile::Title(0x101);
        let sea = Background::File("sea.jpg".into());
        let usual = View::default();
        let cases: [(&str, On, &[u8], Act); 6] = [
            (
                "an app",
                On::App(app, "Maps".into()),
                &[ACCEPT],
                Act::Ask(app),
            ),
            (
                "a folder's name",
                On::Folder(0),
                &[ACCEPT, ACCEPT],
                Act::Rename(0),
            ),
            ("the background", On::Nothing, &[ACCEPT], Act::Look),
            (
                "the background under an app",
                On::App(app, "Maps".into()),
                &[DOWN, DOWN, ACCEPT],
                Act::Look,
            ),
            (
                "the title's background",
                On::Nothing,
                &[ACCEPT, LEFT, ACCEPT],
                Act::Choose(Of::Phone, Background::Phone, usual),
            ),
            (
                "the player's",
                On::Nothing,
                &[ACCEPT, RIGHT, RIGHT, RIGHT, ACCEPT, ACCEPT],
                Act::Choose(Of::Phone, sea, usual),
            ),
        ];
        for (name, on, presses, want) in cases {
            let mut inside = folder(2);
            inside.pages = vec![Page::Home { on, row: 0 }];
            assert_eq!(last(name, &mut inside, presses), want, "{name}");
        }
    }

    #[test]
    fn an_app_goes_only_to_a_place_that_is_free() {
        let target = |place, state| Target {
            place,
            name: String::new(),
            state,
        };
        let app = Tile::App(0);
        let asked = Page::Move {
            app,
            name: String::new(),
            targets: vec![
                target(Place::Home, State::Full),
                target(Place::Folder(0), State::Here),
                target(Place::Folder(1), State::Free),
                target(Place::NewFolder, State::Free),
            ],
            at: 0,
        };
        for (down, want) in [
            (0, Act::Nothing),
            (1, Act::Nothing),
            (2, Act::Put(app, Place::Folder(1))),
            (3, Act::Start(app)),
            (9, Act::Start(app)),
        ] {
            let mut inside = folder(2);
            inside.pages.push(asked.clone());
            for _ in 0..down {
                inside.press(DOWN);
            }
            assert_eq!(inside.press(ACCEPT), want, "{down}");
        }
        for start in [false, true] {
            let mut inside = folder(2);
            inside.pages.push(asked.clone());
            if start {
                inside.start(app, Look::default());
            }
            inside.answered();
            assert_eq!(
                inside.pages,
                [Page::Apps(0)],
                "in the folder still: {start}"
            );
        }
    }

    #[test]
    fn a_new_folder_is_set_up_before_it_is_created() {
        let app = Tile::App(1);
        let look = Look {
            color: 3,
            penguin: 2,
        };
        let setup = Setup {
            icon: look,
            ..Setup::default()
        };
        let cases: [(&str, &[u8], Act); 4] = [
            ("its name", &[ACCEPT], Act::Rename(NEW)),
            (
                "its color",
                &[DOWN, ACCEPT, UP, ACCEPT],
                Act::Wear(NEW, Look { color: 9, ..look }),
            ),
            (
                "its background",
                &[DOWN, DOWN, ACCEPT, LEFT, ACCEPT],
                Act::Choose(Of::Folder(NEW), Background::Plain, View::default()),
            ),
            ("done", &[DOWN, DOWN, DOWN, ACCEPT], Act::Create(app, setup)),
        ];
        for (name, presses, want) in cases {
            let mut inside = folder(2);
            inside.start(app, look);
            assert_eq!(last(name, &mut inside, presses), want, "{name}");
            inside.set_folders(folder(2).folders);
            let page = inside.page().and_then(Page::folder);
            assert_eq!(page, Some(NEW), "{name}: another change leaves it open");
        }
        let mut inside = folder(2);
        inside.start(app, look);
        inside.press(BACK);
        assert_eq!(inside.pages, [Page::Apps(0)]);
        assert!(inside.folder(NEW).is_none(), "back makes none");
    }

    #[test]
    fn a_folder_that_goes_takes_its_pages_with_it() {
        let mut inside = folder(7);
        inside.folders[0].spot = Spot { at: 6, top: 0 };
        inside.pages = vec![
            Page::Home {
                on: On::Folder(0),
                row: 1,
            },
            Page::Settings { folder: 0, row: 3 },
        ];
        inside.set_folders(folder(2).folders);
        assert_eq!(inside.folders[0].spot.at, 1, "the last app there is");
        assert_eq!(inside.pages.len(), 2);
        inside.set_folders(Vec::new());
        assert_eq!(inside.pages, []);
    }

    #[test]
    fn a_background_is_found_again_when_pictures_come() {
        let mut inside = folder(1);
        let of = Of::Folder(0);
        inside.folders[0].setup.background = Background::File("sea.jpg".into());
        inside.files.clear();
        inside.open_backgrounds(of);
        let at = |inside: &Inside| match inside.page() {
            Some(Page::Backgrounds { spot, .. }) => spot.at,
            _ => panic!("another page"),
        };
        assert_eq!(at(&inside), 0, "it is not there yet");
        inside.set_files(vec!["cat.png".into(), "sea.jpg".into()]);
        assert_eq!(at(&inside), 3);
        inside.press(LEFT);
        inside.set_files(vec!["cat.png".into(), "sea.jpg".into()]);
        assert_eq!(at(&inside), 2, "the same ones move nothing");
    }

    #[test]
    fn presses_reach_every_color_and_penguin() {
        let first = COLORS.len();
        let last = first + PENGUINS.len() - 1;
        let cases = [
            ("left at the start", 0, LEFT, 0),
            ("up on the first row", 3, UP, 3),
            ("down among the colors", 3, DOWN, 9),
            ("the last color to the first penguin", 11, RIGHT, first),
            ("down to the penguins, left", 6, DOWN, first),
            ("down to the penguins, right", 11, DOWN, first + 3),
            ("up to the colors, left", first, UP, 6),
            ("up to the colors, right", first + 3, UP, 11),
            ("down among the penguins", first + 1, DOWN, first + 5),
            ("up among them", first + 5, UP, first + 1),
            ("down on the last row", last, DOWN, last),
            ("right at the end", last, RIGHT, last),
        ];
        for (name, from, press, want) in cases {
            assert_eq!(moved_on_icons(from, press), want, "{name}");
        }
    }
}
