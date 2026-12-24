#![allow(non_snake_case)]
// Title code calls these through the objects, passing pointers the real API
// would trust.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, PoisonError};
use pengvin_probe::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::xasync::{E_INVALIDARG, E_NOTIMPL};
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleExport, HleModule};

pub(super) mod mouse;

pub(crate) const DEVICE_DISCONNECTED: HRESULT = 0x838A_0001_u32 as i32;
pub(crate) const DEVICE_NOT_FOUND: HRESULT = 0x838A_0002_u32 as i32;
pub(crate) const READING_NOT_FOUND: HRESULT = 0x838A_0003_u32 as i32;
pub(crate) const REFERENCE_TOO_OLD: HRESULT = 0x838A_0004_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;

const KEYBOARD_KIND: u32 = 0x10;

const GAMEPAD_KIND: u32 = 0x4_0000;
const STATUS_CONNECTED: u32 = 0x3;
const ASYNC_ENUMERATION: u32 = 1;

const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

const PADS: usize = 4;
const FALLBACK: usize = PADS;
const KEYBOARD: usize = PADS + 1;
const DEVICES: usize = PADS + 2;

const HISTORY: usize = 256;
const POLL: Duration = Duration::from_millis(8);
static POLL_DUE: Mutex<bool> = Mutex::new(false);
static WAKE_POLL: Condvar = Condvar::new();

pub fn request_input_poll() {
    if let Ok(mut due) = POLL_DUE.try_lock() && !*due {
        *due = true;
        WAKE_POLL.notify_one();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAcceptInput {
    Enter,
    PadA,
    KeyF,
    PadX,
    KeyDelete,
    PadY,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsAcceptTarget {
    pub page: u64,
    pub tab: u32,
    pub row: u32,
    pub action: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsAcceptPress {
    pub input: SettingsAcceptInput,
    pub target: SettingsAcceptTarget,
}

type SettingsAcceptFocus = fn() -> Result<SettingsAcceptTarget, &'static str>;

/// One key and one pad button, and which of them a press holds from the title.
#[derive(Clone, Copy)]
struct SettingsAcceptCapture {
    key: u8,
    button: u32,
    held: [bool; 2],
}

impl SettingsAcceptCapture {
    fn filter(self, keys: &mut Vec<KeyState>, pads: &mut [Option<PadState>; PADS]) {
        if self.held[0] {
            keys.retain(|key| key.virtual_key != self.key);
        }
        if self.held[1] {
            for pad in pads.iter_mut().flatten() {
                pad.buttons &= !self.button;
            }
        }
    }
}

struct SettingsAccept {
    inputs: [SettingsAcceptInput; 2],
    down: [bool; 2],
    captured: SettingsAcceptCapture,
    focus: Option<SettingsAcceptFocus>,
    pending: VecDeque<SettingsAcceptPress>,
}

impl Default for SettingsAccept {
    fn default() -> Self {
        Self::new(LANDING_ACCEPT_KEY, A, [SettingsAcceptInput::Enter, SettingsAcceptInput::PadA])
    }
}

impl SettingsAccept {
    fn new(key: u8, button: u32, inputs: [SettingsAcceptInput; 2]) -> Self {
        Self {
            inputs,
            down: [false; 2],
            captured: SettingsAcceptCapture { key, button, held: [false; 2] },
            focus: None,
            pending: VecDeque::new(),
        }
    }

    fn set_capture(&mut self, focus: Option<SettingsAcceptFocus>) {
        self.focus = focus;
        for SettingsAcceptPress { input, target } in self.pending.drain(..) {
            tracing::info!(
                target: "pengvin_menu",
                ?input,
                ?target,
                reason = "page_detached",
                "PengVIn settings accept dropped"
            );
        }
    }

    fn poll(&mut self, keys: &[KeyState], pad_buttons: [u32; PADS]) -> SettingsAcceptCapture {
        let (key, button) = (self.captured.key, self.captured.button);
        let down = [
            keys.iter().any(|k| k.virtual_key == key),
            pad_buttons.iter().any(|buttons| buttons & button != 0),
        ];
        let previous = std::mem::replace(&mut self.down, down);
        for (held, &down) in self.captured.held.iter_mut().zip(&down) {
            *held &= down;
        }

        if let Some(focus) = self.focus
            && down.iter().zip(previous).any(|(&held, was_held)| held && !was_held)
        {
            match focus() {
                Ok(target) => {
                    for device in 0..2 {
                        if down[device] && !previous[device] {
                            self.captured.held[device] = true;
                            let input = self.inputs[device];
                            self.pending.push_back(SettingsAcceptPress { input, target });
                        }
                    }
                }
                Err(reason) => tracing::debug!(target: "pengvin_menu", key, button, reason, "PengVIn settings accept passed to title"),
            }
        }
        self.captured
    }
}

static SETTINGS_ACCEPT: LazyLock<Mutex<SettingsAccept>> =
    LazyLock::new(|| Mutex::new(SettingsAccept::default()));

/// X and F, the title's Restore Default, on the rows `focus` claims.
static SETTINGS_RENAME: LazyLock<Mutex<SettingsAccept>> = LazyLock::new(|| {
    Mutex::new(SettingsAccept::new(b'F', X, [SettingsAcceptInput::KeyF, SettingsAcceptInput::PadX]))
});

/// Y and Delete, the title's Restore All, on the rows `focus` claims.
static SETTINGS_DELETE: LazyLock<Mutex<SettingsAccept>> = LazyLock::new(|| {
    Mutex::new(SettingsAccept::new(VK_DELETE, Y, [SettingsAcceptInput::KeyDelete, SettingsAcceptInput::PadY]))
});
const VK_DELETE: u8 = 0x2e;

pub fn capture_settings_delete(focus: Option<SettingsAcceptFocus>) {
    lock(&SETTINGS_DELETE).set_capture(focus);
}

pub fn pop_settings_delete_press() -> Option<SettingsAcceptPress> {
    lock(&SETTINGS_DELETE).pending.pop_front()
}

pub fn capture_settings_accept(focus: Option<SettingsAcceptFocus>) {
    lock(&SETTINGS_ACCEPT).set_capture(focus);
}

pub fn capture_settings_rename(focus: Option<SettingsAcceptFocus>) {
    lock(&SETTINGS_RENAME).set_capture(focus);
}

pub fn pop_settings_rename_press() -> Option<SettingsAcceptPress> {
    lock(&SETTINGS_RENAME).pending.pop_front()
}

/// Back (Esc, Backspace, pad B) on the settings page, held from the title while `hold` says so: the menu asks
/// first. `release_settings_back` then sends one fresh Back press after the alert closes.
#[derive(Default)]
struct SettingsBack {
    hold: Option<fn() -> bool>,
    down: bool,
    held: bool,
    presses: u32,
    replay: Option<BackReplay>,
}

enum BackReplay {
    Waiting(Instant),
    Pressed(Instant),
}

const BACK_KEYS: [u8; 2] = [0x1B, 0x08];
// A tap while the alert is dismissing is consumed by that alert, and B may
// still be held from choosing Next Launch. Wait for a neutral input first.
const ALERT_CLOSE: Duration = Duration::from_millis(350);
const BACK_TAP: Duration = Duration::from_millis(72);

impl SettingsBack {
    fn replaying(&mut self, now: Instant, accepting: bool) -> bool {
        match self.replay {
            Some(BackReplay::Waiting(after)) => {
                if self.down || accepting || now < after {
                    return false;
                }
                self.replay = Some(BackReplay::Pressed(now + BACK_TAP));
                true
            }
            Some(BackReplay::Pressed(end)) if now < end => true,
            _ => {
                self.replay = None;
                false
            }
        }
    }

    /// Whether this poll's Back is held from the title.
    fn poll(&mut self, back_key: bool, pad_buttons: [u32; PADS]) -> bool {
        let down = back_key || pad_buttons.iter().any(|buttons| buttons & B != 0);
        let was_down = std::mem::replace(&mut self.down, down);
        if down && !was_down && self.hold.is_some_and(|hold| hold()) {
            self.held = true;
            self.presses += 1;
        }
        self.held &= down;
        self.held
    }
}

static SETTINGS_BACK: LazyLock<Mutex<SettingsBack>> = LazyLock::new(|| Mutex::new(SettingsBack::default()));

pub fn capture_settings_back(hold: Option<fn() -> bool>) {
    let mut back = lock(&SETTINGS_BACK);
    back.hold = hold;
    back.presses = 0;
    back.replay = None;
}

/// Whether Back was held since the last call.
pub fn take_settings_back_press() -> bool {
    std::mem::take(&mut lock(&SETTINGS_BACK).presses) > 0
}

pub fn release_settings_back() {
    let mut back = lock(&SETTINGS_BACK);
    if back.hold.is_some() {
        back.replay = Some(BackReplay::Waiting(Instant::now() + ALERT_CLOSE));
    }
}

/// Until when a scripted Enter stays down on the boot screen: it continues to the title's launch load.
static LANDING_PRESS: Mutex<Option<Instant>> = Mutex::new(None);

/// Continues past the boot screen, as Enter there does.
pub fn press_landing_accept() {
    *lock(&LANDING_PRESS) = Some(Instant::now() + BACK_TAP);
}

pub fn pop_settings_accept_press() -> Option<SettingsAcceptPress> {
    lock(&SETTINGS_ACCEPT).pending.pop_front()
}

const FALLBACK_BUTTONS: [(u8, u32); 14] = [
    (0x1B, MENU),
    (0x09, VIEW),
    (0x0D, A),
    (0x08, B),
    (b'X', X),
    (b'Y', Y),
    (0x26, UP),
    (0x28, DOWN),
    (0x25, LEFT),
    (0x27, RIGHT),
    (b'Q', LEFT_SHOULDER),
    (b'E', RIGHT_SHOULDER),
    (b'F', LEFT_STICK),
    (b'H', RIGHT_STICK),
];

const PC_BUTTONS: [(u8, u32); 26] = [
    (0x1B, MENU),
    (b'P', MENU),
    (b'V', VIEW),
    (0xA0, A),
    (0xA1, A),
    (0x0D, A),
    (0x20, X),
    (b'X', X),
    (b'R', B),
    (0x08, B),
    (b'F', Y),
    (0x09, LEFT_SHOULDER),
    (b'Q', RIGHT_SHOULDER),
    (0xA2, LEFT_STICK),
    (0xA3, LEFT_STICK),
    (b'C', RIGHT_STICK),
    (0x14, RIGHT_STICK),
    (b'H', RIGHT_STICK),
    (b'E', RIGHT),
    (0x27, RIGHT),
    (0x26, UP),
    (b'M', UP),
    (0x28, DOWN),
    (b'Z', DOWN),
    (0x25, LEFT),
    (b'G', LEFT),
];

fn exit_keys(bound: &[u8]) -> Vec<u8> {
    if !bound.is_empty() {
        return bound.to_vec();
    }
    PC_BUTTONS
        .iter()
        .filter(|&&(_, bit)| bit & MENU != 0)
        .map(|&(vk, _)| vk)
        .collect()
}

#[derive(Default)]
struct HoldExit {
    since: Option<Instant>,
    fired: bool,
}

impl HoldExit {
    const HOLD: Duration = crate::exit_sign::HOLD;

    fn update(&mut self, down: bool, now: Instant) -> bool {
        if !down {
            *self = Self::default();
            return false;
        }
        if self.fired {
            return false;
        }
        match self.since {
            None => {
                self.since = Some(now);
                false
            }
            Some(since) if now.saturating_duration_since(since) >= Self::HOLD => {
                self.fired = true;
                true
            }
            Some(_) => false,
        }
    }
}

fn pc_keyboard(keys: &[KeyState], driving: bool) -> PadState {
    let down = |vk| keys.iter().any(|key| key.virtual_key == vk);
    let axis = |positive, negative| {
        f32::from(u8::from(down(positive))) - f32::from(u8::from(down(negative)))
    };
    let mut pad = PadState {
        left_trigger: f32::from(u8::from(driving && down(b'S'))),
        right_trigger: f32::from(u8::from(driving && down(b'W'))),
        left_x: f32::from(u8::from(down(b'D') || down(0x66)))
            - f32::from(u8::from(down(b'A') || down(0x64))),
        left_y: f32::from(u8::from(down(0x68) || !driving && down(b'W')))
            - f32::from(u8::from(down(0x62) || !driving && down(b'S'))),
        right_x: axis(b'L', b'J'),
        right_y: axis(b'I', b'K'),
        ..PadState::default()
    };
    for key in keys {
        pad.buttons |= match key.virtual_key {
            0x1B | b'P' => MENU,
            b'V' => VIEW,
            0x0D | 0xA0 | 0xA1 => A,
            0x20 if driving => RIGHT_SHOULDER,
            0x20 | b'X' => X,
            0x08 | b'R' => B,
            b'F' | b'Y' => Y,
            0x09 => LEFT_SHOULDER,
            b'Q' => RIGHT_SHOULDER,
            0xA2 | 0xA3 => LEFT_STICK,
            b'E' if driving => LEFT_STICK,
            b'E' => RIGHT,
            b'H' if driving => RIGHT,
            b'C' | 0x14 | b'H' => RIGHT_STICK,
            0x26 | b'M' => UP,
            0x28 | b'Z' => DOWN,
            0x25 | b'G' => LEFT,
            0x27 => RIGHT,
            _ => 0,
        };
    }
    pad
}

use pengvin_runtime::mods::{Pad as PadState, PadVendor};

/// One key held down: scan code (0xE0xx when extended), character, key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeyState {
    scan_code: u32,
    code_point: u32,
    virtual_key: u8,
    dead_key: bool,
}

/// Keep the host representation separate from the public mod/GameInput ABI.
fn title_pad(state: pengvin_linux::input::ControllerState) -> PadState {
    use pengvin_linux::input as host;
    let buttons = [(host::MENU, MENU), (host::VIEW, VIEW), (host::A, A), (host::B, B),
        (host::X, X), (host::Y, Y), (host::UP, UP), (host::DOWN, DOWN),
        (host::LEFT, LEFT), (host::RIGHT, RIGHT), (host::LEFT_SHOULDER, LEFT_SHOULDER),
        (host::RIGHT_SHOULDER, RIGHT_SHOULDER), (host::LEFT_STICK, LEFT_STICK),
        (host::RIGHT_STICK, RIGHT_STICK)].into_iter()
        .filter(|(source, _)| state.buttons & source != 0)
        .fold(0, |all, (_, target)| all | target);
    PadState { buttons, left_trigger: state.left_trigger, right_trigger: state.right_trigger,
        left_x: state.left_x, left_y: state.left_y, right_x: state.right_x, right_y: state.right_y }
}

const _: () = assert!(size_of::<KeyState>() == 12 && size_of::<PadState>() == 28);

struct Sample {
    pads: [Option<PadState>; PADS],
    own: [u32; PADS],
    vendors: [PadVendor; PADS],
    keys: Vec<KeyState>,
    marked: Vec<u8>,
    landing_key: bool,
    host_focused: Option<(u64, bool)>,
    host_keys: Option<(u64, Vec<u8>)>,
}

trait Source: Send {
    fn sample(&mut self) -> Sample;
    fn rumble(&mut self, low: u16, high: u16, owner: Option<u64>);
}

fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

#[derive(Clone, Copy, Debug)]
struct PadSeen {
    last: Option<PadState>,
    anchor: [f32; 4],
}

impl PadSeen {
    const NONE: Self = Self {
        last: None,
        anchor: [0.0; 4],
    };
}

/// A host pad's button down, said at most once a second: tells a pad the title ignores from one we never read.
fn say_pad_press(slot: usize, down: u32) {
    static SAID: pengvin_probe::Mutex<Option<Instant>> = pengvin_probe::Mutex::new(None);
    let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
    if said.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
        return;
    }
    *said = Some(Instant::now());
    tracing::info!(
        slot,
        buttons = format_args!("{down:#x}"),
        "input: a host pad's button went down"
    );
}

const TRIGGER_PULLED: f32 = 0.25;
const STICK_PUSHED: f32 = 0.25;
const STICK_MOVED: f32 = 0.3;

fn pad_claims(seen: &mut PadSeen, now: Option<&PadState>) -> bool {
    let Some(now) = now else {
        seen.last = None;
        return false;
    };
    let before = seen.last.unwrap_or_default();
    let sticks = [now.left_x, now.left_y, now.right_x, now.right_y];
    let was = [before.left_x, before.left_y, before.right_x, before.right_y];
    let pressed = now.buttons & !before.buttons != 0;
    let pulled = [
        (now.left_trigger, before.left_trigger),
        (now.right_trigger, before.right_trigger),
    ]
    .iter()
    .any(|&(n, b)| n > TRIGGER_PULLED && b <= TRIGGER_PULLED);
    let pushed = sticks
        .iter()
        .zip(was)
        .any(|(&n, b)| n.abs() > STICK_PUSHED && b.abs() <= STICK_PUSHED);
    let moved = [0, 2].iter().any(|&k| {
        let stick = &sticks[k..k + 2];
        stick.iter().any(|v| v.abs() > STICK_PUSHED)
            && stick
                .iter()
                .zip(&seen.anchor[k..k + 2])
                .any(|(&n, &a)| (n - a).abs() > STICK_MOVED)
    });
    seen.last = Some(*now);
    let claims = pressed || pulled || pushed || moved;
    if claims {
        seen.anchor = sticks;
    }
    claims
}

// Cue-ball placement ignores a push when either component is exactly zero. Match the
// centre of a signed 16-bit stick (0 in -32768..32767, with Y inverted) on the other
// axis only while moving. A released stick must still report exact zero.
fn cue_ball_stick(mut pad: PadState) -> PadState {
    const CENTRE: f32 = 1.0 / u16::MAX as f32;
    match (pad.left_x, pad.left_y) {
        (0.0, y) if y != 0.0 => pad.left_x = CENTRE,
        (x, 0.0) if x != 0.0 => pad.left_y = -CENTRE,
        _ => {}
    }
    pad
}

fn with_held_axes(pad: PadState, [lx, ly, rx, ry, lt, rt]: [f32; 6]) -> PadState {
    let further = |a: f32, b: f32| if b.abs() > a.abs() { b } else { a };
    PadState {
        left_x: further(pad.left_x, lx),
        left_y: further(pad.left_y, ly),
        right_x: further(pad.right_x, rx),
        right_y: further(pad.right_y, ry),
        left_trigger: pad.left_trigger.max(lt),
        right_trigger: pad.right_trigger.max(rt),
        ..pad
    }
}

/// How long the last wheel notch holds the d-pad with the phone up. Notches do not add up: while
/// the wheel turns the d-pad stays held, and it lets go this long after the last notch (added up,
/// a quick spin kept the camera zooming for seconds after the wheel stopped).
const PHONE_WHEEL_NOTCH_US: u64 = 150_000;

fn phone_wheel(held: (u32, u64), active: bool, grid: bool, wheel: i32, now: u64) -> (u32, u64) {
    if !active {
        return (0, 0);
    }
    if wheel == 0 {
        return if now < held.1 { held } else { (0, 0) };
    }
    // The title wraps left and right between rows, including the short last row.
    let (up, down) = if grid { (LEFT, RIGHT) } else { (UP, DOWN) };
    (if wheel > 0 { up } else { down }, now + PHONE_WHEEL_NOTCH_US)
}

fn arrows_dpad(keys: &[KeyState]) -> u32 {
    [(0x25u8, LEFT), (0x26, UP), (0x27, RIGHT), (0x28, DOWN)]
        .into_iter()
        .filter(|&(vk, _)| !rico::keyboard_events::move_key(vk))
        .filter(|&(vk, _)| keys.iter().any(|k| k.virtual_key == vk))
        .fold(0, |bits, (_, bit)| bits | bit)
}

#[repr(C)]
struct Table<const N: usize>([*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

#[repr(C)]
pub(crate) struct Object {
    vtable: &'static Table<22>,
    hub: *const Hub,
}

#[repr(C)]
pub(crate) struct Device {
    vtable: &'static Table<21>,
    hub: *const Hub,
    index: usize,
    info: DeviceInfo,
}

/// What a device says about itself. The title reads `id` (+0x20); the rest
/// follows the public layout and is zero where we have nothing to say.
#[repr(C)]
#[derive(Default)]
struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    rest: [u64; 26],
}

const _: () = assert!(std::mem::offset_of!(DeviceInfo, id) == 0x20);

fn kind(index: usize) -> u32 {
    if index == KEYBOARD {
        KEYBOARD_KIND
    } else {
        GAMEPAD_KIND
    }
}

impl Device {
    fn new(index: usize) -> Device {
        let mut id = [0; 32];
        id[..7].copy_from_slice(b"pengvin");
        id[31] = index as u8 + 1;
        let info = DeviceInfo {
            size: size_of::<DeviceInfo>() as u32,
            id,
            root_id: id,
            supported_input: kind(index),
            rumble_motors: if index <= FALLBACK { 0x3 } else { 0 },
            ..Default::default()
        };
        Device {
            vtable: &DEVICE,
            hub: std::ptr::null(),
            index,
            info,
        }
    }

    fn hub(&self) -> &'static Hub {
        // SAFETY: set by `Hub::with`; hubs are never freed.
        unsafe { &*self.hub }
    }
}

#[derive(PartialEq)]
enum Value {
    Pad(PadState),
    Keys(Vec<KeyState>),
}

#[repr(C)]
pub(crate) struct Reading {
    vtable: &'static Table<25>,
    refs: AtomicU32,
    device: *const Device,
    sequence: u64,
    timestamp: u64,
    value: Value,
}

impl Reading {
    fn kind(&self) -> u32 {
        match self.value {
            Value::Pad(_) => GAMEPAD_KIND,
            Value::Keys(_) => KEYBOARD_KIND,
        }
    }
}

struct Ref(NonNull<Reading>);

impl Ref {
    fn new(reading: Reading) -> Ref {
        Ref(NonNull::from(Box::leak(Box::new(reading))))
    }

    fn share(&self) -> *const Reading {
        reading_add_ref(self.0.as_ptr());
        self.0.as_ptr()
    }
}

impl Deref for Ref {
    type Target = Reading;
    fn deref(&self) -> &Reading {
        // SAFETY: we hold a reference, so it is alive.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        reading_release(self.0.as_ptr());
    }
}

type DeviceCallback = extern "win64" fn(u64, *mut c_void, *const Device, u64, u32, u32);

#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    device: usize,
    kind: u32,
    status: u32,
    context: usize,
    callback: DeviceCallback,
}

impl Registration {
    fn matches(&self, devices: &[Device; DEVICES], index: usize) -> bool {
        kind(index) & self.kind != 0
            && (self.device == 0 || self.device == &devices[index] as *const Device as usize)
    }

    fn event(&self, device: usize, timestamp: u64, current: u32, previous: u32) -> Event {
        Event {
            registration: *self,
            device,
            timestamp,
            current,
            previous,
        }
    }
}

struct Event {
    registration: Registration,
    device: usize,
    timestamp: u64,
    current: u32,
    previous: u32,
}

const READING_IDLE_US: u64 = 1_000_000;

#[derive(Default)]
struct Slot {
    connected: bool,
    sequence: u64,
    history: VecDeque<Ref>,
    seen: u64,
    read_at: Option<u64>,
    told: u64,
    benchmark_escape: bool,
    landing_accept: bool,
}

impl Slot {
    fn read(&mut self, sequence: u64, now: u64) {
        self.seen = self.seen.max(sequence);
        self.read_at = Some(now);
    }

    fn keep_unseen(&mut self, index: usize, value: Value, now: u64) -> Value {
        let Some(last) = self.history.back().filter(|r| r.sequence > self.seen) else {
            return value;
        };
        if !self.read_at.is_some_and(|at| now.saturating_sub(at) < READING_IDLE_US) {
            return value;
        }
        let sequence = last.sequence;
        let (kept, added) = match (value, &last.value) {
            (Value::Pad(mut pad), Value::Pad(old)) => {
                let added = old.buttons & !pad.buttons != 0;
                pad.buttons |= old.buttons;
                (Value::Pad(pad), added)
            }
            (Value::Keys(mut keys), Value::Keys(old)) => {
                // A synthetic transition key expires even if the title missed the down sample.
                let more: Vec<KeyState> = old
                    .iter()
                    .filter(|k| !(self.benchmark_escape && k.virtual_key == PAUSE_DISMISS_KEY))
                    .filter(|k| !(self.landing_accept && k.virtual_key == LANDING_ACCEPT_KEY))
                    .filter(|k| !keys.iter().any(|n| n.virtual_key == k.virtual_key))
                    .copied()
                    .collect();
                let added = !more.is_empty();
                keys.extend(more);
                (Value::Keys(keys), added)
            }
            (value, _) => return value,
        };
        if cfg!(feature = "diagnostics") && added && self.told != sequence {
            self.told = sequence;
            tracing::info!(device = index, sequence, "input: a press the title has not read is kept until it does");
        }
        kept
    }
}

/// Milliseconds for keyboard left-stick X to ramp to full lock; it returns to center twice as fast.
const KEY_STEER_MS: u64 = if cfg!(test) { 0 } else { 250 };

#[derive(Default)]
struct Steer {
    x: f32,
    at: u64,
}

impl Steer {
    fn smooth(&mut self, pad: PadState, now: u64) -> PadState {
        let target = pad.left_x;
        let elapsed = now.saturating_sub(self.at).min(100_000);
        self.at = now;
        if KEY_STEER_MS == 0 {
            self.x = target;
            return pad;
        }
        let mut step = elapsed as f32 / (KEY_STEER_MS as f32 * 1000.0);
        if target.abs() < self.x.abs() || target * self.x < 0.0 {
            step *= 2.0;
        }
        let gap = target - self.x;
        self.x = if gap.abs() <= step {
            target
        } else {
            self.x + step * gap.signum()
        };
        PadState {
            left_x: self.x,
            ..pad
        }
    }
}

struct State {
    slots: [Slot; DEVICES],
    callbacks: Vec<Registration>,
    pending: Vec<Event>,
    running: Vec<(u64, ThreadId)>,
    steer: Steer,
    menu_stepper: mouse::MenuStepper,
    wheel_stick: mouse::WheelStick,
    flick: rico::turn::Flick,
    /// Latched scroll wheel key (0x81 up / 0x82 down) and expiry timestamp (us).
    wheel_hold: (u8, u64),
    /// With the phone up, the d-pad button the wheel holds and until when.
    phone_wheel: (u32, u64),
    zoom_hold: (u8, u64),
    radio_tabs: (i32, f32, u64, u64),
}

pub(crate) struct Hub {
    object: Object,
    devices: [Device; DEVICES],
    source: Mutex<Box<dyn Source>>,
    pending_rumble: AtomicU64,
    rumble_owner: fn() -> Option<u64>,
    state: Mutex<State>,
    returned: Condvar,
}

#[track_caller]
fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// SAFETY: the back pointers are set before the hub is shared and never
// change; what changes sits behind the mutex or is atomic.
unsafe impl Send for Hub {}
// SAFETY: as above.
unsafe impl Sync for Hub {}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Microseconds, the clock of every timestamp we hand out.
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}

