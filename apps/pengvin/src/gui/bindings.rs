use std::io::Write;
use std::rc::Rc;

use pengvin_gui::locale::en;
use pengvin_gui::slint::Model;
use pengvin_gui::{AppWindow, BindingRow, Page};
use rico::keyboard_events::{DEFAULT_KEY_BINDS, MOVEMENT, PARTIAL_PRESS, bindings};
use rico::settings::KeyBinds;

use super::{
    App, settings,
    view::{model, s, strings},
    worded,
};

/// Why a binding was refused: an English sentence with its values apart, so it is translated where it is shown.
#[derive(Debug)]
pub(super) struct Refusal {
    text: String,
    values: Vec<(&'static str, String)>,
}

impl Refusal {
    fn new(text: &'static str, values: Vec<(&'static str, String)>) -> Self {
        Self { text: text.to_owned(), values }
    }

    /// The refusal in the window's language.
    fn worded(&self, ui: &AppWindow) -> String {
        let values: Vec<(&str, &str)> = self.values.iter().map(|(name, value)| (*name, value.as_str())).collect();
        worded(ui, &self.text, &values)
    }
}

/// A parser's words, shown as they are.
impl From<String> for Refusal {
    fn from(text: String) -> Self {
        Self { text, values: Vec::new() }
    }
}

pub(super) struct Editor {
    original: String,
    text: String,
    query: String,
    inline: bool,
}

pub(super) const KEYS: &str = "Space Enter Esc Tab Shift Ctrl Alt Backspace LeftClick RightClick MiddleClick Mouse4 Mouse5 WheelUp WheelDown A B C D E F G H I J K L M N O P Q R S T U V W X Y Z 0 1 2 3 4 5 6 7 8 9 F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12 RightShift RightCtrl RightAlt CapsLock Insert Delete Home End PageUp PageDown ArrowUp ArrowDown ArrowLeft ArrowRight Comma Period Minus Equals LeftBracket RightBracket Semicolon Quote Slash Backslash Backquote Numpad0 Numpad1 Numpad2 Numpad3 Numpad4 Numpad5 Numpad6 Numpad7 Numpad8 Numpad9";

fn pressed(text: &str) -> Option<usize> {
    use pengvin_gui::slint::platform::Key;
    let mut chars = text.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let names = [
        (Key::Space, "Space"),
        (Key::Return, "Enter"),
        (Key::Tab, "Tab"),
        (Key::Backspace, "Backspace"),
        (Key::Shift, "Shift"),
        (Key::ShiftR, "RightShift"),
        (Key::Control, "Ctrl"),
        (Key::ControlR, "RightCtrl"),
        (Key::Alt, "Alt"),
        (Key::AltGr, "RightAlt"),
        (Key::CapsLock, "CapsLock"),
        (Key::Delete, "Delete"),
        (Key::UpArrow, "ArrowUp"),
        (Key::DownArrow, "ArrowDown"),
        (Key::LeftArrow, "ArrowLeft"),
        (Key::RightArrow, "ArrowRight"),
        (Key::Insert, "Insert"),
        (Key::Home, "Home"),
        (Key::End, "End"),
        (Key::PageUp, "PageUp"),
        (Key::PageDown, "PageDown"),
    ];
    let name = if let Some((_, name)) = names.into_iter().find(|(key, _)| char::from(*key) == first)
    {
        name.to_owned()
    } else if (char::from(Key::F1)..=char::from(Key::F12)).contains(&first) {
        format!("F{}", first as u32 - char::from(Key::F1) as u32 + 1)
    } else {
        match first {
            ',' => "Comma",
            '.' => "Period",
            '-' => "Minus",
            '=' => "Equals",
            '[' => "LeftBracket",
            ']' => "RightBracket",
            ';' => "Semicolon",
            '\'' => "Quote",
            '/' => "Slash",
            '\\' => "Backslash",
            '`' => "Backquote",
            _ => {
                return KEYS
                    .split_whitespace()
                    .position(|key| key.eq_ignore_ascii_case(text));
            }
        }
        .to_owned()
    };
    KEYS.split_whitespace().position(|key| key == name)
}

/// The text of the key bindings a profile uses.
pub(super) fn key_binds(binds: &KeyBinds) -> Result<String, String> {
    Ok(match binds {
        KeyBinds::BuiltIn => DEFAULT_KEY_BINDS.to_owned(),
        KeyBinds::File(file) => settings::binding_file(file)?,
        KeyBinds::Keys(binds) => binds.actions(),
    })
}

