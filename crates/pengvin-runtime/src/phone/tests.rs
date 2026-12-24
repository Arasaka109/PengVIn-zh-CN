//! The phone on a title of the test's own: its home, its grid's objects and its event queue in
//! memory, with functions where the title's are.

use std::collections::VecDeque;

use super::folder::Picture;
use super::grid::{ITEM_DOT, ITEM_ICON, ITEM_ID, ITEM_LABEL};
use super::landing::{GRID_PANEL, PANEL_COUNT, PANEL_TILES, Pick, RESET_PICKED, TILE_PANEL};
use super::state::{EXIT, FOCUS_LOST, GRID_FIELD, LAUNCH, folder_id};
use super::title::{
    ANY_TABLE, ARRAY_STORE, CARDS, FIND_TEXT, FIND_TEXT_BYTES, LOCK, NEW, NEW_ARRAY,
    NEW_ARRAY_BYTES, NOTIFY_APPENDED, NOTIFY_FIELD, OLD, TEXT_EXISTS, TEXT_WORDS, UNLOCK, YOUNG,
    read, write,
};
use super::*;
use pengvin_gpu::screens::{self, ScreenWatch};
use std::time::Duration;

const NOTIFY_CLEARED: usize = 0x5A7_4BB0;
const STOCK: [u32; 12] = [
    0xDE4C_1007,
    0xC703_DB5F,
    0xDAAF_4950,
    0x2558_4DB6,
    0xC7_2788,
    0x94_5AD8,
    0x1A7E_17BC,
    0x590C_3B27,
    0x6EAF_6B7D,
    0x5E18_DE2B,
    0xC55F_9698,
    0xA4FE_B6F7,
];
const ROOM: usize = 16;
/// The one of the title's tiles that cannot be opened.
const FADED: usize = 1;

/// For the tests of what there is one of: they run one at a time, each on a phone nobody touched.
pub(crate) fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    let one = super::lock(&ALONE);
    apps::forget();
    *phone() = None;
    *records() = [[0; 24]; 2];
    open_apps(|o| *o = Apps::default());
    set_home_up(false);
    uncover();
    scroll::hide();
    screen::hide();
    set_phone(None);
    set_walks_in_apps(true);
    landing::pretend(0, 0);
    BASE.store(0, Ordering::Release);
    TEXTS.store(0, Ordering::Release);
    for flag in [&WATCHING, &ENDED, &SEALED, &CHANGED] {
        flag.store(false, Ordering::Release);
    }
    seen(|s| *s = Seen::default());
    one
}

const WALL: u64 = 0xAB;
/// Where the texts' lock is, and a text that says the same as the label of one of the tiles.
const TEXT_LOCK: usize = 0x200_0000;
const SAME: u32 = 0x77;

/// What the title's functions and script did.
#[derive(Default)]
struct Seen {
    locks: i32,
    text_locks: i32,
    /// The tiles the view shows: gone at a clear, one more at each append.
    view: Vec<u32>,
    clears: usize,
    /// The tile the view has a ring round, by its place.
    ring: Option<usize>,
    /// The object that is no tile any more after the next notify.
    breaks: Option<u64>,
}
static SEEN: Mutex<Seen> = Mutex::new(Seen {
    locks: 0,
    text_locks: 0,
    view: Vec::new(),
    clears: 0,
    ring: None,
    breaks: None,
});

fn seen<R>(f: impl FnOnce(&mut Seen) -> R) -> R {
    f(&mut super::lock(&SEEN))
}

/// Zeroed memory that stays where it is.
fn object(words: usize) -> u64 {
    Box::leak(vec![0u64; words].into_boxed_slice()).as_ptr() as u64
}

fn get<T: Copy + Default>(at: u64) -> T {
    read(at).unwrap()
}

fn put_in<T: Copy>(at: u64, value: T) {
    assert!(write(at, value));
}

/// The title makes its objects one right after the other, each as large as its class says.
extern "win64" fn new(out: *mut u64, class: u64) {
    static FREE: Mutex<u64> = Mutex::new(0);
    let mut free = FREE.lock().unwrap();
    if *free == 0 {
        *free = object(0x1000);
    }
    let made = *free;
    let size = match get::<u32>(class + 0x18) {
        0x3300_F2B0 => 0x18,
        _ => 0x20,
    };
    *free += size;
    put_in(made, class);
    put_in(out as u64, made);
}
/// What the title's own calls to make an array of `room`, once it has its length.
extern "win64" fn array(class: u64, room: u32) -> u64 {
    let made = object(5 + room as usize);
    put_in(made + 0xC, room);
    put_in(made + 0x20, class);
    put_in((BASE.load(Ordering::Acquire) + YOUNG) as u64, made - 0x100);
    made
}
extern "win64" fn store(storage: u64, slot: u32, wrapper: u64) {
    put_in(storage + 0x28 + u64::from(slot) * 8, wrapper);
}
extern "win64" fn field(_: u64) {
    assert!(seen(|s| s.locks) > 0);
    if let Some(object) = seen(|s| s.breaks.take()) {
        put_in(object, 0u64);
    }
}
extern "win64" fn appended(field: u64) {
    let list = get::<u64>(field);
    let count = get::<u32>(list + 0x10);
    let id = get::<u32>(item(field - GRID_FIELD, count as usize - 1) + ITEM_ID);
    seen(|s| {
        assert!(s.locks > 0);
        assert_eq!(s.view.len() + 1, count as usize, "one tile at a time");
        s.view.push(id);
    });
}
extern "win64" fn emptied(field: u64) {
    assert_eq!(get::<u32>(get::<u64>(field) + 0x10), 0);
    seen(|s| {
        assert!(s.locks > 0);
        s.view.clear();
        s.ring = None;
        s.clears += 1;
    });
}
/// The title's pick of a panel's first tile.
extern "win64" fn pick(_: u32, _: u32, out: *mut Pick, panel: usize, _: u32, _: u8) -> usize {
    let first = Pick {
        tile: get(get::<u64>(panel as u64 + PANEL_TILES)),
        index: 0,
        index_b: -1,
        position: 0,
        position_b: -1,
    };
    put_in(out as u64, first);
    0
}
fn is_text_lock(lock: u64) -> bool {
    lock as usize == BASE.load(Ordering::Acquire) + TEXT_LOCK
}
extern "win64" fn lock(lock: u64) {
    seen(|s| match is_text_lock(lock) {
        true => s.text_locks += 1,
        false => s.locks += 1,
    });
}
extern "win64" fn unlock(lock: u64) {
    seen(|s| match is_text_lock(lock) {
        true => s.text_locks -= 1,
        false => s.locks -= 1,
    });
}
extern "win64" fn find_text(table: u64, hash: u32, hashed: u8, unused: u64) -> u64 {
    assert_eq!(seen(|s| s.text_locks), 1);
    assert_eq!((get::<u64>(table), hashed, unused), (ANY_TABLE, 1, 0));
    let label = if hash == SAME { STOCK[4] ^ 1 } else { hash };
    let words = std::ffi::CString::new(format!("Title {label:x}")).unwrap();
    let (entry, class) = (object(2), object(2));
    put_in(class + 8, BASE.load(Ordering::Acquire) + TEXT_WORDS);
    put_in(entry, class);
    put_in(entry + 8, words.into_raw() as u64);
    entry
}