impl Hub {
    fn with(source: Box<dyn Source>, rumble_owner: fn() -> Option<u64>) -> &'static Hub {
        let hub = Box::into_raw(Box::new(Hub {
            object: Object {
                vtable: &INPUT,
                hub: std::ptr::null(),
            },
            devices: std::array::from_fn(Device::new),
            source: Mutex::new(source),
            pending_rumble: AtomicU64::new(0),
            rumble_owner,
            state: Mutex::new(State {
                slots: Default::default(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                running: Vec::new(),
                steer: Steer::default(),
                menu_stepper: mouse::MenuStepper::default(),
                wheel_stick: mouse::WheelStick::default(),
                flick: Default::default(),
                wheel_hold: (0, 0),
                phone_wheel: (0, 0),
                zoom_hold: (0, 0),
                radio_tabs: (0, 0.0, 0, 0),
            }),
            returned: Condvar::new(),
        }));
        // SAFETY: just allocated and never freed; nothing else sees it yet.
        unsafe {
            (*hub).object.hub = hub;
            for device in &mut (*hub).devices {
                device.hub = hub;
            }
            &*hub
        }
    }

    fn start(source: Box<dyn Source>) -> &'static Hub {
        let hub = Hub::with(source, x11_host::rumble_owner);
        hub.poll();
        let polling = crate::title_thread::spawn("pengvin-input-poll", move || {
            loop {
                let (mut due, _) = WAKE_POLL
                    .wait_timeout_while(lock(&POLL_DUE), POLL, |due| !*due)
                    .unwrap_or_else(|e| e.into_inner());
                *due = false;
                drop(due);
                hub.poll();
            }
        });
        if let Err(e) = polling {
            tracing::error!("input: no thread to poll the host's input: {e}");
        }
        hub
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn drain_pending_rumble(&self, source: &mut dyn Source) {
        while let pending @ 1.. = self.pending_rumble.swap(0, Ordering::AcqRel) {
            let owner = (self.rumble_owner)();
            if let Some((low, high)) = queued_levels(pending, owner) {
                source.rumble(low, high, owner);
            }
        }
    }

    fn poll(&self) {
        let Sample {
            mut pads,
            own,
            vendors,
            mut keys,
            mut marked,
            landing_key,
            host_focused,
            host_keys,
        } = {
            let mut source = lock(&self.source);
            let sample = source.sample();
            self.drain_pending_rumble(&mut **source);
            sample
        };
        let captured = lock(&SETTINGS_ACCEPT).poll(&keys, own);
        captured.filter(&mut keys, &mut pads);
        let captured = lock(&SETTINGS_RENAME).poll(&keys, own);
        captured.filter(&mut keys, &mut pads);
        let captured = lock(&SETTINGS_DELETE).poll(&keys, own);
        captured.filter(&mut keys, &mut pads);
        {
            let mut back = lock(&SETTINGS_BACK);
            if back.poll(keys.iter().any(|key| BACK_KEYS.contains(&key.virtual_key)), own) {
                keys.retain(|key| !BACK_KEYS.contains(&key.virtual_key));
                for pad in pads.iter_mut().flatten() {
                    pad.buttons &= !B;
                }
            }
            if back.replay.is_some() {
                let accepting = keys.iter().any(|k| k.virtual_key == 0x0d)
                    || pads.iter().flatten().any(|pad| pad.buttons & A != 0);
                if back.replaying(Instant::now(), accepting) {
                    // Use Backspace, which mirrors to B. Escape mirrors to Menu.
                    if let Some(pad) = pads.iter_mut().flatten().next() {
                        pad.buttons |= B;
                    }
                    if !keys.iter().any(|k| k.virtual_key == 0x08) {
                        keys.push(KeyState {
                            scan_code: pengvin_win32::keys::scan_code(0x08),
                            virtual_key: 0x08,
                            ..KeyState::default()
                        });
                    }
                }
            }
            if lock(&LANDING_PRESS).is_some_and(|end| Instant::now() < end) {
                keys.push(KeyState {
                    scan_code: pengvin_win32::keys::scan_code(LANDING_ACCEPT_KEY),
                    virtual_key: LANDING_ACCEPT_KEY,
                    ..KeyState::default()
                });
                marked.push(LANDING_ACCEPT_KEY);
            }
        }
        if cfg!(feature = "diagnostics") {
            static OWN_WAS: pengvin_probe::Mutex<[u32; PADS]> =
                pengvin_probe::Mutex::new([0; PADS]);
            let mut was = OWN_WAS.lock().unwrap_or_else(|p| p.into_inner());
            for (slot, (&now, &before)) in own.iter().zip(was.iter()).enumerate() {
                let down = now & !before;
                if down != 0 {
                    say_pad_press(slot, down);
                }
            }
            *was = own;
        }
        let in_menu = rico::keyboard_events::capture().menu;
        pengvin_gpu::splash::first_screen(in_menu);
        report_frontend_menu(in_menu);
        let landing = poll_landing(landing_key, in_menu, &keys, &pads);
        let landing_accept = landing.apply_keys(&mut keys, &mut marked);
        {
            static CONFIRM_WAS: pengvin_probe::Mutex<[bool; PADS + 1]> =
                pengvin_probe::Mutex::new([false; PADS + 1]);
            let mut was = CONFIRM_WAS.lock().unwrap_or_else(|p| p.into_inner());
            let mut now = [false; PADS + 1];
            now[0] = keys.iter().any(|k| k.virtual_key == 0x0d);
            for (slot, pad) in now[1..].iter_mut().zip(pads.iter()) {
                *slot = pad.is_some_and(|p| p.buttons & A != 0);
            }
            if !pengvin_gpu::splash::modal_open()
                && now.iter().zip(was.iter()).any(|(&n, &w)| n && !w)
            {
                pengvin_gpu::splash::dismiss();
            }
            *was = now;
        }
        let dismissal = benchmark_pause_dismissal(&keys);
        let benchmark_escape = dismissal.apply_key(&mut keys, &mut marked);
        // Sample the host pointer before taking `hub.state` so blocking X11 round-trips never hold it.
        let keys_hint = host_keys.as_ref().map(|(seq, down)| (*seq, down.as_slice()));
        let mouse = if mouse::native_input() {
            MouseSample::Native(mouse::read_native_with(host_focused, keys_hint))
        } else {
            let pad_keys: Vec<KeyState> =
                keys.iter().copied().filter(|k| !marked.contains(&k.virtual_key)).collect();
            MouseSample::Fallback(mouse::read_with(&pad_keys, host_focused, keys_hint))
        };
        let polled = Polled {
            pads,
            vendors,
            keys,
            marked: &marked,
            benchmark_escape,
            landing_accept,
            mouse: Some(mouse),
        };
        let events = self.state().poll(&self.devices, polled);
        dismissal.finish(
            rico::keyboard_events::capture().menu,
            pengvin_runtime::script_hook::request_benchmark,
        );
        self.deliver(events);
    }

    /// Runs callbacks, never under our lock: they call back into us. One
    /// unregistered since the event was taken does not run, and
    /// `UnregisterCallback` waits for one that runs.
    fn deliver(&self, events: Vec<Event>) {
        let me = std::thread::current().id();
        for e in events {
            let r = e.registration;
            {
                let mut state = self.state();
                if !state.callbacks.iter().any(|c| c.token == r.token) {
                    continue;
                }
                state.running.push((r.token, me));
            }
            (r.callback)(
                r.token,
                r.context as *mut c_void,
                &self.devices[e.device],
                e.timestamp,
                e.current,
                e.previous,
            );
            let mut state = self.state();
            if let Some(i) = state.running.iter().position(|&x| x == (r.token, me)) {
                state.running.swap_remove(i);
            }
            self.returned.notify_all();
        }
    }

    fn index(&self, device: *const Device) -> Option<usize> {
        self.devices.iter().position(|d| std::ptr::eq(d, device))
    }
}

enum MouseSample {
    Native(mouse::NativeMouse),
    Fallback(PadState),
}

struct Polled<'a> {
    pads: [Option<PadState>; PADS],
    vendors: [PadVendor; PADS],
    keys: Vec<KeyState>,
    marked: &'a [u8],
    benchmark_escape: bool,
    landing_accept: bool,
    mouse: Option<MouseSample>,
}

impl State {
    fn poll(&mut self, devices: &[Device; DEVICES], polled: Polled<'_>) -> Vec<Event> {
        let Polled { pads, vendors, keys, marked, benchmark_escape, landing_accept, mouse } = polled;
        let now = now();
        let mut events = std::mem::take(&mut self.pending);
        let mut keys = keys;
        // Marked keys reach the keyboard only: the stand-in pad never sees them.
        let pad_keys: Vec<KeyState> =
            keys.iter().copied().filter(|k| !marked.contains(&k.virtual_key)).collect();
        let route = rico::keyboard_events::capture();
        let mut stand_in = if mouse::native_input() {
            const WHEEL_HOLD_US: u64 = 55_000;
            let mut nm = match mouse {
                Some(MouseSample::Native(nm)) => nm,
                _ => mouse::read_native(),
            };
            let mods = pengvin_runtime::mods::is_active();
            let consumed = mods && pengvin_runtime::mods::mouse(nm.buttons, nm.raw, nm.wheel);
            if consumed || !crate::settings::settings().keyboard_mouse {
                nm = mouse::NativeMouse::default();
            } else if mods && pengvin_runtime::mods::wheel(nm.wheel) {
                nm.wheel = 0;
            }
            if pengvin_runtime::phone::holds() {
                (nm.buttons, nm.wheel) = pengvin_runtime::phone::mouse(nm.buttons, nm.wheel);
            }
            let in_menu = route.menu;
            let in_map = route.map;
            let in_wheel = route.wheel;
            if (!in_menu || route.trigger_minigame)
                && !in_wheel
                && !rico::keyboard_events::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
                && rico::keyboard_events::partial_press_scroll(nm.wheel)
            {
                nm.wheel = 0;
            }

            for (bit, (vk, scan)) in [
                (0x7cu8, 0x64u32),
                (0x7d, 0x65),
                (0x7e, 0x66),
                (0x7f, 0x67),
                (0x80, 0x68),
            ]
            .into_iter()
            .enumerate()
            {
                if nm.buttons & (1u8 << bit) != 0 && !keys.iter().any(|k| k.virtual_key == vk) {
                    keys.push(KeyState {
                        scan_code: scan,
                        virtual_key: vk,
                        ..Default::default()
                    });
                }
            }

            let minigame = route.minigame();
            let alt = rico::turn::alt_view_stick(&mut self.flick, !in_menu && !in_wheel && !minigame);
            let phone = !in_map && !in_menu && !in_wheel && !minigame && alt.is_none()
                && !rico::keyboard_events::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
                && (nm.wheel != 0 || self.phone_wheel.0 != 0 || self.wheel_hold.0 != 0)
                && rico::enabled() && route.phone;
            let grid = phone && nm.wheel != 0 && rico::keyboard_events::phone_app_grid();
            self.phone_wheel = phone_wheel(self.phone_wheel, phone, grid, nm.wheel, now);
            // Latched briefly so 20-30 FPS polls never miss notches (0x81/0x82 outside map).
            if !in_map && !phone {
                if nm.wheel > 0 {
                    self.wheel_hold = (0x81, now + WHEEL_HOLD_US);
                } else if nm.wheel < 0 {
                    self.wheel_hold = (0x82, now + WHEEL_HOLD_US);
                }
                if self.wheel_hold.0 != 0 && now <= self.wheel_hold.1 {
                    let vk = self.wheel_hold.0;
                    let scan = if vk == 0x81 { 0x69 } else { 0x6a };
                    if !keys.iter().any(|k| k.virtual_key == vk) {
                        keys.push(KeyState {
                            scan_code: scan,
                            virtual_key: vk,
                            ..Default::default()
                        });
                    }
                } else {
                    self.wheel_hold = (0, 0);
                }
            } else {
                self.wheel_hold = (0, 0);
            }

            let mut zoom = (0.0f32, 0.0f32);
            if in_menu && in_map {
                if nm.wheel > 0 {
                    self.zoom_hold = (1, now + WHEEL_HOLD_US);
                } else if nm.wheel < 0 {
                    self.zoom_hold = (2, now + WHEEL_HOLD_US);
                }
                if self.zoom_hold.0 == 1 && now <= self.zoom_hold.1 {
                    zoom.1 = 1.0;
                } else if self.zoom_hold.0 == 2 && now <= self.zoom_hold.1 {
                    zoom.0 = 1.0;
                } else {
                    self.zoom_hold = (0, 0);
                }
            } else {
                self.zoom_hold = (0, 0);
            }

            let mut pad = PadState::default();
            let radio = in_wheel && rico::keyboard_events::radio_wheel_open();
            // A burst can outlast the wheel. Its remaining steps belong to this opening only.
            if !radio {
                self.radio_tabs = Default::default();
            }
            if in_wheel {
                self.menu_stepper.clear();
                // The radio menu: the mouse moves nothing (as a stick it scrolled the stations and
                // flipped the tabs while off centre); Q / E step the stations (R turns the radio off), the scroll wheel the tabs.
                let (wx, wy) = if radio {
                    self.wheel_stick.clear();
                    (0.0, 0.0)
                } else if rico::enabled() {
                    let entering = self.wheel_stick.is_clear();
                    let w = mouse::wheel_pointer_stick(entering);
                    self.wheel_stick.mark_open();
                    w
                } else {
                    self.wheel_stick.step(nm.raw, mouse::sensitivity())
                };
                pad.right_x = wx;
                pad.right_y = wy;
                if rico::enabled() && (wx != 0.0 || wy != 0.0) {
                    rico::keyboard_events::claim_pad_device();
                }
                if radio {
                    if let Some(y) = self.radio_tab_stick(nm.wheel, now) {
                        pad.right_x = 0.0;
                        pad.right_y = y;
                        if rico::enabled() {
                            rico::keyboard_events::claim_pad_device();
                        }
                    }
                }
            } else if in_menu {
                self.wheel_stick.clear();
                let step = mouse::menu_mouse_step();
                if let Some(stick) = mouse::menu_stick(in_map, route.preview, step, nm.stick) {
                    self.menu_stepper.clear();
                    pad = stick;
                    if rico::enabled()
                        && (nm.stick[0] != 0.0 || nm.stick[1] != 0.0)
                    {
                        rico::keyboard_events::claim_pad_device();
                    }
                    pad.left_trigger = zoom.0;
                    pad.right_trigger = zoom.1;
                } else if step {
                    pad.buttons |= self.menu_stepper.step(now, nm.raw);
                } else {
                    self.menu_stepper.clear();
                }
            } else if minigame {
                self.menu_stepper.clear();
                self.wheel_stick.clear();
                let (x, y) = mouse::minigame_stick();
                pad.right_x = x;
                pad.right_y = y;
                let (lx, ly) = rico::keyboard_events::minigame_left();
                if x != 0.0 || y != 0.0 || lx != 0.0 || ly != 0.0 {
                    if rico::enabled() {
                        rico::keyboard_events::claim_pad_device();
                    }
                    if cfg!(feature = "diagnostics") {
                        static SAID: pengvin_probe::Mutex<Option<Instant>> =
                            pengvin_probe::Mutex::new(None);
                        let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
                        if said.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                            *said = Some(Instant::now());
                            tracing::info!(
                                x,
                                y,
                                lx,
                                ly,
                                paired = !rico::keyboard_events::pair_tap_active(),
                                "minigame: the mouse's right stick, the taps' left stick"
                            );
                        }
                    }
                }
            } else if let Some((x, y)) = alt {
                // The Alt view: the mouse's motion also goes on the right stick, which the icon picker reads.
                self.menu_stepper.clear();
                self.wheel_stick.clear();
                pad.right_x = x;
                pad.right_y = y;
                // The pad is taken for the device in use only while the stick is pushed: locked
                // on, the stick at rest comes every poll.
                if rico::enabled() && (x != 0.0 || y != 0.0) {
                    rico::keyboard_events::claim_pad_device();
                }
            } else {
                self.menu_stepper.clear();
                self.wheel_stick.clear();
                rico::keyboard_events::give_back_pad_device();
                pad.right_x = nm.stick[0];
                pad.right_y = nm.stick[1];
                if rico::keyboard_events::arrows_are_dpad() {
                    pad.buttons |= arrows_dpad(&keys);
                }
                pad.buttons |= self.phone_wheel.0;
            }
            if rico::keyboard_events::pair_tap_active() {
                pad.buttons |= RIGHT_STICK;
            }
            // A radio key in a vehicle: tapped, its d-pad button (one also on the HUD view: down; else left, the
            // next station); held, d-pad left (the radio menu).
            let (tap, radio) = rico::keyboard_events::radio_key_buttons();
            pad.buttons |= match tap {
                Some(0x3000) => UP,
                Some(0x3001) => RIGHT,
                Some(0x3002) => DOWN,
                Some(0x3003) => LEFT,
                _ => 0,
            };
            if radio {
                pad.buttons |= LEFT;
            }
            // The camera key tapped in a vehicle: the camera change's inputs go up when the tap is over.
            rico::keyboard_events::camera_key_poll();
            with_held_axes(pad, rico::keyboard_events::held_axes())
        } else {
            self.radio_tabs = Default::default();
            self.phone_wheel = (0, 0);
            let pad = match mouse {
                Some(MouseSample::Fallback(pad)) => pad,
                _ => mouse::read(&pad_keys),
            };
            self.steer.smooth(pad, now)
        };
        {
            static SEEN: pengvin_probe::Mutex<[PadSeen; PADS]> =
                pengvin_probe::Mutex::new([PadSeen::NONE; PADS]);
            let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
            let mut claimed = None;
            for ((slot, pad), vendor) in seen.iter_mut().zip(pads.iter()).zip(vendors) {
                if pad_claims(slot, pad.as_ref()) {
                    use rico::keyboard_events::PadKind;
                    claimed = Some(match vendor {
                        PadVendor::PlayStation => PadKind::PlayStation,
                        PadVendor::Switch => PadKind::Nintendo,
                        _ => PadKind::Xbox,
                    });
                }
            }
            if let Some(kind) = claimed {
                if route.preview {
                    mouse::release_preview(&mut stand_in);
                }
                rico::keyboard_events::pad_used(kind);
            }
        }
        let pad = pads.into_iter().flatten().fold(stand_in, merged);
        let pad = if route.cue_placement { cue_ball_stick(pad) } else { pad };
        self.update(devices, FALLBACK, Some(Value::Pad(pad)), now, &mut events);
        self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
        self.slots[KEYBOARD].benchmark_escape = benchmark_escape;
        self.slots[KEYBOARD].landing_accept = landing_accept;
        events
    }

    fn radio_tab_stick(&mut self, wheel: i32, now: u64) -> Option<f32> {
        const RADIO_TAB_PUSH_US: u64 = 90_000;
        const RADIO_TAB_GAP_US: u64 = 70_000;
        let (pending, dir, push_end, gap_end) = &mut self.radio_tabs;
        *pending = (*pending + wheel).clamp(-4, 4);
        if now < *push_end {
            return Some(*dir);
        }
        if now < *gap_end || *pending == 0 {
            return None;
        }
        *dir = if *pending > 0 { 1.0 } else { -1.0 };
        *pending -= pending.signum();
        *push_end = now + RADIO_TAB_PUSH_US;
        *gap_end = *push_end + RADIO_TAB_GAP_US;
        if cfg!(feature = "diagnostics") {
            tracing::info!(
                up = *dir > 0.0,
                "radio wheel: a scroll notch steps its tabs"
            );
        }
        Some(*dir)
    }

    fn update(
        &mut self,
        devices: &[Device; DEVICES],
        index: usize,
        value: Option<Value>,
        now: u64,
        events: &mut Vec<Event>,
    ) {
        let slot = &mut self.slots[index];
        let was = slot.connected;
        slot.connected = value.is_some();
        let value = value.map(|v| if was { slot.keep_unseen(index, v, now) } else { v });
        if let Some(value) = value
            && (!was || slot.history.back().is_none_or(|r| r.value != value))
        {
            slot.sequence += 1;
            if slot.history.len() == HISTORY {
                slot.history.pop_front();
            }
            slot.history.push_back(Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: &devices[index],
                sequence: slot.sequence,
                timestamp: now,
                value,
            }));
        }
        if was != slot.connected {
            tracing::info!(device = index, connected = !was, "input device");
            let (current, previous) = if was {
                (0, STATUS_CONNECTED)
            } else {
                (STATUS_CONNECTED, 0)
            };
            events.extend(
                self.callbacks
                    .iter()
                    .filter(|r| r.matches(devices, index) && r.status & STATUS_CONNECTED != 0)
                    .map(|r| r.event(index, now, current, previous)),
            );
        }
    }
}