/// The actions most people look for, first.
pub(super) const COMMON: [&str; 15] = [
    "MOVE_FORWARD",
    "MOVE_BACK",
    "MOVE_LEFT",
    "MOVE_RIGHT",
    PARTIAL_PRESS.0,
    "INPUT_SPRINT",
    "INPUT_JUMP",
    "INPUT_DUCK",
    "INPUT_COVER",
    "INPUT_ENTER",
    "INPUT_VEH_EXIT",
    "INPUT_VEH_HANDBRAKE",
    "INPUT_MAP",
    "INPUT_LOOK_BEHIND",
    "INPUT_NEXT_CAMERA",
];

/// The names [`readable`] gives the built-in bindings' actions and conditions, listed so the translations carry them.
#[allow(dead_code)]
const NAMES: &[&str] = &[
    en("Attack"),
    en("Change camera"),
    en("Cinematic cam"),
    en("Cinematic cam change shot"),
    en("Cinematic cam hold"),
    en("Context a"),
    en("Context action alt"),
    en("Context b"),
    en("Context lt"),
    en("Context rt"),
    en("Context secondary"),
    en("Context x"),
    en("Context y"),
    en("Cover"),
    en("Cover aim"),
    en("Crouch"),
    en("Cursor accept"),
    en("Cursor scroll down"),
    en("Cursor scroll up"),
    en("Dive"),
    en("Dive ascend"),
    en("Document scroll down only"),
    en("Document scroll up only"),
    en("Drop"),
    en("Drop ammo"),
    en("Drop weapon"),
    en("Emote greet"),
    en("Emote taunt"),
    en("Enter vehicle"),
    en("Exit vehicle"),
    en("Feed interact"),
    en("Feed interact hold"),
    en("Focus cam"),
    en("Focus cam hold"),
    en("Game menu accept"),
    en("Game menu cancel"),
    en("Game menu down"),
    en("Game menu extra option"),
    en("Game menu ls"),
    en("Game menu option"),
    en("Game menu rs"),
    en("Game menu scroll backward"),
    en("Game menu scroll forward"),
    en("Game menu tab left"),
    en("Game menu tab left alt"),
    en("Game menu tab left secondary"),
    en("Game menu tab right"),
    en("Game menu tab right alt"),
    en("Game menu tab right secondary"),
    en("Game menu up"),
    en("Interact lockon a"),
    en("Interact lockon neg"),
    en("Interact lockon pos"),
    en("Interact lockon rob"),
    en("Interact lockon study binoculars"),
    en("Interact lockon target info"),
    en("Interact lockon toggle"),
    en("Interact lockon track animal"),
    en("Interact lockon y"),
    en("Interact neg"),
    en("Interact option1"),
    en("Interact pos"),
    en("Item inspect zoom"),
    en("Jump"),
    en("Look behind"),
    en("Loot"),
    en("Loot2"),
    en("Loot3"),
    en("Map"),
    en("Map menu accept"),
    en("Map menu cancel"),
    en("Map menu extra option"),
    en("Map menu ls"),
    en("Map menu option"),
    en("Map menu right"),
    en("Map menu rs"),
    en("Map poi"),
    en("Melee attack"),
    en("Melee attack heavy"),
    en("Melee attack light"),
    en("Melee block"),
    en("Melee counter"),
    en("Melee grapple"),
    en("Melee grapple attack"),
    en("Melee grapple attack heavy"),
    en("Melee grapple attack light"),
    en("Melee grapple release"),
    en("Menu accept"),
    en("Menu cancel"),
    en("Menu down"),
    en("Menu lb"),
    en("Menu ls"),
    en("Menu pause alternate"),
    en("Menu photo mode"),
    en("Menu rb"),
    en("Menu rdown"),
    en("Menu rright"),
    en("Menu rs"),
    en("Menu social club secondary"),
    en("Menu up"),
    en("Menu x"),
    en("Menu y"),
    en("Minigame action"),
    en("Minigame fishing hook"),
    en("Minigame quit"),
    en("Minigame right action"),
    en("Move back"),
    en("Move forward"),
    en("Move left"),
    en("Move right"),
    en("Multiplayer info"),
    en("Next weapon"),
    en("Open emote wheel"),
    en("Open photo mode"),
    en("Open wheel menu"),
    en("Pad circle"),
    en("Pad cross"),
    en("Pad dpad down"),
    en("Pad dpad left"),
    en("Pad dpad right"),
    en("Pad dpad up"),
    en("Pad l1"),
    en("Pad l2"),
    en("Pad l3"),
    en("Pad options"),
    en("Pad r1"),
    en("Pad r2"),
    en("Pad r3"),
    en("Pad square"),
    en("Pad triangle"),
    en("Pad view"),
    en("Parachute attack"),
    en("Parachute deploy"),
    en("Parachute toggle holster"),
    en("Partial press"),
    en("Pause"),
    en("Phone"),
    en("Photo mode"),
    en("Pickup"),
    en("Pickup carriable"),
    en("Pickup carriable2"),
    en("Player menu"),
    en("Prev weapon"),
    en("Prompt page next"),
    en("Quick equip item"),
    en("Quick use item"),
    en("Quick use item alt"),
    en("Quit"),
    en("Radial menu slot nav next"),
    en("Radial menu slot nav prev"),
    en("Release"),
    en("Reload"),
    en("Reveal hud"),
    en("Script lb"),
    en("Script rdown"),
    en("Script rright"),
    en("Script rt"),
    en("Select next weapon"),
    en("Select next wheel"),
    en("Select prev weapon"),
    en("Select radar mode"),
    en("Shop bounty"),
    en("Shop buy"),
    en("Shop change currency"),
    en("Shop sell"),
    en("Shop special"),
    en("Skip cutscene"),
    en("Skip sequence"),
    en("Sniper zoom in only"),
    en("Sniper zoom in secondary"),
    en("Sniper zoom out only"),
    en("Sniper zoom out secondary"),
    en("Special ability"),
    en("Special ability action"),
    en("Special ability exit"),
    en("Sprint"),
    en("Switch camera"),
    en("Switch character"),
    en("Switch firing mode"),
    en("Switch shoulder"),
    en("Talk"),
    en("Toggle holster"),
    en("Toggle weapon scope"),
    en("Vehicle attack"),
    en("Vehicle boat attack"),
    en("Vehicle car aim"),
    en("Vehicle car attack"),
    en("Vehicle car boost"),
    en("Vehicle duck"),
    en("Vehicle fly attack"),
    en("Vehicle fly pitch down only"),
    en("Vehicle fly pitch up only"),
    en("Vehicle fly select next weapon"),
    en("Vehicle fly select prev weapon"),
    en("Vehicle fly vertical flight mode"),
    en("Vehicle fly yaw left"),
    en("Vehicle fly yaw right"),
    en("Vehicle grappling hook"),
    en("Vehicle handbrake"),
    en("Vehicle handbrake alt"),
    en("Vehicle headlight"),
    en("Vehicle horn"),
    en("Vehicle indicator left"),
    en("Vehicle indicator right"),
    en("Vehicle jump"),
    en("Vehicle melee"),
    en("Vehicle next radio"),
    en("Vehicle next radio track"),
    en("Vehicle passenger aim"),
    en("Vehicle passenger attack"),
    en("Vehicle plane attack"),
    en("Vehicle plane pitch down only"),
    en("Vehicle plane pitch up only"),
    en("Vehicle plane yaw left"),
    en("Vehicle plane yaw right"),
    en("Vehicle prev radio"),
    en("Vehicle prev radio track"),
    en("Vehicle pushbike jump"),
    en("Vehicle pushbike sprint"),
    en("Vehicle pushbike sprint alt"),
    en("Vehicle radio wheel"),
    en("Vehicle reload"),
    en("Vehicle roof"),
    en("Vehicle select next weapon"),
    en("Vehicle select prev weapon"),
    en("Vehicle shuffle"),
    en("Vehicle toggle holster"),
    en("Vehicle accelerate"),
    en("Move lr"),
    en("Prompt context lt"),
    en("Rico aiming"),
    en("Rico legend open"),
    en("Rico nitrous"),
    en("Rico radio wheel open"),
    en("Rico weapon wheel open"),
    en("Rico in vehicle"),
    en("Rico passenger"),
    en("Rico menu scroll"),
    en("Rico esc prompt"),
    en("Start benchmark"),
];