/// The fields of the item in the grid's storage at `slot`.
fn item(home: u64, slot: usize) -> u64 {
    let storage = get::<u64>(get::<u64>(home + GRID_FIELD) + 8);
    get::<u64>(get::<u64>(storage + 0x28 + slot as u64 * 8) + 8) + 8
}

struct Script {
    home: u64,
    classes: (u64, u64),
    items: Vec<u64>,
    queue: VecDeque<[u32; 3]>,
    record: u64,
    /// What the script was given to act on, and the tile it would open.
    heard: Vec<[u32; 3]>,
}

impl Script {
    fn new() -> Self {
        // SAFETY: memory of the test's own, as large as the title's image, touched where used.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                0xB00_0000,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        } as usize;
        let far = (TEXT_LOCK - TEXT_EXISTS - 14) as i32;
        let exists = [0x56u8, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x3D];
        let t = Title { base };
        put_in((base + FIND_TEXT) as u64, FIND_TEXT_BYTES);
        assert_eq!(t.text_lock(), None, "the check for a text is another");
        put_in((base + TEXT_EXISTS) as u64, exists);
        put_in((base + TEXT_EXISTS + 10) as u64, far);
        assert_eq!(t.text_lock(), Some(base + TEXT_LOCK));
        TEXTS.store(base + TEXT_LOCK, Ordering::Release);
        for (rva, function) in [
            (FIND_TEXT, find_text as *const () as usize),
            (NEW, new as *const () as usize),
            (ARRAY_STORE, store as *const () as usize),
            (NOTIFY_FIELD, field as *const () as usize),
            (NOTIFY_APPENDED, appended as *const () as usize),
            (NOTIFY_CLEARED, emptied as *const () as usize),
            (LOCK, lock as *const () as usize),
            (UNLOCK, unlock as *const () as usize),
        ] {
            // mov rax, function; jmp rax
            let mut jump = vec![0x48, 0xB8];
            jump.extend(function.to_le_bytes());
            jump.extend([0xFF, 0xE0]);
            // SAFETY: within the mapping.
            unsafe {
                std::ptr::copy_nonoverlapping(jump.as_ptr(), (base + rva) as *mut u8, jump.len());
            }
        }
        // The call it goes on to, and then: mov [rax + 8], esi; add rsp, 0x20; pop rsi; ret
        const ARRAY: usize = 0x100;
        let (calls, far) = (NEW_ARRAY + 16, (ARRAY as i32).to_le_bytes());
        let far = i32::from_le_bytes(far) - (calls as i32 + 4);
        put_in((base + NEW_ARRAY) as u64, NEW_ARRAY_BYTES);
        put_in((base + calls) as u64, far);
        put_in(
            (base + calls + 4) as u64,
            [0x89u8, 0x70, 8, 0x48, 0x83, 0xC4, 0x20, 0x5E, 0xC3],
        );
        put_in((base + ARRAY) as u64, [0x48u8, 0xB8]);
        put_in((base + ARRAY + 2) as u64, array as *const () as u64);
        put_in((base + ARRAY + 10) as u64, [0xFFu8, 0xE0]);
        BASE.store(base, Ordering::Release);
        // The hooks are the test's own calls.
        WATCHING.store(true, Ordering::Release);
        seen(|s| *s = Seen::default());
        let class = |kind: u32| {
            let class = object(16);
            put_in(class + 0x18, kind);
            class
        };
        let (home, list, storage) = (object(64), object(8), object(5 + ROOM));
        put_in(home, class(0x910D_6A0F));
        let home = home + 8;
        put_in(home + GRID_FIELD, list);
        put_in(home + title::INPUTS, 1u8);
        put_in(home + title::BACKGROUND, WALL);
        put_in(list + 8, storage);
        put_in(storage + 0xC, ROOM as u32);
        let classes = (class(0x3300_F2B0), class(0x5E56_4F80));
        put_in(storage + 0x20, classes.0);
        put_in((base + OLD) as u64, list - 0x400);
        put_in((base + CARDS) as u64, object(0x1000));
        Self {
            home,
            classes,
            items: Vec::new(),
            queue: VecDeque::new(),
            record: object(8),
            heard: Vec::new(),
        }
    }

    /// The phone comes up: the script registers the home, clears its grid and fills it.
    fn open_phone(&mut self) {
        let mut results = [0u64; 1];
        let cells = [u64::from(title::HOME_NAME), self.home - 8];
        let list = get::<u64>(self.home + GRID_FIELD);
        let storage = get::<u64>(list + 8);
        // SAFETY: the natives' cells, as the watch lends them.
        unsafe {
            registered(0, 0, cells.as_ptr(), 2, results.as_ptr());
            put_in(list + 0x10, 0u32);
            seen(|s| s.view.clear());
            cleared(0, 0, [self.home + GRID_FIELD].as_ptr(), 1, results.as_ptr());
            self.items.clear();
            for (i, id) in STOCK.into_iter().enumerate() {
                let (wrapper, item) = (object(8), object(8));
                put_in(wrapper, self.classes.0);
                put_in(wrapper + 8, item);
                put_in(item, self.classes.1);
                put_in(item + 8 + ITEM_ID, id);
                put_in(item + 8 + ITEM_LABEL, id ^ 1);
                put_in(item + 8 + ITEM_ICON, 0x1000 + i as u64);
                put_in(item + 8 + ITEM_DOT + 1, u8::from(i != FADED));
                self.items.push(item + 8);
                store(storage, i as u32, wrapper);
                seen(|s| s.view.push(id));
            }
            put_in(list + 0x10, STOCK.len() as u32);
            put_in(storage + 8, STOCK.len() as u32);
            let text = [0, 0xCC80_8DDD, 0];
            before(0, 0, text.as_ptr(), 3, results.as_mut_ptr());
            text_created(0, 0, text.as_ptr(), 3, results.as_ptr());
        }
    }

    /// The script reads its queue until it is empty, as it does each frame.
    fn frame(&mut self) {
        for _ in 0..16 {
            let mut results = [u64::from(!self.queue.is_empty())];
            let cells = [u64::from(CHANNEL), self.record, 0];
            if let Some(event) = self.queue.front() {
                put_in(self.record, *event);
            }
            // SAFETY: as above.
            unsafe {
                before(0, 0, cells.as_ptr(), 3, results.as_mut_ptr());
                peeked(0, 0, cells.as_ptr(), 3, results.as_ptr());
            }
            if results[0] == 0 {
                return;
            }
            let event = get::<[u32; 3]>(self.record);
            if event[0] != 0 {
                self.heard.push(event);
            }
            if event[0] == FOCUS {
                self.name(event[2]);
            }
            // SAFETY: as above.
            if !unsafe { popping(0, 0, cells.as_ptr(), 1, results.as_mut_ptr()) } {
                self.queue
                    .pop_front()
                    .expect("only an event of the queue is popped");
            }
        }
        panic!("the queue never ran dry");
    }

