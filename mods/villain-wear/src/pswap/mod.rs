//! Protagonist Swap 2.2 (alpha-2.2 + Villain Wear's `wardrobe = always` patch), built into Villain Wear (owner 12-12:
//! "take everything we need from protag-swap to make our model switching work the way it was intended"). The
//! look hooks, story-cast roster, settings file and lead-state research run unchanged from the mod's source
//! (protag-swap-vw, GPL-3.0-or-later; its LICENSE and credits apply to this module). Left
//! out: the mod's own menu (ui.rs; Villain Wear's model menu writes `protagonist-swap.ini` instead), its key
//! hiding (iat.rs), its winmm exports and DllMain. Its log stays its own: protagonist-swap.log beside the DLL.

#![allow(dead_code, non_snake_case, static_mut_refs, clippy::all)]

#[allow(dead_code)]
mod datapatch;
pub mod hook;
pub mod mem;
pub mod roster;
pub mod settings;
pub mod watch;
pub mod wears;

use std::io::Write;
use std::path::PathBuf;
use std::sync::{OnceLock, mpsc};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::Duration;

/// Data directory where `protagonist-swap.ini` and `protagonist-swap.log` live.
pub(crate) static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static LOG_TX: OnceLock<mpsc::SyncSender<String>> = OnceLock::new();
/// The hooks went in.
pub static INSTALLED: AtomicBool = AtomicBool::new(false);

fn log_sender() -> Option<&'static mpsc::SyncSender<String>> {
    let dir = DATA_DIR.get()?;
    Some(LOG_TX.get_or_init(|| {
        let log_path = dir.join("protagonist-swap.log");
        let (tx, rx) = mpsc::sync_channel::<String>(1024);
        let _ = std::thread::Builder::new()
            .name("pswap-log".to_owned())
            .spawn(move || {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log_path)
                    .ok();
                for entry in rx {
                    if file.is_none() {
                        file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&log_path)
                            .ok();
                    }
                    if let Some(f) = file.as_mut() {
                        if f.write_all(entry.as_bytes()).is_ok() {
                            let _ = f.flush();
                        } else {
                            file = None;
                        }
                    }
                }
            });
        tx
    }))
}

pub(crate) fn log(line: &str) {
    let Some(tx) = log_sender() else { return };
    let msg = format!("{}  {line}\n", crate::local_timestamp());
    let _ = tx.try_send(msg);
}

/// Installs Protagonist Swap hooks synchronously before title threads start, then starts
/// the settings-reload loop thread.
pub fn start(data_dir: PathBuf, game: usize) {
    if DATA_DIR.set(data_dir).is_err() {
        return;
    }
    if let Some(dir) = DATA_DIR.get() {
        let file = dir.join("protagonist-swap.log");
        if std::fs::metadata(&file).is_ok_and(|m| m.len() > 4 * 1024 * 1024) {
            let _ = std::fs::remove_file(&file);
        }
    }
    log(&format!("Protagonist Swap 2.2 (built into Villain Wear) started; game at 0x{game:X}"));
    if let Some(line) = settings::reload() {
        log(&line);
    }
    if wears::code_ready(game) {
        match wears::install(game) {
            Ok(()) => INSTALLED.store(true, Release),
            Err(e) => {
                log(&format!("the hooks were NOT placed, the swap stays off: {e}"));
                return;
            }
        }
    } else {
        log("the game's code did not look as this build has it: the swap stays off");
        return;
    }
    let _ = std::thread::Builder::new()
        .name("pswap-reload".to_owned())
        .spawn(move || {
            while !crate::stopping() {
                if let Some(line) = settings::reload() {
                    log(&line);
                }
                wears::body_give_back(None, true);
                for _ in 0..10 {
                    if crate::stopping() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
}