/// An action's name as the window shows it.
fn shown(name: &str) -> String {
    if name.starts_with("0x") {
        return name.to_owned();
    }
    super::said(&readable(name), &[])
}

/// A binding's condition as the window shows it, word by word: in English as [`readable`] writes it.
fn condition(qualifier: &str) -> String {
    let mut changed = false;
    let words: Vec<String> = qualifier
        .split_whitespace()
        .map(|word| {
            let english = match word {
                "if" => en("if"),
                "unless" => en("unless"),
                "exclusive" => en("exclusive"),
                "prompt" => en("prompt"),
                "shown" => en("shown"),
                _ => return if word == "+" || word.starts_with("0x") { word.to_owned() } else {
                    let english = readable(word);
                    let said = super::said(&english, &[]);
                    changed |= said != english;
                    said
                },
            };
            let said = super::said(english, &[]);
            changed |= said != english;
            said
        })
        .collect();
    if changed { words.join(" ") } else { readable(qualifier) }
}

pub(super) fn readable(name: &str) -> String {
    let name = match name {
        "INPUT_ENTER" => "Enter vehicle",
        "INPUT_VEH_EXIT" => "Exit vehicle",
        "INPUT_NEXT_CAMERA" => "Change camera",
        "INPUT_FRONTEND_PAUSE" => "Pause",
        "INPUT_DUCK" => "Crouch",
        _ => name,
    };
    let mut label = name
        .replace("INPUT_", "")
        .replace("VEH_", "Vehicle ")
        .replace("FRONTEND_", "Menu ")
        .replace('_', " ")
        .to_ascii_lowercase();
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    label
}