    /// Whether the home takes the player's input.
    fn inputs(&self, takes: bool) {
        put_in(self.home + title::INPUTS, u8::from(takes));
    }

    /// The player taps the tile at `slot`.
    fn tap(&mut self, slot: usize) {
        self.event(SELECT, slot, LAUNCH);
    }

    /// The script marks the title's app `stock`, and says a text as it does past a fill.
    fn mark(&self, stock: usize) {
        put_in(self.items[stock] + ITEM_DOT, 1u8);
        let text = [0, u64::from(FILL_END_TEXTS[0]), 0];
        // SAFETY: as in `open_phone`.
        unsafe {
            before(0, 0, text.as_ptr(), 3, [0u64].as_mut_ptr());
            text_created(0, 0, text.as_ptr(), 3, [0u64].as_ptr());
        }
    }

    /// The places of the tiles that have a mark.
    fn marks(&self) -> Vec<usize> {
        let marked = |at: &usize| get::<u8>(item(self.home, *at) + ITEM_DOT) != 0;
        (0..self.view().len()).filter(marked).collect()
    }

    /// The id of the object at `slot`, whatever the view shows.
    fn id(&self, slot: usize) -> u32 {
        get(item(self.home, slot) + ITEM_ID)
    }

    /// The hash the pill shows, and its text when it is one of PengVIn's.
    fn pill(&self) -> u32 {
        Title::pill(self.home).unwrap().label()
    }

    fn named(&self) -> String {
        let text = super::label(self.pill()).unwrap_or(b"");
        String::from_utf8_lossy(text)
            .trim_end_matches('\0')
            .to_owned()
    }

    fn put_away(&self) {
        // SAFETY: as above.
        unsafe { unregistered(0, 0, [self.home - 8].as_ptr(), 1, [0u64].as_ptr()) };
    }

    fn event(&mut self, kind: u32, index: usize, param: u32) {
        self.queue.push_back([kind, index as u32, param]);
        self.frame();
    }

    /// The script shows the name of the title's tile `id`.
    fn name(&self, id: u32) {
        put_in(self.home + title::PILL_LABEL, id ^ 1);
    }

    /// The view, built anew, puts its ring round the tile picked and tells of it.
    fn reset(&mut self) {
        let base = BASE.load(Ordering::Acquire);
        let view = self.view();
        let (panel, tiles) = (object(64), object(view.len()));
        put_in(panel, (base + GRID_PANEL) as u64);
        put_in(panel + PANEL_COUNT, view.len() as u32);
        put_in(panel + PANEL_TILES, tiles);
        for at in 0..view.len() as u64 {
            let tile = object(16);
            put_in(tile + TILE_PANEL, panel);
            put_in(tiles + at * 8, tile);
        }
        let (mut out, from) = (Pick::default(), base + RESET_PICKED);
        // SAFETY: `pick`, the panel and `out` are the test's own.
        unsafe { landing::picked(0, 0, &mut out, panel as usize, 0, 0, from) };
        self.select(view[out.position as usize]);
    }

    /// The player moves to the tile `id`.
    fn select(&mut self, id: u32) {
        let at = self.view().iter().position(|&v| v == id);
        let at = at.unwrap_or_else(|| panic!("{id:#x} is not on the grid"));
        seen(|s| s.ring = Some(at));
        self.event(FOCUS, at, get::<u32>(item(self.home, at) + ITEM_ID));
    }

    fn press(&mut self, buttons: &[u32]) {
        for button in buttons {
            for held in [0, *button, 0] {
                pad(held, [0.0; 2]);
            }
            self.frame();
        }
    }

    /// What the view shows, which is what the grid holds, with the title's tiles on their objects.
    fn view(&self) -> Vec<u32> {
        let view = seen(|s| {
            assert_eq!(s.locks, 0);
            s.view.clone()
        });
        let list = get::<u64>(self.home + GRID_FIELD);
        assert_eq!(get::<u32>(list + 0x10) as usize, view.len());
        for (slot, id) in view.iter().enumerate() {
            let item = item(self.home, slot);
            if let Some(stock) = STOCK.iter().position(|s| s == id) {
                assert_eq!(item, self.items[stock], "{id:#x} left its object");
                assert_eq!(get::<u32>(item + ITEM_LABEL), id ^ 1);
            } else {
                assert_ne!(item, self.items[FADED], "{id:#x} is faded");
            }
        }
        view
    }
}

struct Quiet;
impl App for Quiet {
    fn opened(&self) {}
    fn press(&self, _: u8, _: bool) -> bool {
        false
    }
}

/// The phone up with `count` apps of PengVIn's, and their ids.
fn phone_with(count: usize) -> (Script, Vec<u32>) {
    let add = |n| {
        let listing = Listing {
            name: format!("App {n}"),
            ..Listing::default()
        };
        add_app(&format!("app{n}"), listing, Arc::new(Quiet)).unwrap()
    };
    let own = (0..count).map(add).collect();
    let mut script = Script::new();
    script.open_phone();
    (script, own)
}

/// Has news for app `id`: chosen, opened, a press and the wheel.
pub(crate) fn open_and_use(id: u32) {
    open_apps(|o| {
        o.chosen(id);
        assert!(o.open(id, Instant::now()));
        o.press(ACCEPT);
        assert!(o.wheel(1));
    });
}

/// The same with the title's app `stock` in a folder; the folder's id and its place.
fn phone_with_folder(count: usize, stock: usize) -> (Script, u32, usize) {
    let (mut script, _) = phone_with(count);
    let folder = folder_id(0);
    assert!(put(Tile::Title(STOCK[stock]), Place::NewFolder).is_some());
    script.frame();
    let at = script.view().iter().position(|&id| id == folder).unwrap();
    script.select(folder);
    (script, folder, at)
}

#[test]
fn apps_go_after_the_title_s_on_a_grid_with_room_for_them() {
    let _one = alone();
    let (script, own) = phone_with(12);
    let named = listed().into_iter().map(|tile| tile.name).next();
    assert_eq!(named, Some(format!("Title {:x}", STOCK[0] ^ 1)));
    assert_eq!(seen(|s| s.text_locks), 0);
    assert_eq!(script.view(), [&STOCK[..], &own[..4]].concat());
    assert_eq!(seen(|s| s.clears), 0, "tiles at the end need no new view");
    // The title's list has more room than it made it with, and its collector is told.
    let list = get::<u64>(script.home + GRID_FIELD);
    assert_eq!(get::<u32>(get::<u64>(list + 8) + 0xC), 2 * ROOM as u32);
    let cards = get::<u64>((BASE.load(Ordering::Acquire) + CARDS) as u64);
    let marked = (0..0x8000).filter(|card| get::<u8>(cards + card) != 0);
    assert_eq!(marked.collect::<Vec<_>>(), [0x408 >> 9]);
}