fn host() -> Box<dyn Source> {
    Box::new(x11_host::Host::default())
}

static HUB: LazyLock<&'static Hub> = LazyLock::new(|| Hub::start(host()));

type This = *const Object;
type Out = *mut *const c_void;

pub(crate) extern "win64" fn GameInputCreate(out: *mut This) -> HRESULT {
    tracing::info!("GameInputCreate");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes room for a pointer.
    unsafe { out.write(&HUB.object) };
    S_OK
}

fn hub(this: This) -> &'static Hub {
    // SAFETY: `this` is a hub's object; hubs are never freed.
    unsafe { &*(*this).hub }
}

fn fail(out: Out, hr: HRESULT) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    hr
}

fn hand(out: Out, reading: Option<&Ref>) -> HRESULT {
    match reading {
        _ if out.is_null() => E_INVALIDARG,
        Some(reading) => {
            // SAFETY: checked non-null; the title passes room for a pointer.
            unsafe { out.write(reading.share().cast()) };
            S_OK
        }
        None => fail(out, READING_NOT_FOUND),
    }
}

// A poll can publish both a device switch and the first press after the entry check.
// Resolve that switch before returning the reading, without nesting the hub and binding locks.
fn finish_reading(state: MutexGuard<'_, State>, hr: HRESULT) -> HRESULT {
    drop(state);
    if hr == S_OK {
        rico::keyboard_events::flush_pending_reorder_if_owner();
    }
    hr
}

extern "win64" fn no_interface(_: *const c_void, _iid: *const c_void, out: Out) -> HRESULT {
    tracing::warn!("input QueryInterface not implemented");
    fail(out, E_NOINTERFACE)
}
extern "win64" fn add_ref(_: *const c_void) -> u32 {
    1
}

extern "win64" fn timestamp(_: This) -> u64 {
    now()
}

extern "win64" fn current_reading(
    this: This,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    // Menu/gameplay fallback before taking `hub.state()` so pad-only players never wait on
    // gameplay camera hooks; only flushes on the thread already identified by `rico`'s action
    // activation hook so any secondary `GetCurrentReading` caller leaves `pending` armed.
    rico::keyboard_events::flush_pending_reorder_if_owner();
    let hub = hub(this);
    let mut state = hub.state();
    if kind & GAMEPAD_KIND != 0
        && state.slots[FALLBACK].connected
    {
        let base = state.slots[FALLBACK]
            .history
            .back()
            .and_then(|r| match r.value {
                Value::Pad(p) => Some(p),
                Value::Keys(_) => None,
            });
        if let Some(base) = base {
            let pad = mouse::sample_for_frame(base);
            if pad != base {
                let mut ignored = Vec::new();
                state.update(
                    &hub.devices,
                    FALLBACK,
                    Some(Value::Pad(pad)),
                    now(),
                    &mut ignored,
                );
            }
        }
    }
    let newest = |i: usize| {
        state.slots[i]
            .history
            .back()
            .filter(|r| r.kind() & kind != 0)
    };
    let found = if device.is_null() {
        (0..DEVICES)
            .filter(|&i| state.slots[i].connected)
            .filter_map(newest)
            .max_by_key(|r| r.timestamp)
    } else {
        match hub.index(device) {
            None => return fail(out, E_INVALIDARG),
            Some(i) if !state.slots[i].connected => return fail(out, DEVICE_DISCONNECTED),
            Some(i) => newest(i),
        }
    };
    tracing::trace!(
        kind = format_args!("{kind:#x}"),
        device = ?hub.index(device),
        sequence = found.map(|r| r.sequence),
        "current reading"
    );
    let read = found.map(|r| (r.device, r.sequence));
    let hr = hand(out, found);
    if hr == S_OK
        && let Some((device, sequence)) = read
        && let Some(i) = hub.index(device)
    {
        state.slots[i].read(sequence, now());
    }
    finish_reading(state, hr)
}

fn relative(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
    forward: bool,
) -> HRESULT {
    if reference.is_null() {
        return fail(out, E_INVALIDARG);
    }
    let hub = hub(this);
    // SAFETY: a reading we handed out and the title still holds.
    let reference = unsafe { &*reference };
    let Some(index) = hub.index(reference.device) else {
        return fail(out, E_INVALIDARG);
    };
    if !device.is_null() && !std::ptr::eq(device, reference.device) {
        return fail(out, E_INVALIDARG);
    }
    let mut state = hub.state();
    let history = &state.slots[index].history;
    if history
        .front()
        .is_none_or(|oldest| reference.sequence < oldest.sequence)
    {
        return fail(out, REFERENCE_TOO_OLD);
    }
    let wanted = |r: &&Ref| r.kind() & kind != 0;
    let found = if forward {
        history
            .iter()
            .filter(|r| r.sequence > reference.sequence)
            .find(wanted)
    } else {
        history
            .iter()
            .rev()
            .filter(|r| r.sequence < reference.sequence)
            .find(wanted)
    };
    let read = found.map(|r| r.sequence);
    let hr = hand(out, found);
    if hr == S_OK && let Some(sequence) = read {
        state.slots[index].read(sequence, now());
    }
    finish_reading(state, hr)
}
extern "win64" fn next_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, true)
}
extern "win64" fn previous_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, false)
}
extern "win64" fn temporal_reading(
    this: This,
    time: u64,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let Some(index) = hub.index(device) else {
        return fail(out, E_INVALIDARG);
    };
    let mut state = hub.state();
    let history = &state.slots[index].history;
    let found = history.iter().rev().find(|r| r.timestamp <= time);
    let read = found.map(|r| r.sequence);
    let hr = hand(out, found);
    if hr == S_OK && let Some(sequence) = read {
        state.slots[index].read(sequence, now());
    }
    finish_reading(state, hr)
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn token(out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
    }
    S_OK
}

// shortcut: reading callbacks never run; the title registers none
// (it polls).
extern "win64" fn register_reading(
    _: This,
    _device: *const c_void,
    _kind: u32,
    _threshold: f32,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    tracing::warn!("input reading callbacks are never called");
    token(out)
}

/// Enumeration blocks on the caller's thread before returning (the title registers holding a lock its callback retakes),
/// or runs asynchronously on the next poll.
extern "win64" fn register_device(
    this: This,
    device: *const Device,
    kind: u32,
    status: u32,
    enumeration: u32,
    context: *mut c_void,
    callback: Option<DeviceCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let hub = hub(this);
    let registration = Registration {
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        device: device as usize,
        kind,
        status,
        context: context as usize,
        callback,
    };
    let mut found = Vec::new();
    {
        let mut state = hub.state();
        if enumeration != 0 && status & STATUS_CONNECTED != 0 {
            let now = now();
            found = (0..DEVICES)
                .filter(|&i| state.slots[i].connected && registration.matches(&hub.devices, i))
                .map(|i| registration.event(i, now, STATUS_CONNECTED, 0))
                .collect();
        }
        tracing::info!(
            kind = format_args!("{kind:#x}"),
            enumeration,
            devices = found.len(),
            "input device callback"
        );
        state.callbacks.push(registration);
        if enumeration == ASYNC_ENUMERATION {
            state.pending.append(&mut found);
        }
    }
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(registration.token) };
    }
    hub.deliver(found);
    S_OK
}
/// Guide button and keyboard layout callbacks: neither ever changes here.
extern "win64" fn register_other(
    _: This,
    _device: *const c_void,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    token(out)
}

fn forget(this: This, token: u64) {
    let mut state = hub(this).state();
    state.callbacks.retain(|r| r.token != token);
    state.pending.retain(|e| e.registration.token != token);
}
extern "win64" fn stop_callback(this: This, token: u64) {
    forget(this, token);
}
/// Stops the callback, then waits up to `timeout` µs for a call of it that
/// is running; false on time-out, or from inside that callback (it cannot
/// wait for itself), as documented. Either way it is never called again.
extern "win64" fn unregister_callback(this: This, token: u64, timeout: u64) -> bool {
    forget(this, token);
    let hub = hub(this);
    let me = std::thread::current().id();
    let deadline = Instant::now().checked_add(Duration::from_micros(timeout));
    let mut state = hub.state();
    loop {
        let running = state.running.iter().filter(|r| r.0 == token);
        if running.clone().any(|r| r.1 == me) {
            return false;
        }
        if running.count() == 0 {
            return true;
        }
        state = match deadline {
            None => hub
                .returned
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
            Some(deadline) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let waited = hub.returned.wait_timeout(state, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
    }
}

extern "win64" fn create_dispatcher(_: This, out: Out) -> HRESULT {
    tracing::warn!("input dispatcher not implemented");
    fail(out, E_NOTIMPL)
}
extern "win64" fn create_aggregate(_: This, _kind: u32, out: Out) -> HRESULT {
    tracing::warn!("aggregate input device not implemented");
    fail(out, E_NOTIMPL)
}
extern "win64" fn find_by_id(this: This, id: *const [u8; 32], out: Out) -> HRESULT {
    if id.is_null() || out.is_null() {
        return fail(out, E_INVALIDARG);
    }
    // SAFETY: checked non-null; the title passes a device id.
    let id = unsafe { &*id };
    match hub(this).devices.iter().find(|d| d.info.id == *id) {
        Some(device) => {
            // SAFETY: checked non-null.
            unsafe { out.write((device as *const Device).cast()) };
            S_OK
        }
        None => fail(out, DEVICE_NOT_FOUND),
    }
}
extern "win64" fn find_device(_: This, _value: *const c_void, out: Out) -> HRESULT {
    fail(out, DEVICE_NOT_FOUND)
}
extern "win64" fn enable_oem_device(
    _: This,
    _vendor: u16,
    _product: u16,
    _interface: u8,
    _collection: u8,
) -> HRESULT {
    S_OK
}
extern "win64" fn set_focus_policy(_: This, _policy: u32) {}

static INPUT: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    timestamp as *const (),           // 0x18
    current_reading as *const (),     // 0x20
    next_reading as *const (),        // 0x28
    previous_reading as *const (),    // 0x30
    temporal_reading as *const (),    // 0x38
    register_reading as *const (),    // 0x40
    register_device as *const (),     // 0x48
    register_other as *const (),      // 0x50 guide button
    register_other as *const (),      // 0x58 keyboard layout
    stop_callback as *const (),       // 0x60
    unregister_callback as *const (), // 0x68
    create_dispatcher as *const (),   // 0x70
    create_aggregate as *const (),    // 0x78
    find_by_id as *const (),          // 0x80
    find_device as *const (),         // 0x88 by object
    find_device as *const (),         // 0x90 by platform handle
    find_device as *const (),         // 0x98 by platform string
    enable_oem_device as *const (),   // 0xa0
    set_focus_policy as *const (),    // 0xa8
]);

extern "win64" fn device_info(this: *const Device) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { &(*this).info }
}
extern "win64" fn device_status(this: *const Device) -> u32 {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.hub().state().slots[device.index].connected {
        STATUS_CONNECTED
    } else {
        0
    }
}
static RUMBLE_STRENGTH: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1.0f32.to_bits());

/// Controller rumble motor strength in `0.0..=1.0`.
pub fn rumble_strength() -> crate::settings::RumbleStrength {
    let raw = f32::from_bits(RUMBLE_STRENGTH.load(Ordering::Relaxed)).clamp(0.0, 1.0);
    crate::settings::RumbleStrength::new(raw).unwrap_or_default()
}

/// Updates controller rumble motor strength live.
pub fn set_rumble_strength(strength: crate::settings::RumbleStrength) {
    RUMBLE_STRENGTH.store(strength.get().to_bits(), Ordering::Relaxed);
}

// Keep both motors and their owner in one publication. Zero means empty, one in
// the upper word means muted. The other tags hold the low 31 generation bits
// for the interval between posting a request and draining it on the next poll.
fn pack_rumble(low: u16, high: u16, owner: Option<u64>) -> u64 {
    let tag = owner.map_or(1, |generation| generation as u32 | 0x8000_0000);
    (u64::from(tag) << 32) | (u64::from(low) << 16) | u64::from(high)
}

fn queued_levels(pending: u64, owner: Option<u64>) -> Option<(u16, u16)> {
    let levels = ((pending >> 16) as u16, pending as u16);
    // A stop always reaches the device, even across a handoff.
    (levels == (0, 0) || (owner.is_some() && pending == pack_rumble(levels.0, levels.1, owner)))
        .then_some(levels)
}

// shortcut: trigger motors are dropped (XInput has none); the title sends trigger levels in slot 0x50.
extern "win64" fn set_rumble(this: *const Device, params: *const [f32; 4]) {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.index != FALLBACK {
        return;
    }
    let [low, high, ..] = if params.is_null() {
        [0.0; 4]
    } else {
        // SAFETY: checked non-null; four motor levels.
        unsafe { *params }
    };
    let scale = rumble_strength().get();
    let speed = |level: f32| (level.clamp(0.0, 1.0) * scale * f32::from(u16::MAX)) as u16;
    let (low, high) = (speed(low), speed(high));
    let hub = device.hub();
    // Never stall a title thread behind `pengvin-input-poll`'s `Host::sample()` I/O: publish the
    // latest levels and apply them immediately if `source` is free, else hand off to the poll thread.
    let packed = pack_rumble(low, high, (hub.rumble_owner)());
    hub.pending_rumble.store(packed, Ordering::Release);
    if let Ok(mut source) = hub.source.try_lock() {
        hub.drain_pending_rumble(&mut **source);
    } else {
        request_input_poll();
    }
}
extern "win64" fn unsupported<const SLOT: usize>(_: *const c_void) -> HRESULT {
    tracing::warn!(
        slot = format_args!("{SLOT:#x}"),
        "input device method not implemented"
    );
    E_NOTIMPL
}

static DEVICE: Table<21> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    device_info as *const (),         // 0x18
    device_status as *const (),       // 0x20
    unsupported::<0x28> as *const (),
    unsupported::<0x30> as *const (),
    unsupported::<0x38> as *const (),
    unsupported::<0x40> as *const (),
    unsupported::<0x48> as *const (),
    set_rumble as *const (),          // 0x50
    unsupported::<0x58> as *const (),
    unsupported::<0x60> as *const (),
    unsupported::<0x68> as *const (),
    unsupported::<0x70> as *const (),
    unsupported::<0x78> as *const (),
    unsupported::<0x80> as *const (),
    unsupported::<0x88> as *const (),
    unsupported::<0x90> as *const (),
    unsupported::<0x98> as *const (),
    unsupported::<0xa0> as *const (),
]);

fn reading<'a>(this: *const Reading) -> &'a Reading {
    // SAFETY: a reading we handed out and the title still holds.
    unsafe { &*this }
}
extern "win64" fn reading_add_ref(this: *const Reading) -> u32 {
    reading(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
extern "win64" fn reading_release(this: *const Reading) -> u32 {
    let left = reading(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference is gone; `Ref::new` boxed it.
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}
extern "win64" fn input_kind(this: *const Reading) -> u32 {
    reading(this).kind()
}
extern "win64" fn sequence_number(this: *const Reading, kind: u32) -> u64 {
    let reading = reading(this);
    if reading.kind() & kind != 0 {
        reading.sequence
    } else {
        0
    }
}
extern "win64" fn reading_timestamp(this: *const Reading) -> u64 {
    reading(this).timestamp
}
extern "win64" fn reading_device(this: *const Reading, out: *mut *const Device) {
    if !out.is_null() {
        // SAFETY: checked non-null; devices need no reference.
        unsafe { out.write(reading(this).device) };
    }
}
extern "win64" fn key_count(this: *const Reading) -> u32 {
    match &reading(this).value {
        Value::Keys(keys) => keys.len() as u32,
        Value::Pad(_) => 0,
    }
}
extern "win64" fn key_state(this: *const Reading, count: u32, out: *mut KeyState) -> u32 {
    let Value::Keys(keys) = &reading(this).value else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let n = keys.len().min(count as usize);
    // SAFETY: the title passes room for `count` keys.
    unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), out, n) };
    n as u32
}
extern "win64" fn gamepad_state(this: *const Reading, out: *mut PadState) -> bool {
    if out.is_null() {
        return false;
    }
    let Value::Pad(state) = &reading(this).value else {
        // SAFETY: the caller provides a writable PadState even for a keyboard reading.
        unsafe { out.write(PadState::default()) };
        return false;
    };
    // SAFETY: the caller provides a writable PadState.
    unsafe { out.write(*state) };
    rico::keyboard_events::controls::read(reading(this).device as usize, state.buttons, state.left_trigger, state.right_trigger);
    true
}
extern "win64" fn nothing(_: *const c_void) -> usize {
    0
}

static READING: Table<25> = Table([
    no_interface as *const (),      // 0x00
    reading_add_ref as *const (),   // 0x08
    reading_release as *const (),   // 0x10
    input_kind as *const (),        // 0x18
    sequence_number as *const (),   // 0x20
    reading_timestamp as *const (), // 0x28
    reading_device as *const (),    // 0x30
    nothing as *const (),           // 0x38 raw report
    nothing as *const (),           // 0x40 controller axes, buttons, switches
    nothing as *const (),           // 0x48
    nothing as *const (),           // 0x50
    nothing as *const (),           // 0x58
    nothing as *const (),           // 0x60
    nothing as *const (),           // 0x68
    key_count as *const (),         // 0x70
    key_state as *const (),         // 0x78
    nothing as *const (),           // 0x80 mouse
    nothing as *const (),           // 0x88 touch
    nothing as *const (),           // 0x90
    nothing as *const (),           // 0x98 motion
    nothing as *const (),           // 0xa0 arcade stick
    nothing as *const (),           // 0xa8 flight stick
    gamepad_state as *const (),     // 0xb0
    nothing as *const (),           // 0xb8 racing wheel
    nothing as *const (),           // 0xc0 UI navigation
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "gameinput",
        dlls: &["gameinput.dll"],
        exports: vec![HleExport {
            name: "#1",
            address: GameInputCreate as *const () as usize,
        }],
    }
}

fn seat_host_pads(
    mut pads: [Option<PadState>; PADS],
    hid_slots: &mut [Option<u64>; PADS],
    connected: &[(u64, PadState)],
    scripts: bool,
) -> [Option<PadState>; PADS] {
    for (id, pad) in hid_slots.iter_mut().zip(&pads) {
        if pad.is_some() || !connected.iter().any(|(c, _)| Some(*c) == *id) {
            *id = None;
        }
    }
    for (slot, pad) in pads.iter_mut().enumerate() {
        if pad.is_some() {
            continue;
        }
        let hid = match hid_slots[slot] {
            Some(id) => connected.iter().find(|(c, _)| *c == id),
            None => connected.iter().find(|(c, _)| !hid_slots.contains(&Some(*c))),
        };
        if let Some(&(id, state)) = hid {
            hid_slots[slot] = Some(id);
            *pad = Some(state);
        }
    }
    if scripts && pads[0].is_none() {
        pads[0] = Some(PadState::default());
    }
    pads
}

