//! Linux VISE host. The VISE core itself owns an interpreter detour and process
//! signal handlers, so load only SDK plugins, including the standalone Luau VM.
//! Wire layouts follow the MIT-licensed VISE SDK (letilav0), ABI 1.1 through 1.5.
use super::events;
use super::natives;
use anyhow::{Context, Result, ensure};
use libloading::os::unix::Library;
use pengvin_mod::session::Pad;
pub(super) mod fibers;
pub(super) mod pseudo_natives;
mod ui;
#[path = "vise_win64.rs"]
pub(super) mod win64;
use super::hud::{Overlay, Utf8 as View};
use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};

const OK: i32 = 0;
const INVALID: i32 = 1;
const UNSUPPORTED: i32 = 2;
const MISSING: i32 = 6;
const UNAVAILABLE: i32 = 7;
const INTERNAL: i32 = 8;

const PAD_NAV_MASK: u32 = 0x4 | 0x8 | 0x40 | 0x80 | 0x100 | 0x200;

const DEFAULT_TIMESTAMP: u32 = 0x6af7_83d4;
const DEFAULT_IMAGE_SIZE: u32 = 0x0b06_d000;

#[repr(C)]
#[derive(Default)]
struct Info {
    size: u32,
    major: u16,
    minor: u16,
    name: View,
    version: View,
    author: View,
}

#[repr(C)]
struct Image {
    size: u32,
    timestamp: u32,
    base: usize,
    length: usize,
    build: View,
}