#[test]
fn an_app_of_the_title_s_goes_in_a_new_folder() {
    let _one = alone();
    let (mut script, own) = phone_with(4);
    let full = [&STOCK[..], &own].concat();
    // The phone came up on it: its focus came before the home took input.
    script.inputs(false);
    script.select(STOCK[4]);
    script.inputs(true);
    script.frame();
    assert!(holds(), "the button that changes the home is kept");
    for label in [SAME, STOCK[4] ^ 1] {
        put_in(script.home + title::PILL_LABEL, label);
        let found = selected(script.home);
        assert_eq!(found, Some(Tile::Title(STOCK[4])), "{label:#x}");
    }
    script.press(&[keys::PAD_Y, keys::PAD_A]);
    assert!(is_open(EDIT_ID));
    assert_eq!(script.view(), full, "the grid waits for the home");
    // To New Folder, the first place it can go; it is plain, and then created.
    script.press(&[keys::PAD_A]);
    script.press(&[keys::PAD_DPAD_DOWN, keys::PAD_DPAD_DOWN, keys::PAD_A]);
    script.press(&[keys::PAD_DPAD_LEFT, keys::PAD_A]);
    assert_eq!(desk().places().folders, [], "it is not there yet");
    script.press(&[keys::PAD_DPAD_DOWN, keys::PAD_A]);
    script.frame();
    assert_eq!(doing().open, None, "nothing is left to set up");
    let made = desk()
        .places()
        .folder(0)
        .map(|f| f.setup.background.clone());
    assert_eq!(made, Some(places::Background::Plain));
    let mut arranged = STOCK.to_vec();
    arranged.remove(4);
    arranged.push(folder_id(0));
    arranged.extend(&own);
    assert_eq!(script.view(), arranged);
    assert_eq!(
        script.heard,
        [[FOCUS, 4, STOCK[4]]],
        "the title sees no press"
    );

    // The view starts over on the first tile, which the title does not tell of here.
    script.heard.clear();
    for _ in 0..40 {
        script.frame();
    }
    assert_eq!(script.heard, [[FOCUS, 0, STOCK[0]]]);

    script.open_phone();
    assert_eq!(script.view(), arranged, "the same after the phone was away");
}

#[test]
fn leaving_a_new_folder_s_settings_makes_none() {
    use keys::{PAD_A as A, PAD_B as B, PAD_Y as Y};
    let _one = alone();
    let (mut script, own) = phone_with(4);
    let full = [&STOCK[..], &own].concat();
    for away in [false, true] {
        script.select(STOCK[4]);
        script.frame();
        script.press(&[Y, A, A]);
        assert!(FOLDER.name(folder::NEW).is_some(), "it is being set up");
        if away {
            script.put_away();
            script.open_phone();
        } else {
            script.press(&[B, B, B]);
        }
        script.frame();
        assert_eq!(doing().open, None, "put away: {away}");
        assert_eq!(FOLDER.name(folder::NEW), None, "put away: {away}");
        assert_eq!(script.view(), full, "put away: {away}");
    }
}

#[test]
fn a_question_that_panics_leaves_the_next_name_to_be_asked_for() {
    let _alone = alone();
    let asking = Asking::start().unwrap();
    for _ in 0..2 {
        assert!(Asking::start().is_none(), "two questions at once");
    }
    let asked = std::thread::spawn(move || {
        let _asking = asking;
        panic!("the question fails");
    });
    assert!(asked.join().is_err());
    assert!(Asking::start().is_some());
}

#[test]
fn an_app_that_goes_while_its_new_folder_is_set_up_gets_none() {
    use keys::{PAD_A as A, PAD_DPAD_DOWN as DOWN, PAD_Y as Y};
    let _one = alone();
    let (mut script, own) = phone_with(4);
    script.select(own[1]);
    script.frame();
    script.press(&[Y, A, A]);
    assert!(remove_app(own[1]));
    script.press(&[DOWN, DOWN, DOWN, A]);
    script.frame();
    assert_eq!(doing().open, None, "nothing is left to set up");
    assert_eq!(desk().places().folders, []);
}

#[test]
fn an_app_of_the_title_s_opens_from_a_folder() {
    let _one = alone();
    let (mut script, folder, at) = phone_with_folder(4, 4);
    let label = with(|p| p.app(folder)).flatten().unwrap().label;
    // The phone comes up on the folder, before the home takes input.
    script.open_phone();
    script.inputs(false);
    script.select(folder);
    script.inputs(true);
    script.frame();
    assert_eq!(script.pill(), label);

    // The title is told of the app, at the folder's place.
    script.select(folder);
    script.heard.clear();
    script.tap(at);
    assert!(is_open(folder));
    script.press(&[keys::PAD_A]);
    assert_eq!(doing().open, None);
    script.frame();
    let slot = at as u32;
    assert_eq!(
        script.heard,
        [[FOCUS, slot, STOCK[4]], [SELECT, slot, LAUNCH]]
    );
    assert_eq!(script.pill(), STOCK[4] ^ 1, "the pill is the script's");
    assert_eq!(script.id(at), STOCK[4]);
    assert!(!holds(), "its buttons are the app's");
    for inputs in [false, true] {
        script.inputs(inputs);
        script.frame();
    }
    assert_eq!(script.id(at), folder, "the folder is itself again");
    assert_eq!(script.pill(), label);
}

#[test]
fn a_folder_has_the_mark_of_an_app_in_it() {
    let _one = alone();
    let (mut script, _, at) = phone_with_folder(4, 4);
    let clears = seen(|s| s.clears);
    script.mark(4);
    script.frame();
    assert_eq!(script.marks(), [at]);
    assert_eq!(seen(|s| s.clears), clears, "a mark needs no new view");
}

#[test]
fn a_folder_taken_away_gives_its_apps_back() {
    use keys::{PAD_A as A, PAD_DPAD_DOWN as DOWN, PAD_Y as Y};
    let _one = alone();
    let (mut script, folder, _) = phone_with_folder(1, 4);
    script.select(folder);
    script.press(&[Y, A, DOWN, DOWN, DOWN, A]);
    script.frame();
    assert_eq!(doing().open, None, "nothing is left to set up");
    assert_eq!(script.view()[..STOCK.len()], STOCK);
    assert_eq!(script.view().len(), STOCK.len() + 1);
}

#[test]
fn up_and_down_past_the_grid_show_one_row_more() {
    use keys::{PAD_DPAD_DOWN as DOWN, PAD_DPAD_UP as UP};
    let _one = alone();
    let (mut script, own) = phone_with(12);
    let all = [&STOCK[..], &own].concat();
    let rows = |top: usize| &all[top * 4..top * 4 + 16];
    // The tile, the arrow, and the row that is the first then.
    let steps = [
        ("not from the row before", STOCK[8], DOWN, 0),
        ("the last row", own[1], DOWN, 1),
        ("again", own[6], DOWN, 2),
        ("it is the last", own[10], DOWN, 2),
        ("up", STOCK[8], UP, 1),
        ("to the first", STOCK[4], UP, 0),
    ];
    for (name, on, arrow, top) in steps {
        script.select(on);
        script.press(&[arrow]);
        assert_eq!(script.view(), rows(top), "{name}");
    }
}