// Keep connected slots even when the overlay consumes all their input. Settings use
// physical button presses separately, so a consumed press must disappear there too.
/// A DualSense's Create asks one camera change when a seated pad pressed it and that seat's input is not
/// wholly blocked this poll.
fn camera_step_asked(pressed: [bool; PADS], blocked: [bool; PADS]) -> bool {
    pressed.iter().zip(blocked).any(|(&pressed, blocked)| pressed && !blocked)
}

fn filter_pads(
    mut pads: [Option<PadState>; PADS],
    mut own: [u32; PADS],
    mask: u32,
) -> ([Option<PadState>; PADS], [u32; PADS]) {
    if mask != 0 {
        for pad in pads.iter_mut().flatten() {
            if mask == u32::MAX {
                *pad = PadState::default();
            } else {
                pad.buttons &= !mask;
                if mask & pengvin_runtime::mods::PAD_MASK_LEFT_TRIGGER != 0 {
                    pad.left_trigger = 0.0;
                }
                if mask & pengvin_runtime::mods::PAD_MASK_RIGHT_TRIGGER != 0 {
                    pad.right_trigger = 0.0;
                }
            }
        }
        own = own.map(|buttons| buttons & !mask);
    }
    (pads, own)
}

fn script_slot_zero(
    mut pads: [Option<PadState>; PADS],
    drop_pads: bool,
    mirror_scripted: bool,
    scripted: &[(u8, bool)],
    touring: Option<pengvin_runtime::TourPad>,
    camera_nudge: bool,
) -> ([Option<PadState>; PADS], [u32; PADS]) {
    if drop_pads {
        pads = pads.map(|pad| pad.map(|_| PadState::default()));
    }
    let own = pads.map(|pad| pad.map_or(0, |p| p.buttons));
    if let Some(pad) = &mut pads[0] {
        if mirror_scripted {
            mirror(pad, scripted);
        }
        if let Some(t) = touring.filter(|t| *t != pengvin_runtime::TourPad::default()) {
            pad.right_x = t.right_x;
            pad.right_y = t.right_y;
            pad.left_trigger = pad.left_trigger.max(t.left_trigger);
            pad.right_trigger = pad.right_trigger.max(t.right_trigger);
            if t.left_shoulder {
                pad.buttons |= LEFT_SHOULDER;
            }
        } else if camera_nudge && pad.right_x.abs() < 0.1 {
            pad.right_x = 0.5;
        }
    }
    (pads, own)
}

type Keys = Vec<(Duration, Duration, u8, bool)>;

#[derive(Debug, Clone, PartialEq)]
pub struct KeyScript {
    text: String,
    keys: Keys,
}

pengvin_core::text!(KeyScript);

impl serde::Serialize for KeyScript {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl KeyScript {
    pub fn parse(text: &str) -> Result<Self, String> {
        let (keys, unread) = parse_keys(text);
        if !unread.is_empty() {
            let at: Vec<String> = unread.iter().map(usize::to_string).collect();
            return Err(format!(
                "entry {} of `{text}` is not SECONDS[-SECONDS]:KEY, like 3:Enter or 4-5:!Down",
                at.join(", ")
            ));
        }
        Ok(Self { text: text.to_owned(), keys })
    }
}

impl<'de> serde::Deserialize<'de> for KeyScript {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

fn parse_entry(entry: &str) -> Option<(Duration, Duration, u8, bool)> {
    let (at, key) = entry.split_once(':')?;
    let key = key.trim();
    let (key, marked) = match key.strip_prefix('!') {
        Some(key) => (key, true),
        None => (key, false),
    };
    let vk = match key {
        "Enter" => 0x0D,
        "Esc" => 0x1B,
        "Tab" => 0x09,
        "Back" => 0x08,
        "Up" => 0x26,
        "Down" => 0x28,
        "Left" => 0x25,
        "Right" => 0x27,
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
            k.as_bytes()[0].to_ascii_uppercase()
        }
        _ => return None,
    };
    let time = |t: &str| Duration::try_from_secs_f64(t.trim().parse().ok()?).ok();
    let (from, to) = match at.split_once('-') {
        Some((from, to)) => (time(from)?, time(to)?),
        None => (time(at)?, time(at)? + Duration::from_millis(200)),
    };
    Some((from, to, vk, marked))
}

fn parse_keys(list: &str) -> (Keys, Vec<usize>) {
    let mut keys = Keys::new();
    let mut unread = Vec::new();
    for (i, entry) in list.split(',').enumerate() {
        match parse_entry(entry) {
            Some(key) => keys.push(key),
            None if entry.trim().is_empty() => {}
            None => unread.push(i + 1),
        }
    }
    (keys, unread)
}

fn held(keys: &Keys, now: Duration) -> Vec<(u8, bool)> {
    keys.iter()
        .filter(|&&(from, to, ..)| (from..to).contains(&now))
        .map(|&(_, _, vk, marked)| (vk, marked))
        .collect()
}

fn mirror(pad: &mut PadState, down: &[(u8, bool)]) {
    for &(vk, marked) in down {
        if marked {
            continue;
        }
        if let Some(&(_, button)) = FALLBACK_BUTTONS.iter().find(|(key, _)| *key == vk) {
            pad.buttons |= button;
        }
    }
}

fn keyboard_only(down: &[(u8, bool)], real: impl Fn(u8) -> bool) -> Vec<u8> {
    let mut only: Vec<u8> = down.iter().filter(|&&(_, marked)| marked).map(|&(vk, _)| vk).collect();
    only.retain(|&vk| !down.iter().any(|&(v, marked)| v == vk && !marked) && !real(vk));
    only
}

fn title_keys(
    scripted: &[(u8, bool)],
    real: &[u8],
    keyboard_mouse: bool,
    keyboard_to_title: bool,
) -> (Vec<u8>, Vec<u8>) {
    let real = if keyboard_mouse || keyboard_to_title { real } else { &[] };
    let mut marked = keyboard_only(scripted, |vk| keyboard_mouse && real.contains(&vk));
    let mut down: Vec<u8> = scripted.iter().map(|&(vk, _)| vk).collect();
    for &vk in real {
        if !down.contains(&vk) {
            // A mod can read the keyboard without driving the stand-in pad.
            // A matching scripted key keeps its own choice of devices.
            if !keyboard_mouse {
                marked.push(vk);
            }
            down.push(vk);
        }
    }
    (marked, down)
}

fn mirrors(lists: [&Keys; 3]) -> bool {
    lists.iter().any(|keys| keys.iter().any(|&(.., marked)| !marked))
}

const RESULTS_STICK_PRESS: f32 = 0.5;
const RESULTS_STICK_RELEASE: f32 = 0.3;

/// The results screen's held keys from a pad: d-pad or left stick moves, A confirms, B goes back.
#[derive(Default)]
struct ResultsNav {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
}

fn latch_direction(held: &mut bool, pressed: bool, amount: f32) -> bool {
    *held = pressed
        || if *held {
            amount >= RESULTS_STICK_RELEASE
        } else {
            amount >= RESULTS_STICK_PRESS
        };
    *held
}

impl ResultsNav {
    fn keys(&mut self, pad: PadState) -> Vec<u8> {
        let mut keys = Vec::new();
        let up = latch_direction(&mut self.up, pad.buttons & UP != 0, pad.left_y);
        let down = latch_direction(&mut self.down, pad.buttons & DOWN != 0, -pad.left_y);
        let left = latch_direction(&mut self.left, pad.buttons & LEFT != 0, -pad.left_x);
        let right = latch_direction(&mut self.right, pad.buttons & RIGHT != 0, pad.left_x);
        for (held, key) in [
            (left, 0x25),
            (up, 0x26),
            (right, 0x27),
            (down, 0x28),
            (pad.buttons & A != 0, 0x0d),
            (pad.buttons & B != 0, 0x08),
        ] {
            if held {
                keys.push(key);
            }
        }
        keys
    }
}

/// Keyboard keys plus the pad's: the results screen takes both, the title sees only the keyboard's.
fn results_keys(real: &[u8], pad: PadState, nav: &mut ResultsNav) -> Vec<u8> {
    let mut keys = real.to_vec();
    keys.extend(nav.keys(pad));
    keys
}

#[derive(Default)]
struct BenchmarkInputLatch {
    buttons: [u32; PADS],
    keys: Vec<u8>,
}

impl BenchmarkInputLatch {
    fn pads(&mut self, pads: &mut [Option<PadState>; PADS], results_open: bool, dismissing_pause: bool) {
        let captured = if results_open {
            u32::MAX
        } else if dismissing_pause {
            A
        } else {
            0
        };
        for (blocked, pad) in self.buttons.iter_mut().zip(pads) {
            let down = pad.as_ref().map_or(0, |pad| pad.buttons);
            *blocked = (*blocked | captured) & down;
            if let Some(pad) = pad {
                pad.buttons &= !*blocked;
            }
        }
    }

    fn keys(&mut self, keys: &mut Vec<u8>, focused: bool, results_open: bool, dismissing_pause: bool) {
        if focused {
            self.keys.retain(|key| keys.contains(key));
            for &key in keys.iter() {
                let captured = (results_open && pengvin_runtime::script_hook::benchmark_results_key(key))
                    || (dismissing_pause && key == LANDING_ACCEPT_KEY);
                if captured && !self.keys.contains(&key) {
                    self.keys.push(key);
                }
            }
        }
        keys.retain(|key| !self.keys.contains(key));
    }
}

/// Log target of the "scripted key in the title" lines of the scripted keys.
const HOST_LOG: &str = "pengvin_hle::modules::gameinput::host";

/// The title's frontend menu (the landing page, then the pause menus) as the last poll saw it.
struct FrontendMenu {
    in_menu: bool,
    n: u64,
}

impl FrontendMenu {
    const fn new() -> Self {
        Self {
            in_menu: false,
            n: 0,
        }
    }

    /// The state this observation changed to, or `None` when the menu stayed as it was.
    fn observe(&mut self, in_menu: bool) -> Option<(bool, u64)> {
        if self.in_menu == in_menu {
            return None;
        }
        self.in_menu = in_menu;
        self.n += 1;
        Some((in_menu, self.n))
    }
}

static FRONTEND_MENU: Mutex<FrontendMenu> = Mutex::new(FrontendMenu::new());

/// Reports each frontend menu transition on a plain run, with no benchmark armed.
fn report_frontend_menu(in_menu: bool) {
    let Some((in_menu, n)) = lock(&FRONTEND_MENU).observe(in_menu) else {
        return;
    };
    pengvin_gpu::d3d12x::shader_frontend(in_menu);
    tracing::info!(
        target: HOST_LOG,
        event = "frontend_menu",
        in_menu,
        focused = pengvin_win32::window::focused(),
        n,
        "the title's frontend menu changed"
    );
}

const LANDING_SHORTCUT_KEY: u8 = 0x75;
const LANDING_ACCEPT_KEY: u8 = 0x0d;
const LANDING_ACCEPT_HOLD: Duration = Duration::from_millis(200);
const LANDING_START_LIMIT: Duration = Duration::from_secs(120);
const LANDING_REASON: &str = "benchmark_landing_shortcut";

#[derive(Default)]
struct Landing {
    page: Option<usize>,
    benchmark: bool,
    play: Option<LandingAccept>,
    shortcut_held: bool,
    shortcut_captured: bool,
    pending: Option<LandingRequest>,
}

struct LandingRequest {
    deadline: Instant,
    accept: LandingAccept,
    left_menu: bool,
}

#[derive(PartialEq, Eq)]
enum LandingAccept {
    Waiting,
    Holding(Instant),
    Sent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LandingEvent {
    #[default]
    Idle,
    Armed,
    Play,
    Pulse,
    Holding,
    Start,
    Cancelled(&'static str),
}

struct LandingInput {
    now: Instant,
    shortcut_down: bool,
    focused: bool,
    in_menu: bool,
    back: bool,
    native_accept: bool,
    manual: bool,
}

struct LandingPoll {
    capture_shortcut: bool,
    event: LandingEvent,
}

impl LandingPoll {
    fn apply_keys(&self, keys: &mut Vec<KeyState>, marked: &mut Vec<u8>) -> bool {
        if self.capture_shortcut {
            keys.retain(|key| key.virtual_key != LANDING_SHORTCUT_KEY);
        }
        self.event.apply_key(keys, marked)
    }
}

impl Landing {
    /// Nothing armed or held: outside the menu, a poll without the shortcut changes nothing.
    fn idle(&self) -> bool {
        self.pending.is_none() && !self.shortcut_held && !self.shortcut_captured
            && !matches!(self.play, Some(LandingAccept::Holding(_)))
    }

    fn attach(&mut self, page: usize, benchmark: bool, skip: bool) -> LandingEvent {
        self.benchmark = benchmark;
        if skip && self.play.is_none() {
            self.play = Some(LandingAccept::Waiting);
        }
        let previous = self.page.replace(page);
        if previous != Some(page) {
            if previous.is_some() {
                self.play = Some(LandingAccept::Sent);
            }
            let reason = match &self.pending {
                Some(pending) if pending.accept == LandingAccept::Waiting => {
                    "landing_changed_before_accept"
                }
                _ => "back_out",
            };
            self.cancel(reason)
        } else {
            LandingEvent::Idle
        }
    }

    fn detach(&mut self, page: usize) -> LandingEvent {
        if self.page != Some(page) {
            return LandingEvent::Idle;
        }
        self.page = None;
        self.play = Some(LandingAccept::Sent);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.accept == LandingAccept::Waiting)
        {
            self.cancel("landing_detached_before_accept")
        } else {
            if let Some(pending) = &mut self.pending {
                pending.accept = LandingAccept::Sent;
            }
            LandingEvent::Idle
        }
    }

    fn cancel(&mut self, reason: &'static str) -> LandingEvent {
        if self.pending.take().is_some() {
            LandingEvent::Cancelled(reason)
        } else {
            LandingEvent::Idle
        }
    }

    fn poll(
        &mut self,
        input: LandingInput,
        availability: impl FnOnce() -> pengvin_runtime::script_hook::BenchmarkAvailability,
    ) -> LandingPoll {
        use pengvin_runtime::script_hook::BenchmarkAvailability;

        let at_landing = self.benchmark && self.page.is_some() && input.in_menu;
        self.shortcut_captured = input.shortcut_down && (at_landing || self.shortcut_captured);
        let held = std::mem::replace(&mut self.shortcut_held, input.shortcut_down);
        // Yield to a manual choice, including the benchmark shortcut. A later
        // landing or an alert must never receive a delayed confirmation.
        if self.play.is_some() && (input.manual || input.shortcut_down || input.back || input.native_accept) {
            self.play = Some(LandingAccept::Sent);
        }
        let event = if self.pending.is_none()
            && input.shortcut_down
            && !held
            && at_landing
            && input.focused
            && !input.back
            && !input.native_accept
            && availability() == BenchmarkAvailability::Available
        {
            self.pending = Some(LandingRequest {
                deadline: input.now + LANDING_START_LIMIT,
                accept: LandingAccept::Waiting,
                left_menu: false,
            });
            LandingEvent::Armed
        } else if self.pending.is_some() {
            self.poll_pending(input)
        } else if let Some(play) = &mut self.play {
            play.poll(input.now, input.in_menu && input.focused, LandingEvent::Play)
        } else {
            LandingEvent::Idle
        };
        LandingPoll {
            capture_shortcut: at_landing || self.shortcut_captured,
            event,
        }
    }

    fn poll_pending(&mut self, input: LandingInput) -> LandingEvent {
        let Some(pending) = &mut self.pending else {
            return LandingEvent::Idle;
        };
        if input.now >= pending.deadline {
            return self.cancel("timeout");
        }
        if input.back || (input.in_menu && pending.left_menu && self.page.is_some()) {
            return self.cancel("back_out");
        }
        if !input.in_menu {
            if pending.accept == LandingAccept::Waiting {
                return self.cancel("menu_left_before_accept");
            }
            pending.left_menu = true;
            pending.accept = LandingAccept::Sent;
            return LandingEvent::Idle;
        }
        pending.accept.poll(input.now, input.focused && !input.native_accept, LandingEvent::Pulse)
    }

    fn gameplay(&mut self, now: Instant, in_menu: bool, ready: bool) -> LandingEvent {
        let Some(pending) = &self.pending else {
            return LandingEvent::Idle;
        };
        if now >= pending.deadline {
            return self.cancel("timeout");
        }
        if in_menu || !ready || !pending.left_menu {
            return LandingEvent::Idle;
        }
        self.pending = None;
        LandingEvent::Start
    }
}

impl LandingAccept {
    fn poll(&mut self, now: Instant, ready: bool, press: LandingEvent) -> LandingEvent {
        match *self {
            Self::Waiting if ready => {
                *self = Self::Holding(now + LANDING_ACCEPT_HOLD);
                press
            }
            Self::Holding(until) if ready && now < until => LandingEvent::Holding,
            Self::Holding(_) => {
                *self = Self::Sent;
                LandingEvent::Idle
            }
            _ => LandingEvent::Idle,
        }
    }
}

impl LandingEvent {
    fn apply_key(self, keys: &mut Vec<KeyState>, marked: &mut Vec<u8>) -> bool {
        if !matches!(self, Self::Play | Self::Pulse | Self::Holding) {
            return false;
        }
        keys.push(KeyState {
            scan_code: pengvin_win32::keys::scan_code(LANDING_ACCEPT_KEY),
            virtual_key: LANDING_ACCEPT_KEY,
            ..KeyState::default()
        });
        marked.push(LANDING_ACCEPT_KEY);
        true
    }

    fn finish(
        self,
        request: impl FnOnce(pengvin_runtime::script_hook::BenchmarkOrigin) -> Result<(), String>,
    ) {
        match self {
            Self::Idle | Self::Holding => {}
            Self::Armed => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, "armed the landing benchmark request");
                pengvin_runtime::script_hook::arm_benchmark();
            }
            Self::Play => tracing::info!(target: HOST_LOG, "starting play from the landing page"),
            Self::Pulse => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, "scripted Enter on the landing page")
            }
            Self::Start => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, "landing departure reached gameplay");
                if let Err(why) = request(pengvin_runtime::script_hook::BenchmarkOrigin::Landing) {
                    tracing::warn!(target: HOST_LOG, reason = LANDING_REASON, %why, "landing benchmark request refused");
                }
            }
            Self::Cancelled(stop) => {
                tracing::info!(target: HOST_LOG, reason = LANDING_REASON, stop, "cancelled the landing benchmark request")
            }
        }
    }
}

static LANDING: LazyLock<Mutex<Landing>> = LazyLock::new(Mutex::default);
/// `Landing::idle` after the last poll, so gameplay input skips the lock.
static LANDING_IDLE: AtomicBool = AtomicBool::new(true);

/// The title's Play page. The F6 shortcut and automatic play are independent.
pub fn landing_attached(page: usize, benchmark: bool, skip: bool) {
    use pengvin_runtime::script_hook::{benchmark_availability, observe_landing_gameplay};

    if benchmark {
        observe_landing_gameplay(
            landing_benchmark_armed,
            landing_benchmark_awaits_gameplay,
            confirm_landing_benchmark_gameplay,
        );
    }
    let mut landing = lock(&LANDING);
    let event = landing.attach(page, benchmark, skip);
    if benchmark {
        pengvin_runtime::hud::set_landing_hint(Some(benchmark_availability()));
    }
    event.finish(pengvin_runtime::script_hook::request_benchmark_from);
}

pub fn landing_detached(page: usize) {
    let mut landing = lock(&LANDING);
    if landing.page != Some(page) {
        return;
    }
    let event = landing.detach(page);
    pengvin_runtime::hud::set_landing_hint(None);
    event.finish(pengvin_runtime::script_hook::request_benchmark_from);
}

fn landing_benchmark_armed() -> bool {
    lock(&LANDING).pending.is_some()
}

fn landing_benchmark_awaits_gameplay() -> bool {
    lock(&LANDING)
        .pending
        .as_ref()
        .is_some_and(|pending| pending.left_menu)
}

fn confirm_landing_benchmark_gameplay(ready: bool) {
    let event = lock(&LANDING).gameplay(
        Instant::now(),
        rico::keyboard_events::capture().menu,
        ready,
    );
    event.finish(pengvin_runtime::script_hook::request_benchmark_from);
}

fn poll_landing(
    shortcut_down: bool,
    in_menu: bool,
    keys: &[KeyState],
    pads: &[Option<PadState>; PADS],
) -> LandingPoll {
    use pengvin_runtime::script_hook::{benchmark_availability, request_benchmark_from};

    if !in_menu && !shortcut_down && LANDING_IDLE.load(Ordering::Relaxed) {
        return LandingPoll { capture_shortcut: false, event: LandingEvent::Idle };
    }
    let key_held = |vk| keys.iter().any(|key| key.virtual_key == vk);
    let pad_held = |button| pads.iter().flatten().any(|pad| pad.buttons & button != 0);
    let mut landing = lock(&LANDING);
    let poll = landing.poll(
        LandingInput {
            now: Instant::now(),
            shortcut_down,
            focused: pengvin_win32::window::focused(),
            in_menu,
            back: key_held(PAUSE_DISMISS_KEY) || pad_held(B),
            native_accept: key_held(LANDING_ACCEPT_KEY) || pad_held(A),
            manual: !keys.is_empty() || pengvin_gpu::splash::modal_open()
                || pads.iter().flatten().any(|pad| {
                    pad.buttons != 0 || pad.left_x.abs() > 0.5 || pad.left_y.abs() > 0.5
                }),
        },
        || {
            let availability = benchmark_availability();
            pengvin_runtime::hud::set_landing_hint(Some(availability.clone()));
            availability
        },
    );
    LANDING_IDLE.store(landing.idle(), Ordering::Relaxed);
    drop(landing);
    poll.event.finish(request_benchmark_from);
    poll
}