fn with_single_keys(mut text: String) -> String {
    let missing: Vec<String> = match bindings(&text) {
        Ok(rows) => MOVEMENT
            .iter()
            .chain([&PARTIAL_PRESS])
            .filter(|(name, _)| !rows.iter().any(|row| row.action == *name))
            .map(|(name, key)| format!("{name} = {key}\n"))
            .collect(),
        Err(_) => Vec::new(),
    };
    if !missing.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.extend(missing);
    text
}

fn rebound(text: &str, index: usize, key: &str) -> Result<String, Refusal> {
    let rows = bindings(text)?;
    let row = rows.get(index).ok_or_else(|| Refusal::new(en("No such key binding."), Vec::new()))?;
    let single = |action: &str| {
        action == PARTIAL_PRESS.0 || MOVEMENT.iter().any(|(name, _)| *name == action)
    };
    let mut edits = vec![(row.range.clone(), key)];
    if single(row.action) {
        edits.extend(
            rows.iter()
                .enumerate()
                .filter(|(other, b)| *other != index && b.key.eq_ignore_ascii_case(key))
                .map(|(_, b)| (b.range.clone(), row.key)),
        );
    } else if let Some(taken) = rows
        .iter()
        .find(|b| single(b.action) && b.key.eq_ignore_ascii_case(key))
    {
        return Err(Refusal::new(en("{key} is bound to {action}."), vec![("key", key.to_owned()), ("action", readable(taken.action))]));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    edits.dedup_by_key(|(range, _)| range.start);
    let mut text = text.to_owned();
    for (range, key) in edits {
        text.replace_range(range, key);
    }
    Ok(text)
}

/// Runs `change` on the keys of the first line for `action`; a line left with no key goes.
/// Matches both unqualified (`action = key`) and qualified (`action[condition] = key`) lines.
fn keys_of(text: &str, action: &str, change: impl FnOnce(&mut Vec<String>)) -> String {
    let mut change = Some(change);
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, comment) = line.trim_end_matches('\n').split_once('#').map_or((line.trim_end_matches('\n'), None), |(b, c)| (b, Some(c)));
        let Some((name, keys)) = body.split_once('=') else {
            out.push_str(line);
            continue;
        };
        // Match action name, ignoring any qualifier in brackets.
        let name_trimmed = name.trim();
        let base_name = name_trimmed.split('[').next().unwrap_or(name_trimmed).trim();
        if base_name != action {
            out.push_str(line);
            continue;
        }
        let Some(change) = change.take() else {
            out.push_str(line);
            continue;
        };
        let mut keys: Vec<String> = keys.split(',').map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned).collect();
        change(&mut keys);
        if keys.is_empty() {
            continue;
        }
        out.push_str(&format!("{} = {}", name_trimmed, keys.join(", ")));
        if let Some(comment) = comment {
            out.push_str(&format!(" #{comment}"));
        }
        if line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Gives `key` exactly the actions in `wanted`, among its actions without a condition. An action of one key only