#[test]
fn a_mark_stays_with_an_app_that_scrolls_away() {
    use keys::{PAD_DPAD_DOWN as DOWN, PAD_DPAD_UP as UP};
    let _one = alone();
    let (mut script, own) = phone_with(12);
    script.mark(4);
    script.select(own[1]);
    script.press(&[DOWN]);
    assert_eq!(script.marks(), [0], "it is the first now");
    script.mark(0);
    script.frame();
    assert_eq!(script.marks(), [0], "that one does not show");
    script.select(STOCK[4]);
    script.press(&[UP]);
    assert_eq!(script.marks(), [0, 4]);
}

#[test]
fn the_bar_shows_only_on_the_phone_s_screen_and_with_the_home() {
    let _one = alone();
    let (mut script, _) = phone_with(12);
    let bars = |script: &mut Script, screen: u64| {
        script.frame();
        scroll::Watch.read(screen, &[]);
        [7, 8].map(|screen| {
            let work = screens::finished(SCREEN.0, SCREEN.1, screen, Instant::now());
            work.paints.len()
        })
    };
    assert_eq!(bars(&mut script, 7), [1, 0]);
    assert_eq!(bars(&mut script, 8), [1, 0], "another picture of its size");
    script.inputs(false);
    assert_eq!(bars(&mut script, 7), [0, 0], "another app of the title's");
}

#[test]
fn an_app_shows_where_it_went_or_its_new_folder_does() {
    let _one = alone();
    let (mut script, own) = phone_with(12);
    assert!(put(Tile::App(own[11]), Place::NewFolder).is_some());
    script.frame();
    let folder = folder_id(0);
    assert_eq!(script.view(), [&STOCK[..], &[folder], &own[..3]].concat());
    assert!(put(Tile::App(own[11]), Place::Home).is_some());
    script.frame();
    assert_eq!(script.view(), [&STOCK[8..], &own].concat());
}

/// From the row that is first and the place left there, `arrow` leads to those of `to`, with the
/// highlight on no other tile on the way.
fn go(script: &mut Script, all: &[u32], from: (usize, usize), arrow: u32, to: (usize, usize)) {
    let rows = |top: usize| &all[top * 4..all.len().min(top * 4 + 16)];
    let ring = || seen(|s| s.ring);
    assert_eq!(script.view(), rows(from.0));
    script.select(rows(from.0)[from.1]);
    script.heard.clear();
    script.press(&[arrow]);
    assert_eq!(ring(), None, "{from:?}: no other tile on the way");
    assert_eq!(script.view(), rows(to.0), "{from:?}");
    script.reset();
    script.frame();
    let name = name_of(rows(to.0)[to.1]);
    assert_eq!((ring(), script.named()), (Some(to.1), name), "{from:?}");
    let elsewhere = script.heard.iter().any(|e| e[1] != to.1 as u32);
    assert!(!elsewhere, "{from:?}");
}

#[test]
fn the_highlight_goes_on_to_the_tile_the_arrow_leads_to() {
    use keys::{
        PAD_DPAD_DOWN as DOWN, PAD_DPAD_LEFT as LEFT, PAD_DPAD_RIGHT as RIGHT, PAD_DPAD_UP as UP,
    };
    let _one = alone();
    // Seven full rows, or the last with three of four: from one with none under it, down goes to the
    // last one there is.
    type Steps<'a> = &'a [((usize, usize), u32, (usize, usize))];
    let cases: [(usize, Steps); 2] = [
        (
            12,
            &[
                ((0, 15), DOWN, (1, 15)),
                ((1, 14), DOWN, (2, 14)),
                ((2, 1), UP, (1, 1)),
                ((1, 3), UP, (0, 3)),
                ((0, 15), RIGHT, (1, 12)),
                ((1, 15), RIGHT, (2, 12)),
                ((2, 0), LEFT, (1, 3)),
                ((1, 0), LEFT, (0, 3)),
            ],
        ),
        (
            11,
            &[
                ((0, 12), DOWN, (1, 12)),
                ((1, 15), DOWN, (2, 14)),
                ((2, 3), UP, (1, 3)),
            ],
        ),
    ];
    for (count, steps) in cases {
        apps::forget();
        *phone() = None;
        let (mut script, own) = phone_with(count);
        landing::pretend(BASE.load(Ordering::Acquire), pick as *const () as usize);
        let all = [&STOCK[..], &own].concat();
        for &(from, arrow, to) in steps {
            go(&mut script, &all, from, arrow, to);
        }
    }
}

#[test]
fn an_app_that_goes_leaves_the_focus_where_it_was() {
    let _one = alone();
    let (mut script, own) = phone_with(4);
    landing::pretend(BASE.load(Ordering::Acquire), pick as *const () as usize);
    // On another app, and on the one that goes: then the tile that took its place.
    for (on, gone) in [(own[3], own[0]), (own[1], own[1])] {
        script.select(on);
        let at = seen(|s| s.ring).unwrap();
        assert!(remove_app(gone));
        script.frame();
        script.reset();
        let ring = if on == gone { at } else { at - 1 };
        assert_eq!(seen(|s| s.ring), Some(ring));
    }
}

#[test]
fn an_app_that_goes_in_a_folder_leaves_the_focus_where_it_was() {
    let _one = alone();
    let (mut script, _) = phone_with(4);
    landing::pretend(BASE.load(Ordering::Acquire), pick as *const () as usize);
    script.select(STOCK[5]);
    // Its place, and then that of the tile that took it.
    for (to, ring) in [(Place::NewFolder, 5), (Place::Home, 6)] {
        assert!(put(Tile::Title(STOCK[5]), to).is_some());
        script.frame();
        script.reset();
        assert_eq!(seen(|s| s.ring), Some(ring), "{to:?}");
    }
}

#[test]
fn tab_with_a_modifier_does_not_change_the_home() {
    let _one = alone();
    let (mut script, _) = phone_with(1);
    script.frame();
    let cases: [(&[u8], bool); 3] = [
        (&[keys::VK_MENU], false),
        (&[keys::VK_LSHIFT], false),
        (&[], true),
    ];
    for (others, opens) in cases {
        for held in [&[][..], others, &[others, &[keys::VK_TAB]].concat(), &[]] {
            keyboard(&mut held.to_vec());
        }
        script.frame();
        assert_eq!(is_open(EDIT_ID), opens, "{others:x?}");
    }
}

#[test]
fn the_home_moves_on_with_a_modifier_held() {
    let _one = alone();
    let (mut script, own) = phone_with(12);
    script.select(own[1]);
    script.frame();
    let shift = keys::VK_LSHIFT;
    for held in [&[shift][..], &[shift, keys::VK_DOWN]] {
        keyboard(&mut held.to_vec());
    }
    script.frame();
    assert_eq!(script.view()[0], STOCK[4]);
}