#[repr(C)]
struct Call {
    size: u32,
    count: u32,
    returned: u32,
    flags: u32,
    args: [u64; 32],
    results: [u64; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Handle {
    pub id: u32,
    pub generation: u32,
}

type Tick = extern "C" fn(usize, f64);
type TickWin64 = extern "win64" fn(usize, f64);
type Event = extern "C" fn(usize, View, View);
type Key = extern "C" fn(usize, u32, i32, u32);
type KeyWin64 = extern "win64" fn(usize, u32, i32, u32);
type Init = unsafe extern "C" fn(&Api, &mut Info) -> i32;
type Stop = unsafe extern "C" fn(&Api);
type Watch = unsafe extern "C" fn(View) -> i32;
type Remove = unsafe extern "C" fn(usize, Handle) -> i32;
type Script = extern "C" fn(usize);
type Hud = extern "C" fn(usize, &Overlay);
type HudWin64 = extern "win64" fn(usize, &win64::OverlayWin64);
pub(crate) type UiFn = extern "C" fn(usize);
pub(crate) type UiFnWin64 = extern "win64" fn(usize);

#[repr(C)]
struct Api {
    size: u32,
    major: u16,
    minor: u16,
    ctx: usize,
    log: unsafe extern "C" fn(usize, u32, View),
    register_tick: unsafe extern "C" fn(usize, Option<Tick>, usize, *mut Handle) -> i32,
    unregister_tick: Remove,
    query: unsafe extern "C" fn(usize, View, *mut i32) -> i32,
    register_ui: unsafe extern "C" fn(usize, View, Option<UiFn>, usize, *mut Handle) -> i32,
    unregister_ui: Remove,
    invoke: unsafe extern "C" fn(usize, u64, *mut Call) -> i32,
    interface: unsafe extern "C" fn(usize, u32, u32, *mut Call) -> i32,
    resolve: unsafe extern "C" fn(usize, View, *mut u64) -> i32,
    menu: unsafe extern "C" fn(usize, *mut i32) -> i32,
    target: unsafe extern "C" fn(usize, *mut Image) -> i32,
    subscribe: unsafe extern "C" fn(usize, View, Option<Event>, usize, *mut Handle) -> i32,
    unsubscribe: Remove,
    emit: unsafe extern "C" fn(usize, View, View, u32) -> i32,
    script: unsafe extern "C" fn(usize, Option<Script>, usize, *mut Handle) -> i32,
    unscript: Remove,
    wait: extern "C" fn(usize, f64) -> i32,
    hud: unsafe extern "C" fn(usize, Option<Hud>, usize, *mut Handle) -> i32,
    unhud: Remove,
    key: unsafe extern "C" fn(usize, Option<Key>, usize, *mut Handle) -> i32,
    unkey: Remove,
    pause: unsafe extern "C" fn(usize, *const c_void, *mut Handle) -> i32,
    unpause: Remove,
    set_page: unsafe extern "C" fn(usize, Handle, i32) -> i32,
    return_page: Remove,
}

#[derive(Clone)]
enum Action {
    Tick(Tick),
    TickWin64(TickWin64),
    Hud(Hud),
    HudWin64(HudWin64),
    Key(Key),
    KeyWin64(KeyWin64),
    #[allow(dead_code)]
    Ui(Arc<str>, UiFn),
    #[allow(dead_code)]
    UiWin64(Arc<str>, UiFnWin64),
}

#[derive(Clone)]
struct Slot {
    generation: u32,
    active: Option<(usize, Action)>,
    consecutive_faults: u32,
}

#[derive(Default)]
struct Slots(Vec<Slot>);

impl Slots {
    fn insert(&mut self, user: usize, action: Action) -> Handle {
        let idx = self
            .0
            .iter()
            .position(|s| s.active.is_none())
            .unwrap_or(self.0.len());
        if idx == self.0.len() {
            self.0.push(Slot {
                generation: 0,
                active: None,
                consecutive_faults: 0,
            })
        }
        let slot = &mut self.0[idx];
        slot.generation = slot.generation.wrapping_add(1).max(1);
        slot.active = Some((user, action));
        slot.consecutive_faults = 0;
        Handle {
            id: idx as u32 + 1,
            generation: slot.generation,
        }
    }

    fn slot(&mut self, h: Handle) -> Option<&mut Slot> {
        self.0
            .get_mut(h.id.checked_sub(1)? as usize)
            .filter(|s| s.generation == h.generation)
    }
}

#[derive(Default)]
pub(super) struct Bus {
    events: events::Bus,
}

struct Client {
    lines: mpsc::Sender<String>,
    base: usize,
    timestamp: u32,
    image_size: u32,
    slots: Mutex<Slots>,
    fibers: fibers::Scheduler,
    events: events::Client,
}

enum PluginApi {
    SysV {
        api: &'static Api,
        stop: Option<Stop>,
    },
    Win64 {
        api: &'static win64::ApiWin64,
        stop: Option<win64::StopWin64>,
    },
}

impl PluginApi {
    unsafe fn shutdown(&self) {
        match self {
            Self::SysV { api, stop } => {
                if let Some(stop) = stop {
                    // SAFETY: resident library and original table, after dispatch is drained.
                    unsafe { stop(api) };
                }
            }
            Self::Win64 { api, stop } => {
                if let Some(stop) = stop {
                    // SAFETY: PE image is still mapped and table is pinned, before detach/unmap.
                    unsafe { stop(api) };
                }
            }
        }
    }
}

pub(super) struct Plugin {
    abi: PluginApi,
    client: Arc<Client>,
    ui: Option<ui::Luau>,
    focus_id: usize,
    held: Mutex<Vec<u8>>,
    captured: Mutex<Vec<u8>>,
    closed: std::sync::Once,
}

// Every context is a Client pinned for the process before plugin initialization.
unsafe fn client<'a>(ctx: usize) -> &'a Client {
    unsafe { &*(ctx as *const Client) }
}

impl Client {
    fn new(
        lines: mpsc::Sender<String>,
        base: usize,
        timestamp: u32,
        image_size: u32,
        bus: Arc<Bus>,
    ) -> Self {
        let events = bus.events.client();
        Self {
            lines,
            base,
            timestamp,
            image_size,
            slots: Mutex::default(),
            fibers: fibers::Scheduler::default(),
            events,
        }
    }

    // Do not hold a lock across foreign calls. A callback can unregister itself
    // or a later slot and reuse its index while this snapshot is being delivered.
    fn each_with_handle(&self, mut run: impl FnMut(Handle, usize, Action)) {
        let handles: Vec<_> = self
            .slots
            .lock()
            .unwrap()
            .0
            .iter()
            .enumerate()
            .filter(|(_, s)| s.active.is_some())
            .map(|(i, s)| Handle {
                id: i as u32 + 1,
                generation: s.generation,
            })
            .collect();
        for h in handles {
            let callback = self
                .slots
                .lock()
                .unwrap()
                .slot(h)
                .and_then(|s| s.active.clone());
            if let Some((user, action)) = callback {
                run(h, user, action)
            }
        }
    }

    fn each(&self, mut run: impl FnMut(usize, Action)) {
        self.each_with_handle(|_, user, action| run(user, action));
    }

    #[cfg(test)]
    fn has_ui_tabs(&self) -> bool {
        self.slots
            .lock()
            .unwrap()
            .0
            .iter()
            .any(|s| matches!(s.active, Some((_, Action::Ui(..) | Action::UiWin64(..)))))
    }

    #[cfg(test)]
    fn each_ui_tab(&self, mut run: impl FnMut(&str, usize, UiFn)) {
        self.each(|user, action| {
            if let Action::Ui(tab, f) = action {
                run(&tab, user, f);
            }
        });
    }

    fn draw_ui(&self) {
        self.each(|user, action| match action {
            Action::Ui(_, f) => f(user),
            Action::UiWin64(_, f) => f(user),
            _ => {}
        });
    }
}

impl Bus {
    pub(super) fn with_events(events: events::Bus) -> Self {
        Self { events }
    }

    pub(super) fn drain(&self) {
        self.events.drain();
    }
}

unsafe extern "C" fn log(ctx: usize, _level: u32, line: View) {
    if let Some(s) = unsafe { line.text(1024 * 1024) } {
        let _ = unsafe { client(ctx) }.lines.send(s.to_owned());
    }
}

unsafe fn register(ctx: usize, user: usize, action: Option<Action>, out: *mut Handle) -> i32 {
    let (Some(action), Some(out)) = (action, unsafe { out.as_mut() }) else {
        return INVALID;
    };
    *out = unsafe { client(ctx) }
        .slots
        .lock()
        .unwrap()
        .insert(user, action);
    OK
}

unsafe extern "C" fn tick(ctx: usize, f: Option<Tick>, user: usize, out: *mut Handle) -> i32 {
    unsafe { register(ctx, user, f.map(Action::Tick), out) }
}

unsafe extern "C" fn key(ctx: usize, f: Option<Key>, user: usize, out: *mut Handle) -> i32 {
    unsafe { register(ctx, user, f.map(Action::Key), out) }
}

unsafe extern "C" fn hud(ctx: usize, f: Option<Hud>, user: usize, out: *mut Handle) -> i32 {
    unsafe { register(ctx, user, f.map(Action::Hud), out) }
}

unsafe extern "C" fn register_ui(
    ctx: usize,
    tab_name: View,
    f: Option<UiFn>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    let Some(name) = (unsafe { tab_name.text(128) }).filter(|s| !s.is_empty() && !s.contains('\0'))
    else {
        return INVALID;
    };
    unsafe { register(ctx, user, f.map(|f| Action::Ui(name.into(), f)), out) }
}

unsafe extern "C" fn unregister_ui(ctx: usize, h: Handle) -> i32 {
    let mut slots = unsafe { client(ctx) }.slots.lock().unwrap();
    let Some(slot) = slots.slot(h) else {
        return MISSING;
    };
    if !matches!(slot.active, Some((_, Action::Ui(..) | Action::UiWin64(..)))) {
        return MISSING;
    }
    slot.active = None;
    OK
}

unsafe extern "C" fn remove(ctx: usize, h: Handle) -> i32 {
    let mut slots = unsafe { client(ctx) }.slots.lock().unwrap();
    match slots.slot(h).and_then(|s| s.active.take()) {
        Some(_) => OK,
        None => MISSING,
    }
}

unsafe extern "C" fn subscribe(
    ctx: usize,
    name: View,
    f: Option<Event>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    let (Some(name), Some(f), Some(out)) = (unsafe { name.text(128) }, f, unsafe { out.as_mut() })
    else {
        return INVALID;
    };
    let Some(handle) = unsafe { client(ctx) }
        .events
        .subscribe(name, move |topic, payload| {
            f(user, View::new(topic), View::new(payload));
        })
    else {
        return INVALID;
    };
    *out = Handle {
        id: handle.id,
        generation: handle.generation,
    };
    OK
}

unsafe extern "C" fn unsubscribe(ctx: usize, h: Handle) -> i32 {
    if unsafe { client(ctx) }.events.unsubscribe(events::Handle {
        id: h.id,
        generation: h.generation,
    }) {
        OK
    } else {
        MISSING
    }
}

unsafe extern "C" fn emit(ctx: usize, name: View, payload: View, flags: u32) -> i32 {
    let (Some(name), Some(payload)) = (unsafe { name.text(128) }, unsafe { payload.text(32768) })
    else {
        return INVALID;
    };
    match unsafe { client(ctx) }.events.emit(name, payload, flags) {
        Ok(()) => OK,
        Err(events::EmitError::Invalid) => INVALID,
        Err(events::EmitError::Unavailable) => UNAVAILABLE,
    }
}

unsafe extern "C" fn query(_: usize, name: View, present: *mut i32) -> i32 {
    let (Some(name), Some(present)) = (unsafe { name.text(128) }, unsafe { present.as_mut() })
    else {
        return INVALID;
    };
    *present = i32::from(matches!(
        name,
        "natives"
            | "script_tick"
            | "target_image"
            | "keyboard"
            | "events"
            | "overlay_draw"
            | "fibers"
            | "ui"
    ));
    OK
}

unsafe extern "C" fn target(ctx: usize, image: *mut Image) -> i32 {
    if image.is_null() || unsafe { (*image).size } < size_of::<Image>() as u32 {
        return INVALID;
    }
    let c = unsafe { client(ctx) };
    let build = if c.timestamp == DEFAULT_TIMESTAMP && c.image_size == DEFAULT_IMAGE_SIZE {
        View::new("1.0.2.1")
    } else {
        View::new("")
    };
    unsafe {
        image.write(Image {
            size: size_of::<Image>() as u32,
            timestamp: c.timestamp,
            base: c.base,
            length: c.image_size as usize,
            build,
        })
    };
    OK
}

unsafe extern "C" fn invoke(_: usize, hash: u64, call: *mut Call) -> i32 {
    if call.is_null() || unsafe { (*call).size } < size_of::<Call>() as u32 {
        return INVALID;
    }
    let call = unsafe { &mut *call };
    if call.count > 32 || call.flags != 0 || hash == 0 {
        return INVALID;
    }
    if !natives::in_tick() {
        return UNAVAILABLE;
    }
    let args = &call.args[..call.count as usize];
    let mut pseudo_results = [0_u64; 4];
    match pseudo_natives::global().dispatch(hash, args, &mut pseudo_results) {
        Some(Ok(_)) => {
            call.results = pseudo_results;
            call.returned = 4;
            return OK;
        }
        Some(Err(status)) => return status,
        None => {}
    }
    let result = match unsafe { natives::call_checked(hash, args) } {
        Ok(res) => res,
        Err(natives::CallError::Missing) => return MISSING,
        Err(natives::CallError::Unavailable) => return UNAVAILABLE,
        Err(natives::CallError::Fault) => return INTERNAL,
    };
    call.results = result;
    call.returned = 4;
    OK
}

unsafe extern "C" fn invoke_interface(
    _: usize,
    type_id: u32,
    _method_slot: u32,
    call: *mut Call,
) -> i32 {
    if call.is_null() || unsafe { (*call).size } < size_of::<Call>() as u32 {
        return INVALID;
    }
    let call = unsafe { &*call };
    if call.count > 32 || call.flags != 0 || type_id == 0 {
        return INVALID;
    }
    if !natives::in_tick() {
        return UNAVAILABLE;
    }
    MISSING
}

unsafe extern "C" fn resolve(_: usize, name: View, hash: *mut u64) -> i32 {
    let (Some(name), Some(out)) = (unsafe { name.text(1024) }, unsafe { hash.as_mut() }) else {
        return INVALID;
    };
    if let Some(value) = pseudo_natives::resolve_pseudo(name) {
        *out = value;
        return OK;
    }
    let Some(value) = natives::lookup(name) else {
        return MISSING;
    };
    *out = value;
    OK
}

unsafe extern "C" fn menu(_: usize, out: *mut i32) -> i32 {
    let Some(out) = (unsafe { out.as_mut() }) else {
        return INVALID;
    };
    *out = i32::from(super::FOCUS.load(std::sync::atomic::Ordering::Acquire) != 0);
    OK
}

unsafe extern "C" fn register_script(
    ctx: usize,
    entry: Option<Script>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    if entry.is_none() || out.is_null() {
        return INVALID;
    }
    unsafe { client(ctx).fibers.register(ctx, entry, user, out) }
}

unsafe extern "C" fn unregister_script(ctx: usize, handle: Handle) -> i32 {
    unsafe { client(ctx) }.fibers.unregister(handle)
}

unsafe extern "C" fn register_pause_entry(
    _ctx: usize,
    _desc: *const c_void,
    _out: *mut Handle,
) -> i32 {
    UNSUPPORTED
}

unsafe extern "C" fn unregister_pause_entry(_ctx: usize, _handle: Handle) -> i32 {
    UNSUPPORTED
}

unsafe extern "C" fn set_pause_page_active(_ctx: usize, _handle: Handle, _active: i32) -> i32 {
    UNSUPPORTED
}

unsafe extern "C" fn return_to_pause_entry(_ctx: usize, _handle: Handle) -> i32 {
    UNSUPPORTED
}

impl Api {
    fn new(client: &Client) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            major: 1,
            minor: 5,
            ctx: std::ptr::from_ref(client) as usize,
            log,
            register_tick: tick,
            unregister_tick: remove,
            query,
            register_ui,
            unregister_ui,
            invoke,
            interface: invoke_interface,
            resolve,
            menu,
            target,
            subscribe,
            unsubscribe,
            emit,
            script: register_script,
            unscript: unregister_script,
            wait: fibers::wait,
            hud,
            unhud: remove,
            key,
            unkey: remove,
            pause: register_pause_entry,
            unpause: unregister_pause_entry,
            set_page: set_pause_page_active,
            return_page: return_to_pause_entry,
        }
    }
}

