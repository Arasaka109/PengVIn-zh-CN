//! Shared mod input state: window focus flag, latest pad snapshot, 1-frame
//! auto-lapsing title input blocker, and unified keyboard + `VK_GAMEPAD_*`
//! edge dispatcher for `pengvin_mod_v2` ABI 2.4 sessions.
#![allow(dead_code)]

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pengvin_mod::session::{
    BLOCK_ALL_PAD, BLOCK_KEYBOARD, BLOCK_MOUSE, BLOCK_PAD_NAV, InputExt, KeyEdgeFn, Pad,
    VK_GAMEPAD_A, VK_GAMEPAD_B, VK_GAMEPAD_DPAD_DOWN, VK_GAMEPAD_DPAD_LEFT, VK_GAMEPAD_DPAD_RIGHT,
    VK_GAMEPAD_DPAD_UP, VK_GAMEPAD_LEFT_SHOULDER, VK_GAMEPAD_LEFT_THUMBSTICK_BUTTON,
    VK_GAMEPAD_LEFT_TRIGGER, VK_GAMEPAD_MENU, VK_GAMEPAD_RIGHT_SHOULDER,
    VK_GAMEPAD_RIGHT_THUMBSTICK_BUTTON, VK_GAMEPAD_RIGHT_TRIGGER, VK_GAMEPAD_VIEW, VK_GAMEPAD_X,
    VK_GAMEPAD_Y,
};

pub(super) const MENU: u32 = 0x1;
pub(super) const VIEW: u32 = 0x2;
pub(super) const A: u32 = 0x4;
pub(super) const B: u32 = 0x8;
pub(super) const X: u32 = 0x10;
pub(super) const Y: u32 = 0x20;
pub(super) const UP: u32 = 0x40;
pub(super) const DOWN: u32 = 0x80;
pub(super) const LEFT: u32 = 0x100;
pub(super) const RIGHT: u32 = 0x200;
pub(super) const LEFT_SHOULDER: u32 = 0x400;
pub(super) const RIGHT_SHOULDER: u32 = 0x800;
pub(super) const LEFT_STICK: u32 = 0x1000;
pub(super) const RIGHT_STICK: u32 = 0x2000;

pub(super) const PAD_NAV_MASK: u32 = A | B | UP | DOWN | LEFT | RIGHT;

pub(super) const MOD_SHIFT: u32 = 1 << 0;
pub(super) const MOD_CTRL: u32 = 1 << 1;
pub(super) const MOD_ALT: u32 = 1 << 2;

const VALID_BLOCK_MASK: u32 = BLOCK_KEYBOARD | BLOCK_PAD_NAV | BLOCK_ALL_PAD | BLOCK_MOUSE;

const ALL_PAD_BUTTONS: u32 = MENU
    | VIEW
    | A
    | B
    | X
    | Y
    | UP
    | DOWN
    | LEFT
    | RIGHT
    | LEFT_SHOULDER
    | RIGHT_SHOULDER
    | LEFT_STICK
    | RIGHT_STICK;
const SYNTH_LEFT_TRIGGER: u32 = 1 << 14;
const SYNTH_RIGHT_TRIGGER: u32 = 1 << 15;
const TRIGGER_THRESHOLD: f32 = 0.5;

const PAD_VIRTUAL_KEYS: [(u32, u32); 16] = [
    (MENU, VK_GAMEPAD_MENU),
    (VIEW, VK_GAMEPAD_VIEW),
    (A, VK_GAMEPAD_A),
    (B, VK_GAMEPAD_B),
    (X, VK_GAMEPAD_X),
    (Y, VK_GAMEPAD_Y),
    (UP, VK_GAMEPAD_DPAD_UP),
    (DOWN, VK_GAMEPAD_DPAD_DOWN),
    (LEFT, VK_GAMEPAD_DPAD_LEFT),
    (RIGHT, VK_GAMEPAD_DPAD_RIGHT),
    (LEFT_SHOULDER, VK_GAMEPAD_LEFT_SHOULDER),
    (RIGHT_SHOULDER, VK_GAMEPAD_RIGHT_SHOULDER),
    (LEFT_STICK, VK_GAMEPAD_LEFT_THUMBSTICK_BUTTON),
    (RIGHT_STICK, VK_GAMEPAD_RIGHT_THUMBSTICK_BUTTON),
    (SYNTH_LEFT_TRIGGER, VK_GAMEPAD_LEFT_TRIGGER),
    (SYNTH_RIGHT_TRIGGER, VK_GAMEPAD_RIGHT_TRIGGER),
];

const VK_SHIFT: u8 = 0x10;
const VK_CONTROL: u8 = 0x11;
const VK_MENU: u8 = 0x12;
const VK_LSHIFT: u8 = 0xA0;
const VK_RSHIFT: u8 = 0xA1;
const VK_LCONTROL: u8 = 0xA2;
const VK_RCONTROL: u8 = 0xA3;
const VK_LMENU: u8 = 0xA4;
const VK_RMENU: u8 = 0xA5;

/// Ticks a key must remain held before the first repeat fires (~400 ms at 60 Hz).
pub(super) const KEY_REPEAT_DELAY_TICKS: u32 = 24;
/// Ticks between subsequent key repeats once repeating starts (~50 ms at 60 Hz).
pub(super) const KEY_REPEAT_INTERVAL_TICKS: u32 = 3;

const TYPED_RING_CAP: usize = 256;
const INJECTED_KEYS_CAP: usize = 256;
pub const MAX_PAD_SLOTS: usize = 8;

/// Extended key/pad edge callback: `(user, vk, down, was_down, repeats, modifiers)`.
/// `was_down` is true on release or repeat; `repeats` is 0 on initial press/release
/// and increments (`1, 2, ...`) on key-repeat ticks.
pub type KeyEdgeExFn = extern "C" fn(usize, u32, bool, bool, u32, u32);

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PadVendor {
    #[default]
    Generic = 0,
    Xbox = 1,
    PlayStation = 2,
    Switch = 3,
}

impl PadVendor {
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Xbox,
            2 => Self::PlayStation,
            3 => Self::Switch,
            _ => Self::Generic,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Handle {
    pub(super) id: u32,
    pub(super) generation: u32,
}

impl Handle {
    pub(super) const fn to_u64(self) -> u64 {
        ((self.generation as u64) << 32) | (self.id as u64)
    }