/// (moving, a pad button's home key) moves here, and the key it leaves takes what this one had.
pub(super) fn bind_key(text: &str, key: &str, wanted: &[&str]) -> Result<String, Refusal> {
    let single = |action: &str| action == PARTIAL_PRESS.0 || action.starts_with("PAD_") || MOVEMENT.iter().any(|(name, _)| *name == action);
    let mut text = text.to_owned();
    for action in super::controls::on_key(&text, key).iter().filter(|action| !wanted.contains(&action.as_str())) {
        if single(action) {
            return Err(Refusal::new(en("{action} needs a key: give it another key first."), vec![("action", readable(action))]));
        }
        text = keys_of(&text, action, |keys| keys.retain(|k| !k.eq_ignore_ascii_case(key)));
    }
    for action in wanted {
        if super::controls::on_key(&text, key).iter().any(|on| on == action) {
            continue;
        }
        let rows = bindings(&text)?;
        if let Some(at) = rows.iter().position(|b| b.action == *action).filter(|_| single(action)) {
            text = rebound(&text, at, key)?;
        } else if rows.iter().any(|b| b.action == *action) {
            text = keys_of(&text, action, |keys| keys.push(key.to_owned()));
        } else {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!("{action} = {key}\n"));
        }
    }
    bindings(&text)?;
    Ok(text)
}