const PAUSE_DISMISS_KEY: u8 = 0x1B;
const PAUSE_DISMISS_HOLD: Duration = Duration::from_millis(70);
const PAUSE_DISMISS_INTERVAL: Duration = Duration::from_millis(400);
const PAUSE_DISMISS_LIMIT: Duration = Duration::from_secs(3);
const PAUSE_DISMISS_PULSES: u8 = 4;

#[derive(Default)]
struct PauseDismissal(Option<PauseDismissalAttempt>);

struct PauseDismissalAttempt {
    armed_at: Instant,
    next_pulse: Instant,
    release_at: Option<Instant>,
    pulses: u8,
    pages_open: fn() -> bool,
}

#[derive(Debug, PartialEq, Eq)]
enum PauseDismissalEvent {
    Idle,
    Pulse(u8),
    Holding,
    Ready,
    Cancelled(&'static str),
}

impl PauseDismissal {
    fn arm(&mut self, now: Instant, pages_open: fn() -> bool) {
        self.0.get_or_insert(PauseDismissalAttempt {
            armed_at: now,
            next_pulse: now,
            release_at: None,
            pulses: 0,
            pages_open,
        });
    }

    fn poll(
        &mut self,
        now: Instant,
        focused: bool,
        escape_held: bool,
        in_menu: bool,
        pages_open: bool,
    ) -> PauseDismissalEvent {
        let Some(attempt) = &mut self.0 else {
            return PauseDismissalEvent::Idle;
        };
        let event = if now.saturating_duration_since(attempt.armed_at) >= PAUSE_DISMISS_LIMIT {
            PauseDismissalEvent::Cancelled("time_limit")
        } else if attempt.pulses >= PAUSE_DISMISS_PULSES && now >= attempt.next_pulse {
            PauseDismissalEvent::Cancelled("pulse_limit")
        } else if !in_menu && !pages_open {
            PauseDismissalEvent::Ready
        } else if !pages_open || !in_menu || !focused || escape_held {
            attempt.release_at = None;
            return PauseDismissalEvent::Idle;
        } else if attempt.release_at.is_some_and(|release_at| now < release_at) {
            return PauseDismissalEvent::Holding;
        } else if now >= attempt.next_pulse {
            attempt.pulses += 1;
            attempt.next_pulse = now + PAUSE_DISMISS_INTERVAL;
            attempt.release_at = Some(now + PAUSE_DISMISS_HOLD);
            return PauseDismissalEvent::Pulse(attempt.pulses);
        } else {
            return PauseDismissalEvent::Idle;
        };
        self.0 = None;
        event
    }
}

impl PauseDismissalEvent {
    fn apply_key(&self, keys: &mut Vec<KeyState>, marked: &mut Vec<u8>) -> bool {
        if !matches!(self, Self::Pulse(_) | Self::Holding) {
            return false;
        }
        keys.push(KeyState {
            scan_code: pengvin_win32::keys::scan_code(PAUSE_DISMISS_KEY),
            virtual_key: PAUSE_DISMISS_KEY,
            ..KeyState::default()
        });
        marked.push(PAUSE_DISMISS_KEY);
        true
    }

    fn finish(self, in_menu: bool, request: impl FnOnce() -> Result<(), String>) {
        match self {
            Self::Idle | Self::Holding => {}
            Self::Pulse(pulse) => {
                tracing::info!(target: HOST_LOG, reason = "benchmark_pause_dismissal", pulse, "scripted Escape in the title's pause menu");
            }
            Self::Ready if !in_menu => {
                tracing::info!(target: HOST_LOG, reason = "benchmark_pause_dismissal", stop = "gameplay", "pause dismissal reached gameplay");
                if let Err(why) = request() {
                    tracing::warn!(target: HOST_LOG, %why, "Pause menu benchmark request refused");
                }
            }
            Self::Ready => Self::log_cancelled("menu_reopened"),
            Self::Cancelled(reason) => Self::log_cancelled(reason),
        }
    }

    fn log_cancelled(stop: &str) {
        tracing::warn!(target: HOST_LOG, reason = "benchmark_pause_dismissal", stop, "cancelled the pause menu benchmark request");
    }
}

static BENCHMARK_PAUSE_DISMISSAL: Mutex<PauseDismissal> = Mutex::new(PauseDismissal(None));

pub fn dismiss_benchmark_pause(pages_open: fn() -> bool) {
    lock(&BENCHMARK_PAUSE_DISMISSAL).arm(Instant::now(), pages_open);
}

fn benchmark_pause_dismissal(keys: &[KeyState]) -> PauseDismissalEvent {
    let mut dismissal = lock(&BENCHMARK_PAUSE_DISMISSAL);
    let Some(attempt) = &dismissal.0 else {
        return PauseDismissalEvent::Idle;
    };
    let pages_open = (attempt.pages_open)();
    dismissal.poll(
        Instant::now(),
        pengvin_win32::window::focused(),
        keys.iter().any(|key| key.virtual_key == PAUSE_DISMISS_KEY),
        rico::keyboard_events::capture().menu,
        pages_open,
    )
}

static SCRIPT: LazyLock<(Instant, Keys, Keys, Keys)> = LazyLock::new(|| {
    let keys = |script: &Option<KeyScript>| script.as_ref().map_or_else(Keys::new, |script| script.keys.clone());
    let asked = &crate::settings::settings().keys;
    (Instant::now(), keys(&asked.always), keys(&asked.menu), keys(&asked.world))
});

fn scripts(benchmark_accept: bool) -> bool {
    let (_, boot, menu, world) = &*SCRIPT;
    mirrors([boot, menu, world]) || benchmark_accept
}

static MENU_SCRIPT: Mutex<(Option<Instant>, bool, bool)> = Mutex::new((None, false, false));

fn menu_clock(first_key: Duration) -> Option<Duration> {
    let mut menu = MENU_SCRIPT.lock().unwrap_or_else(PoisonError::into_inner);
    let (since, pressed, over) = &mut *menu;
    if *over {
        return None;
    }
    let in_menu = rico::keyboard_events::capture().menu;
    match (*since, in_menu) {
        (None, false) => None,
        (None, true) => {
            *since = Some(Instant::now());
            Some(Duration::ZERO)
        }
        (Some(from), true) => {
            let shown = from.elapsed();
            *pressed |= shown >= first_key;
            Some(shown)
        }
        (Some(_), false) => {
            if *pressed {
                *over = true;
            } else {
                *since = None;
            }
            None
        }
    }
}

fn scripted(benchmark_accept: bool) -> Vec<(u8, bool)> {
    let (start, boot, menu, world) = &*SCRIPT;
    let mut down = match pengvin_gpu::frame::scripted_world() {
        Some(t) if !world.is_empty() => held(world, t),
        _ => held(boot, start.elapsed()),
    };
    if let Some(first_key) = menu.iter().map(|&(from, ..)| from).min()
        && let Some(t) = menu_clock(first_key)
    {
        let pressed = held(menu, t);
        if !pressed.is_empty() {
            static TOLD: AtomicU32 = AtomicU32::new(0);
            let slot = menu.iter().position(|&(from, to, ..)| (from..to).contains(&t)).unwrap_or(0) as u32 + 1;
            if TOLD.swap(slot, Ordering::Relaxed) != slot {
                let keys: Vec<u8> = pressed.iter().map(|&(vk, _)| vk).collect();
                tracing::info!(target: HOST_LOG, ?keys, after = ?t, "scripted key in the title's menu");
            }
        }
        down.extend(pressed);
    }
    if benchmark_accept {
        down.push((0x0D, false));
    }
    down
}

/// The title sees one merged pad even when RICO is using the keyboard.
/// Remember physical IDs so a benchmark or device switch stops only motors we started.
#[derive(Default)]
struct Rumble {
    // Physical device and keyboard takeover count when its motors started.
    running: [Option<(u64, u64)>; PADS],
}

impl Rumble {
    fn request(&mut self, slot: usize, id: u64, levels: (u16, u16), owner: Option<u64>) -> bool {
        self.running[slot] = match (levels, owner) {
            ((0, 0), _) => None,
            (_, Some(generation)) => Some((id, generation)),
            (_, None) => return false,
        };
        true
    }

    fn poll(&mut self, owner: Option<u64>, mut stop: impl FnMut(u64)) {
        for motor in &mut self.running {
            if let Some((id, generation)) = *motor && owner != Some(generation) {
                *motor = None;
                stop(id);
            }
        }
    }
}

/// Each motor runs at the most the title or any mod asks (`input_more.rumble`). The title's levels
/// come scaled by the player's rumble strength; mods' are scaled here.
fn merge_rumble(title: (u16, u16), mods: (u16, u16), strength: f32) -> (u16, u16) {
    let scale = |level: u16| (f32::from(level) * strength.clamp(0.0, 1.0)) as u16;
    (title.0.max(scale(mods.0)), title.1.max(scale(mods.1)))
}

/// What each seat's motors were last sent, with the title's last levels and mods' last asked
/// levels, so a mod's pulse starts and stops without the title asking again.
#[derive(Default)]
struct Shaking {
    owner: Option<u64>,
    title: (u16, u16),
    mods: [(u16, u16); PADS],
    sent: [Option<(u64, (u16, u16))>; PADS],
}

impl Shaking {
    /// Levels for `slot`'s motors now.
    fn levels(&self, slot: usize, strength: f32) -> (u16, u16) {
        merge_rumble(self.title, self.mods[slot], strength)
    }

    /// The title asked for `title`: every seat gets it (raised by mods' requests), as before mods.
    fn title(
        &mut self,
        title: (u16, u16),
        seats: &[Option<u64>; PADS],
        strength: f32,
        mut send: impl FnMut(usize, u64, (u16, u16)) -> bool,
    ) {
        self.title = title;
        for (slot, seat) in seats.iter().enumerate() {
            if let Some(id) = *seat {
                let levels = self.levels(slot, strength);
                if send(slot, id, levels) {
                    self.sent[slot] = Some((id, levels));
                }
            }
        }
    }

    /// Mods' requests changed (`mods` from `mods::mod_rumble`): sends only to seats whose levels
    /// differ from what they were last sent.
    fn mods(
        &mut self,
        mods: [(u16, u16); pengvin_runtime::mods::MAX_PAD_SLOTS],
        seats: &[Option<u64>; PADS],
        strength: f32,
        mut send: impl FnMut(usize, u64, (u16, u16)) -> bool,
    ) {
        for (slot, levels) in self.mods.iter_mut().enumerate() {
            *levels = mods.get(slot).copied().unwrap_or_default();
        }
        for (slot, seat) in seats.iter().enumerate() {
            let Some(id) = *seat else { continue };
            let levels = self.levels(slot, strength);
            let was = self.sent[slot].filter(|(sent_id, _)| *sent_id == id).map_or((0, 0), |(_, l)| l);
            if levels != was && send(slot, id, levels) {
                self.sent[slot] = Some((id, levels));
            }
        }
    }

    // Either a title request or a poll can be first after a keyboard takeover.
    // A later mod pulse must not bring back the previous session's title levels.
    fn set_owner(&mut self, owner: Option<u64>) {
        if self.owner != owner {
            *self = Self { owner, ..Self::default() };
        }
    }
}

mod x11_host {
    use std::time::Instant;

    use pengvin_win32::window;

    use super::*;

    #[derive(Default)]
    pub(super) struct Host {
        pads: pengvin_linux::input::Controllers,
        pad_slots: [Option<u64>; PADS],
        rumble: Rumble,
        shaking: Shaking,
        results_nav: ResultsNav,
        benchmark_input: BenchmarkInputLatch,
        mark_held: bool,
        exit: HoldExit,
        /// Keys mods hold down for the title.
        injected_keys: Vec<u8>,
    }

    pub(super) fn rumble_owner() -> Option<u64> {
        let (pad, generation) = rico::keyboard_events::pad_ownership();
        (pad && !pengvin_runtime::script_hook::benchmark_controls_player()).then_some(generation)
    }

    const MARK_KEY: u8 = 0x7B;

    impl Host {
        fn held_exit(&mut self, focused: bool, down: &[u8], physical: &[(u64, pengvin_linux::input::ControllerState)]) {
            let pause = exit_keys(&rico::keyboard_events::pause_keys());
            static TOLD: std::sync::Once = std::sync::Once::new();
            TOLD.call_once(|| {
                tracing::info!(target: HOST_LOG, ?pause, "the exit hold is on: the pause menu's keys and View+Menu");
            });
            const CHORD: u32 = pengvin_linux::input::MENU | pengvin_linux::input::VIEW;
            let trigger = focused && (pause.iter().any(|key| down.contains(key))
                || physical.iter().any(|(_, pad)| pad.buttons & CHORD == CHORD));
            if trigger && self.exit.since.is_none() {
                tracing::info!(target: HOST_LOG, ?pause, "the exit is held: the title ends in 2 s unless it is let go");
            }
            let fired = self.exit.update(trigger, Instant::now());
            crate::exit_sign::held(self.exit.since);
            if fired {
                tracing::info!(target: HOST_LOG, ?pause, "the exit was held; ending the title");
                pengvin_win32::psm::end_title("the exit was held");
            }
        }
    }

    impl Source for Host {
        fn sample(&mut self) -> Sample {
            let focus_seq = mouse::next_snapshot_seq();
            let focused = window::focused();
            let pad_active = focused || crate::settings::try_settings().is_some_and(|s| s.background_gamepad);
            let host = self.pads.in_use(pad_active);
            // A sustained effect may have no further requests after the switch.
            let owner = rumble_owner();
            self.shaking.set_owner(owner);
            self.rumble.poll(owner, |id| {
                self.pads.rumble(id, 0, 0);
            });
            let keys_seq = mouse::next_snapshot_seq();
            let mut real = if focused { window::keys_down() } else { Vec::new() };
            let host_keys = focused.then(|| (keys_seq, real.clone()));
            self.held_exit(focused, &real, &host);
            // Buttons the title never sees, per pad, for mods.
            let extras: Vec<(u64, u32)> = if pengvin_runtime::mods::is_active() {
                host.iter().map(|(id, state)| (*id, state.extras)).collect()
            } else {
                Vec::new()
            };
            let connected: Vec<_> = host.into_iter()
                .map(|(id, state)| (id, title_pad(rico::pad::layout::remap(state)))).collect();
            let touring = pengvin_runtime::tour_pad();
            let driver = pengvin_runtime::route::driver_pad();
            let camera_nudge = pengvin_runtime::route::camera_nudge();
            let wake_player = pengvin_runtime::route::downtown::movement_nudge();
            let results_pad = if focused {
                connected
                    .iter()
                    .fold(PadState::default(), |all, (_, pad)| merged(all, *pad))
            } else {
                PadState::default()
            };
            let benchmark_accept = pengvin_runtime::script_hook::benchmark_menu_accept(focused);
            let mut pads = seat_host_pads(
                [None; PADS],
                &mut self.pad_slots,
                &connected,
                scripts(benchmark_accept)
                    || touring.is_some()
                    || driver.is_some()
                    || camera_nudge
                    || wake_player,
            );
            let results = pengvin_runtime::hud::benchmark_results_visible();
            let dismissing_pause = lock(&BENCHMARK_PAUSE_DISMISSAL).0.is_some();
            self.benchmark_input.pads(&mut pads, results, dismissing_pause);
            let mods_active = pengvin_runtime::mods::is_active();
            // Seats whose whole input is blocked this poll (results, a mod's full block or swallow):
            // Create asks no camera change there.
            let mut blocked = [results; PADS];
            let vendors = self.pad_slots.map(|seat| match seat {
                Some(id) if self.pads.is_sony(id) => PadVendor::PlayStation,
                Some(id) if self.pads.is_nintendo(id) => PadVendor::Switch,
                Some(_) => PadVendor::Xbox,
                None => PadVendor::Generic,
            });
            let seated: [bool; PADS] =
                std::array::from_fn(|slot| pad_active && self.pad_slots[slot].is_some());
            for (slot, vendor) in vendors.into_iter().enumerate() {
                pengvin_runtime::mods::set_pad_vendor(slot, vendor);
            }
            if mods_active {
                for slot in 0..PADS {
                    let held = self.pad_slots[slot]
                        .filter(|_| seated[slot])
                        .and_then(|seat| extras.iter().find(|(id, _)| *id == seat))
                        .map_or(0, |(_, held)| *held);
                    pengvin_runtime::mods::set_pad_extras(slot, held);
                }
                if !results {
                    for (slot, pad) in pads.iter_mut().enumerate() {
                        let mut input = pad.filter(|_| seated[slot]);
                        let mask = pengvin_runtime::mods::gamepad_mut(slot, &mut input);
                        if let (Some(state), Some(updated)) = (pad.as_mut(), input) {
                            *state = updated;
                        }
                        if mask == u32::MAX {
                            blocked[slot] = true;
                        }
                        if let Some(state) = pad {
                            if mask == u32::MAX {
                                *state = PadState::default();
                            } else {
                                state.buttons &= !mask;
                            }
                        }
                    }
                }
            }
            let drop_pads = !pad_active && touring.is_none();
            let mirror_scripted = focused || touring.is_some();
            let scripted = scripted(benchmark_accept);
            let (mut pads, own) = script_slot_zero(
                pads,
                drop_pads,
                mirror_scripted,
                &scripted,
                touring,
                camera_nudge,
            );
            if let Some(input) = driver.filter(|_| !results && !dismissing_pause) {
                pads[0] = Some(input);
            } else if wake_player && !results && !dismissing_pause {
                if let Some(pad) = &mut pads[0] {
                    pad.left_y = 1.0;
                }
            }
            let (filtered, own) = if mods_active {
                let input = results_pad;
                let live = !results && seated.contains(&true);
                pengvin_runtime::mods::pad_snapshot(live.then_some(input));
                let mask = if results {
                    u32::MAX
                } else {
                    pengvin_runtime::mods::pad(input.buttons, input.left_trigger, input.right_trigger)
                };
                if mask == u32::MAX {
                    blocked = [true; PADS];
                }
                filter_pads(pads, own, mask)
            } else if results {
                filter_pads(pads, own, u32::MAX)
            } else {
                (pads, own)
            };
            let (filtered, own) = if pengvin_runtime::phone::holds() {
                let stick = [results_pad.left_x, results_pad.left_y];
                let (mask, stick) = pengvin_runtime::phone::pad(results_pad.buttons, stick);
                let (mut pads, own) = filter_pads(filtered, own, mask);
                for pad in pads.iter_mut().flatten().filter(|_| stick) {
                    (pad.left_x, pad.left_y) = (0.0, 0.0);
                }
                (pads, own)
            } else {
                (filtered, own)
            };
            if pad_active && !dismissing_pause && !benchmark_accept && touring.is_none()
                && camera_step_asked(self.pads.create_pressed(&self.pad_slots), blocked)
            {
                rico::keyboard_events::ask_view_step();
            }
            if pengvin_win32::xinput::is_active() {
                for (slot, pad) in filtered.iter().enumerate() {
                    let snap = pad
                        .filter(|_| seated[slot])
                        .map(|p| {
                            pengvin_win32::xinput::from_gameinput(
                                p.buttons,
                                p.left_trigger,
                                p.right_trigger,
                                p.left_x,
                                p.left_y,
                                p.right_x,
                                p.right_y,
                            )
                        });
                    pengvin_win32::xinput::set_pad_state(slot, snap);
                }
            }

            if mods_active {
                pengvin_runtime::mods::set_window_focused(focused);
            }
            pengvin_runtime::hud::poll_keys(&real);
            rico::keyboard_events::controls::watch();
            let results = results_keys(&real, results_pad, &mut self.results_nav);
            let report_open = pengvin_runtime::script_hook::poll_benchmark_results_keys(&results);
            self.benchmark_input.keys(&mut real, focused, report_open, dismissing_pause);
            if mods_active {
                pengvin_runtime::mods::keys(if report_open { &[] } else { &real });
                real.retain(|&vk| !pengvin_runtime::mods::captures(vk));
                for (vk, down) in pengvin_runtime::mods::drain_injected_keys() {
                    self.injected_keys.retain(|&held| held != vk);
                    if down {
                        self.injected_keys.push(vk);
                    }
                }
                for &vk in &self.injected_keys {
                    if !real.contains(&vk) {
                        real.push(vk);
                    }
                }
            }
            if pengvin_runtime::phone::holds() {
                pengvin_runtime::phone::keyboard(&mut real);
            }
            let landing_key = real.contains(&LANDING_SHORTCUT_KEY);
            if pengvin_probe::attached() {
                let pressed = real.contains(&MARK_KEY);
                if pressed && !std::mem::replace(&mut self.mark_held, true) {
                    pengvin_probe::emit!(Marked { frame: 0 });
                    pengvin_probe::DEEP_ASKED.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.mark_held = pressed;
                real.retain(|&vk| vk != MARK_KEY);
            }
            real.retain(|&vk| vk >= 0x08 && !(0x10..=0x12).contains(&vk));
            let settings = crate::settings::settings();
            let (marked, down) = title_keys(
                &scripted,
                &real,
                settings.keyboard_mouse,
                settings.keyboard_to_title,
            );
            let keys = down.into_iter()
                .map(|vk| KeyState {
                    scan_code: pengvin_win32::keys::scan_code(vk),
                    virtual_key: vk,
                    ..Default::default()
                })
                .collect();
            // Mods' rumble: one atomic load while no mod asks.
            if let Some(asked) = pengvin_runtime::mods::mod_rumble(Instant::now()) {
                let strength = rumble_strength().get();
                let (rumble, pads) = (&mut self.rumble, &mut self.pads);
                self.shaking.mods(asked, &self.pad_slots, strength, |slot, id, levels| {
                    let sent = rumble.request(slot, id, levels, owner);
                    if sent {
                        pads.rumble(id, levels.0, levels.1);
                    }
                    sent
                });
            }
            Sample {
                pads: filtered,
                own,
                vendors,
                keys,
                marked,
                landing_key,
                host_focused: Some((focus_seq, focused)),
                host_keys,
            }
        }

        fn rumble(&mut self, low: u16, high: u16, owner: Option<u64>) {
            self.shaking.set_owner(owner);
            let strength = rumble_strength().get();
            let (rumble, pads) = (&mut self.rumble, &mut self.pads);
            self.shaking.title((low, high), &self.pad_slots, strength, |slot, id, levels| {
                let sent = rumble.request(slot, id, levels, owner);
                if sent {
                    pads.rumble(id, levels.0, levels.1);
                }
                sent
            });
        }
    }
}

#[cfg(test)]
mod host_snapshot_tests {
    use super::*;
    #[test]
    fn host_conversion_preserves_gameinput_and_mod_abi() {
        use pengvin_linux::input as host;
        // External GameInputGamepadState/Pad C layout: seven consecutive 32-bit fields.
        assert_eq!(size_of::<PadState>(), 28);
        assert_eq!(align_of::<PadState>(), 4);
        assert_eq!(std::mem::offset_of!(PadState, buttons), 0);
        assert_eq!(std::mem::offset_of!(PadState, right_y), 24);
        for (button, expected) in [(host::MENU, 1), (host::VIEW, 2), (host::A, 4), (host::B, 8),
            (host::X, 16), (host::Y, 32), (host::UP, 64), (host::DOWN, 128),
            (host::LEFT, 256), (host::RIGHT, 512), (host::LEFT_SHOULDER, 1024),
            (host::RIGHT_SHOULDER, 2048), (host::LEFT_STICK, 4096), (host::RIGHT_STICK, 8192)] {
            assert_eq!(title_pad(host::ControllerState { buttons: button, ..Default::default() }).buttons, expected);
        }
        let pad = title_pad(host::ControllerState { buttons: u32::MAX, left_trigger: 0.25, right_trigger: 0.75,
            left_x: -0.5, left_y: 0.5, right_x: -1.0, right_y: 1.0, extras: u32::MAX });
        assert_eq!(pad.buttons, 0x3fff, "extras never reach the title");
        assert_eq!([pad.left_trigger, pad.right_trigger, pad.left_x, pad.left_y, pad.right_x, pad.right_y], [0.25, 0.75, -0.5, 0.5, -1.0, 1.0]);
    }
}

#[cfg(test)]
mod rumble_merge_tests {
    use super::*;