    pub(super) const fn from_u64(raw: u64) -> Option<Self> {
        let id = raw as u32;
        let generation = (raw >> 32) as u32;
        if id == 0 || generation == 0 {
            None
        } else {
            Some(Self { id, generation })
        }
    }
}

#[derive(Clone, Copy)]
enum SubscriptionKind {
    Basic(KeyEdgeFn),
    Extended(KeyEdgeExFn),
}

#[derive(Clone, Copy)]
struct Subscription {
    kind: SubscriptionKind,
    user: usize,
}

struct Slot {
    generation: u32,
    active: Option<Subscription>,
}

struct EdgeTracker {
    held_keys: [u64; 4],
    held_order: Vec<u8>,
    hold_ticks: [u32; 256],
    repeat_count: [u32; 256],
    pad_mask: u32,
}

impl Default for EdgeTracker {
    fn default() -> Self {
        Self {
            held_keys: [0; 4],
            held_order: Vec::new(),
            hold_ticks: [0; 256],
            repeat_count: [0; 256],
            pad_mask: 0,
        }
    }
}

struct TypedRing {
    buf: [u32; TYPED_RING_CAP],
    head: usize,
    len: usize,
}

impl Default for TypedRing {
    fn default() -> Self {
        Self {
            buf: [0; TYPED_RING_CAP],
            head: 0,
            len: 0,
        }
    }
}

impl TypedRing {
    fn push(&mut self, codepoint: u32) {
        if codepoint == 0 || char::from_u32(codepoint).is_none() {
            return;
        }
        if self.len == TYPED_RING_CAP {
            self.buf[self.head] = codepoint;
            self.head = (self.head + 1) % TYPED_RING_CAP;
        } else {
            let tail = (self.head + self.len) % TYPED_RING_CAP;
            self.buf[tail] = codepoint;
            self.len += 1;
        }
    }