impl App {
    fn show_bindings(&self) {
        let editor = self.bindings.borrow();
        let Some(edit) = editor.as_ref() else { return };
        let Ok(parsed) = bindings(&edit.text) else {
            return;
        };
        let mut parsed: Vec<_> = parsed.into_iter().enumerate().collect();
        let common = COMMON;
        parsed.sort_by_key(|(_, b)| {
            common
                .iter()
                .position(|name| *name == b.action)
                .unwrap_or_else(|| {
                    if b.action.starts_with("0x") {
                        40
                    } else if b.action.starts_with("PAD_") {
                        30
                    } else if b.qualifier.is_empty() {
                        10
                    } else {
                        20
                    }
                })
        });
        let rows = parsed
            .into_iter()
            .filter_map(|(i, b)| {
                let action = shown(b.action);
                let context = if b.qualifier == "!" {
                    super::said(en("Independent input"), &[])
                } else {
                    condition(b.qualifier)
                };
                if !edit.query.is_empty()
                    && ![&action, &context, b.key, b.action]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&edit.query))
                {
                    return None;
                }
                Some(BindingRow {
                    action: s(action),
                    context: s(context),
                    key: s(b.key),
                    index: i as i32,
                    choice: KEYS
                        .split_whitespace()
                        .position(|key| key.eq_ignore_ascii_case(b.key))
                        .map_or(-1, |i| i as i32),
                })
            })
            .collect();
        self.app().set_binding_rows(model(rows));
        self.app().set_bindings_dirty(edit.text != edit.original);
    }

    fn save_bindings(&self) -> Result<(), String> {
        let editor = self.bindings.borrow();
        let edit = editor.as_ref().ok_or(en("No bindings selected"))?;
        self.write_bindings(&edit.text, edit.inline)
    }

    fn write_bindings(&self, text: &str, inline: bool) -> Result<(), String> {
        let state = self.state.borrow();
        let snapshot = state
            .snapshot
            .as_ref()
            .filter(|s| s.profile == state.profile)
            .ok_or(en("No active profile"))?;
        let rows = bindings(text)?;
        let file = snapshot.file();
        if inline {
            let spec = rows
                .iter()
                .map(|b| format!("{}={}", b.key, b.action))
                .collect::<Vec<_>>()
                .join(";");
            let binds = rico::settings::DeepBinds::parse(&spec)?;
            let value = toml::Value::try_from(KeyBinds::Keys(binds)).map_err(|e| e.to_string())?;
            return settings::write(
                &file,
                snapshot.profile.as_deref(),
                "input.key_binds",
                Some(&value),
            )
            .map_err(|e| e.to_string());
        }
        let folder = file
            .parent()
            .ok_or(en("Missing configuration folder"))?
            .join("bindings");
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let mut tmp = tempfile::Builder::new()
            .prefix("keys-")
            .suffix(".txt")
            .tempfile_in(folder)
            .map_err(|e| e.to_string())?;
        tmp.write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        let value = toml::Value::String(
            tmp.path()
                .to_str()
                .ok_or(en("Invalid key bindings path"))?
                .to_owned(),
        );
        let path = tmp.into_temp_path().keep().map_err(|e| e.to_string())?;
        if let Err(error) = settings::write(
            &file,
            snapshot.profile.as_deref(),
            "input.key_binds",
            Some(&value),
        ) {
            let _ = std::fs::remove_file(path);
            return Err(error.to_string());
        }
        Ok(())
    }

    pub(super) fn wire_bindings(self: &Rc<Self>) {
        let ui = self.app();
        ui.set_keys(strings(KEYS.split_whitespace()));
        let me = self.clone();
        ui.on_edit_bindings(move || {
            let state = me.state.borrow();
            let Some(loaded) = state.snapshot.as_ref().and_then(|s| s.loaded.as_ref().ok()) else {
                return;
            };
            let input = &loaded.resolved.settings.input;
            let inline = matches!(input.key_binds, KeyBinds::Keys(_));
            let text = match key_binds(&input.key_binds) {
                Ok(text) => text,
                Err(why) => return me.app().set_message(s(why)),
            };
            if let Err(error) = bindings(&text) {
                return me.app().set_message(s(error));
            }
            let text = with_single_keys(text);
            *me.bindings.borrow_mut() = Some(Editor {
                original: text.clone(),
                text,
                inline,
                query: String::new(),
            });
            me.show_bindings();
            me.app().set_page(Page::Bindings);
        });
        let me = self.clone();
        ui.on_search_bindings(move |query| {
            if let Some(edit) = me.bindings.borrow_mut().as_mut() {
                edit.query = query.trim().to_lowercase();
            }
            me.show_bindings();
        });
        let me = self.clone();
        ui.on_capture_binding(move |index, text| {
            if let Some(choice) = pressed(&text) {
                me.app().invoke_rebind(index, choice as i32);
            } else {
                me.app()
                    .set_message(s(en("Choose this key from the list instead.")));
            }
        });
        let me = self.clone();
        ui.on_rebind(move |index, choice| {
            if let Some(edit) = me.bindings.borrow_mut().as_mut()
                && let Some(key) = KEYS.split_whitespace().nth(choice as usize)
            {
                match rebound(&edit.text, index as usize, key) {
                    Ok(text) => {
                        edit.text = text;
                        me.app().set_message(s(""));
                    }
                    Err(why) => me.app().set_message(s(why.worded(&me.ui))),
                }
            }
            me.show_bindings();
        });
        let me = self.clone();
        ui.on_discard_bindings(move || {
            me.app().set_bindings_dirty(false);
            me.app().set_message(s(""));
            me.app().invoke_navigate(Page::Settings);
        });
        let me = self.clone();
        ui.on_bind_key(move |key, slots| {
            let current = {
                let state = me.state.borrow();
                state.snapshot.as_ref().and_then(|s| s.loaded.as_ref().ok()).map(|loaded| {
                    let binds = &loaded.resolved.settings.input.key_binds;
                    (key_binds(binds), matches!(binds, KeyBinds::Keys(_)))
                })
            };
            let Some((Ok(text), inline)) = current else { return };
            let actions = super::controls::actions(&text, &COMMON);
            let kept = super::controls::on_key(&text, &key);
            // The actions past the ones the card shows stay on the key.
            let mut wanted: Vec<&str> = slots.iter().filter_map(|at| usize::try_from(at - 1).ok().and_then(|at| actions.get(at))).map(String::as_str).collect();
            wanted.extend(kept.iter().skip(super::controls::SLOTS).map(String::as_str));
            match bind_key(&text, &key, &wanted).map_err(|why| why.worded(&me.ui)).and_then(|text| me.write_bindings(&text, inline)) {
                Ok(()) => me.wrote(Ok(())),
                Err(error) => me.app().set_message(s(error)),
            }
        });
        let me = self.clone();
        ui.on_save_bindings(move || match me.save_bindings() {
            Ok(()) => {
                me.app().invoke_discard_bindings();
                me.success(en("Key bindings saved.").to_owned());
                me.refresh();
            }
            Err(error) => me.app().set_message(s(error)),
        });
    }
}