    #[test]
    fn each_motor_runs_at_the_most_the_title_or_a_scaled_mod_asks() {
        for (title, mods, strength, want) in [
            ((0x1000, 0x1000), (0, 0), 1.0, (0x1000, 0x1000)),
            ((0x1000, 0x9000), (0x8000, 0x2000), 1.0, (0x8000, 0x9000)),
            ((0x1000, 0x1000), (0x8000, 0x8000), 0.5, (0x4000, 0x4000)),
            ((0x1000, 0x1000), (0xFFFF, 0xFFFF), 0.0, (0x1000, 0x1000)),
            ((0, 0), (0xFFFF, 0), 1.0, (0xFFFF, 0)),
        ] {
            assert_eq!(merge_rumble(title, mods, strength), want, "{title:?} {mods:?} at {strength}");
        }
    }

    #[test]
    fn a_mods_pulse_sends_once_stops_at_its_deadline_and_leaves_the_titles_level() {
        let mut shaking = Shaking::default();
        shaking.set_owner(Some(0));
        let seats = [Some(7), None, Some(9), None];
        type Sent = Vec<(usize, u64, (u16, u16))>;
        fn send(sent: &mut Sent, ok: bool) -> impl FnMut(usize, u64, (u16, u16)) -> bool + '_ {
            move |slot, id, levels| {
                sent.push((slot, id, levels));
                ok
            }
        }
        let mut sent = Sent::new();
        let mut mods = [(0, 0); pengvin_runtime::mods::MAX_PAD_SLOTS];

        // The title's request reaches every seat, as before mods.
        shaking.title((0x1000, 0x1000), &seats, 1.0, send(&mut sent, true));
        assert_eq!(sent, [(0, 7, (0x1000, 0x1000)), (2, 9, (0x1000, 0x1000))]);
        sent.clear();

        // A pulse on slot 0 is sent once, and only there.
        mods[0] = (0x8000, 0);
        shaking.mods(mods, &seats, 1.0, send(&mut sent, true));
        shaking.mods(mods, &seats, 1.0, send(&mut sent, true));
        assert_eq!(sent, [(0, 7, (0x8000, 0x1000))]);
        sent.clear();

        // The title asking again keeps the pulse on its seat.
        shaking.title((0x2000, 0), &seats, 1.0, send(&mut sent, true));
        assert_eq!(sent, [(0, 7, (0x8000, 0)), (2, 9, (0x2000, 0))]);
        sent.clear();

        // At its deadline the mods' levels drop and the seat goes back to the title's.
        shaking.mods([(0, 0); pengvin_runtime::mods::MAX_PAD_SLOTS], &seats, 1.0, send(&mut sent, true));
        assert_eq!(sent, [(0, 7, (0x2000, 0))]);
        sent.clear();

        // Refused while rumble is off: tried again on the next change, after a stop.
        shaking.set_owner(None);
        mods[2] = (0x4000, 0x4000);
        shaking.mods(mods, &seats, 1.0, send(&mut sent, false));
        assert_eq!(sent.len(), 2, "both seats differ from stopped motors");
        sent.clear();
        shaking.mods(mods, &seats, 1.0, send(&mut sent, true));
        assert_eq!(sent, [(0, 7, (0x8000, 0)), (2, 9, (0x4000, 0x4000))]);
        sent.clear();

        // A new pad in a seat is sent its levels.
        shaking.mods(mods, &[Some(8), None, Some(9), None], 1.0, send(&mut sent, true));
        assert_eq!(sent, [(0, 8, (0x8000, 0))]);
    }

    #[test]
    fn a_mod_pulse_after_keyboard_takeover_cannot_restore_old_title_levels() {
        let mut shaking = Shaking::default();
        let seats = [Some(7), None, None, None];
        let mut mods = [(0, 0); pengvin_runtime::mods::MAX_PAD_SLOTS];
        mods[0] = (0, 500);
        shaking.set_owner(Some(0));
        shaking.title((900, 0), &seats, 1.0, |_, _, _| true);
        let mut sent = Vec::new();
        for generation in [0, 1, 1] {
            shaking.set_owner(Some(generation));
            shaking.mods(mods, &seats, 1.0, |_, _, levels| {
                sent.push(levels);
                true
            });
        }
        assert_eq!(sent, [(900, 500), (0, 500)]);
    }

}

#[cfg(test)]
mod tests {
    use pengvin_runtime::script_hook::BenchmarkAvailability::Available;
    use std::sync::Arc;

    use super::*;

    #[test]
    fn cue_ball_stick_keeps_rest_and_diagonals_and_centres_only_the_unused_axis() {
        // Resting component observed on a horizontal Xbox stick push.
        let centre = 1.5259022e-5;
        for (x, y, expected) in [
            (0.0, 0.0, [0.0, 0.0]),
            (-1.0, 0.0, [-1.0, -centre]),
            (0.5, -0.0, [0.5, -centre]),
            (0.0, 1.0, [centre, 1.0]),
            (-0.0, -0.5, [centre, -0.5]),
            (-0.6, 0.8, [-0.6, 0.8]),
            (1.0, -centre, [1.0, -centre]),
        ] {
            let pad = PadState { left_x: x, left_y: y, right_x: 0.25, buttons: A, ..Default::default() };
            let actual = cue_ball_stick(pad);
            assert_eq!([actual.left_x, actual.left_y], expected);
            assert_eq!((actual.right_x, actual.buttons), (0.25, A));
        }
    }

    #[test]
    fn a_mod_can_take_one_button_or_the_whole_pad_without_disconnects() {
        let pad = PadState {
            buttons: A | B,
            left_trigger: 0.5,
            right_x: -1.0,
            ..Default::default()
        };
        let mut pads = [None; PADS];
        pads[1] = Some(pad);
        let own = [0, A | B, 0, 0];
        let (partial, presses) = filter_pads(pads, own, B);
        let (full, hidden) = filter_pads(pads, own, u32::MAX);
        assert_eq!(partial[1], Some(PadState { buttons: A, ..pad }));
        assert_eq!(presses, [0, A, 0, 0]);
        let (trigger, _) = filter_pads(pads, own, pengvin_runtime::mods::PAD_MASK_LEFT_TRIGGER);
        assert_eq!(trigger[1], Some(PadState { left_trigger: 0.0, ..pad }));
        assert_eq!(full, [None, Some(PadState::default()), None, None]);
        assert_eq!(hidden, [0; PADS]);
    }

    #[test]
    fn settings_accept_records_one_press_per_gesture_and_discards_it_on_detach() {
        const TARGET: SettingsAcceptTarget =
            SettingsAcceptTarget { page: 1, tab: 3, row: 5, action: 7 };
        let mut accept = SettingsAccept::default();
        let enter = [key(LANDING_ACCEPT_KEY)];
        let pad_a = [A, 0, 0, 0];
        let expected = |input| SettingsAcceptPress { input, target: TARGET };

        accept.poll(&enter, pad_a);
        assert!(accept.pending.is_empty());
        accept.set_capture(Some(|| Ok(TARGET)));
        accept.poll(&enter, pad_a);
        assert!(accept.pending.is_empty(), "held inputs used to enter settings");
        accept.poll(&[], [0; PADS]);

        accept.poll(&enter, pad_a);
        accept.poll(&enter, pad_a);
        assert_eq!(accept.pending.drain(..).collect::<Vec<_>>(), [
            expected(SettingsAcceptInput::Enter),
            expected(SettingsAcceptInput::PadA),
        ]);

        accept.poll(&[], [0; PADS]);
        accept.poll(&[], [A, A, 0, 0]);
        assert_eq!(
            accept.pending.drain(..).collect::<Vec<_>>(),
            [expected(SettingsAcceptInput::PadA)],
            "one press a second pad mirrors is still one accept",
        );
        accept.poll(&[], [A, 0, 0, 0]);
        accept.poll(&enter, [A, A, 0, 0]);
        assert_eq!(
            accept.pending.drain(..).collect::<Vec<_>>(),
            [expected(SettingsAcceptInput::Enter)],
            "another pad joining a held press is not a new press",
        );

        accept.poll(&[], [0; PADS]);
        accept.poll(&enter, pad_a);
        assert_eq!(accept.pending.len(), 2);
        accept.set_capture(None);
        assert!(accept.pending.is_empty(), "detach discards pending presses");
        accept.set_capture(Some(|| Ok(SettingsAcceptTarget { page: 2, ..TARGET })));
        accept.poll(&enter, pad_a);
        assert!(accept.pending.is_empty(), "reattaching does not replay held inputs");
    }

    #[test]
    fn create_asks_no_camera_change_from_a_wholly_blocked_seat() {
        let mut pressed = [false; PADS];
        pressed[0] = true;
        let mut blocked = [false; PADS];
        assert!(camera_step_asked(pressed, blocked));
        blocked[0] = true;
        assert!(!camera_step_asked(pressed, blocked), "a full block or swallow on the pressing seat");
        blocked = [false; PADS];
        blocked[1] = true;
        assert!(camera_step_asked(pressed, blocked), "another seat's block does not stop it");
    }

    #[test]
    fn rename_capture_takes_only_x_and_f() {
        const TARGET: SettingsAcceptTarget = SettingsAcceptTarget { page: 1, tab: 3, row: 5, action: 7 };
        let mut rename = SettingsAccept::new(b'F', X, [SettingsAcceptInput::KeyF, SettingsAcceptInput::PadX]);
        rename.set_capture(Some(|| Ok(TARGET)));
        rename.poll(&[], [0; PADS]);
        let mut keys = vec![key(b'F'), key(LANDING_ACCEPT_KEY)];
        let buttons = X | A;
        let mut pads = [Some(PadState { buttons, ..PadState::default() }); PADS];
        rename.poll(&keys, [buttons; PADS]).filter(&mut keys, &mut pads);
        let inputs: Vec<_> = rename.pending.drain(..).map(|p| p.input).collect();
        assert_eq!(inputs, [SettingsAcceptInput::KeyF, SettingsAcceptInput::PadX]);
        assert_eq!(keys.iter().map(|k| k.virtual_key).collect::<Vec<_>>(), [LANDING_ACCEPT_KEY], "Enter still reaches the title");
        assert_eq!(pads[0].unwrap().buttons, A, "A still reaches the title");
    }

    #[test]
    fn captured_settings_press_is_hidden_from_title_reads_in_later_frames() {
        let mut accept = SettingsAccept::default();
        accept.set_capture(Some(|| Ok(SettingsAcceptTarget { page: 1, tab: 3, row: 2, action: 7 })));
        let poll = |accept: &mut SettingsAccept, held: bool| {
            let mut keys = if held { vec![key(LANDING_ACCEPT_KEY), key(b'W')] } else { Vec::new() };
            let buttons = if held { A | B } else { 0 };
            let mut pads = [Some(PadState { buttons, ..PadState::default() }); PADS];
            accept.poll(&keys, [buttons; PADS]).filter(&mut keys, &mut pads);
            (keys.iter().any(|key| key.virtual_key == LANDING_ACCEPT_KEY), pads[0].unwrap().buttons)
        };

        assert_eq!(poll(&mut accept, true), (false, B));
        assert_eq!(accept.pending.drain(..).count(), 2);

        accept.set_capture(None);
        assert_eq!(poll(&mut accept, true), (false, B));
        assert!(accept.pending.is_empty());

        assert_eq!(poll(&mut accept, false), (false, 0));
        assert_eq!(poll(&mut accept, true), (true, A | B));
    }

    #[test]
    fn results_nav_maps_the_dpad_and_left_stick_to_the_results_keys() {
        let mut nav = ResultsNav::default();
        let mut pad = PadState::default();
        let buttons = [(UP, 0x26), (DOWN, 0x28), (LEFT, 0x25), (RIGHT, 0x27), (A, 0x0d), (B, 0x08)];
        for (buttons, key) in buttons {
            pad.buttons = buttons;
            assert_eq!(nav.keys(pad), [key], "{buttons:#x}");
            assert!(nav.keys(PadState::default()).is_empty(), "{buttons:#x} released");
        }
        pad.buttons = 0;
        for (left_x, left_y, key) in [
            (0.9, 0.0, 0x27),
            (-0.9, 0.0, 0x25),
            (0.0, 0.9, 0x26),
            (0.0, -0.9, 0x28),
        ] {
            pad.left_x = left_x;
            pad.left_y = left_y;
            assert_eq!(nav.keys(pad), [key], "{left_x} {left_y}");
            pad.left_x = 0.0;
            pad.left_y = 0.0;
            assert!(nav.keys(pad).is_empty(), "centre");
        }
    }

    #[test]
    fn results_nav_holds_a_stick_direction_until_it_is_released() {
        let mut nav = ResultsNav::default();
        let held = PadState {
            left_x: 0.9,
            ..PadState::default()
        };
        assert_eq!(nav.keys(held), [0x27]);
        let between = PadState {
            left_x: 0.4,
            ..PadState::default()
        };
        assert_eq!(
            nav.keys(between),
            [0x27],
            "a direction held near the line does not chatter"
        );
        let released = PadState {
            left_x: 0.2,
            ..PadState::default()
        };
        assert!(nav.keys(released).is_empty());
        assert!(
            nav.keys(between).is_empty(),
            "the next press needs the press line again"
        );
        assert_eq!(nav.keys(held), [0x27]);
    }

    #[test]
    fn benchmark_keys_and_buttons_stay_hidden_until_each_is_released() {
        for (results_open, dismissing_pause, pad_button, key) in
            [(true, false, B, 0x08), (false, true, A, LANDING_ACCEPT_KEY)]
        {
            let mut latch = BenchmarkInputLatch::default();
            let mut poll = |results, dismissing, held, keys: &[u8]| {
                let mut pads = [None; PADS];
                pads[0] = Some(PadState { buttons: held, ..PadState::default() });
                let mut keys = keys.to_vec();
                latch.pads(&mut pads, results, dismissing);
                latch.keys(&mut keys, true, results, dismissing);
                (pads[0].unwrap().buttons, keys)
            };

            assert_eq!(poll(results_open, dismissing_pause, pad_button, &[key]), (0, vec![]));
            assert_eq!(poll(false, false, pad_button | X, &[key, b'W']), (X, vec![b'W']));
            assert_eq!(poll(false, false, 0, &[key]), (0, vec![]));
            assert_eq!(poll(false, false, pad_button, &[]), (pad_button, vec![]));
            assert_eq!(poll(false, false, pad_button, &[key]), (pad_button, vec![key]));
        }
    }

    #[test]
    fn results_keys_keep_every_keyboard_key_and_add_only_the_pads() {
        let mut nav = ResultsNav::default();
        assert_eq!(
            results_keys(&[0x26, 0x0d], PadState::default(), &mut nav),
            [0x26, 0x0d],
            "the keyboard's results keys are untouched"
        );
        let pad = PadState {
            buttons: A,
            ..PadState::default()
        };
        assert_eq!(results_keys(&[0x25], pad, &mut nav), [0x25, 0x0d]);
    }

    #[test]
    fn frontend_menu_reports_only_transitions() {
        let mut menu = FrontendMenu::new();
        assert_eq!(menu.observe(false), None);
        assert_eq!(menu.observe(false), None);
        assert_eq!(menu.observe(true), Some((true, 1)));
        assert_eq!(menu.observe(true), None);
        assert_eq!(menu.observe(false), Some((false, 2)));
        assert_eq!(menu.observe(false), None);
        assert_eq!(menu.observe(true), Some((true, 3)));
    }

    fn landing_input(now: Instant) -> LandingInput {
        LandingInput {
            now,
            shortcut_down: true,
            focused: true,
            in_menu: true,
            back: false,
            native_accept: false,
            manual: false,
        }
    }

    #[test]
    fn skip_press_play_waits_for_the_focused_landing_and_confirms_only_once() {
        let now = Instant::now();
        let input = || LandingInput { shortcut_down: false, ..landing_input(now) };
        let mut landing = Landing::default();
        assert_eq!(landing.poll(input(), || Available).event, LandingEvent::Idle);
        landing.attach(1, false, true);
        for pending in [
            LandingInput { focused: false, ..input() },
            LandingInput { in_menu: false, ..input() },
        ] {
            assert_eq!(landing.poll(pending, || Available).event, LandingEvent::Idle);
        }

        let press = landing.poll(input(), || Available);
        let (mut keys, mut marked) = (Vec::new(), Vec::new());
        assert_eq!(press.event, LandingEvent::Play);
        assert!(press.apply_keys(&mut keys, &mut marked));
        assert_eq!(keys[0].virtual_key, LANDING_ACCEPT_KEY);
        assert_eq!(marked, [LANDING_ACCEPT_KEY]);
        assert!(!landing.idle());
        assert_eq!(landing.poll(input(), || Available).event, LandingEvent::Holding);

        let released = || LandingInput { now: now + LANDING_ACCEPT_HOLD, ..input() };
        assert_eq!(landing.poll(released(), || Available).event, LandingEvent::Idle);
        assert!(landing.idle());
        landing.detach(1);
        landing.attach(2, false, true);
        assert_eq!(landing.poll(released(), || Available).event, LandingEvent::Idle);
    }

    #[test]
    fn skip_press_play_never_resumes_an_interrupted_press() {
        let now = Instant::now();
        let input = || LandingInput { shortcut_down: false, ..landing_input(now) };
        let mut landing = Landing::default();
        landing.attach(1, true, false);
        assert_eq!(landing.poll(input(), || Available).event, LandingEvent::Idle);

        for interruption in [
            LandingInput { focused: false, ..input() },
            LandingInput { in_menu: false, ..input() },
        ] {
            let mut landing = Landing::default();
            landing.attach(1, true, true);
            assert_eq!(landing.poll(input(), || Available).event, LandingEvent::Play);
            assert_eq!(landing.poll(interruption, || Available).event, LandingEvent::Idle);
            assert_eq!(landing.poll(input(), || Available).event, LandingEvent::Idle);
        }
    }

    #[test]
    fn skip_press_play_yields_to_manual_input_and_the_benchmark() {
        let now = Instant::now();
        let input = || LandingInput { shortcut_down: false, ..landing_input(now) };
        for action in [
            LandingInput { manual: true, ..input() },
            LandingInput { back: true, ..input() },
            LandingInput { native_accept: true, ..input() },
        ] {
            let mut landing = Landing::default();
            landing.attach(1, true, true);
            assert_eq!(landing.poll(action, || Available).event, LandingEvent::Idle);
            assert_eq!(landing.poll(input(), || Available).event, LandingEvent::Idle);
        }
        let mut landing = Landing::default();
        landing.attach(1, true, true);
        assert_eq!(landing.poll(landing_input(now), || Available).event, LandingEvent::Armed);
        assert_eq!(landing.poll(input(), || Available).event, LandingEvent::Pulse);
    }

    #[test]
    fn an_idle_landing_polled_in_gameplay_without_the_shortcut_stays_idle() {
        // Arrange: an idle landing, polled as gameplay input without the shortcut.
        let mut landing = Landing::default();
        landing.attach(1, true, false);
        let gameplay = LandingInput { shortcut_down: false, in_menu: false, ..landing_input(Instant::now()) };

        // Act
        let poll = landing.poll(gameplay, || panic!("no availability check without the shortcut"));

        // Assert: what the skipped poll returns, and still idle.
        assert_eq!(poll.event, LandingEvent::Idle);
        assert!(!poll.capture_shortcut);
        assert!(landing.idle());
    }

    #[test]
    fn a_held_or_armed_landing_is_not_idle() {
        // Arrange + Act: the shortcut held at the landing, then armed.
        let now = Instant::now();
        let mut landing = Landing::default();
        landing.attach(1, true, false);
        landing.poll(LandingInput { focused: false, ..landing_input(now) }, || Available);
        let held = landing.idle();
        landing.poll(LandingInput { shortcut_down: false, ..landing_input(now) }, || Available);
        landing.poll(landing_input(now), || Available);

        // Assert
        assert!(!held, "a held shortcut is not idle");
        assert!(!landing.idle(), "an armed request is not idle");
    }