#[test]
fn a_folder_s_window_goes_with_its_last_app() {
    let _one = alone();
    let (mut script, own) = phone_with(2);
    // The first folder stays, unseen, for its app to come back to.
    for (n, app, opened) in [(0, own[0], false), (1, own[1], true)] {
        assert!(put(Tile::App(app), Place::NewFolder).is_some());
        script.frame();
        let folder = folder_id(n);
        let at = script.view().iter().position(|&id| id == folder).unwrap();
        script.select(folder);
        script.tap(at);
        assert!(is_open(folder));
        if opened {
            script.press(&[keys::PAD_A]);
            assert!(is_open(app));
        }
        assert!(remove_app(app));
        script.frame();
        assert_eq!(doing().open, None, "with the app open: {opened}");
    }
}

#[test]
fn a_tile_the_title_changed_itself_costs_no_folder_its_apps() {
    let _one = alone();
    let (mut script, _) = phone_with(4);
    put_in(script.items[2] + ITEM_ID, 0x77u32);
    assert!(put(Tile::Title(STOCK[5]), Place::NewFolder).is_some());
    script.frame();
    let windows = desk().windows();
    let apps: Vec<Tile> = windows[0].entries.iter().map(|e| e.app).collect();
    assert_eq!((windows.len(), apps), (1, vec![Tile::Title(STOCK[5])]));
}

#[test]
fn the_player_s_picture_stays_over_the_title_s() {
    let _one = alone();
    let (mut script, _) = phone_with(1);
    let picture = ("sea.jpg".to_owned(), View::default());
    let key = wall::pretend(picture.clone());
    let background = script.home + title::BACKGROUND;
    set_phone(Some(picture));
    script.frame();
    assert_eq!(get::<u64>(background), key);
    put_in(background, WALL + 1);
    // SAFETY: the native's cells, as the watch lends them.
    unsafe { field_changed(0, 0, [background].as_ptr(), 1, [0u64].as_ptr()) };
    assert_eq!(get::<u64>(background), key, "the script wrote its own");
    set_phone(Some(("gone.jpg".to_owned(), View::default())));
    script.frame();
    let shown = get::<u64>(background);
    assert!(
        shown == key || shown == WALL + 1,
        "{shown:#x}: one there is"
    );
    set_phone(None);
    script.frame();
    assert_eq!(get::<u64>(background), WALL + 1);
    assert!(!ENDED.load(Ordering::Acquire));
}

#[test]
fn a_change_that_fails_on_its_way_leaves_the_title_s_apps() {
    let _one = alone();
    let (mut script, own) = phone_with(4);
    assert!(put(Tile::Title(STOCK[5]), Place::NewFolder).is_some());
    seen(|s| s.breaks = Some(script.items[5] - 8));
    script.frame();
    assert_eq!(seen(|s| s.breaks), None);
    let left = [&STOCK[..5], &STOCK[6..]].concat();
    assert!(script.view().starts_with(&left), "{:x?}", script.view());
    assert!(put(Tile::Title(STOCK[5]), Place::Home).is_some());
    script.open_phone();
    assert_eq!(script.view(), [&STOCK[..], &own].concat());
}

#[test]
fn back_on_the_home_is_the_title_s() {
    let _one = alone();
    let (mut script, _) = phone_with(1);
    script.event(FOCUS_LOST, 0, STOCK[0]);
    script.event(SELECT, 0, EXIT);
    assert_eq!(script.heard.len(), 2);
    script.put_away();
    assert!(!holds());
    assert!(listed().is_empty());
}

#[test]
fn nothing_of_ours_stays_once_the_phone_is_put_away() {
    let _one = alone();
    for does in [Does::Opens, Does::Overlays] {
        apps::forget();
        *phone() = None;
        let (mut script, id, app) = phone_with_late(does);
        add_more(8);
        script.frame();
        scroll::Watch.read(7, &[]);
        let paints = || {
            let work = screens::finished(SCREEN.0, SCREEN.1, 7, Instant::now());
            work.paints.len()
        };
        assert_eq!(paints(), 1, "{does:?}: the bar");
        script.tap(OURS);
        assert_eq!(doing().open, Some(id), "{does:?}");
        app.told();
        script.put_away();
        assert_eq!((doing().open, paints()), (None, 0), "{does:?}");
        let closed: &[&str] = match does {
            Does::Opens => &["closed"],
            _ => &[],
        };
        assert_eq!(app.told(), closed, "{does:?}");
    }
}

#[test]
fn the_title_s_name_is_back_before_its_grid_is_filled_unless_it_wrote_another() {
    let _one = alone();
    let (mut script, _, _) = phone_with_late(Does::Opens);
    for (wrote, want) in [(None, STOCK[0] ^ 1), (Some(5), 5)] {
        script.select(STOCK[0]);
        script.select(script.id(OURS));
        assert_eq!(script.named(), "Late");
        if let Some(label) = wrote {
            put_in(script.home + title::PILL_LABEL, label);
        }
        let grid = [script.home + GRID_FIELD];
        // SAFETY: the native's cells, as the watch lends them.
        unsafe { cleared(0, 0, grid.as_ptr(), 1, [0u64].as_ptr()) };
        assert_eq!(script.pill(), want, "{wrote:?}");
        script.open_phone();
    }
}

#[test]
fn the_title_sees_every_input_but_those_taken() {
    use keys::{MOUSE_LEFT, MOUSE_RIGHT, PAD_A, PAD_DPAD_DOWN as DOWN, PAD_Y};
    const OTHER: u8 = 0x80;
    let _one = alone();
    let (mut script, id, _) = phone_with_late(Does::Opens);
    add_more(8);
    script.frame();
    let all = PAD.iter().fold(0, |all, (button, _)| all | button);
    let (left, right) = (MOUSE_LEFT as u8, MOUSE_RIGHT as u8);
    script.tap(OURS);
    assert_eq!(pad(0, [0.0; 2]).0, all, "an app");
    assert_eq!(mouse(left | right | OTHER, 3), (OTHER, 0), "an app");
    mouse(0, 0);
    script.press(&[keys::PAD_B]);
    assert_eq!(doing().open, None);
    // On the last row that shows, with more under it.
    script.select(id);
    script.frame();
    pad(0, [0.0; 2]);
    let took = pad(PAD_A | PAD_Y | DOWN, [0.0; 2]);
    assert_eq!(took.0, PAD_Y | DOWN, "the home");
    assert_eq!(mouse(left | OTHER, 3), (left | OTHER, 3), "the home");
}

#[test]
fn a_title_with_other_code_is_not_known() {
    static CODE: [u8; 3] = [1, 2, 3];
    let title = Title {
        base: CODE.as_ptr() as usize,
    };
    let first = ("first", 0, &[1, 2][..]);
    assert_eq!(title.known(&[first, ("last", 2, &[3])]), Ok(()));
    let why = title.known(&[first, ("last", 2, &[4])]).unwrap_err();
    assert!(why.contains("last"), "{why}");
}

