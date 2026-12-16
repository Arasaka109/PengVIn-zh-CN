//! The settings (kept from the Vicky mod): `vicky-swap.ini` beside the DLL, read again every second while the game
//! runs (the F1 rows VICKI LOOK and VICKI WARDROBE of the Darner build), and VICKY MOD on/off,
//! which F5 switches (also kept in the file).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::Relaxed};

pub use crate::wears_logic::Wardrobe;

static LOOK: AtomicUsize = AtomicUsize::new(0);
static WARDROBE: AtomicU8 = AtomicU8::new(0);
static RESTORE: AtomicBool = AtomicBool::new(false);
/// The file's `mod` as last read (2: not read yet): only a change of it in the file overrides F5.
static FILE_MOD: AtomicU8 = AtomicU8::new(2);

pub fn look() -> usize {
    LOOK.load(Relaxed)
}

pub fn wardrobe() -> Wardrobe {
    match WARDROBE.load(Relaxed) {
        1 => Wardrobe::On,
        2 => Wardrobe::Auto,
        _ => Wardrobe::Off,
    }
}

/// VICKY MOD off: nothing is dressed in the other look, and Lucia gets her own look back.
pub fn restore() -> bool {
    RESTORE.load(Relaxed)
}

const DEFAULT_FILE: &str = "\
; Villain Wear (replaces the Vicky mod; same file, so earlier settings carry over). Read again while the game runs.
; look: Vicky's outfit, 0 to 14 (her own looks as the game has them).
; wardrobe: off (always the look above), auto, or on (the game's wardrobe, barber and shops on her).
; mod: on, or off (Lucia as the game has her).
; F5 in the game opens the menu, where all of these are set; its changes are written here.
look = 0
wardrobe = off
mod = on
";

pub fn file() -> Option<PathBuf> {
    crate::beside("vicky-swap.ini")
}

/// Reads the file (writing the default one if there is none). Returns a line for the log when
/// something changed.
pub fn reload() -> Option<String> {
    let path = file()?;
    if !path.exists() {
        let _ = std::fs::write(&path, DEFAULT_FILE);
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let cur = match WARDROBE.load(Relaxed) {
        1 => Wardrobe::On,
        2 => Wardrobe::Auto,
        _ => Wardrobe::Off,
    };
    let parsed = crate::wears_logic::parse_settings(&text, look(), cur);
    let (look, wardrobe, file_off) = (
        parsed.look,
        match parsed.wardrobe {
            Wardrobe::On => 1,
            Wardrobe::Auto => 2,
            Wardrobe::Off => 0,
        },
        parsed.mod_off,
    );
    let changed_look = look != LOOK.swap(look, Relaxed);
    let changed_wardrobe = wardrobe != WARDROBE.swap(wardrobe, Relaxed);
    let mut restore = self::restore();
    let mut changed_restore = false;
    if let Some(off) = file_off {
        if FILE_MOD.swap(off as u8, Relaxed) != off as u8 {
            restore = off;
            changed_restore = restore != RESTORE.swap(restore, Relaxed);
        }
    }
    let changed = changed_look || changed_wardrobe || changed_restore;
    changed.then(|| format!("settings: look {look}, wardrobe {:?}, mod {}", self::wardrobe(), if restore { "OFF" } else { "ON" }))
}

/// The menu's changes: applied at once and written to the file, so the next start keeps them.
pub fn set_look(n: usize) {
    LOOK.store(n.min(63), Relaxed);
    save();
}

pub fn set_wardrobe(w: Wardrobe) {
    WARDROBE.store(match w { Wardrobe::Off => 0, Wardrobe::On => 1, Wardrobe::Auto => 2 }, Relaxed);
    save();
}

pub fn set_restore(off: bool) {
    RESTORE.store(off, Relaxed);
    save();
}

/// Writes the file with the current values (to a new file, then put in place, so that a read
/// in the meantime never sees half of it).
fn save() {
    let Some(path) = file() else { return };
    let off = restore();
    FILE_MOD.store(off as u8, Relaxed);
    let head: String = DEFAULT_FILE.lines().filter(|l| l.starts_with(';')).map(|l| format!("{l}\r\n")).collect();
    let text = format!(
        "{head}look = {}\r\nwardrobe = {}\r\nmod = {}\r\n",
        look(),
        match wardrobe() { Wardrobe::Off => "off", Wardrobe::On => "on", Wardrobe::Auto => "auto" },
        if off { "off" } else { "on" }
    );
    let tmp = path.with_extension("ini.new");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}