    #[test]
    fn landing_request_pulses_once_and_starts_once_after_loading() {
        let now = Instant::now();
        let mut landing = Landing::default();
        landing.attach(1, true, false);
        assert_eq!(
            landing.poll(landing_input(now), || Available).event,
            LandingEvent::Armed
        );
        assert_eq!(landing.gameplay(now, true, true), LandingEvent::Idle);

        let pulse = landing.poll(landing_input(now), || panic!("already armed"));
        let mut keys = vec![key(LANDING_SHORTCUT_KEY)];
        let mut marked = Vec::new();
        assert_eq!(pulse.event, LandingEvent::Pulse);
        assert!(pulse.apply_keys(&mut keys, &mut marked));
        assert_eq!(
            keys.iter().map(|key| key.virtual_key).collect::<Vec<_>>(),
            [LANDING_ACCEPT_KEY]
        );
        assert_eq!(marked, [LANDING_ACCEPT_KEY]);
        assert_eq!(
            landing.poll(landing_input(now), || Available).event,
            LandingEvent::Holding
        );
        let released = now + LANDING_ACCEPT_HOLD;
        let key_up = LandingInput {
            shortcut_down: false,
            ..landing_input(released)
        };
        assert_eq!(landing.poll(key_up, || Available).event, LandingEvent::Idle);
        assert_eq!(
            landing
                .poll(landing_input(released), || panic!("already armed"))
                .event,
            LandingEvent::Idle
        );
        assert_eq!(landing.detach(1), LandingEvent::Idle);

        let loading = LandingInput {
            now: released,
            in_menu: false,
            ..landing_input(now)
        };
        assert_eq!(
            landing.poll(loading, || Available).event,
            LandingEvent::Idle
        );
        let starts = std::cell::Cell::new(0);
        for ready in [false, true, true] {
            landing.gameplay(released, false, ready).finish(|origin| {
                assert_eq!(origin, pengvin_runtime::script_hook::BenchmarkOrigin::Landing);
                starts.set(starts.get() + 1);
                Ok(())
            });
            assert_eq!(starts.get(), u32::from(ready));
        }
    }

    #[test]
    fn landing_cancellation_discards_the_pending_request() {
        let now = Instant::now();
        for reason in [
            "landing_detached_before_accept",
            "menu_left_before_accept",
            "back_out",
            "timeout",
        ] {
            let mut landing = Landing::default();
            landing.attach(1, true, false);
            assert_eq!(
                landing.poll(landing_input(now), || Available).event,
                LandingEvent::Armed
            );
            let cancelled = match reason {
                "landing_detached_before_accept" => landing.detach(1),
                "menu_left_before_accept" => {
                    landing
                        .poll(
                            LandingInput {
                                in_menu: false,
                                ..landing_input(now)
                            },
                            || Available,
                        )
                        .event
                }
                "back_out" => {
                    assert_eq!(
                        landing.poll(landing_input(now), || Available).event,
                        LandingEvent::Pulse
                    );
                    landing
                        .poll(
                            LandingInput {
                                back: true,
                                ..landing_input(now)
                            },
                            || Available,
                        )
                        .event
                }
                "timeout" => {
                    assert_eq!(
                        landing.poll(landing_input(now), || Available).event,
                        LandingEvent::Pulse
                    );
                    landing
                        .poll(landing_input(now + LANDING_START_LIMIT), || Available)
                        .event
                }
                _ => unreachable!(),
            };
            assert_eq!(cancelled, LandingEvent::Cancelled(reason));
            assert_eq!(landing.gameplay(now, false, true), LandingEvent::Idle);
            assert!(landing.pending.is_none());
        }
    }

    #[test]
    fn landing_ignores_unfocused_input_and_capture_blocks_unavailable_f6() {
        let now = Instant::now();
        let mut landing = Landing::default();
        landing.attach(1, true, false);
        let unfocused = LandingInput {
            focused: false,
            ..landing_input(now)
        };
        assert_eq!(
            landing.poll(unfocused, || panic!("unfocused")).event,
            LandingEvent::Idle
        );
        landing.poll(
            LandingInput {
                shortcut_down: false,
                ..landing_input(now)
            },
            || Available,
        );

        let unavailable = landing.poll(landing_input(now), || {
            pengvin_runtime::script_hook::BenchmarkAvailability::Unavailable("route missing".into())
        });
        let mut keys = vec![key(LANDING_SHORTCUT_KEY)];
        let mut marked = Vec::new();
        assert_eq!(unavailable.event, LandingEvent::Idle);
        assert!(!unavailable.apply_keys(&mut keys, &mut marked));
        assert!(keys.is_empty());
        assert!(marked.is_empty());
        assert!(landing.pending.is_none());
    }

    #[test]
    fn native_enter_passes_through_the_landing_page_without_arming() {
        let now = Instant::now();
        let mut landing = Landing::default();
        landing.attach(1, true, false);
        let input = LandingInput {
            native_accept: true,
            shortcut_down: false,
            ..landing_input(now)
        };
        let polled = landing.poll(input, || panic!("no shortcut"));
        let mut keys = vec![key(LANDING_ACCEPT_KEY)];
        let mut marked = Vec::new();
        assert!(!polled.apply_keys(&mut keys, &mut marked));
        assert_eq!(keys, [key(LANDING_ACCEPT_KEY)]);
        assert!(marked.is_empty());
        assert!(landing.pending.is_none());
    }

    fn publish_benchmark_pause_keys(hub: &Hub, event: &PauseDismissalEvent) {
        let mut keys = Vec::new();
        let mut marked = Vec::new();
        let benchmark_escape = event.apply_key(&mut keys, &mut marked);
        let polled = Polled {
            pads: [None; PADS],
            vendors: [PadVendor::Generic; PADS],
            keys,
            marked: &marked,
            benchmark_escape,
            landing_accept: false,
            mouse: None,
        };
        hub.state().poll(&hub.devices, polled);
    }

    fn read_benchmark_pause_keys(hub: &Hub) -> Vec<u8> {
        let reading = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let keys = held_keys(reading);
        release(reading);
        keys
    }

    #[test]
    fn benchmark_dismissal_cancels_without_requesting_after_the_pulse_cap() {
        let start = Instant::now();
        let mut dismissal = PauseDismissal::default();
        dismissal.arm(start, || true);
        assert_eq!(
            dismissal.poll(start, true, false, true, true),
            PauseDismissalEvent::Pulse(1)
        );

        let next = start + Duration::from_millis(400);
        dismissal.arm(next, || false);
        for pulse in 2..=4 {
            let now = start + Duration::from_millis(400 * u64::from(pulse - 1));
            assert_eq!(
                dismissal.poll(now.checked_sub(Duration::from_millis(1)).unwrap(), true, false, true, true),
                PauseDismissalEvent::Idle
            );
            assert_eq!(dismissal.poll(now, true, false, true, true), PauseDismissalEvent::Pulse(pulse));
        }
        let after = start + Duration::from_millis(1600);
        let cancelled = dismissal.poll(after, true, false, true, true);
        assert_eq!(cancelled, PauseDismissalEvent::Cancelled("pulse_limit"));
        cancelled.finish(true, || panic!("a cancelled attempt must never request the benchmark"));
        assert_eq!(
            dismissal.poll(after, true, false, false, false),
            PauseDismissalEvent::Idle
        );
    }

    #[test]
    fn benchmark_dismissal_closes_nested_pages_and_waits_for_confirmed_gameplay() {
        use PauseDismissalEvent::{Holding, Idle, Pulse, Ready};
        let (hub, _) = fake();
        let start = Instant::now();
        let mut dismissal = PauseDismissal::default();
        dismissal.arm(start, || true);
        let cases = [
            (0, 3, true, Pulse(1), &[0x1B][..]),
            (25, 3, true, Holding, &[0x1B]),
            (70, 2, true, Idle, &[]),
            (400, 2, true, Pulse(2), &[0x1B]),
            (470, 1, true, Idle, &[]),
            (720, 1, false, Idle, &[]),
            (800, 1, true, Pulse(3), &[0x1B]),
            (820, 0, true, Idle, &[]),
            (840, 0, false, Ready, &[]),
            (870, 0, false, Idle, &[]),
        ];
        let mut requests = Vec::new();
        for (ms, depth, in_menu, expected, keys) in cases {
            let event = dismissal.poll(start + Duration::from_millis(ms), true, false, in_menu, depth > 0);
            assert_eq!(event, expected, "pause depth {depth}, elapsed {ms} ms");
            publish_benchmark_pause_keys(hub, &event);
            assert_eq!(read_benchmark_pause_keys(hub), keys);
            event.finish(in_menu, || {
                requests.push((ms, depth, in_menu));
                Ok(())
            });
        }
        assert_eq!(requests, [(840, 0, false)]);
        Ready.finish(true, || panic!("gameplay confirmation must still hold when requesting"));
    }

    #[test]
    fn benchmark_dismissal_never_pulses_unfocused_and_timeout_releases_unread_escape() {
        let (hub, _) = fake();
        let start = Instant::now();
        let deadline = start + Duration::from_secs(3);
        let mut dismissal = PauseDismissal::default();
        dismissal.arm(start, || true);
        assert!(read_benchmark_pause_keys(hub).is_empty());

        assert_eq!(dismissal.poll(start, false, false, true, true), PauseDismissalEvent::Idle);
        assert_eq!(dismissal.poll(start, true, true, true, true), PauseDismissalEvent::Idle);
        let pulse = dismissal.poll(deadline.checked_sub(Duration::from_millis(5)).unwrap(), true, false, true, true);
        assert_eq!(pulse, PauseDismissalEvent::Pulse(1));
        publish_benchmark_pause_keys(hub, &pulse);

        let cancelled = dismissal.poll(deadline, false, false, true, true);
        assert_eq!(cancelled, PauseDismissalEvent::Cancelled("time_limit"));
        publish_benchmark_pause_keys(hub, &cancelled);
        assert!(read_benchmark_pause_keys(hub).is_empty());
        cancelled.finish(true, || panic!("a timed-out attempt must never request the benchmark"));
        assert_eq!(
            dismissal.poll(deadline, true, false, false, false),
            PauseDismissalEvent::Idle
        );
    }

    #[derive(Default)]
    struct FakeHost {
        pads: [Option<PadState>; PADS],
        own: [u32; PADS],
        keys: Vec<KeyState>,
        marked: Vec<u8>,
        rumble: Vec<(usize, u16, u16)>,
    }

    struct Fake(Arc<Mutex<FakeHost>>);

    impl Source for Fake {
        fn sample(&mut self) -> Sample {
            let host = self.0.lock().unwrap();
            Sample {
                pads: host.pads,
                own: host.own,
                vendors: [PadVendor::Generic; PADS],
                keys: host.keys.clone(),
                marked: host.marked.clone(),
                landing_key: false,
                host_focused: None,
                host_keys: None,
            }
        }

        fn rumble(&mut self, low: u16, high: u16, _: Option<u64>) {
            let mut host = self.0.lock().unwrap();
            for (slot, pad) in host.pads.into_iter().enumerate() {
                if pad.is_some() {
                    host.rumble.push((slot, low, high));
                }
            }
        }
    }