/// An app that notes what it is told.
#[derive(Default)]
struct Noted(Mutex<Vec<&'static str>>);
impl Noted {
    fn note(&self, what: &'static str) {
        self.0.lock().unwrap().push(what);
    }
    fn told(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}
impl App for Noted {
    fn chosen(&self) {
        self.note("chosen");
    }
    fn opened(&self) {
        self.note("opened");
    }
    fn press(&self, press: u8, _: bool) -> bool {
        self.note(if press == BACK { "back" } else { "press" });
        false
    }
    fn closed(&self, _: Why) {
        self.note("closed");
    }
}

const PICTURE: u64 = 0xF00D;
/// The place of the first app of PengVIn's.
const OURS: usize = STOCK.len();

fn listing(name: &str, does: Does) -> Listing {
    Listing {
        name: name.into(),
        face: Face::Title(PICTURE, None),
        does,
        ..Listing::default()
    }
}

fn add_more(count: usize) {
    let more = |n| add_app(&format!("more{n}"), Listing::default(), Arc::new(Quiet));
    assert!((0..count).all(|n| more(n).is_some()));
}

/// The phone up with none, and then an app that has the focus.
fn phone_with_late(does: Does) -> (Script, u32, Arc<Noted>) {
    let mut script = Script::new();
    assert!(prepare());
    script.open_phone();
    assert_eq!(script.view(), STOCK);
    let app = Arc::new(Noted::default());
    let id = add_app("late", listing("Late", does), app.clone()).unwrap();
    script.frame();
    assert_eq!(script.view(), [&STOCK[..], &[id]].concat());
    script.select(id);
    (script, id, app)
}

#[test]
fn the_screen_is_dark_until_the_app_paints_and_only_that_one_can() {
    let _one = alone();
    let (mut script, id, _) = phone_with_late(Does::Opens);
    let pixel = || {
        let work = screens::finished(SCREEN.0, SCREEN.1, 9, Instant::now());
        let paint = work.paints.last().map(|p| p.memory().bytes()[..4].to_vec());
        paint.unwrap_or_default()
    };
    let white = vec![255; SCREEN.0 as usize * SCREEN.1 as usize * 4];
    assert!(!paint(id, &white), "it is not open");
    script.tap(OURS);
    screen::Watch.read(9, &[]);
    assert_eq!(pixel(), [16, 16, 18, 255]);
    assert!(!paint(id + 1, &white) && !paint(id, &white[4..]));
    assert_eq!(pixel(), [16, 16, 18, 255]);
    assert!(paint(id, &white));
    assert_eq!(pixel(), [255; 4]);
}

#[test]
fn the_player_walks_with_an_app_open_unless_it_has_the_keys_and_the_stick() {
    let _one = alone();
    let (mut script, _, app) = phone_with_late(Does::Opens);
    script.tap(OURS);
    deliver();
    app.told();
    for (walk, key, title, told) in [
        (true, b'W', true, false),
        (true, b'A', true, false),
        (true, b'S', true, false),
        (true, b'D', true, false),
        (true, keys::VK_UP, false, true),
        (false, b'W', false, true),
    ] {
        set_walks_in_apps(walk);
        keyboard(&mut Vec::new());
        let mut held = vec![key];
        keyboard(&mut held);
        deliver();
        assert_eq!(held == [key], title, "{walk} {key:#x}: the title sees it");
        assert_eq!(
            app.told() == ["press"],
            told,
            "{walk} {key:#x}: the app does"
        );
    }
    for walk in [true, false] {
        set_walks_in_apps(walk);
        pad(0, [0.0; 2]);
        let (_, kept) = pad(0, [0.0, 1.0]);
        deliver();
        assert_eq!(!kept, walk, "{walk} the stick: the title sees it");
        assert_eq!(
            app.told().is_empty(),
            walk,
            "{walk} the stick: the app does not"
        );
    }
}

#[test]
fn the_player_walks_on_the_home_s_last_row_whatever_an_app_has() {
    let _one = alone();
    let (mut script, own) = phone_with(12);
    set_walks_in_apps(false);
    script.select(own[1]);
    script.frame();
    keyboard(&mut Vec::new());
    pad(0, [0.0; 2]);
    let mut held = vec![b'S'];
    keyboard(&mut held);
    assert_eq!(held, b"S");
    assert_eq!(pad(0, [0.0, -1.0]), (0, false), "the stick");
    script.frame();
    assert_eq!(script.view()[0], STOCK[0], "the home stays where it is");
}

#[test]
fn a_window_is_laid_over_the_home_and_an_app_in_place_of_it() {
    let _one = alone();
    let (mut script, own) = phone_with(1);
    assert!(put(Tile::App(own[0]), Place::NewFolder).is_some());
    script.frame();
    let folder = folder_id(0);
    script.select(folder);
    script.tap(STOCK.len());
    assert!(is_open(folder));
    screen::Watch.read(9, &[]);
    let white = vec![255; SCREEN.0 as usize * SCREEN.1 as usize * 4];
    let shows = || {
        let work = screens::finished(SCREEN.0, SCREEN.1, 9, Instant::now());
        let paint = work.paints.last().unwrap();
        let first = paint.memory().bytes()[..4].to_vec();
        (first, paint.style.blend)
    };
    assert!(paint(folder, &white));
    assert_eq!(shows(), (vec![255; 4], true));
    script.press(&[keys::PAD_A]);
    assert!(is_open(own[0]));
    assert_eq!(
        shows(),
        (vec![16, 16, 18, 255], false),
        "it painted nothing"
    );
}

#[test]
fn an_app_added_while_the_phone_is_up_opens() {
    let _one = alone();
    let (mut script, id, app) = phone_with_late(Does::Opens);
    assert_eq!(add_app("late", Listing::default(), app.clone()), None);
    assert_eq!(get::<u64>(item(script.home, OURS) + ITEM_ICON), PICTURE);
    assert_eq!(script.named(), "Late");
    let tile = listed().into_iter().find(|t| t.id == id).unwrap();
    assert_eq!(
        (tile.name.as_str(), tile.icon, tile.kind, tile.shown),
        ("Late", PICTURE, Kind::App, true)
    );
    script.tap(OURS);
    script.press(&[keys::PAD_A, keys::PAD_B]);
    assert_eq!(app.told(), ["chosen", "opened", "press", "back", "closed"]);
}

#[test]
fn an_icon_beside_a_picture_of_the_title_s_is_for_folders() {
    let _one = alone();
    let (mut script, id, app) = phone_with_late(Does::Opens);
    assert!(matches!(apps::face(id), Picture::Title(PICTURE)));
    let icon = Icon {
        width: 1,
        height: 1,
        rgba: vec![9; 4],
    };
    let both = Listing {
        face: Face::Title(PICTURE, Some(icon.clone())),
        ..listing("Late", Does::Opens)
    };
    assert!(change_app(id, both, app));
    assert!(matches!(apps::face(id), Picture::Own(own) if *own == icon));
    script.frame();
    assert_eq!(get::<u64>(item(script.home, OURS) + ITEM_ICON), PICTURE);
}

#[test]
fn a_new_name_a_mark_and_a_lock_show_at_once() {
    let _one = alone();
    let (mut script, id, app) = phone_with_late(Does::Opens);
    assert!(change_app(id, listing("Later", Does::Opens), app.clone()));
    assert!(mark_app(id, false, true));
    script.frame();
    assert_eq!(script.named(), "Later");
    assert_eq!(script.marks(), [OURS]);

    assert!(mark_app(id, true, false));
    script.frame();
    let pill = Title::pill(script.home);
    assert_eq!(pill, Some(state::Pill::LOCKED));
    let ours = listed().into_iter().find(|t| t.id == id).unwrap();
    assert_eq!((ours.enabled, ours.mark), (false, false));
    assert!(script.marks().is_empty());
    script.tap(OURS);
    assert_eq!(app.told(), ["chosen"]);
    assert_eq!(doing().open, None, "a locked one does not open");
    assert!(!open_app(id));
}

#[test]
fn a_mod_opens_and_closes_its_app() {
    let _one = alone();
    let (mut script, id, app) = phone_with_late(Does::Opens);
    script.frame();
    assert!(open_app(id));
    script.frame();
    assert_eq!(doing().open, Some(id));
    assert!(!open_app(id), "the home is not free");
    assert!(close_app(id));
    script.frame();
    assert_eq!(app.told(), ["chosen", "opened", "closed"]);
}

#[test]
fn the_home_waits_for_an_app_that_draws_itself() {
    let _one = alone();
    let (mut script, id, app) = phone_with_late(Does::Overlays);
    let without = script.view();
    script.tap(OURS);
    script.frame();
    assert_eq!((doing().open, holds()), (Some(id), false));
    let more = add_app("more", listing("More", Does::Opens), app.clone()).unwrap();
    script.press(&[keys::PAD_Y]);
    assert_eq!((is_open(EDIT_ID), script.view()), (false, without.clone()));
    assert!(close_app(id));
    assert!(!close_app(id));
    script.frame();
    assert_eq!(script.view(), [&without[..], &[more]].concat());
    assert!(holds());
    script.tap(OURS);
    script.select(id);
    assert_eq!(doing().open, None, "the player is on the home again");
    assert_eq!(app.told(), ["chosen", "chosen"]);
}

#[test]
fn an_app_can_stand_for_one_of_the_title_s() {
    let _one = alone();
    let (mut script, id, app) = phone_with_late(Does::Title(STOCK[4]));
    script.heard.clear();
    script.tap(OURS);
    script.frame();
    let slot = OURS as u32;
    assert_eq!(
        script.heard,
        [[FOCUS, slot, STOCK[4]], [SELECT, slot, LAUNCH]]
    );
    assert_eq!(app.told(), ["chosen"]);
    for inputs in [false, true] {
        script.inputs(inputs);
        script.frame();
    }
    assert_eq!(script.named(), "Late");
    let ids = [4, OURS].map(|at| script.id(at));
    assert_eq!(ids, [STOCK[4], id], "each tile is itself again");
}

#[test]
fn an_app_that_goes_while_it_is_open_keeps_its_place_for_later() {
    let _one = alone();
    let (mut script, id, app) = phone_with_late(Does::Opens);
    let more = add_app("more", listing("More", Does::Opens), app.clone()).unwrap();
    script.tap(OURS);
    assert_eq!(app.told(), ["chosen", "opened"]);
    assert!(remove_app(id));
    assert!(!remove_app(id));
    script.frame();
    assert_eq!(script.view(), [&STOCK[..], &[more]].concat());
    assert_eq!((app.told().len(), doing().open), (0, None));
    let again = add_app("late", listing("Late", Does::Opens), app).unwrap();
    assert_ne!(again, id);
    script.frame();
    assert_eq!(script.view(), [&STOCK[..], &[again, more]].concat());
}

/// An app that does something as it is chosen.
struct AsChosen<F>(F);
impl<F: Fn() + Send + Sync + 'static> App for AsChosen<F> {
    fn chosen(&self) {
        (self.0)();
    }
    fn opened(&self) {}
    fn press(&self, _: u8, _: bool) -> bool {
        false
    }
}

#[test]
fn an_app_is_gone_once_none_of_its_calls_runs() {
    let _one = alone();
    let (mut script, id, _) = phone_with_late(Does::Opens);
    let (done, removed) = std::sync::mpsc::channel();
    let removed = Arc::new(Mutex::new(removed));
    let during = Arc::new(Mutex::new(None));
    let (waits, early) = (removed.clone(), during.clone());
    let chosen = move || {
        let done = done.clone();
        std::thread::spawn(move || done.send(remove_app(id)));
        let before = waits
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_millis(50));
        *early.lock().unwrap() = Some(before.is_ok());
    };
    assert!(change_app(
        id,
        listing("Late", Does::Opens),
        Arc::new(AsChosen(chosen))
    ));
    script.tap(OURS);
    assert_eq!(
        *during.lock().unwrap(),
        Some(false),
        "it was gone while its call ran"
    );
    assert_eq!(removed.lock().unwrap().recv(), Ok(true));
}