    fn drain(&mut self, out: &mut [u32]) -> usize {
        let count = out.len().min(self.len);
        for slot in &mut out[..count] {
            *slot = self.buf[self.head];
            self.head = (self.head + 1) % TYPED_RING_CAP;
        }
        self.len -= count;
        count
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

struct SharedControls {
    frame_block_keys: [AtomicU64; 4],
    active_block_keys: [AtomicU64; 4],
    want_text_owners: Mutex<BTreeSet<usize>>,
    cursor_visible_owners: Mutex<BTreeSet<usize>>,
    injected_keys: Mutex<VecDeque<(u8, bool)>>,
}

impl SharedControls {
    fn new() -> Self {
        Self {
            frame_block_keys: std::array::from_fn(|_| AtomicU64::new(0)),
            active_block_keys: std::array::from_fn(|_| AtomicU64::new(0)),
            want_text_owners: Mutex::new(BTreeSet::new()),
            cursor_visible_owners: Mutex::new(BTreeSet::new()),
            injected_keys: Mutex::new(VecDeque::new()),
        }
    }

    fn block_key(&self, vk: u8) {
        let word = usize::from(vk >> 6);
        let bit = 1u64 << (vk & 63);
        self.frame_block_keys[word].fetch_or(bit, Ordering::AcqRel);
        self.active_block_keys[word].fetch_or(bit, Ordering::AcqRel);
    }

    fn end_tick(&self) {
        for i in 0..4 {
            let next = self.frame_block_keys[i].swap(0, Ordering::AcqRel);
            self.active_block_keys[i].store(next, Ordering::Release);
        }
    }

    fn has_blocked_key(&self, vk: u8) -> bool {
        let word = usize::from(vk >> 6);
        let bit = 1u64 << (vk & 63);
        self.active_block_keys[word].load(Ordering::Acquire) & bit != 0
    }

    fn set_want_text(&self, owner: usize, want: bool) {
        let mut owners = self
            .want_text_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if want {
            owners.insert(owner);
        } else {
            owners.remove(&owner);
        }
    }

    fn wants_text(&self) -> bool {
        !self
            .want_text_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    fn set_cursor_visible(&self, owner: usize, visible: bool) {
        let mut owners = self
            .cursor_visible_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if visible {
            owners.insert(owner);
        } else {
            owners.remove(&owner);
        }
    }

    fn cursor_visible(&self) -> bool {
        !self
            .cursor_visible_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    fn release_owner(&self, owner: usize) {
        self.want_text_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&owner);
        self.cursor_visible_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&owner);
    }

    fn migrate_owner(&self, prev: usize, next: usize) {
        if prev == next {
            return;
        }
        let mut want = self
            .want_text_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if want.remove(&prev) {
            want.insert(next);
        }
        drop(want);
        let mut cursor = self
            .cursor_visible_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cursor.remove(&prev) {
            cursor.insert(next);
        }
    }

    fn inject_key(&self, vk: u8, down: bool) -> bool {
        let mut queue = self
            .injected_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if queue.len() >= INJECTED_KEYS_CAP {
            return false;
        }
        queue.push_back((vk, down));
        true
    }

    fn drain_injected_keys(&self) -> Vec<(u8, bool)> {
        let mut queue = self
            .injected_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        queue.drain(..).collect()
    }

    fn clear(&self) {
        for i in 0..4 {
            self.frame_block_keys[i].store(0, Ordering::Release);
            self.active_block_keys[i].store(0, Ordering::Release);
        }
        self.want_text_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.cursor_visible_owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.injected_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

struct ClientInner {
    owner_id: AtomicUsize,
    closed: AtomicBool,
    next_generation: Arc<AtomicU32>,
    shared: Arc<SharedControls>,
    slots: Mutex<Vec<Slot>>,
    tracker: Mutex<EdgeTracker>,
}

pub(super) struct Client {
    inner: Arc<ClientInner>,
}

pub(super) struct State {
    in_view: AtomicBool,
    pad: Mutex<Option<Pad>>,
    frame_block: AtomicU32,
    active_block: AtomicU32,
    shared: Arc<SharedControls>,
    typed: Mutex<TypedRing>,
    pointer_abs: Mutex<(f32, f32, f32, f32)>,
    pad_vendors: [AtomicU8; MAX_PAD_SLOTS],
    next_generation: Arc<AtomicU32>,
    clients: Mutex<Vec<Arc<ClientInner>>>,
}

static STATE: std::sync::LazyLock<State> = std::sync::LazyLock::new(State::new);

pub(super) fn state() -> &'static State {
    &STATE
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub(super) fn new() -> Self {
        Self {
            in_view: AtomicBool::new(false),
            pad: Mutex::new(None),
            frame_block: AtomicU32::new(0),
            active_block: AtomicU32::new(0),
            shared: Arc::new(SharedControls::new()),
            typed: Mutex::new(TypedRing::default()),
            pointer_abs: Mutex::new((0.0, 0.0, 0.0, 0.0)),
            pad_vendors: std::array::from_fn(|_| AtomicU8::new(PadVendor::Generic as u8)),
            next_generation: Arc::new(AtomicU32::new(1)),
            clients: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn set_in_view(&self, focused: bool) {
        self.in_view.store(focused, Ordering::Release);
    }

    pub(super) fn in_view(&self) -> bool {
        self.in_view.load(Ordering::Acquire)
    }

    pub(super) fn update_pad(&self, pad: Option<Pad>) {
        *self.pad.lock().unwrap_or_else(|e| e.into_inner()) = pad;
    }

    pub(super) fn pad_state(&self) -> Option<Pad> {
        *self.pad.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Requests input blocking for the active tick and immediately suppresses
    /// matching host input polls until the next unrenewed [`Self::end_tick`].
    pub(super) fn block(&self, flags: u32) {
        let valid = flags & VALID_BLOCK_MASK;
        if valid != 0 {
            self.frame_block.fetch_or(valid, Ordering::AcqRel);
            self.active_block.fetch_or(valid, Ordering::AcqRel);
        }
    }

    /// Requests per-key blocking for the active tick and immediately suppresses
    /// `vk` until the next unrenewed [`Self::end_tick`].
    pub(super) fn block_key(&self, vk: u8) {
        self.shared.block_key(vk);
    }

    /// Rotates the current tick's requested block mask and per-VK bitset into
    /// active state. Blocks requested during tick N stay active through tick
    /// N+1's input polls and automatically lapse if tick N+1 does not renew them.
    pub(super) fn end_tick(&self) {
        let next = self.frame_block.swap(0, Ordering::AcqRel);
        self.active_block.store(next, Ordering::Release);
        self.shared.end_tick();
    }

    pub(super) fn blocks_keyboard(&self) -> bool {
        self.active_block.load(Ordering::Acquire) & BLOCK_KEYBOARD != 0
    }

    pub(super) fn blocks_key(&self, vk: u8) -> bool {
        self.blocks_keyboard() || self.shared.has_blocked_key(vk)
    }

    pub(super) fn set_want_text(&self, owner: usize, want: bool) {
        self.shared.set_want_text(owner, want);
    }

    pub(super) fn wants_text(&self) -> bool {
        self.shared.wants_text()
    }

    pub(super) fn push_char(&self, codepoint: u32) {
        self.typed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(codepoint);
    }

    pub(super) fn drain_typed(&self, out: &mut [u32]) -> usize {
        self.typed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(out)
    }

    pub(super) fn set_pointer_abs(&self, x: f32, y: f32, w: f32, h: f32) {
        let clean = |v: f32| if v.is_finite() { v } else { 0.0 };
        *self.pointer_abs.lock().unwrap_or_else(|e| e.into_inner()) = (
            clean(x),
            clean(y),
            clean(w).max(0.0),
            clean(h).max(0.0),
        );
    }

    pub(super) fn pointer_abs(&self) -> (f32, f32, f32, f32) {
        *self.pointer_abs.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn set_cursor_visible(&self, owner: usize, visible: bool) {
        self.shared.set_cursor_visible(owner, visible);
    }

    pub(super) fn cursor_visible(&self) -> bool {
        self.shared.cursor_visible()
    }

    pub(super) fn inject_key(&self, vk: u8, down: bool) -> bool {
        self.shared.inject_key(vk, down)
    }

    pub(super) fn drain_injected_keys(&self) -> Vec<(u8, bool)> {
        self.shared.drain_injected_keys()
    }

    pub(super) fn set_pad_vendor(&self, slot: usize, vendor: PadVendor) {
        if let Some(cell) = self.pad_vendors.get(slot) {
            cell.store(vendor as u8, Ordering::Release);
        }
    }

    pub(super) fn pad_vendor(&self, slot: usize) -> PadVendor {
        self.pad_vendors
            .get(slot)
            .map_or(PadVendor::Generic, |cell| {
                PadVendor::from_u8(cell.load(Ordering::Acquire))
            })
    }

    pub(super) fn blocks_mouse(&self) -> bool {
        self.active_block.load(Ordering::Acquire) & BLOCK_MOUSE != 0
    }

    pub(super) fn blocked_pad_mask(&self) -> u32 {
        let active = self.active_block.load(Ordering::Acquire);
        if active & BLOCK_ALL_PAD != 0 {
            u32::MAX
        } else if active & BLOCK_PAD_NAV != 0 {
            PAD_NAV_MASK
        } else {
            0
        }
    }

    pub(super) fn client(&self, owner_id: usize) -> Client {
        let inner = Arc::new(ClientInner {
            owner_id: AtomicUsize::new(owner_id),
            closed: AtomicBool::new(false),
            next_generation: Arc::clone(&self.next_generation),
            shared: Arc::clone(&self.shared),
            slots: Mutex::new(Vec::new()),
            tracker: Mutex::new(EdgeTracker::default()),
        });
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&inner));
        Client { inner }
    }

    pub(super) fn feed_keys(&self, held: &[u8], focus_owner: usize) {
        let clients = self.active_clients();
        for client in clients {
            let owner = client.owner_id.load(Ordering::Acquire);
            let effective = if focus_owner == 0 || focus_owner == owner {
                held
            } else {
                &[]
            };
            client.feed_keys(effective);
        }
    }

    pub(super) fn feed_pad_edges(&self, pad: Option<Pad>, focus_owner: usize) {
        self.update_pad(pad);
        let clients = self.active_clients();
        for client in clients {
            let owner = client.owner_id.load(Ordering::Acquire);
            let effective = if focus_owner == 0 || focus_owner == owner {
                pad
            } else {
                None
            };
            client.feed_pad(effective);
        }
    }

    pub(super) fn clear(&self) {
        self.in_view.store(false, Ordering::Release);
        self.frame_block.store(0, Ordering::Release);
        self.active_block.store(0, Ordering::Release);
        self.shared.clear();
        self.typed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self.pointer_abs.lock().unwrap_or_else(|e| e.into_inner()) = (0.0, 0.0, 0.0, 0.0);
        for cell in &self.pad_vendors {
            cell.store(PadVendor::Generic as u8, Ordering::Release);
        }
        *self.pad.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let drained = std::mem::take(&mut *self.clients.lock().unwrap_or_else(|e| e.into_inner()));
        for client in drained {
            client.close();
        }
    }

    fn active_clients(&self) -> Vec<Arc<ClientInner>> {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients.retain(|c| !c.closed.load(Ordering::Acquire));
        clients.clone()
    }
}

impl Client {
    pub(super) fn owner_id(&self) -> usize {
        self.inner.owner_id.load(Ordering::Acquire)
    }

    pub(super) fn set_owner_id(&self, owner_id: usize) {
        let prev = self.inner.owner_id.swap(owner_id, Ordering::AcqRel);
        self.inner.shared.migrate_owner(prev, owner_id);
    }

    pub(super) fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    pub(super) fn block_key(&self, vk: u8) {
        if !self.is_closed() {
            self.inner.shared.block_key(vk);
        }
    }

    pub(super) fn set_want_text(&self, want: bool) {
        if !self.is_closed() {
            self.inner.shared.set_want_text(self.owner_id(), want);
        }
    }

    pub(super) fn set_cursor_visible(&self, visible: bool) {
        if !self.is_closed() {
            self.inner.shared.set_cursor_visible(self.owner_id(), visible);
        }
    }

    pub(super) fn inject_key(&self, vk: u8, down: bool) -> bool {
        !self.is_closed() && self.inner.shared.inject_key(vk, down)
    }

    pub(super) fn subscribe(&self, callback: KeyEdgeFn, user: usize) -> Option<Handle> {
        self.inner
            .subscribe_kind(SubscriptionKind::Basic(callback), user)
    }

    pub(super) fn subscribe_key_edges_ex(
        &self,
        callback: KeyEdgeExFn,
        user: usize,
    ) -> Option<Handle> {
        self.inner
            .subscribe_kind(SubscriptionKind::Extended(callback), user)
    }

    pub(super) fn unsubscribe(&self, handle: Handle) -> bool {
        self.inner.unsubscribe(handle)
    }

    pub(super) fn close(&self) {
        self.inner.close();
    }

    /// # Safety
    /// This client must outlive all copies of the returned table.
    pub(super) unsafe fn api(&self) -> InputExt {
        unsafe {
            InputExt::new(
                std::ptr::from_ref(self) as usize,
                block_input_ffi,
                pad_state_ffi,
                in_view_ffi,
                subscribe_key_edges_ffi,
                unsubscribe_key_edges_ffi,
            )
        }
    }
}

impl ClientInner {
    fn subscribe_kind(&self, kind: SubscriptionKind, user: usize) -> Option<Handle> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        let idx = slots
            .iter()
            .position(|s| s.active.is_none())
            .unwrap_or(slots.len());
        let id = u32::try_from(idx).ok()?.checked_add(1)?;
        if idx == slots.len() {
            slots.push(Slot {
                generation: 0,
                active: None,
            });
        }
        let slot = &mut slots[idx];
        let prev_gen = slot.generation;
        let generation = loop {
            let candidate = self.next_generation.fetch_add(1, Ordering::Relaxed);
            if candidate != 0 && candidate != prev_gen {
                break candidate;
            }
        };
        slot.generation = generation;
        slot.active = Some(Subscription { kind, user });
        Some(Handle { id, generation })
    }

    fn unsubscribe(&self, handle: Handle) -> bool {
        let Some(idx) = handle.id.checked_sub(1) else {
            return false;
        };
        if handle.generation == 0 {
            return false;
        }
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = slots
            .get_mut(idx as usize)
            .filter(|s| s.generation == handle.generation && s.active.is_some())
        else {
            return false;
        };
        slot.active = None;
        true
    }

    fn close(&self) {
        {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            self.closed.store(true, Ordering::Release);
            for slot in &mut *slots {
                slot.active = None;
            }
        }
        let owner = self.owner_id.load(Ordering::Acquire);
        self.shared.release_owner(owner);
        *self.tracker.lock().unwrap_or_else(|e| e.into_inner()) = EdgeTracker::default();
    }

    fn feed_keys(&self, held: &[u8]) {
        let events = {
            let mut tracker_guard = self.tracker.lock().unwrap_or_else(|e| e.into_inner());
            let tracker = &mut *tracker_guard;
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            let next_bits = key_bits(held);
            if tracker.held_keys == next_bits && tracker.held_order.is_empty() {
                return;
            }
            let modifiers = modifiers_for(&next_bits);
            let mut events = Vec::new();
            for &vk in &tracker.held_order {
                if !has_key(&next_bits, vk) {
                    let idx = usize::from(vk);
                    tracker.hold_ticks[idx] = 0;
                    tracker.repeat_count[idx] = 0;
                    events.push((u32::from(vk), false, true, 0, modifiers));
                }
            }
            let mut seen = [0u64; 4];
            let mut next_order = Vec::with_capacity(held.len());
            for &vk in held {
                if set_key(&mut seen, vk) {
                    next_order.push(vk);
                    let idx = usize::from(vk);
                    if !has_key(&tracker.held_keys, vk) {
                        tracker.hold_ticks[idx] = 0;
                        tracker.repeat_count[idx] = 0;
                        events.push((u32::from(vk), true, false, 0, modifiers));
                    } else {
                        let ticks = tracker.hold_ticks[idx].saturating_add(1);
                        tracker.hold_ticks[idx] = ticks;
                        if ticks >= KEY_REPEAT_DELAY_TICKS
                            && (ticks - KEY_REPEAT_DELAY_TICKS)
                                .is_multiple_of(KEY_REPEAT_INTERVAL_TICKS)
                        {
                            let repeats = tracker.repeat_count[idx].saturating_add(1);
                            tracker.repeat_count[idx] = repeats;
                            events.push((u32::from(vk), true, true, repeats, modifiers));
                        }
                    }
                }
            }
            tracker.held_keys = next_bits;
            tracker.held_order = next_order;
            events
        };
        for (vk, down, was_down, repeats, modifiers) in events {
            self.dispatch_edge(vk, down, was_down, repeats, modifiers);
        }
    }

    fn feed_pad(&self, pad: Option<Pad>) {
        let (prev_mask, next_mask) = {
            let mut tracker_guard = self.tracker.lock().unwrap_or_else(|e| e.into_inner());
            let tracker = &mut *tracker_guard;
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            let next_mask = pad_virtual_mask(pad);
            let prev_mask = tracker.pad_mask;
            if prev_mask == next_mask {
                return;
            }
            tracker.pad_mask = next_mask;
            (prev_mask, next_mask)
        };
        let released = prev_mask & !next_mask;
        if released != 0 {
            for (bit, vk) in PAD_VIRTUAL_KEYS {
                if released & bit != 0 {
                    self.dispatch_edge(vk, false, true, 0, 0);
                }
            }
        }
        let pressed = next_mask & !prev_mask;
        if pressed != 0 {
            for (bit, vk) in PAD_VIRTUAL_KEYS {
                if pressed & bit != 0 {
                    self.dispatch_edge(vk, true, false, 0, 0);
                }
            }
        }
    }

    fn dispatch_edge(&self, vk: u32, down: bool, was_down: bool, repeats: u32, modifiers: u32) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        // Snapshot active handles first so foreign callbacks can subscribe or
        // unsubscribe without deadlocking or reading stale slot state.
        let handles: Vec<Handle> = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                slot.active.as_ref()?;
                let id = u32::try_from(i).ok()?.checked_add(1)?;
                Some(Handle {
                    id,
                    generation: slot.generation,
                })
            })
            .collect();

        for h in handles {
            let sub = self
                .slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get((h.id - 1) as usize)
                .filter(|s| !self.closed.load(Ordering::Acquire) && s.generation == h.generation)
                .and_then(|s| s.active);
            if let Some(sub) = sub {
                match sub.kind {
                    SubscriptionKind::Basic(cb) => {
                        if repeats == 0 {
                            cb(sub.user, vk, down, modifiers);
                        }
                    }
                    SubscriptionKind::Extended(cb) => {
                        cb(sub.user, vk, down, was_down, repeats, modifiers);
                    }
                }
            }
        }
    }
}

/// Fallback US-layout Win32 virtual-key to Unicode codepoint translator used
/// when host text events are not delivered separately.
pub(super) fn vk_to_char(vk: u8, modifiers: u32) -> Option<u32> {
    if modifiers & (MOD_CTRL | MOD_ALT) != 0 {
        return None;
    }
    let shift = modifiers & MOD_SHIFT != 0;
    let ch = match vk {
        b'A'..=b'Z' => {
            if shift {
                vk as char
            } else {
                (vk + 32) as char
            }
        }
        b'0'..=b'9' => {
            if !shift {
                vk as char
            } else {
                match vk {
                    b'0' => ')',
                    b'1' => '!',
                    b'2' => '@',
                    b'3' => '#',
                    b'4' => '$',
                    b'5' => '%',
                    b'6' => '^',
                    b'7' => '&',
                    b'8' => '*',
                    b'9' => '(',
                    _ => unreachable!(),
                }
            }
        }
        0x60..=0x69 => (b'0' + (vk - 0x60)) as char,
        0x6A => '*',
        0x6B => '+',
        0x6D => '-',
        0x6E => '.',
        0x6F => '/',
        0x20 => ' ',
        0x08 => '\x08',
        0x09 => '\t',
        0x0D => '\r',
        0xBA => if shift { ':' } else { ';' },
        0xBB => if shift { '+' } else { '=' },
        0xBC => if shift { '<' } else { ',' },
        0xBD => if shift { '_' } else { '-' },
        0xBE => if shift { '>' } else { '.' },
        0xBF => if shift { '?' } else { '/' },
        0xC0 => if shift { '~' } else { '`' },
        0xDB => if shift { '{' } else { '[' },
        0xDC => if shift { '|' } else { '\\' },
        0xDD => if shift { '}' } else { ']' },
        0xDE => if shift { '"' } else { '\'' },
        _ => return None,
    };
    Some(ch as u32)
}

fn key_bits(held: &[u8]) -> [u64; 4] {
    let mut bits = [0u64; 4];
    for &vk in held {
        bits[usize::from(vk >> 6)] |= 1u64 << (vk & 63);
    }
    bits
}

fn has_key(bits: &[u64; 4], vk: u8) -> bool {
    bits[usize::from(vk >> 6)] & (1u64 << (vk & 63)) != 0
}

fn set_key(bits: &mut [u64; 4], vk: u8) -> bool {
    let mask = 1u64 << (vk & 63);
    let word = &mut bits[usize::from(vk >> 6)];
    let is_new = *word & mask == 0;
    *word |= mask;
    is_new
}

fn modifiers_for(bits: &[u64; 4]) -> u32 {
    let any = |keys: &[u8]| keys.iter().any(|&vk| has_key(bits, vk));
    let mut mods = 0;
    if any(&[VK_SHIFT, VK_LSHIFT, VK_RSHIFT]) {
        mods |= MOD_SHIFT;
    }
    if any(&[VK_CONTROL, VK_LCONTROL, VK_RCONTROL]) {
        mods |= MOD_CTRL;
    }
    if any(&[VK_MENU, VK_LMENU, VK_RMENU]) {
        mods |= MOD_ALT;
    }
    mods
}

fn pad_virtual_mask(pad: Option<Pad>) -> u32 {
    let Some(pad) = pad else {
        return 0;
    };
    let mut mask = pad.buttons & ALL_PAD_BUTTONS;
    if pad.left_trigger >= TRIGGER_THRESHOLD {
        mask |= SYNTH_LEFT_TRIGGER;
    }
    if pad.right_trigger >= TRIGGER_THRESHOLD {
        mask |= SYNTH_RIGHT_TRIGGER;
    }
    mask
}

// SAFETY: `ctx` is a `Client` inside a pinned `Services` allocation, even after shutdown.
unsafe fn client<'a>(ctx: usize) -> &'a Client {
    unsafe { &*(ctx as *const Client) }
}

extern "C" fn block_input_ffi(flags: u32) {
    state().block(flags);
}

unsafe extern "C" fn pad_state_ffi(out: *mut Pad) -> bool {
    if out.is_null() {
        return false;
    }
    let Some(pad) = state().pad_state() else {
        return false;
    };
    // SAFETY: checked non-null; the caller lends writable storage for one `Pad`.
    unsafe { out.write(pad) };
    true
}

extern "C" fn in_view_ffi() -> bool {
    state().in_view()
}

unsafe extern "C" fn subscribe_key_edges_ffi(ctx: usize, callback: KeyEdgeFn, user: usize) -> u64 {
    if ctx == 0 {
        return 0;
    }
    unsafe { client(ctx) }
        .subscribe(callback, user)
        .map_or(0, Handle::to_u64)
}

unsafe extern "C" fn unsubscribe_key_edges_ffi(ctx: usize, raw: u64) -> bool {
    if ctx == 0 {
        return false;
    }
    let Some(handle) = Handle::from_u64(raw) else {
        return false;
    };
    unsafe { client(ctx) }.unsubscribe(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    type Edge = (u32, bool, u32);
    type EdgeLog = RefCell<Vec<Edge>>;

    extern "C" fn record_edge(user: usize, vk: u32, down: bool, modifiers: u32) {
        // SAFETY: `user` points to a test-local `EdgeLog` outliving synchronous dispatch.
        let log = unsafe { &*(user as *const EdgeLog) };
        log.borrow_mut().push((vk, down, modifiers));
    }

    #[test]
    fn auto_lapsing_block_stays_active_across_one_tick_and_clears_without_renewal() {
        assert_eq!(PAD_NAV_MASK, 0x03CC);

        let state = State::new();
        assert!(!state.blocks_keyboard());
        assert!(!state.blocks_mouse());
        assert_eq!(state.blocked_pad_mask(), 0);

        // Unknown flag bits are masked out and have no effect.
        state.block(!VALID_BLOCK_MASK);
        assert!(!state.blocks_keyboard());
        assert!(!state.blocks_mouse());
        assert_eq!(state.blocked_pad_mask(), 0);

        // Tick N: requesting keyboard + nav pad blocking takes effect immediately
        // and survives the tick-N `end_tick` rotation for tick N+1's input polls.
        state.block(BLOCK_KEYBOARD | BLOCK_PAD_NAV | (1 << 31));
        assert!(state.blocks_keyboard());
        assert!(!state.blocks_mouse());
        assert_eq!(state.blocked_pad_mask(), PAD_NAV_MASK);

        state.end_tick();
        assert!(state.blocks_keyboard());
        assert_eq!(state.blocked_pad_mask(), PAD_NAV_MASK);

        // Tick N+1: upgrading to full pad + mouse keeps blocking alive and
        // downgrades keyboard once tick N+1 ends without renewing BLOCK_KEYBOARD.
        state.block(BLOCK_ALL_PAD | BLOCK_MOUSE);
        assert!(
            state.blocks_keyboard(),
            "tick N's keyboard block holds until tick N+1 ends"
        );
        assert!(state.blocks_mouse());
        assert_eq!(state.blocked_pad_mask(), u32::MAX);

        state.end_tick();
        assert!(!state.blocks_keyboard());
        assert!(state.blocks_mouse());
        assert_eq!(state.blocked_pad_mask(), u32::MAX);

        // Tick N+2 does not renew any block: the second `end_tick` lapses cleanly.
        state.end_tick();
        assert!(!state.blocks_keyboard());
        assert!(!state.blocks_mouse());
        assert_eq!(state.blocked_pad_mask(), 0);
    }

    #[test]
    fn keyboard_edges_compute_modifiers_deduplicate_slices_and_isolate_focus() {
        let state = State::new();
        let client_a = state.client(100);
        let client_b = state.client(200);
        let api_a = unsafe { client_a.api() };
        let api_b = unsafe { client_b.api() };

        let seen_a = EdgeLog::default();
        let seen_b = EdgeLog::default();
        let _ha = api_a
            .subscribe_key_edges(record_edge, std::ptr::from_ref(&seen_a) as usize)
            .unwrap();
        let _hb = api_b
            .subscribe_key_edges(record_edge, std::ptr::from_ref(&seen_b) as usize)
            .unwrap();

        // Modifier combinations across left/right and generic Win32 virtual keys.
        let modifier_cases: &[(&[u8], u32)] = &[
            (&[VK_LSHIFT, b'A'], MOD_SHIFT),
            (&[VK_RCONTROL, b'A'], MOD_CTRL),
            (&[VK_LMENU, b'A'], MOD_ALT),
            (
                &[VK_SHIFT, VK_CONTROL, VK_RMENU, b'A'],
                MOD_SHIFT | MOD_CTRL | MOD_ALT,
            ),
        ];
        for &(held, want_mods) in modifier_cases {
            seen_a.borrow_mut().clear();
            state.feed_keys(held, 100);
            assert_eq!(
                seen_a.borrow().last().copied(),
                Some((u32::from(b'A'), true, want_mods)),
                "held={held:?}"
            );
            state.feed_keys(&[], 100);
        }
        assert!(
            seen_b.borrow().is_empty(),
            "unfocused client_b must not receive client_a's keys"
        );

        // Unfocused poll (`focus_owner == 0`): duplicate keys in one slice fire once,
        // and repeating the same held set fires no extra edges.
        seen_a.borrow_mut().clear();
        state.feed_keys(b"WW", 0);
        state.feed_keys(b"W", 0);
        assert_eq!(*seen_a.borrow(), [(u32::from(b'W'), true, 0)]);
        assert_eq!(*seen_b.borrow(), [(u32::from(b'W'), true, 0)]);

        // When client_a takes exclusive focus (`100`) while `W` stays held and `F` is
        // pressed, client_b cleanly receives a `W` release edge and never sees `F`.
        seen_a.borrow_mut().clear();
        seen_b.borrow_mut().clear();
        state.feed_keys(b"WF", 100);
        assert_eq!(*seen_a.borrow(), [(u32::from(b'F'), true, 0)]);
        assert_eq!(*seen_b.borrow(), [(u32::from(b'W'), false, 0)]);

        // Releasing all keys after focus returns to 0 does not emit a duplicate or
        // spurious release on client_b.
        seen_a.borrow_mut().clear();
        seen_b.borrow_mut().clear();
        state.feed_keys(&[], 0);
        assert_eq!(
            *seen_a.borrow(),
            [(u32::from(b'W'), false, 0), (u32::from(b'F'), false, 0)]
        );
        assert!(seen_b.borrow().is_empty());
    }

    #[test]
    fn pad_edges_synthesize_all_buttons_and_trigger_thresholds_and_update_pull_snapshot() {
        let state = State::new();
        let client_a = state.client(10);
        let client_b = state.client(20);
        let seen_a = EdgeLog::default();
        let seen_b = EdgeLog::default();
        client_a
            .subscribe(record_edge, std::ptr::from_ref(&seen_a) as usize)
            .unwrap();
        client_b
            .subscribe(record_edge, std::ptr::from_ref(&seen_b) as usize)
            .unwrap();

        assert_eq!(state.pad_state(), None);

        let button_cases = [
            (MENU, VK_GAMEPAD_MENU),
            (VIEW, VK_GAMEPAD_VIEW),
            (A, VK_GAMEPAD_A),
            (B, VK_GAMEPAD_B),
            (X, VK_GAMEPAD_X),
            (Y, VK_GAMEPAD_Y),
            (UP, VK_GAMEPAD_DPAD_UP),
            (DOWN, VK_GAMEPAD_DPAD_DOWN),
            (LEFT, VK_GAMEPAD_DPAD_LEFT),
            (RIGHT, VK_GAMEPAD_DPAD_RIGHT),
            (LEFT_SHOULDER, VK_GAMEPAD_LEFT_SHOULDER),
            (RIGHT_SHOULDER, VK_GAMEPAD_RIGHT_SHOULDER),
            (LEFT_STICK, VK_GAMEPAD_LEFT_THUMBSTICK_BUTTON),
            (RIGHT_STICK, VK_GAMEPAD_RIGHT_THUMBSTICK_BUTTON),
        ];
        for (bit, want_vk) in button_cases {
            seen_a.borrow_mut().clear();
            let sample = Pad {
                buttons: bit,
                left_x: -0.25,
                right_y: 0.75,
                ..Pad::default()
            };
            state.feed_pad_edges(Some(sample), 10);
            assert_eq!(state.pad_state(), Some(sample));
            assert_eq!(*seen_a.borrow(), [(want_vk, true, 0)], "press bit={bit:#x}");

            seen_a.borrow_mut().clear();
            state.feed_pad_edges(Some(Pad::default()), 10);
            assert_eq!(
                *seen_a.borrow(),
                [(want_vk, false, 0)],
                "release bit={bit:#x}"
            );
        }
        assert!(
            seen_b.borrow().is_empty(),
            "focus_owner=10 isolates pad edges from client_b"
        );

        // Trigger threshold boundary: 0.49 stays unpressed, 0.50 presses, 0.49 releases,
        // and disconnecting (`None`) clears `pad_state()` while releasing held inputs.
        seen_a.borrow_mut().clear();
        state.feed_pad_edges(
            Some(Pad {
                left_trigger: 0.49,
                right_trigger: f32::NAN,
                ..Pad::default()
            }),
            0,
        );
        assert!(seen_a.borrow().is_empty());

        state.feed_pad_edges(
            Some(Pad {
                left_trigger: 0.50,
                right_trigger: 0.50,
                ..Pad::default()
            }),
            0,
        );
        assert_eq!(
            *seen_a.borrow(),
            [
                (VK_GAMEPAD_LEFT_TRIGGER, true, 0),
                (VK_GAMEPAD_RIGHT_TRIGGER, true, 0),
            ]
        );
        assert_eq!(seen_b.borrow().len(), 2);

        seen_a.borrow_mut().clear();
        state.feed_pad_edges(
            Some(Pad {
                left_trigger: 0.49,
                right_trigger: 0.80,
                ..Pad::default()
            }),
            0,
        );
        assert_eq!(*seen_a.borrow(), [(VK_GAMEPAD_LEFT_TRIGGER, false, 0)]);

        seen_a.borrow_mut().clear();
        state.feed_pad_edges(None, 0);
        assert_eq!(state.pad_state(), None);
        assert_eq!(*seen_a.borrow(), [(VK_GAMEPAD_RIGHT_TRIGGER, false, 0)]);
    }

    #[test]
    fn subscriptions_survive_reentrant_mutation_and_reject_stale_foreign_or_closed_handles() {
        struct ReentrantCtx {
            api: InputExt,
            self_handle: Cell<u64>,
            peer_handle: Cell<u64>,
            calls: Cell<usize>,
        }
        extern "C" fn reentrant_unsub(user: usize, _: u32, _: bool, _: u32) {
            let ctx = unsafe { &*(user as *const ReentrantCtx) };
            ctx.calls.set(ctx.calls.get() + 1);
            assert!(ctx.api.unsubscribe_key_edges(ctx.self_handle.get()));
            assert!(ctx.api.unsubscribe_key_edges(ctx.peer_handle.get()));
        }
        extern "C" fn should_not_fire(user: usize, _: u32, _: bool, _: u32) {
            let hits = unsafe { &*(user as *const Cell<usize>) };
            hits.set(hits.get() + 1);
        }

        let local = State::new();
        let client_a = local.client(1);
        let client_b = local.client(2);
        let api_a = unsafe { client_a.api() };
        let api_b = unsafe { client_b.api() };

        let rctx = ReentrantCtx {
            api: api_a,
            self_handle: Cell::new(0),
            peer_handle: Cell::new(0),
            calls: Cell::new(0),
        };
        let peer_hits = Cell::new(0usize);
        let h_self = api_a
            .subscribe_key_edges(reentrant_unsub, std::ptr::from_ref(&rctx) as usize)
            .unwrap();
        let h_peer = api_a
            .subscribe_key_edges(should_not_fire, std::ptr::from_ref(&peer_hits) as usize)
            .unwrap();
        let h_b = api_b
            .subscribe_key_edges(should_not_fire, std::ptr::from_ref(&peer_hits) as usize)
            .unwrap();
        rctx.self_handle.set(h_self);
        rctx.peer_handle.set(h_peer);

        // Foreign client cannot unsubscribe another client's handle, nor zero/malformed handles.
        assert!(!api_b.unsubscribe_key_edges(h_self));
        assert!(!api_a.unsubscribe_key_edges(h_b));
        assert!(!api_a.unsubscribe_key_edges(0));
        assert!(!api_a.unsubscribe_key_edges(1));
        assert!(!api_a.unsubscribe_key_edges(1u64 << 32));
        assert_eq!(unsafe { subscribe_key_edges_ffi(0, should_not_fire, 0) }, 0);
        assert!(!unsafe { unsubscribe_key_edges_ffi(0, h_b) });

        // First edge runs `reentrant_unsub`, which unsubscribes both itself and `h_peer`
        // before `h_peer` is visited in the same dispatch turn.
        local.feed_keys(b"E", 1);
        assert_eq!(rctx.calls.get(), 1);
        assert_eq!(peer_hits.get(), 0);

        // Stale handles cannot remove a replacement reusing slot 1.
        assert!(!api_a.unsubscribe_key_edges(h_self));
        let h_replacement = api_a
            .subscribe_key_edges(should_not_fire, std::ptr::from_ref(&peer_hits) as usize)
            .unwrap();
        assert_ne!(h_replacement, h_self);
        assert!(!api_a.unsubscribe_key_edges(h_self));

        // Closing a single client rejects new subscriptions and stops dispatch.
        client_a.close();
        assert!(client_a.is_closed());
        assert_eq!(api_a.subscribe_key_edges(should_not_fire, 0), None);
        assert!(!api_a.unsubscribe_key_edges(h_replacement));

        // End-to-end `InputExt` global state functions (`in_view`, `block`, `pad_state`, `clear`).
        assert!(!unsafe { pad_state_ffi(std::ptr::null_mut()) });
        let global = state();
        global.clear();
        let g_client = global.client(7);
        let g_api = unsafe { g_client.api() };
        let g_hits = Cell::new(0usize);
        let _gh = g_api
            .subscribe_key_edges(should_not_fire, std::ptr::from_ref(&g_hits) as usize)
            .unwrap();

        assert!(!g_api.in_view());
        global.set_in_view(true);
        assert!(g_api.in_view());

        g_api.block(BLOCK_KEYBOARD | BLOCK_MOUSE);
        assert!(global.blocks_keyboard() && global.blocks_mouse());

        let sample = Pad {
            buttons: A | RIGHT_SHOULDER,
            right_trigger: 0.75,
            ..Pad::default()
        };
        global.update_pad(Some(sample));
        assert_eq!(g_api.pad_state(), Some(sample));
        assert!(!unsafe { pad_state_ffi(std::ptr::null_mut()) });

        global.clear();
        assert!(!g_api.in_view());
        assert_eq!(g_api.pad_state(), None);
        assert!(!global.blocks_keyboard() && !global.blocks_mouse());
        assert!(g_client.is_closed());
        assert_eq!(g_api.subscribe_key_edges(should_not_fire, 0), None);
        global.feed_keys(b"Z", 0);
        assert_eq!(g_hits.get(), 0);
    }

    #[test]
    fn per_vk_auto_lapsing_block_covers_all_256_keys_and_respects_keyboard_block() {
        let state = State::new();
        let client = state.client(1);

        // Table covering all four 64-bit bitset words (boundaries 0, 63, 64, 127, 128, 191, 192, 255).
        let boundary_vks = [0u8, 63, 64, 127, 128, 191, 192, 255];
        for vk in boundary_vks {
            assert!(!state.blocks_key(vk), "vk={vk} initially unblocked");
            client.block_key(vk);
            assert!(state.blocks_key(vk), "vk={vk} blocked immediately");
            assert!(
                !state.blocks_key(vk.wrapping_add(1)),
                "neighbor of vk={vk} stays unblocked"
            );
            state.end_tick();
            assert!(
                state.blocks_key(vk),
                "vk={vk} persists across one tick rotation"
            );
            state.end_tick();
            assert!(
                !state.blocks_key(vk),
                "vk={vk} auto-lapses without renewal"
            );
        }

        // Global BLOCK_KEYBOARD blocks every key even without per-VK bits.
        state.block(BLOCK_KEYBOARD);
        assert!(state.blocks_key(b'W'));
        assert!(state.blocks_key(0xFF));
        state.end_tick();
        assert!(state.blocks_key(b'W'));
        state.end_tick();
        assert!(!state.blocks_key(b'W'));

        // Closing a client prevents it from blocking further keys.
        client.close();
        client.block_key(b'E');
        assert!(!state.blocks_key(b'E'));
    }

    #[test]
    fn key_edge_ex_emits_repeat_counts_without_spurious_basic_edges() {
        type ExEdge = (u32, bool, bool, u32, u32);
        type ExLog = RefCell<Vec<ExEdge>>;
        extern "C" fn record_ex(
            user: usize,
            vk: u32,
            down: bool,
            was_down: bool,
            repeats: u32,
            modifiers: u32,
        ) {
            let log = unsafe { &*(user as *const ExLog) };
            log.borrow_mut().push((vk, down, was_down, repeats, modifiers));
        }

        let state = State::new();
        let client = state.client(1);
        let basic_log = EdgeLog::default();
        let ex_log = ExLog::default();
        let h_basic = client
            .subscribe(record_edge, std::ptr::from_ref(&basic_log) as usize)
            .unwrap();
        let h_ex = client
            .subscribe_key_edges_ex(record_ex, std::ptr::from_ref(&ex_log) as usize)
            .unwrap();

        // Initial press: both callbacks fire once with repeats=0, was_down=false.
        state.feed_keys(&[VK_LSHIFT, b'A'], 0);
        assert_eq!(
            *ex_log.borrow(),
            [
                (u32::from(VK_LSHIFT), true, false, 0, MOD_SHIFT),
                (u32::from(b'A'), true, false, 0, MOD_SHIFT),
            ]
        );
        assert_eq!(basic_log.borrow().len(), 2);

        // Hold for delay - 1 ticks: no repeats yet.
        ex_log.borrow_mut().clear();
        for _ in 0..(KEY_REPEAT_DELAY_TICKS - 1) {
            state.feed_keys(&[VK_LSHIFT, b'A'], 0);
        }
        assert!(ex_log.borrow().is_empty());

        // Delay tick fires repeat 1; interval ticks later fires repeat 2.
        state.feed_keys(&[VK_LSHIFT, b'A'], 0);
        assert!(
            ex_log
                .borrow()
                .contains(&(u32::from(b'A'), true, true, 1, MOD_SHIFT))
        );
        ex_log.borrow_mut().clear();
        for _ in 0..KEY_REPEAT_INTERVAL_TICKS {
            state.feed_keys(&[VK_LSHIFT, b'A'], 0);
        }
        assert!(
            ex_log
                .borrow()
                .contains(&(u32::from(b'A'), true, true, 2, MOD_SHIFT))
        );
        // Basic edge callback never received repeats.
        assert_eq!(basic_log.borrow().len(), 2);

        // Release resets repeat state and delivers was_down=true, repeats=0.
        ex_log.borrow_mut().clear();
        state.feed_keys(&[], 0);
        assert_eq!(
            *ex_log.borrow(),
            [
                (u32::from(VK_LSHIFT), false, true, 0, 0),
                (u32::from(b'A'), false, true, 0, 0),
            ]
        );

        assert!(client.unsubscribe(h_basic));
        assert!(client.unsubscribe(h_ex));
        assert!(!client.unsubscribe(h_ex));
    }

    #[test]
    fn unicode_text_ring_bounds_overflow_and_vk_to_char_maps_keys() {
        let state = State::new();
        let c1 = state.client(10);
        let c2 = state.client(20);

        assert!(!state.wants_text());
        c1.set_want_text(true);
        c2.set_want_text(true);
        assert!(state.wants_text());
        c1.close();
        assert!(state.wants_text(), "second owner still wants text");
        state.set_want_text(20, false);
        assert!(!state.wants_text());

        // Invalid scalar values (0 and UTF-16 surrogate) are ignored.
        state.push_char(0);
        state.push_char(0xD800);
        let mut out = [0u32; 8];
        assert_eq!(state.drain_typed(&mut out), 0);

        // Pushing more than 256 codepoints overwrites the oldest in FIFO order.
        for cp in 0x41u32..(0x41 + TYPED_RING_CAP as u32 + 5) {
            state.push_char(cp);
        }
        let mut full = vec![0u32; TYPED_RING_CAP + 4];
        let n = state.drain_typed(&mut full);
        assert_eq!(n, TYPED_RING_CAP);
        assert_eq!(full[0], 0x41 + 5);
        assert_eq!(full[TYPED_RING_CAP - 1], 0x41 + TYPED_RING_CAP as u32 + 4);
        assert_eq!(state.drain_typed(&mut out), 0);

        // Table-driven vk_to_char checks across letters, shifted digits, OEM, numpad, and chords.
        let vk_cases = [
            ("lower a", b'A', 0, Some('a' as u32)),
            ("upper A", b'A', MOD_SHIFT, Some('A' as u32)),
            ("ctrl+a suppressed", b'A', MOD_CTRL, None),
            ("alt+a suppressed", b'A', MOD_ALT, None),
            ("digit 1", b'1', 0, Some('1' as u32)),
            ("shifted 1 -> !", b'1', MOD_SHIFT, Some('!' as u32)),
            ("shifted 0 -> )", b'0', MOD_SHIFT, Some(')' as u32)),
            ("numpad 7", 0x67, 0, Some('7' as u32)),
            ("space", 0x20, 0, Some(' ' as u32)),
            ("oem slash", 0xBF, 0, Some('/' as u32)),
            ("shifted oem slash -> ?", 0xBF, MOD_SHIFT, Some('?' as u32)),
            ("oem quote", 0xDE, MOD_SHIFT, Some('"' as u32)),
            ("non-printable F1", 0x70, 0, None),
            ("modifier VK_SHIFT", VK_SHIFT, MOD_SHIFT, None),
        ];
        for (name, vk, mods, want) in vk_cases {
            assert_eq!(vk_to_char(vk, mods), want, "case {name}");
        }
    }

    #[test]
    fn pointer_abs_cursor_visibility_injected_keys_and_pad_vendor_track_state() {
        let state = State::new();
        let c1 = state.client(101);
        let c2 = state.client(202);

        // Absolute cursor position & sanitization.
        assert_eq!(state.pointer_abs(), (0.0, 0.0, 0.0, 0.0));
        state.set_pointer_abs(640.5, 360.25, 1920.0, 1080.0);
        assert_eq!(state.pointer_abs(), (640.5, 360.25, 1920.0, 1080.0));
        state.set_pointer_abs(f32::NAN, f32::INFINITY, -10.0, f32::NEG_INFINITY);
        assert_eq!(state.pointer_abs(), (0.0, 0.0, 0.0, 0.0));

        // Cursor visibility per owner + automatic release on client close.
        assert!(!state.cursor_visible());
        c1.set_cursor_visible(true);
        c2.set_cursor_visible(true);
        assert!(state.cursor_visible());
        c1.close();
        assert!(state.cursor_visible());
        c2.close();
        assert!(!state.cursor_visible());

        // Bounded synthetic key injection FIFO queue.
        for i in 0..INJECTED_KEYS_CAP {
            assert!(state.inject_key((i & 0xFF) as u8, i % 2 == 0));
        }
        assert!(!state.inject_key(b'X', true), "queue rejects past cap");
        let drained = state.drain_injected_keys();
        assert_eq!(drained.len(), INJECTED_KEYS_CAP);
        assert_eq!(drained[0], (0, true));
        assert_eq!(drained[1], (1, false));
        assert!(state.drain_injected_keys().is_empty());

        // Pad vendor tracking per slot + out-of-range fallback + clear reset.
        let vendor_cases = [
            (0, PadVendor::Xbox),
            (1, PadVendor::PlayStation),
            (2, PadVendor::Switch),
            (3, PadVendor::Generic),
        ];
        for (slot, vendor) in vendor_cases {
            state.set_pad_vendor(slot, vendor);
            assert_eq!(state.pad_vendor(slot), vendor, "slot={slot}");
        }
        state.set_pad_vendor(MAX_PAD_SLOTS, PadVendor::Xbox);
        assert_eq!(state.pad_vendor(MAX_PAD_SLOTS), PadVendor::Generic);

        state.clear();
        assert_eq!(state.pointer_abs(), (0.0, 0.0, 0.0, 0.0));
        assert_eq!(state.pad_vendor(0), PadVendor::Generic);
        assert_eq!(state.pad_vendor(1), PadVendor::Generic);
        assert!(!state.cursor_visible());
    }
}