    fn fake() -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        let host = Arc::new(Mutex::new(FakeHost::default()));
        let hub = Hub::with(Box::new(Fake(Arc::clone(&host))), || Some(0));
        hub.poll();
        (hub, host)
    }

    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            scan_code: u32::from(virtual_key) + 0x100,
            virtual_key,
            ..Default::default()
        }
    }

    fn slot<F: Copy, T>(object: *const T, offset: usize) -> F {
        // SAFETY: our objects start with their table, which has the slot.
        let f = unsafe { *(*(object as *const *const *const ())).add(offset / 8) };
        // SAFETY: the caller names the slot's signature.
        unsafe { std::mem::transmute_copy(&f) }
    }

    type Log = Mutex<Vec<(usize, u32, u32)>>;

    extern "win64" fn record(
        _token: u64,
        context: *mut c_void,
        device: *const Device,
        _timestamp: u64,
        current: u32,
        previous: u32,
    ) {
        // SAFETY: the test passes its log and one of the hub's devices.
        let (log, index) = unsafe { (&*(context as *const Log), (*device).index) };
        log.lock().unwrap().push((index, current, previous));
    }

    fn register(hub: &Hub, kind: u32, enumeration: u32, log: &Log) -> u64 {
        register_with(hub, kind, enumeration, log as *const Log as *mut c_void, record)
    }

    fn register_with(
        hub: &Hub,
        kind: u32,
        enumeration: u32,
        context: *mut c_void,
        callback: DeviceCallback,
    ) -> u64 {
        type Register = extern "win64" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let mut token = 0;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let hr = register(
            &hub.object,
            std::ptr::null(),
            kind,
            1,
            enumeration,
            context,
            Some(callback),
            &mut token,
        );
        assert_eq!(hr, S_OK);
        assert_ne!(token, 0);
        token
    }

    fn unregister(hub: &Hub, token: u64, timeout_us: u64) -> bool {
        slot::<extern "win64" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68)(&hub.object, token, timeout_us)
    }

    fn result(hr: HRESULT, out: *const c_void) -> Result<*const Reading, HRESULT> {
        if hr == S_OK {
            Ok(out.cast())
        } else {
            assert!(out.is_null());
            Err(hr)
        }
    }

    fn current(hub: &Hub, kind: u32, device: usize) -> Result<*const Reading, HRESULT> {
        type Current = extern "win64" fn(This, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let hr = slot::<Current, _>(&hub.object, 0x20)(
            &hub.object,
            kind,
            &hub.devices[device],
            &mut out,
        );
        result(hr, out)
    }

    fn walk(hub: &Hub, offset: usize, from: *const Reading) -> Result<*const Reading, HRESULT> {
        type Walk = extern "win64" fn(This, *const Reading, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let device = reading(from).device;
        let hr =
            slot::<Walk, _>(&hub.object, offset)(&hub.object, from, GAMEPAD_KIND, device, &mut out);
        result(hr, out)
    }

    fn pad(reading: *const Reading) -> PadState {
        let mut state = PadState::default();
        let get =
            slot::<extern "win64" fn(*const Reading, *mut PadState) -> bool, _>(reading, 0xb0);
        assert!(get(reading, &mut state));
        state
    }

    fn stamp(reading: *const Reading) -> (u64, u64) {
        let time = slot::<extern "win64" fn(*const Reading) -> u64, _>(reading, 0x28);
        let sequence = slot::<extern "win64" fn(*const Reading, u32) -> u64, _>(reading, 0x20);
        (time(reading), sequence(reading, GAMEPAD_KIND))
    }

    fn release(reading: *const Reading) {
        slot::<extern "win64" fn(*const Reading) -> u32, _>(reading, 0x10)(reading);
    }

    #[test]
    fn the_phone_grid_steps_across_apps_instead_of_zooming() {
        let next = phone_wheel((0, 0), true, true, -1, 0);
        assert_eq!(next.0, RIGHT);
        assert_eq!(phone_wheel(next, true, false, 0, 1).0, RIGHT);
        assert_eq!(phone_wheel(next, true, true, 1, 2).0, LEFT);
        assert_eq!(phone_wheel(next, true, false, -1, 3).0, DOWN);
    }

    #[test]
    fn a_wheel_spin_holds_the_phone_d_pad_only_until_a_notch_after_it_stops() {
        let notch = PHONE_WHEEL_NOTCH_US;
        let mut held = (0, 0);
        for i in 0..20 {
            held = phone_wheel(held, true, false, 3, i * 10_000);
        }
        let stopped = 19 * 10_000;
        assert_eq!(held, (UP, stopped + notch), "a fast spin: held a notch past its last one");
        assert_eq!(phone_wheel(held, true, false, 0, stopped + notch), (0, 0), "then let go");

        let reversed = phone_wheel(held, true, false, -1, stopped + 1);
        assert_eq!(reversed, (DOWN, stopped + 1 + notch), "turned back: the other way at once");
        assert_eq!(phone_wheel(reversed, true, false, 0, stopped + 1 + notch), (0, 0), "and nothing of the spin after");
        assert_eq!(phone_wheel(held, false, false, 1, stopped), (0, 0), "phone down: nothing");
    }

    #[test]
    fn keys_feed_the_keyboard_and_the_stand_in_pad() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, KEYBOARD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(KEYBOARD, STATUS_CONNECTED, 0)]);

        let keys = vec![key(b'W'), key(0x0D), key(b'L'), key(b'C')];
        host.lock().unwrap().keys = keys.clone();
        hub.poll();
        let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let count = slot::<extern "win64" fn(*const Reading) -> u32, _>(r, 0x70);
        let state =
            slot::<extern "win64" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
        assert_eq!(count(r), 4);
        let mut got = [KeyState::default(); 8];
        assert_eq!(state(r, 8, got.as_mut_ptr()), 4);
        assert_eq!(got[..4], keys[..]);
        let get = slot::<extern "win64" fn(*const Reading, *mut PadState) -> bool, _>(r, 0xb0);
        let mut stale = PadState { buttons: A, left_y: 1.0, ..Default::default() };
        assert!(!get(r, &mut stale));
        assert_eq!(stale, PadState::default());
        assert!(!get(r, std::ptr::null_mut()));
        release(r);

        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(
            pad(r),
            PadState {
                buttons: A | RIGHT_STICK,
                left_y: 1.0,
                right_x: 1.0,
                ..Default::default()
            }
        );
        release(r);
        assert_eq!(current(hub, GAMEPAD_KIND, KEYBOARD), Err(READING_NOT_FOUND));
    }

    #[test]
    fn removing_a_host_pad_releases_its_inputs_and_preserves_other_sources() {
        for held in [
            PadState { buttons: A, ..Default::default() },
            PadState { right_trigger: 0.8, ..Default::default() },
            PadState { left_x: -0.75, ..Default::default() },
        ] {
            let (hub, host) = fake();
            let other = PadState { buttons: B, ..Default::default() };
            host.lock().unwrap().pads[1] = Some(other);
            let sample = |input| {
                host.lock().unwrap().pads[0] = input;
                hub.poll();
                let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
                let result = pad(reading);
                release(reading);
                result
            };
            let both = PadState { buttons: held.buttons | B, ..held };
            assert_eq!(sample(Some(held)), both);
            assert_eq!(sample(None), other);
            assert_eq!(sample(Some(PadState::default())), other);
            assert_eq!(sample(Some(held)), both);
            assert_eq!(sample(Some(PadState::default())), other);
            host.lock().unwrap().pads[1] = None;
            assert_eq!(sample(None), PadState::default());
        }
    }

    #[test]
    fn a_host_pad_feeds_the_one_pad_which_never_goes() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);
        let pad = |hub: &Hub| match &hub.state().slots[FALLBACK].history.back().unwrap().value {
            Value::Pad(p) => *p,
            Value::Keys(_) => unreachable!(),
        };
        host.lock().unwrap().keys = vec![key(b'D')];
        hub.poll();
        assert_eq!(pad(hub).left_x, 1.0);
        host.lock().unwrap().pads[2] = Some(PadState {
            buttons: A,
            left_y: -0.5,
            ..Default::default()
        });
        hub.poll();
        let p = pad(hub);
        assert_eq!((p.buttons, p.left_x, p.left_y), (A, 1.0, -0.5));
        host.lock().unwrap().pads[2] = None;
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(!hub.state().slots[2].connected);
    }

    #[test]
    fn async_enumeration_waits_for_the_poll_and_unregistering_stops_callbacks() {
        let (hub, host) = fake();
        let log = Log::default();
        let token = register(hub, GAMEPAD_KIND, ASYNC_ENUMERATION, &log);
        assert!(log.lock().unwrap().is_empty());
        hub.poll();
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        assert!(unregister(hub, token, 5000));
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn unregistering_waits_for_a_running_callback() {
        use std::sync::mpsc;
        use pengvin_probe::Condvar;
        type Signal = (Mutex<bool>, Condvar);
        static INSIDE: Signal = (Mutex::new(false), Condvar::new());
        static LEAVE: Signal = (Mutex::new(false), Condvar::new());
        fn raise(signal: &Signal) {
            *signal.0.lock().unwrap() = true;
            signal.1.notify_all();
        }
        fn raised(signal: &Signal) -> bool {
            let up = signal.0.lock().unwrap();
            *signal.1.wait_timeout_while(up, Duration::from_secs(5), |up| !*up).unwrap().0
        }
        static FROM_INSIDE: AtomicU32 = AtomicU32::new(0);
        extern "win64" fn slow(
            token: u64,
            context: *mut c_void,
            _: *const Device,
            _: u64,
            _: u32,
            _: u32,
        ) {
            let unregister = slot::<extern "win64" fn(This, u64, u64) -> bool, _>(context, 0x68);
            if !unregister(context.cast(), token, 0) {
                FROM_INSIDE.fetch_add(1, Ordering::SeqCst);
            }
            raise(&INSIDE);
            raised(&LEAVE);
        }
        let hub = Hub::with(Box::new(Fake(Arc::default())), || Some(0));
        let token = register_with(hub, GAMEPAD_KIND, 0, (&raw const hub.object).cast_mut().cast(), slow);
        let poller = std::thread::spawn(|| hub.poll());
        assert!(raised(&INSIDE), "the callback never ran");
        assert!(!unregister(hub, token, 5000), "times out while it runs");
        let (done, unregistered) = mpsc::channel();
        let waiter = std::thread::spawn(move || done.send(unregister(hub, token, u64::MAX)).unwrap());
        assert!(
            unregistered.recv_timeout(Duration::from_millis(50)).is_err(),
            "returned while the callback ran"
        );
        raise(&LEAVE);
        assert_eq!(unregistered.recv_timeout(Duration::from_secs(5)), Ok(true), "waits for it");
        assert_eq!(FROM_INSIDE.load(Ordering::SeqCst), 1);
        poller.join().unwrap();
        waiter.join().unwrap();
    }

    #[test]
    fn deferred_motor_levels_do_not_cross_a_keyboard_takeover() {
        let generation = Some(7);
        let next = Some(8);
        let effect = pack_rumble(11, 22, generation);
        assert_eq!(queued_levels(effect, generation), Some((11, 22)));
        assert_eq!(queued_levels(effect, None), None);
        assert_eq!(queued_levels(effect, next), None);
        assert_eq!(queued_levels(pack_rumble(11, 22, None), next), None);
        assert_eq!(queued_levels(pack_rumble(33, 44, next), next), Some((33, 44)));
        for owner in [generation, None] {
            let stop = pack_rumble(0, 0, owner);
            assert_ne!(stop, 0);
            assert_eq!(queued_levels(stop, next), Some((0, 0)));
        }
    }

    #[test]
    fn keyboard_stops_running_motors_once_and_does_not_replay_effects() {
        let mut rumble = Rumble::default();
        let mut stopped = Vec::new();
        assert!(!rumble.request(0, 10, (0, 1), None));
        assert!(rumble.request(0, 10, (1, 0), Some(0)));
        assert!(rumble.request(2, 20, (0, 1), Some(0)));
        assert!(rumble.request(1, 15, (1, 1), Some(0)));
        assert!(rumble.request(1, 15, (0, 0), Some(0)));
        rumble.poll(Some(0), |id| stopped.push(id));
        assert!(stopped.is_empty());
        rumble.poll(None, |id| stopped.push(id));
        assert_eq!(stopped, [10, 20]);
        assert!(!rumble.request(0, 10, (1, 1), None));
        assert!(rumble.request(0, 10, (0, 0), None));
        rumble.poll(None, |id| stopped.push(id));
        rumble.poll(Some(0), |id| stopped.push(id));
        assert_eq!(stopped, [10, 20]);
        assert!(rumble.request(0, 30, (1, 1), Some(0)));
        rumble.poll(None, |id| stopped.push(id));
        assert_eq!(stopped, [10, 20, 30]);
    }

    #[test]
    fn a_keyboard_takeover_between_polls_stops_only_the_previous_effects() {
        let mut rumble = Rumble::default();
        let mut stopped = Vec::new();
        for slot in 0..2 {
            assert!(rumble.request(slot, 10 + slot as u64, (1, 0), Some(0)));
        }

        // Pad, keyboard, pad between samples. The second pad has a fresh effect.
        assert!(rumble.request(1, 11, (0, 1), Some(1)));
        rumble.poll(Some(1), |id| stopped.push(id));
        rumble.poll(Some(1), |id| stopped.push(id));
        assert_eq!(stopped, [10]);
        rumble.poll(None, |id| stopped.push(id));
        assert_eq!(stopped, [10, 11]);
    }

    #[test]
    fn devices_are_found_by_id_and_rumble_reaches_the_host() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let device = &hub.devices[FALLBACK] as *const Device;
        let info = slot::<extern "win64" fn(*const Device) -> *const u8, _>(device, 0x18);
        // SAFETY: the info has the id at +0x20.
        let id = unsafe { *(info(device).add(0x20) as *const [u8; 32]) };
        assert_ne!(id, [0; 32]);

        type Find = extern "win64" fn(This, *const [u8; 32], Out) -> HRESULT;
        let find = slot::<Find, _>(&hub.object, 0x80);
        let mut out = std::ptr::null();
        assert_eq!(find(&hub.object, &id, &mut out), S_OK);
        assert_eq!(out, device.cast());
        assert_eq!(find(&hub.object, &[1; 32], &mut out), DEVICE_NOT_FOUND);
        assert!(out.is_null());

        type Rumble = extern "win64" fn(*const Device, *const [f32; 4]);
        let rumble = slot::<Rumble, _>(device, 0x50);
        // Keep every motor assertion here so another test cannot observe a temporary strength.
        let cases = [
            (1.0, [0.5, 1.0, 1.0, 1.0], (2, 32767, 65535)),
            (0.5, [1.0, 0.5, 0.0, 0.0], (2, 32767, 16383)),
            (0.0, [1.0, 1.0, 0.0, 0.0], (2, 0, 0)),
        ];
        for (strength, levels, _) in cases {
            set_rumble_strength(crate::settings::RumbleStrength::new(strength).unwrap());
            rumble(device, &levels);
        }
        set_rumble_strength(crate::settings::RumbleStrength::default());
        assert_eq!(std::mem::take(&mut host.lock().unwrap().rumble), cases.map(|(_, _, want)| want));
        rumble(device, &[1.0, 0.0, 0.0, 0.0]);
        rumble(&hub.devices[2], &[1.0; 4]);
        rumble(device, std::ptr::null());
        assert_eq!(host.lock().unwrap().rumble, [(2, u16::MAX, 0), (2, 0, 0)]);
    }

    #[test]
    fn marked_enter_clears_the_pad_when_the_unmarked_overlap_ends() {
        fn read(hub: &Hub) -> (bool, bool) {
            let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
            let pad_a = pad(r).buttons & A != 0;
            release(r);
            let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
            let enter = held_keys(r).contains(&0x0D);
            release(r);
            (pad_a, enter)
        }

        let marked = [(0x0D, true)];
        let overlap = [(0x0D, true), (0x0D, false)];
        let polls: [&[(u8, bool)]; 7] = [&[], &marked, &marked, &overlap, &overlap, &marked, &[]];
        let (hub, host) = fake();
        let mut rows: Vec<(bool, bool)> = Vec::new();
        for down in polls {
            let keys: Vec<KeyState> = down.iter().map(|&(vk, _)| key(vk)).collect();
            let marked = keyboard_only(down, |_| false);
            {
                let mut h = host.lock().unwrap();
                h.keys = keys;
                h.marked = marked;
            }
            hub.poll();
            rows.push(read(hub));
        }
        assert!(rows[3].0 && rows[3].1, "overlap: pad A and keyboard Enter");
        assert!(rows[4].0 && rows[4].1, "overlap: pad A and keyboard Enter");
        assert!(rows[5].1, "keyboard Enter stays held after the unmarked entry ends");
        assert!(!rows[5].0, "pad A clears when the unmarked entry ends");
        assert!(!rows[6].0 && !rows[6].1, "both neutral after the marked entry ends");
    }

    fn held_keys(reading: *const Reading) -> Vec<u8> {
        let count = slot::<extern "win64" fn(*const Reading) -> u32, _>(reading, 0x70);
        let state =
            slot::<extern "win64" fn(*const Reading, u32, *mut KeyState) -> u32, _>(reading, 0x78);
        let n = count(reading) as usize;
        let mut got = vec![KeyState::default(); n];
        state(reading, n as u32, got.as_mut_ptr());
        got.iter().map(|k| k.virtual_key).collect()
    }

    fn tap_enter_between_title_reads(host: &Mutex<FakeHost>, hub: &Hub) {
        release(current(hub, GAMEPAD_KIND, FALLBACK).unwrap());
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(0x0D)];
        hub.poll();
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
    }

    #[test]
    fn a_failed_current_or_relative_read_does_not_ack_the_unseen_press() {
        for relative in [false, true] {
            let (hub, host) = fake();
            let before = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
            tap_enter_between_title_reads(&host, hub);
            let (device, none) = (&hub.devices[FALLBACK], std::ptr::null_mut());
            let hr = if relative {
                next_reading(&hub.object, before, GAMEPAD_KIND, device, none)
            } else {
                current_reading(&hub.object, GAMEPAD_KIND, device, none)
            };
            assert_eq!(hr, E_INVALIDARG, "relative: {relative}");
            release(before);
            hub.poll();
            let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
            assert_eq!(pad(reading).buttons, A, "relative: {relative}");
            release(reading);
        }
    }

    #[test]
    fn get_current_reading_from_second_thread_leaves_pending_reorder_for_owner() {
        // Reading through the real API exercises RICO's process-wide action owner.
        // Run only this test in the child so other input tests cannot change that owner.
        const CHILD: &str = "own-process";
        if !std::env::args().any(|arg| arg == CHILD) {
            let name = "modules::gameinput::tests::get_current_reading_from_second_thread_leaves_pending_reorder_for_owner";
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact", "--nocapture", "--test-threads=1", CHILD])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && stdout.contains("1 passed"), "{stdout}{stderr}");
            return;
        }
        let (hub, host) = fake();
        std::thread::scope(|outer| {
            outer.spawn(|| {
                let owner_guard = rico::keyboard_events::arm_pending_pad_reorder_for_owner_test();
                assert!(rico::keyboard_events::reorder_pending_for_test());

                // A second `GetCurrentReading` caller thread must not clear `pending`.
                std::thread::scope(|inner| {
                    inner.spawn(|| {
                        let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
                        release(reading);
                    });
                });
                assert!(
                    rico::keyboard_events::reorder_pending_for_test(),
                    "non-owner GetCurrentReading caller must leave pending reorder armed",
                );

                // Calling `GetCurrentReading` on the action-owner thread flushes `pending`.
                let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
                release(reading);
                assert!(
                    !rico::keyboard_events::reorder_pending_for_test(),
                    "owner GetCurrentReading caller must flush pending reorder",
                );
                drop(owner_guard);

                let before = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
                tap_enter_between_title_reads(&host, hub);
                let next = {
                    let _owner = rico::keyboard_events::arm_pending_pad_reorder_for_owner_test();
                    let r = walk(hub, 0x28, before).unwrap();
                    assert!(!rico::keyboard_events::reorder_pending_for_test(), "next reading");
                    r
                };
                {
                    let _owner = rico::keyboard_events::arm_pending_pad_reorder_for_owner_test();
                    release(walk(hub, 0x30, next).unwrap());
                    assert!(!rico::keyboard_events::reorder_pending_for_test(), "previous reading");
                }
                release(before);
                release(next);
                let _owner = rico::keyboard_events::arm_pending_pad_reorder_for_owner_test();
                let mut out = std::ptr::null();
                let hr = temporal_reading(&hub.object, u64::MAX, &hub.devices[FALLBACK], &mut out);
                release(result(hr, out).unwrap());
                assert!(!rico::keyboard_events::reorder_pending_for_test(), "temporal reading");
            });
        });
    }

    #[test]
    fn a_successful_temporal_read_acks_the_unseen_press() {
        let (hub, host) = fake();
        tap_enter_between_title_reads(&host, hub);
        let mut out = std::ptr::null();
        let hr = temporal_reading(&hub.object, u64::MAX, &hub.devices[FALLBACK], &mut out);
        let tapped = result(hr, out).unwrap();
        assert_eq!(pad(tapped).buttons, A);
        release(tapped);
        hub.poll();
        let reading = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(reading).buttons, 0);
        release(reading);
    }

    #[test]
    fn a_poll_that_sees_nothing_new_makes_no_reading() {
        let (hub, _) = fake();
        let before = stamp(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()).1;
        hub.poll();
        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(stamp(r).1, before);
        assert_eq!(pad(r).buttons, 0);
    }

    #[test]
    fn the_history_keeps_a_tap_after_the_title_has_read_it() {
        let (hub, host) = fake();
        tap_enter_between_title_reads(&host, hub);
        let tapped = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(tapped).buttons, A);
        hub.poll();
        let now = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(now).buttons, 0);
        let before = walk(hub, 0x30, now).unwrap();
        assert_eq!(pad(before).buttons, A);
        assert_eq!(stamp(before), stamp(tapped));
    }

    #[test]
    fn a_tap_waits_for_its_read_and_goes_at_the_poll_after() {
        for polls in [0, 5] {
            let (hub, host) = fake();
            tap_enter_between_title_reads(&host, hub);
            for _ in 0..polls {
                hub.poll();
            }
            for (keys, buttons) in [(&[0x0D][..], A), (&[][..], 0)] {
                let keyboard = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
                assert_eq!(held_keys(keyboard), keys, "extra polls: {polls}");
                release(keyboard);
                let gamepad = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
                assert_eq!(pad(gamepad).buttons, buttons, "extra polls: {polls}");
                release(gamepad);
                hub.poll();
            }
        }
    }

    #[test]
    fn a_press_the_title_has_read_is_not_made_longer() {
        let (hub, host) = fake();
        release(current(hub, GAMEPAD_KIND, FALLBACK).unwrap());
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(0x0D)];
        hub.poll();
        for _ in 0..3 {
            assert_eq!(pad(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()).buttons, A);
            assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [0x0D]);
        }
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
        assert_eq!(pad(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()).buttons, 0);
        assert!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()).is_empty());
    }

    #[test]
    fn two_taps_between_reads_are_one_press_and_a_third_after_a_read_is_another() {
        let (hub, host) = fake();
        tap_enter_between_title_reads(&host, hub);
        host.lock().unwrap().keys = vec![key(0x0D)];
        hub.poll();
        host.lock().unwrap().keys = Vec::new();
        hub.poll();
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [0x0D]);
        hub.poll();
        assert!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()).is_empty());
        tap_enter_between_title_reads(&host, hub);
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [0x0D]);
    }

    #[test]
    fn a_tap_beside_a_held_key_is_kept_and_the_held_key_is_not_changed() {
        let (hub, host) = fake();
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(b'W')];
        hub.poll();
        release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
        host.lock().unwrap().keys = vec![key(b'W'), key(0x0D)];
        hub.poll();
        host.lock().unwrap().keys = vec![key(b'W')];
        hub.poll();
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [b'W', 0x0D]);
        hub.poll();
        assert_eq!(held_keys(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap()), [b'W']);
    }

    #[test]
    fn sticks_and_triggers_are_not_kept_but_the_button_beside_them_is() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        release(current(hub, GAMEPAD_KIND, FALLBACK).unwrap());
        host.lock().unwrap().pads[0] = Some(PadState {
            buttons: B,
            left_x: 1.0,
            left_trigger: 1.0,
            ..Default::default()
        });
        hub.poll();
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(
            pad(current(hub, GAMEPAD_KIND, FALLBACK).unwrap()),
            PadState {
                buttons: B,
                ..Default::default()
            }
        );
    }

    #[test]
    fn an_unread_device_stops_keeping_taps_after_a_second() {
        for (idle, expected) in [(None, &[][..]), (Some(999_999), &[0x0d][..]), (Some(1_000_000), &[][..])] {
            let (hub, host) = fake();
            if idle.is_some() {
                release(current(hub, KEYBOARD_KIND, KEYBOARD).unwrap());
            }
            host.lock().unwrap().keys = vec![key(0x0d)];
            hub.poll();
            let mut state = hub.state();
            let at = idle.map_or_else(now, |us| state.slots[KEYBOARD].read_at.unwrap() + us);
            state.update(&hub.devices, KEYBOARD, Some(Value::Keys(Vec::new())), at, &mut Vec::new());
            drop(state);
            let reading = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
            assert_eq!(held_keys(reading), expected, "idle {idle:?}");
            release(reading);
        }
    }

    #[test]
    fn title_keys_keep_mod_input_off_the_pad_and_preserve_script_routing() {
        let real = &[b'W', 0x0D][..];
        let marked_enter = &[(0x0D, true)][..];
        let mirrored_enter = &[(0x0D, false)][..];
        let enter = &[0x0D][..];
        let both = &[0x0D, b'W'][..];
        let cases = [
            ("off", &[][..], false, false, &[][..], &[][..]),
            ("off keeps script", marked_enter, false, false, enter, enter),
            ("mod only", &[][..], false, true, real, real),
            ("mod and marked", marked_enter, false, true, both, both),
            ("mod and mirrored", mirrored_enter, false, true, &[b'W'][..], both),
            ("normal", marked_enter, true, false, &[][..], both),
            ("normal with opt-in", marked_enter, true, true, &[][..], both),
        ];
        for (name, scripted, enabled, opt_in, want_marked, want_down) in cases {
            let (marked, down) = title_keys(scripted, real, enabled, opt_in);
            assert_eq!(marked, want_marked, "case {name}: marked");
            assert_eq!(down, want_down, "case {name}: down");
        }
    }

    #[test]
    fn set_rumble_does_not_block_on_an_in_flight_poll_and_delivers_latest_levels() {
        use std::sync::mpsc;

        const TEST_WAIT: Duration = Duration::from_secs(2);

        struct ReleaseOnDrop(Option<mpsc::Sender<()>>);
        impl ReleaseOnDrop {
            fn release(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                self.release();
            }
        }

        struct BlockingSource {
            entered: mpsc::Sender<()>,
            release: mpsc::Receiver<()>,
            timed_out: Arc<AtomicBool>,
            rumble: Arc<Mutex<Vec<(u16, u16)>>>,
        }

        impl Source for BlockingSource {
            fn sample(&mut self) -> Sample {
                let _ = self.entered.send(());
                if self.release.recv_timeout(TEST_WAIT).is_err() {
                    self.timed_out.store(true, Ordering::Release);
                }
                Sample {
                    pads: [Some(PadState::default()), None, None, None],
                    own: [0; PADS],
                    vendors: [PadVendor::Generic; PADS],
                    keys: Vec::new(),
                    marked: Vec::new(),
                    landing_key: false,
                    host_focused: None,
                    host_keys: None,
                }
            }

            fn rumble(&mut self, low: u16, high: u16, _: Option<u64>) {
                self.rumble.lock().unwrap().push((low, high));
            }
        }

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let timed_out = Arc::new(AtomicBool::new(false));
        let rumble_log = Arc::new(Mutex::new(Vec::new()));
        let hub = Hub::with(Box::new(BlockingSource {
            entered: entered_tx,
            release: release_rx,
            timed_out: Arc::clone(&timed_out),
            rumble: Arc::clone(&rumble_log),
        }), || Some(0));

        std::thread::scope(|scope| {
            let mut release = ReleaseOnDrop(Some(release_tx));
            let poller = scope.spawn(|| hub.poll());
            entered_rx
                .recv_timeout(TEST_WAIT)
                .expect("poller never entered BlockingSource::sample");

            // `source` is held inside `sample()`: `set_rumble` must return immediately without
            // blocking, keeping the latest requested motor levels for the poll to drain.
            let device = &hub.devices[FALLBACK] as *const Device;
            let rumble = slot::<extern "win64" fn(*const Device, *const [f32; 4]), _>(device, 0x50);
            rumble(device, &[0.25, 0.5, 0.0, 0.0]);
            rumble(device, &[1.0, 0.0, 0.0, 0.0]);
            assert!(rumble_log.lock().unwrap().is_empty(), "deferred while poll holds source");

            // `current_reading` must also not block while `sample()` holds `source`.
            let _ = current(hub, GAMEPAD_KIND, FALLBACK);

            release.release();
            poller.join().unwrap();
        });

        assert!(
            !timed_out.load(Ordering::Acquire),
            "poller timed out waiting for release: set_rumble or current_reading blocked on poll"
        );
        assert_eq!(*rumble_log.lock().unwrap(), [(u16::MAX, 0)]);
    }
}

#[cfg(test)]
mod settings_back_tests {
    use super::*;

    #[test]
    fn replay_waits_for_the_alert_and_held_buttons_then_taps_only_once() {
        let now = Instant::now();
        let after = now + ALERT_CLOSE;
        let mut back = SettingsBack { replay: Some(BackReplay::Waiting(after)), ..SettingsBack::default() };
        assert!(!back.replaying(now, false));
        back.poll(true, [0; PADS]);
        assert!(!back.replaying(after, false));
        back.poll(false, [0; PADS]);
        assert!(!back.replaying(after, true));
        let neutral = after + Duration::from_secs(1);
        assert!(back.replaying(neutral, false));
        assert!(back.replaying(neutral + BACK_TAP / 2, false));
        assert!(!back.replaying(neutral + BACK_TAP, false));
        assert!(!back.replaying(neutral + BACK_TAP * 2, false));
    }

    #[test]
    fn back_is_held_only_on_a_new_press_while_the_menu_asks() {
        fn asks() -> bool { true }
        fn lets_go() -> bool { false }
        // (hold, key down this poll, pad B down this poll, held this poll, presses so far)
        let cases: [(&str, Option<fn() -> bool>, &[(bool, bool, bool)], u32); 4] = [
            ("asked: Esc tap is held for as long as it is down", Some(asks), &[(true, false, true), (true, false, true), (false, false, false)], 1),
            ("asked: pad B is held too", Some(asks), &[(false, true, true), (false, false, false)], 1),
            ("not asked: Back reaches the title", Some(lets_go), &[(true, false, false), (false, false, false)], 0),
            ("no capture: Back reaches the title", None, &[(true, false, false)], 0),
        ];
        for (case, hold, polls, presses) in cases {
            let mut back = SettingsBack { hold, ..SettingsBack::default() };
            for (at, &(key, pad, held)) in polls.iter().enumerate() {
                let mut buttons = [0; PADS];
                if pad { buttons[0] = B; }
                assert_eq!(back.poll(key, buttons), held, "{case}: poll {at}");
            }
            assert_eq!(back.presses, presses, "{case}");
        }
    }

    #[test]
    fn a_press_already_down_when_the_menu_starts_asking_stays_with_the_title() {
        fn asks() -> bool { true }
        let mut back = SettingsBack::default();
        assert!(!back.poll(true, [0; PADS]));
        back.hold = Some(asks);
        assert!(!back.poll(true, [0; PADS]), "still the same press");
        assert!(!back.poll(false, [0; PADS]));
        assert!(back.poll(true, [0; PADS]), "a new press");
    }
}

#[cfg(test)]
mod background_pad_tests {
    use super::*;

    #[test]
    fn script_slot_zero_passes_physical_pad_unfocused_without_mirroring_keys() {
        let physical = PadState { buttons: B, left_x: 0.75, ..Default::default() };
        let pads = [Some(physical), None, None, None];
        let keys = &[(0x0D, false)];
        let (out, own) = script_slot_zero(pads, false, false, keys, None, false);
        assert_eq!(out[0].unwrap().buttons, B);
        assert_eq!(out[0].unwrap().left_x, 0.75);
        assert_eq!(own[0], B);
        let (out, own) = script_slot_zero(pads, false, true, keys, None, false);
        assert_eq!(out[0].unwrap().buttons, A | B);
        assert_eq!(own[0], B);
        let (out, own) = script_slot_zero(pads, true, false, keys, None, false);
        assert_eq!(out[0].unwrap().buttons, 0);
        assert_eq!(out[0].unwrap().left_x, 0.0);
        assert_eq!(own[0], 0);
    }
}