#[test]
fn an_app_can_be_removed_from_its_own_call() {
    let _one = alone();
    let (mut script, id, _) = phone_with_late(Does::Opens);
    let (done, removed) = std::sync::mpsc::channel();
    let chosen = AsChosen(move || done.send(remove_app(id)).unwrap());
    assert!(change_app(
        id,
        listing("Late", Does::Opens),
        Arc::new(chosen)
    ));
    script.tap(OURS);
    assert_eq!(removed.try_recv(), Ok(true));
}

#[test]
fn an_app_the_phone_cannot_take_leaves_nothing() {
    let _one = alone();
    let _title_with_other_code = Script::new();
    WATCHING.store(false, Ordering::Release);
    let app = Arc::new(Quiet);
    assert_eq!(
        add_app("app", listing("App", Does::Opens), app.clone()),
        None
    );
    assert_eq!((app_of("app"), Arc::strong_count(&app)), (None, 1));
}

#[test]
fn a_stick_leans_one_way_at_a_time_and_lets_go_late() {
    let cases = [
        ("the middle", 0, [0.0, 0.0], 0),
        ("not far enough", 0, [0.0, 0.45], 0),
        ("up", 0, [0.2, 0.9], UP),
        ("down", 0, [0.2, -0.9], DOWN),
        ("left", 0, [-0.9, 0.2], LEFT),
        ("right", 0, [0.9, 0.2], RIGHT),
        ("still held", RIGHT, [0.4, 0.0], RIGHT),
        ("the other way", LEFT, [0.4, 0.0], 0),
        ("let go", RIGHT, [0.25, 0.0], 0),
    ];
    for (name, was, stick, want) in cases {
        assert_eq!(leaning(was, stick), want, "{name}");
    }
}