impl Plugin {
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn start_with_info(
        library: &Library,
        lines: mpsc::Sender<String>,
        root: &Path,
        base: usize,
        bus: Arc<Bus>,
        timestamp: u32,
        image_size: u32,
        focus_id: usize,
    ) -> Result<Self> {
        // SAFETY: these names denote the VISE SDK entry points. The loader pins
        // both this library and the borrowed host table until process termination.
        let init = unsafe { library.get::<Init>(b"vise_plugin_init\0") }?;
        let stop = unsafe { library.get::<Stop>(b"vise_plugin_shutdown\0") }
            .ok()
            .map(|f| *f);
        let client = Arc::new(Client::new(lines, base, timestamp, image_size, bus));
        // Plugins can retain the table and its context even after a failed init.
        let pinned = Arc::into_raw(client.clone());
        let api = Box::leak(Box::new(Api::new(unsafe { &*pinned })));

        struct InitCleanup<'a> {
            client: &'a Client,
            active: bool,
        }
        impl Drop for InitCleanup<'_> {
            fn drop(&mut self) {
                if self.active {
                    self.client.events.close();
                    self.client.fibers.shutdown();
                    self.client.slots.lock().unwrap().0.clear();
                }
            }
        }
        let mut cleanup = InitCleanup {
            client: &client,
            active: true,
        };

        let mut info = Info {
            size: size_of::<Info>() as u32,
            ..Info::default()
        };
        let status = unsafe { init(api, &mut info) };
        ensure!(
            status == OK,
            "VISE initialization failed with status {status}"
        );
        let scripts_dir = root.join("vise/scripts");
        let mut plugin = Self {
            abi: PluginApi::SysV { api, stop },
            client: client.clone(),
            ui: None,
            focus_id,
            held: Mutex::default(),
            captured: Mutex::default(),
            closed: std::sync::Once::new(),
        };
        cleanup.active = false;
        drop(cleanup);

        ensure!(
            info.size >= size_of::<Info>() as u32 && info.major == 1 && info.minor <= api.minor,
            "unsupported VISE ABI {}.{}",
            info.major,
            info.minor
        );
        if let Ok(watch) = unsafe { library.get::<Watch>(b"vise_luau_watch_directory\0") } {
            let dir = scripts_dir;
            for path in [root.join("vise"), dir.clone()] {
                if !path.try_exists()? {
                    std::fs::create_dir(&path)?;
                }
                ensure!(
                    path.symlink_metadata()?.is_dir(),
                    "expected a local directory at {}",
                    path.display()
                );
            }
            let path = dir.canonicalize()?;
            let directory = path
                .to_str()
                .context("VISE requires a UTF-8 scripts path")?;
            plugin.ui = unsafe { ui::Luau::bind(library, &path)? };
            let status = unsafe { watch(View::new(directory)) };
            ensure!(
                status == OK,
                "VISE could not watch {directory} (status {status})"
            );
        }
        Ok(plugin)
    }

    pub(super) fn draw(&self, surface: &Overlay) {
        if self.closed.is_completed() {
            return;
        }
        self.client.each(|user, action| match action {
            Action::Hud(f) => f(user, surface),
            Action::HudWin64(f) => win64::invoke_hud(f, user, surface),
            _ => {}
        });
        if let Some(ui) = &self.ui {
            ui.draw(surface);
            if ui.menu_open() {
                self.client.draw_ui();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn has_ui_tabs(&self) -> bool {
        self.client.has_ui_tabs()
    }

    #[cfg(test)]
    pub(super) fn ui_tab_names(&self) -> Vec<Arc<str>> {
        let mut names = Vec::new();
        self.client.each(|_, action| match action {
            Action::Ui(tab, _) | Action::UiWin64(tab, _) => names.push(tab),
            _ => {}
        });
        names
    }

    #[cfg(test)]
    pub(super) fn draw_ui(&self) {
        if self.closed.is_completed() {
            return;
        }
        self.client.draw_ui();
    }

    pub(super) fn has_shutdown_export(&self) -> bool {
        match self.abi {
            PluginApi::SysV { stop, .. } => stop.is_some(),
            PluginApi::Win64 { stop, .. } => stop.is_some(),
        }
    }

    pub(super) fn tick(&self, dt: f64) {
        if self.closed.is_completed() {
            return;
        }
        self.client.each_with_handle(|handle, user, action| match action {
            Action::Tick(f) => f(user, dt),
            Action::TickWin64(f) => {
                // SAFETY: `f` is a registered Win64 tick callback on this slot.
                match unsafe { win64::call_win64_tick_guarded(f, user, dt) } {
                    Ok(()) => {
                        let mut slots = self.client.slots.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(slot) = slots.slot(handle)
                            && slot.active.is_some()
                        {
                            slot.consecutive_faults = 0;
                        }
                    }
                    Err(sig) => {
                        let mut slots = self.client.slots.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(slot) = slots.slot(handle)
                            && slot.active.is_some()
                        {
                            slot.consecutive_faults = slot.consecutive_faults.saturating_add(1);
                            let faults = slot.consecutive_faults;
                            let quarantined = faults >= win64::WIN64_TICK_FAULT_CUTOFF;
                            if quarantined {
                                slot.active = None;
                            }
                            let addr = f as usize;
                            tracing::warn!(
                                addr = format_args!("{addr:#x}"),
                                signal = sig,
                                faults,
                                quarantined,
                                "VISE Win64 tick callback faulted"
                            );
                        }
                    }
                }
            }
            _ => {}
        });
        self.client.fibers.tick(dt);
    }

    pub(super) fn pad(&self, pad: Option<Pad>) -> u32 {
        if self.closed.is_completed() {
            return 0;
        }
        let ui_mask = if let Some(ui) = &self.ui {
            let was_open = ui.menu_open();
            let mask = ui.feed_pad(pad);
            if was_open && !ui.menu_open() && self.focus_id != 0 {
                super::focus(self.focus_id, false);
            }
            mask
        } else {
            0
        };
        ui_mask | self.blocked_pad_mask()
    }

    fn menu_open(&self) -> bool {
        self.ui.as_ref().is_some_and(ui::Luau::menu_open)
    }

    pub(super) fn blocks_mouse(&self) -> bool {
        self.menu_open()
    }

    pub(super) fn blocked_pad_mask(&self) -> u32 {
        if self.menu_open() { PAD_NAV_MASK } else { 0 }
    }

    pub(super) fn keys(&self, held: &[u8]) {
        const VK_F4: u8 = 0x73;
        const VK_INSERT: u8 = 0x2D;

        if self.closed.is_completed() {
            return;
        }
        let mut state = self.held.lock().unwrap();
        if state.as_slice() == held {
            return;
        }
        let old = std::mem::replace(&mut *state, held.to_vec());
        drop(state);
        let previous = old.as_slice();
        let modifiers = [(0xa0, 0xa1), (0xa2, 0xa3), (0xa4, 0xa5)]
            .into_iter()
            .enumerate()
            .fold(0, |bits, (i, (l, r))| {
                bits | (u32::from(held.contains(&l) || held.contains(&r)) << i)
            });
        for &vk in previous.iter().chain(held) {
            let down = held.contains(&vk);
            if previous.contains(&vk) == down {
                continue;
            }
            let mut consumed = false;
            if let Some(ui) = &self.ui {
                if down && (vk == VK_F4 || vk == VK_INSERT) {
                    let want_open = !ui.menu_open();
                    if self.focus_id == 0 || super::focus(self.focus_id, want_open) {
                        let open = ui.toggle_menu();
                        if self.focus_id != 0 && open != want_open {
                            super::focus(self.focus_id, open);
                        }
                        consumed = true;
                    }
                } else if ui.menu_open() {
                    consumed = ui.feed_key(vk, down);
                    if !ui.menu_open() && self.focus_id != 0 {
                        super::focus(self.focus_id, false);
                    }
                }
            }
            if down && consumed {
                let mut cap = self.captured.lock().unwrap_or_else(|e| e.into_inner());
                if !cap.contains(&vk) {
                    cap.push(vk);
                }
            } else if !down {
                let mut cap = self.captured.lock().unwrap_or_else(|e| e.into_inner());
                cap.retain(|&k| k != vk);
            }
            if !consumed {
                self.client.each(|user, action| match action {
                    Action::Key(f) => f(user, u32::from(vk), i32::from(down), modifiers),
                    Action::KeyWin64(f) => f(user, u32::from(vk), i32::from(down), modifiers),
                    _ => {}
                });
            }
        }
    }

    pub(super) fn captures(&self, vk: u8) -> bool {
        self.menu_open()
            || self
                .captured
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&vk)
    }

    pub(super) fn mouse(&self, buttons: u8, dx: i32, dy: i32, wheel: i32) -> bool {
        let consumed = self
            .ui
            .as_ref()
            .is_some_and(|u| u.feed_mouse(buttons, dx, dy, wheel));
        consumed || self.blocks_mouse()
    }

    pub(super) fn shutdown(&self) {
        self.closed.call_once(|| {
            if self.focus_id != 0 {
                super::focus(self.focus_id, false);
            }
            // SAFETY: delegates to the SysV or Win64 shutdown export while the image is resident.
            unsafe { self.abi.shutdown() };
            self.client.events.close();
            self.client.fibers.shutdown();
            self.client.slots.lock().unwrap().0.clear();
        });
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_boundary_keeps_the_stable_prefix_and_the_native_cell_layout() {
        assert_eq!(std::mem::offset_of!(Api, register_ui), 48);
        assert_eq!(std::mem::offset_of!(Api, invoke), 64);
        assert_eq!(std::mem::offset_of!(Api, interface), 72);
        assert_eq!(std::mem::offset_of!(Api, menu), 88);
        assert_eq!(std::mem::offset_of!(Api, subscribe), 104);
        assert_eq!(std::mem::offset_of!(Api, script), 128);
        assert_eq!(std::mem::offset_of!(Api, wait), 144);
        assert_eq!(std::mem::offset_of!(Api, pause), 184);
        assert_eq!(std::mem::offset_of!(Api, set_page), 200);
        assert_eq!(std::mem::offset_of!(Api, return_page), 208);
        assert_eq!(size_of::<Api>(), 216);
        assert_eq!(size_of::<Info>(), 56);
        assert_eq!(size_of::<Image>(), 40);
        assert_eq!(size_of::<Handle>(), 8);
        assert_eq!(size_of::<Call>(), 304);
        assert_eq!(std::mem::offset_of!(Call, results), 272);
    }

    #[test]
    fn stale_registration_cannot_remove_its_replacement() {
        extern "C" fn callback(_: usize, _: f64) {}
        let mut slots = Slots::default();
        let first = slots.insert(0, Action::Tick(callback));
        slots.slot(first).unwrap().active.take();
        let second = slots.insert(1, Action::Tick(callback));
        assert!(slots.slot(first).is_none());
        assert_eq!(slots.slot(second).unwrap().active.as_ref().unwrap().0, 1);
    }

    #[test]
    fn events_obey_tick_boundaries_and_sender_exclusion() {
        extern "C" fn receive(user: usize, _: View, payload: View) {
            // SAFETY: the two vectors live through synchronous dispatch.
            let seen = unsafe { &mut *(user as *mut Vec<String>) };
            seen.push(unsafe { payload.text(32) }.unwrap().to_owned());
        }
        let bus = Arc::new(Bus::default());
        let mut hits = [Vec::<String>::new(), Vec::new()];
        let clients = hits
            .iter_mut()
            .map(|seen| {
                let client = Arc::new(Client::new(
                    mpsc::channel().0,
                    0,
                    DEFAULT_TIMESTAMP,
                    DEFAULT_IMAGE_SIZE,
                    bus.clone(),
                ));
                let api = Api::new(&client);
                let mut handle = Handle::default();
                assert_eq!(
                    unsafe {
                        (api.subscribe)(
                            api.ctx,
                            View::new("*"),
                            Some(receive),
                            std::ptr::from_mut(seen) as usize,
                            &mut handle,
                        )
                    },
                    OK
                );
                client
            })
            .collect::<Vec<_>>();
        let sender = Api::new(&clients[0]);
        let post = |value, flags| unsafe {
            (sender.emit)(sender.ctx, View::new("test"), View::new(value), flags)
        };
        assert_eq!(post("{", 0), INVALID);
        assert_eq!(post("1", 0), OK);
        assert!(hits.iter().all(Vec::is_empty));
        natives::during_tick(|| {
            bus.drain();
            assert_eq!(post("2", 2), OK);
            assert_eq!(post("3", 1), OK);
            assert_eq!(hits[0], ["1"]);
            assert_eq!(hits[1], ["1", "2"]);
            bus.drain();
            assert_eq!(hits[0], ["1", "3"]);
            assert_eq!(hits[1], ["1", "2", "3"]);
        });
    }

    #[test]
    fn native_and_interface_calls_validate_envelopes_and_tick_discipline() {
        let valid = || Call {
            size: size_of::<Call>() as u32,
            count: 0,
            returned: 0,
            flags: 0,
            args: [0; 32],
            results: [0; 4],
        };
        let mut call = valid();
        assert_eq!(unsafe { invoke(0, 1, &mut call) }, UNAVAILABLE);
        assert_eq!(unsafe { invoke_interface(0, 1, 0, &mut call) }, UNAVAILABLE);
        assert_eq!(unsafe { invoke(0, 1, std::ptr::null_mut()) }, INVALID);
        assert_eq!(
            unsafe { invoke_interface(0, 1, 0, std::ptr::null_mut()) },
            INVALID
        );

        let invalid_cases = [
            ("truncated_size", 0, 1, 303, 0, 0),
            ("excess_args", 1, 1, 304, 33, 0),
            ("nonzero_flags", 1, 1, 304, 0, 1),
            ("zero_id", 0, 0, 304, 0, 0),
        ];
        for (name, hash, type_id, size, count, flags) in invalid_cases {
            let mut c = Call {
                size,
                count,
                flags,
                ..valid()
            };
            if hash == 0 || size < 304 || count > 32 || flags != 0 {
                assert_eq!(unsafe { invoke(0, hash, &mut c) }, INVALID, "invoke {name}");
            }
            if type_id == 0 || size < 304 || count > 32 || flags != 0 {
                assert_eq!(
                    unsafe { invoke_interface(0, type_id, 7, &mut c) },
                    INVALID,
                    "interface {name}"
                );
            }
        }

        natives::during_tick(|| {
            let mut c = valid();
            assert_eq!(unsafe { invoke_interface(0, 1, 0, &mut c) }, MISSING);
            assert_eq!(unsafe { invoke_interface(0, 0, 0, &mut c) }, INVALID);
        });
    }

    #[test]
    fn capabilities_and_target_image_reflect_host_configuration() {
        let mut present = -1;
        for cap in [
            "natives",
            "script_tick",
            "target_image",
            "keyboard",
            "events",
            "overlay_draw",
            "fibers",
            "ui",
        ] {
            assert_eq!(
                unsafe { query(0, View::new(cap), &mut present) },
                OK,
                "{cap}"
            );
            assert_eq!(present, 1, "{cap}");
        }
        for unsupported in [
            "",
            "unknown",
            "unknown_cap",
            "pause_menu",
            "gameui",
            "spawn_intercept",
        ] {
            assert_eq!(
                unsafe { query(0, View::new(unsupported), &mut present) },
                OK
            );
            assert_eq!(present, 0, "{unsupported}");
        }
        let oversized = "c".repeat(129);
        assert_eq!(
            unsafe { query(0, View::new(&oversized), &mut present) },
            INVALID
        );
        assert_eq!(
            unsafe { query(0, View::new("natives"), std::ptr::null_mut()) },
            INVALID
        );

        let bus = Arc::new(Bus::default());
        let custom = Arc::new(Client::new(
            mpsc::channel().0,
            0x1400_0000,
            0x1234_5678,
            0x00ab_c000,
            bus.clone(),
        ));
        let api = Api::new(&custom);
        assert_eq!(
            unsafe { (api.target)(api.ctx, std::ptr::null_mut()) },
            INVALID
        );
        let mut img = Image {
            size: size_of::<Image>() as u32 - 1,
            timestamp: 0,
            base: 0,
            length: 0,
            build: View::default(),
        };
        assert_eq!(unsafe { (api.target)(api.ctx, &mut img) }, INVALID);

        img.size = size_of::<Image>() as u32;
        assert_eq!(unsafe { (api.target)(api.ctx, &mut img) }, OK);
        assert_eq!(img.timestamp, 0x1234_5678);
        assert_eq!(img.base, 0x1400_0000);
        assert_eq!(img.length, 0x00ab_c000);
        assert_eq!(unsafe { img.build.text(32) }, Some(""));

        let default_client = Arc::new(Client::new(
            mpsc::channel().0,
            0x1800_0000,
            DEFAULT_TIMESTAMP,
            DEFAULT_IMAGE_SIZE,
            bus,
        ));
        let default_api = Api::new(&default_client);
        assert_eq!(
            unsafe { (default_api.target)(default_api.ctx, &mut img) },
            OK
        );
        assert_eq!(img.timestamp, DEFAULT_TIMESTAMP);
        assert_eq!(img.length, DEFAULT_IMAGE_SIZE as usize);
        assert_eq!(unsafe { img.build.text(32) }, Some("1.0.2.1"));
    }

    #[test]
    fn ui_tabs_validate_names_and_dispatch_only_active_ui_slots() {
        extern "C" fn draw_tab(user: usize) {
            // SAFETY: `drawn` lives through synchronous UI dispatch.
            let drawn = unsafe { &mut *(user as *mut Vec<usize>) };
            drawn.push(drawn.len() + 1);
        }
        extern "C" fn noop_tick(_: usize, _: f64) {}

        let bus = Arc::new(Bus::default());
        let client = Arc::new(Client::new(
            mpsc::channel().0,
            0,
            DEFAULT_TIMESTAMP,
            DEFAULT_IMAGE_SIZE,
            bus,
        ));
        let api = Api::new(&client);
        let mut handle = Handle::default();
        let long_name = "t".repeat(129);
        let bad_utf8 = [0xff_u8];

        let bad_names = [
            View::new(""),
            View::new(&long_name),
            View::new("tab\0hidden"),
            View {
                data: std::ptr::null(),
                len: 3,
            },
            View {
                data: bad_utf8.as_ptr(),
                len: 1,
            },
        ];
        for bad in bad_names {
            assert_eq!(
                unsafe { (api.register_ui)(api.ctx, bad, Some(draw_tab), 0, &mut handle) },
                INVALID
            );
        }
        assert_eq!(
            unsafe { (api.register_ui)(api.ctx, View::new("Main"), None, 0, &mut handle) },
            INVALID
        );
        assert_eq!(
            unsafe {
                (api.register_ui)(
                    api.ctx,
                    View::new("Main"),
                    Some(draw_tab),
                    0,
                    std::ptr::null_mut(),
                )
            },
            INVALID
        );
        assert!(!client.has_ui_tabs());

        let mut tick_handle = Handle::default();
        assert_eq!(
            unsafe { (api.register_tick)(api.ctx, Some(noop_tick), 0, &mut tick_handle) },
            OK
        );
        assert!(!client.has_ui_tabs());
        assert_eq!(
            unsafe { (api.unregister_ui)(api.ctx, tick_handle) },
            MISSING
        );

        let mut drawn = Vec::<usize>::new();
        let user = std::ptr::from_mut(&mut drawn) as usize;
        let max_tab = "u".repeat(128);
        let mut ui_first = Handle::default();
        let mut ui_second = Handle::default();
        assert_eq!(
            unsafe {
                (api.register_ui)(
                    api.ctx,
                    View::new(&max_tab),
                    Some(draw_tab),
                    user,
                    &mut ui_first,
                )
            },
            OK
        );
        assert_eq!(
            unsafe {
                (api.register_ui)(
                    api.ctx,
                    View::new("Debug"),
                    Some(draw_tab),
                    user,
                    &mut ui_second,
                )
            },
            OK
        );
        assert!(client.has_ui_tabs());

        let mut names = Vec::new();
        client.each_ui_tab(|tab, _, _| names.push(tab.to_owned()));
        assert_eq!(names, [max_tab, "Debug".to_owned()]);

        client.draw_ui();
        assert_eq!(drawn, [1, 2]);

        assert_eq!(unsafe { (api.unregister_ui)(api.ctx, ui_first) }, OK);
        assert_eq!(unsafe { (api.unregister_ui)(api.ctx, ui_first) }, MISSING);
        assert!(client.has_ui_tabs());
        assert_eq!(unsafe { (api.unregister_ui)(api.ctx, ui_second) }, OK);
        assert!(!client.has_ui_tabs());
        assert_eq!(unsafe { (api.unregister_tick)(api.ctx, tick_handle) }, OK);
    }

    #[test]
    fn host_api_table_wires_script_fibers_and_pause_stubs() {
        struct FiberState {
            ctx: usize,
            wait: extern "C" fn(usize, f64) -> i32,
            hits: u32,
        }
        extern "C" fn fiber_entry(user: usize) {
            // SAFETY: `state` outlives synchronous fiber ticks.
            let state = unsafe { &mut *(user as *mut FiberState) };
            state.hits += 1;
            assert_eq!((state.wait)(state.ctx, 0.0), OK);
            state.hits += 1;
        }

        let bus = Arc::new(Bus::default());
        let client = Arc::new(Client::new(
            mpsc::channel().0,
            0,
            DEFAULT_TIMESTAMP,
            DEFAULT_IMAGE_SIZE,
            bus,
        ));
        let api = Api::new(&client);

        let mut fiber_state = FiberState {
            ctx: api.ctx,
            wait: api.wait,
            hits: 0,
        };
        let mut script_handle = Handle::default();
        assert_eq!(
            unsafe {
                (api.script)(
                    api.ctx,
                    Some(fiber_entry),
                    std::ptr::from_mut(&mut fiber_state) as usize,
                    &mut script_handle,
                )
            },
            OK
        );
        client.fibers.tick(0.016);
        assert_eq!(fiber_state.hits, 1);
        client.fibers.tick(0.016);
        assert_eq!(fiber_state.hits, 2);
        assert_eq!(unsafe { (api.unscript)(api.ctx, script_handle) }, MISSING);

        let mut pause_handle = Handle::default();
        assert_eq!(
            unsafe { (api.pause)(api.ctx, std::ptr::null(), &mut pause_handle) },
            UNSUPPORTED
        );
        assert_eq!(unsafe { (api.set_page)(api.ctx, pause_handle, 1) }, UNSUPPORTED);
        assert_eq!(unsafe { (api.return_page)(api.ctx, pause_handle) }, UNSUPPORTED);
        assert_eq!(unsafe { (api.unpause)(api.ctx, pause_handle) }, UNSUPPORTED);
    }

    #[test]
    fn resolve_and_invoke_dispatch_pseudo_natives_before_title_registry() {
        let mut set_hash = 0_u64;
        let mut get_hash = 0_u64;
        let mut clear_hash = 0_u64;
        assert_eq!(
            unsafe { resolve(0, View::new("VISE::_SET_TEXT_LABEL"), &mut set_hash) },
            OK
        );
        assert_eq!(
            unsafe { resolve(0, View::new("VISE::_GET_TEXT_LABEL"), &mut get_hash) },
            OK
        );
        assert_eq!(
            unsafe { resolve(0, View::new("VISE::_CLEAR_TEXT_LABEL"), &mut clear_hash) },
            OK
        );
        assert!(pseudo_natives::is_pseudo(set_hash));

        let label = 0x7777_8888_u32;
        let text = std::ffi::CString::new("ViseRoute").unwrap();
        let mut buf = [0_u8; 32];

        natives::during_tick(|| {
            let mut call = Call {
                size: size_of::<Call>() as u32,
                count: 2,
                returned: 0,
                flags: 0,
                args: [0; 32],
                results: [0; 4],
            };
            call.args[0] = u64::from(label);
            call.args[1] = text.as_ptr() as usize as u64;
            assert_eq!(unsafe { invoke(0, set_hash, &mut call) }, OK);
            assert_eq!(call.results[0], 1);

            call.count = 3;
            call.args[0] = u64::from(label);
            call.args[1] = buf.as_mut_ptr() as usize as u64;
            call.args[2] = buf.len() as u64;
            assert_eq!(unsafe { invoke(0, get_hash, &mut call) }, OK);
            assert_eq!(call.results[0], 9);
            assert_eq!(&buf[..10], b"ViseRoute\0");

            call.count = 1;
            call.args[0] = u64::from(label);
            assert_eq!(unsafe { invoke(0, clear_hash, &mut call) }, OK);
            assert_eq!(call.results[0], 1);
        });
    }
}
