//! `include/pengvin_mod.h` against the Rust ABI. The Rust side of every assertion comes from the
//! compiler (`offset_of!`, `size_of`, `type_name`), so a struct, field, function pointer or entry
//! signature that changes on one side only fails here; a C compiler checks the C side.
//!
//! Field types are compared with `__builtin_types_compatible_p`, which also tells the Win64
//! (`ms_abi`) callbacks from System V ones. Rust's `type_name` output is not promised stable
//! between compiler versions; the toolchain is pinned, and a format it cannot read fails loudly.

use std::any::type_name;
use std::fmt::Write as _;
use std::io::Write as _;
use std::mem::offset_of;
use std::process::{Command, Stdio};

use crate::hooks::{HookEx, RegsEx};
use crate::hud::{Align, Canvas, Colour, Font, MeshVertex, Overlay, Panel, Text, Utf8};
use crate::session::*;
use crate::{Callbacks, Hook, Host, Install, Regs};

struct Field {
    c: &'static str,
    offset: usize,
    rust: &'static str,
}

struct Layout {
    c: &'static str,
    size: usize,
    align: usize,
    fields: Vec<Field>,
}

fn field_type<S, T>(_: impl Fn(&S) -> &T) -> &'static str {
    type_name::<T>()
}

/// `Rust as "CName" { field, field as c_field, ... }`; C field names default to Rust's.
macro_rules! layout {
    ($rust:ty as $c:literal { $($field:tt $(as $cname:ident)?),* $(,)? }) => {
        Layout {
            c: $c,
            size: size_of::<$rust>(),
            align: align_of::<$rust>(),
            fields: vec![$(Field {
                c: layout!(@name $field $($cname)?),
                offset: offset_of!($rust, $field),
                rust: field_type(|s: &$rust| &s.$field),
            }),*],
        }
    };
    (@name $field:tt $cname:ident) => { stringify!($cname) };
    (@name $field:tt) => { stringify!($field) };
}

fn layouts() -> Vec<Layout> {
    vec![
        layout!(Host as "PengvinHost" { base, image_size, timestamp, context, read, log, show }),
        layout!(Callbacks as "PengvinCallbacks" { reload, keys, captures, pad, wheel }),
        layout!(Regs as "PengvinRegs" { r11, r10, r9, r8, rdx, rcx, rax, flags, ret }),
        layout!(Hook as "PengvinHook" { before, gate, call_target, skippable }),
        layout!(Install as "PengvinInstall" { context, stage, stage_ex }),
        layout!(RegsEx as "PengvinRegsEx" {
            xmm, rsp, r15, r14, r13, r12, rbp, rdi, rsi, rbx,
            r11, r10, r9, r8, rdx, rcx, rax, flags, ret,
        }),
        layout!(HookEx as "PengvinHookEx" { size, before, after, gate, call_target, skippable }),
        layout!(Colour as "PengvinColour" { 0 as r, 1 as g, 2 as b, 3 as a }),
        layout!(Text as "PengvinText" { x, baseline, font, align, colour, width }),
        layout!(Canvas as "PengvinCanvas" { scale, caps, context, rect, line, text }),
        layout!(Panel as "PengvinPanel" { x, y, width, height, ground, draw }),
        layout!(Utf8 as "PengvinUtf8" { data, len }),
        layout!(MeshVertex as "PengvinMeshVertex" { x, y, u, v, r, g, b, a }),
        layout!(Overlay as "PengvinOverlay" {
            size, ctx, width, height, rect, outline, line, text, measure, image, push_clip,
            pop_clip, canvas_create, canvas_update, canvas_draw, canvas_destroy, image_add,
            image_release, image_load_memory, image_draw_memory, image_release_memory,
            canvas_update_rect, canvas_draw_add, circle, triangle, rect_gradient, draw_mesh,
        }),
        layout!(Session as "PengvinSession" {
            size, major, minor, host, resolve, invoke, focus, audio, data_dir, events, streams,
            apu, natives_ext, fibers, input_ext, draw2d, host_ext, hooks_ext, input_v25,
            audio_v25, draw2d_v25, world_ext, file_hooks,
        }),
        layout!(Listeners as "PengvinListeners" {
            size, input, tick, shutdown, gamepad, mouse, overlay, gamepad_mut,
        }),
        layout!(Pad as "PengvinPad" {
            buttons, left_trigger, right_trigger, left_x, left_y, right_x, right_y,
        }),
        layout!(Audio as "PengvinAudio" { ctx, play_file, play_pcm, volume, stop }),
        layout!(Events as "PengvinEvents" { ctx, subscribe, unsubscribe, emit }),
        layout!(Streams as "PengvinStreams" { ctx, open, write, queued, volume, close }),
        layout!(ApuTap as "PengvinApuTap" {
            ctx, register as register_tap, unregister as unregister_tap,
        }),
        layout!(NativesExt as "PengvinNativesExt" { exists, invoke16, script_thread }),
        layout!(Fibers as "PengvinFibers" { ctx, spawn, cancel, wait }),
        layout!(InputExt as "PengvinInputExt" {
            ctx, block_input, pad_state, in_view, subscribe_key_edges, unsubscribe_key_edges,
        }),
        layout!(Draw2d as "PengvinDraw2d" {
            ctx, rect, text, create_texture, draw_image, notify,
        }),
        layout!(HostExt as "PengvinHostExt" {
            write, is_readable, call_win64, find_pattern, title_tls_block, win32_tid,
        }),
        layout!(HooksExt as "PengvinHooksExt" {
            trampoline_for, alloc_near_stub, runtime_hook, runtime_unhook,
        }),
        layout!(InputV25 as "PengvinInputV25" {
            ctx, block_key, subscribe_key_edges_ex, set_want_text, drain_typed, pointer_abs,
            set_cursor_visible, inject_key, pad_vendor,
        }),
        layout!(AudioV25 as "PengvinAudioV25" {
            ctx, stream_pause, stream_flush, clip_play_file_slot, clip_play_pcm_slot,
            clip_volume_slot, clip_stop_slot, clip_is_playing_slot, spatial_set_listener,
            spatial_play_at, spatial_move_voice, spatial_set_volume, spatial_set_filter,
            spatial_stop_voice, spatial_is_playing,
        }),
        layout!(Draw2dV25 as "PengvinDraw2dV25" {
            ctx, notify_for, create_texture_memory, release_texture, draw_image_add, line, circle,
        }),
        layout!(PreUpscaleFrame as "PengvinPreUpscaleFrame" {
            size, device, physical_device, get_device_proc_addr, cmd, color_image, color_width,
            color_height, depth_image, motion_image, output_image,
        }),
        layout!(WorldExt as "PengvinWorldExt" {
            ctx, register_script_start_filter, unregister_script_start_filter, set_bare_content,
            register_command, unregister_command, register_farewell, unregister_farewell,
            world_get_all, entity_ptr, vfs_register_override, vfs_unregister_override,
            register_pre_upscale, unregister_pre_upscale,
        }),
        layout!(FileHooks as "PengvinFileHooks" { ctx, watch, unwatch }),
        layout!(FileWatcher as "PengvinFileWatcher" {
            size, on_open, on_close, before_read, after_read,
        }),
        layout!(ReadInfo as "PengvinReadInfo" {
            size, path_kind, compression, offset, source_size, destination_size, destination,
            name, name_len,
        }),
        layout!(ReadPlan as "PengvinReadPlan" { kind, len, cookie }),
    ]
}

fn constants() -> Vec<(&'static str, u64)> {
    macro_rules! values {
        ($($c:ident = $rust:expr),* $(,)?) => { vec![$((stringify!($c), $rust as u64)),*] };
    }
    values![
        PENGVIN_EVENT_DEFERRED = EVENT_DEFERRED,
        PENGVIN_EVENT_EXCLUDE_SELF = EVENT_EXCLUDE_SELF,
        PENGVIN_BLOCK_KEYBOARD = BLOCK_KEYBOARD,
        PENGVIN_BLOCK_PAD_NAV = BLOCK_PAD_NAV,
        PENGVIN_BLOCK_ALL_PAD = BLOCK_ALL_PAD,
        PENGVIN_BLOCK_MOUSE = BLOCK_MOUSE,
        PENGVIN_VK_GAMEPAD_A = VK_GAMEPAD_A,
        PENGVIN_VK_GAMEPAD_B = VK_GAMEPAD_B,
        PENGVIN_VK_GAMEPAD_X = VK_GAMEPAD_X,
        PENGVIN_VK_GAMEPAD_Y = VK_GAMEPAD_Y,
        PENGVIN_VK_GAMEPAD_RIGHT_SHOULDER = VK_GAMEPAD_RIGHT_SHOULDER,
        PENGVIN_VK_GAMEPAD_LEFT_SHOULDER = VK_GAMEPAD_LEFT_SHOULDER,
        PENGVIN_VK_GAMEPAD_LEFT_TRIGGER = VK_GAMEPAD_LEFT_TRIGGER,
        PENGVIN_VK_GAMEPAD_RIGHT_TRIGGER = VK_GAMEPAD_RIGHT_TRIGGER,
        PENGVIN_VK_GAMEPAD_DPAD_UP = VK_GAMEPAD_DPAD_UP,
        PENGVIN_VK_GAMEPAD_DPAD_DOWN = VK_GAMEPAD_DPAD_DOWN,
        PENGVIN_VK_GAMEPAD_DPAD_LEFT = VK_GAMEPAD_DPAD_LEFT,
        PENGVIN_VK_GAMEPAD_DPAD_RIGHT = VK_GAMEPAD_DPAD_RIGHT,
        PENGVIN_VK_GAMEPAD_MENU = VK_GAMEPAD_MENU,
        PENGVIN_VK_GAMEPAD_VIEW = VK_GAMEPAD_VIEW,
        PENGVIN_VK_GAMEPAD_LEFT_THUMBSTICK_BUTTON = VK_GAMEPAD_LEFT_THUMBSTICK_BUTTON,
        PENGVIN_VK_GAMEPAD_RIGHT_THUMBSTICK_BUTTON = VK_GAMEPAD_RIGHT_THUMBSTICK_BUTTON,
        PENGVIN_PLAN_AS_USUAL = PLAN_AS_USUAL,
        PENGVIN_PLAN_PREFIX = PLAN_PREFIX,
        PENGVIN_PLAN_SKIP = PLAN_SKIP,
        PENGVIN_PATH_DSTORAGE = PATH_DSTORAGE,
        PENGVIN_PATH_READFILE = PATH_READFILE,
        PENGVIN_COMPRESSION_ZLIB = COMPRESSION_ZLIB,
        PENGVIN_COMPRESSION_BCPACK = COMPRESSION_BCPACK,
        PENGVIN_FILE_WATCHER_SIZE_V2_6 = FileWatcher::SIZE_V2_6,
        PENGVIN_FONT_LABEL = Font::Label,
        PENGVIN_FONT_VALUE = Font::Value,
        PENGVIN_FONT_HEADING = Font::Heading,
        PENGVIN_ALIGN_LEFT = Align::Left,
        PENGVIN_ALIGN_CENTER = Align::Center,
        PENGVIN_ALIGN_RIGHT = Align::Right,
        PENGVIN_PAD_GENERIC = PadVendor::Generic,
        PENGVIN_PAD_XBOX = PadVendor::Xbox,
        PENGVIN_PAD_PLAYSTATION = PadVendor::PlayStation,
        PENGVIN_PAD_SWITCH = PadVendor::Switch,
    ]
}

/// A Rust `type_name` as a C type name, built with `__typeof__` so that no declarator nesting
/// is needed: `*const [f32; 4]` is `__typeof__(const __typeof__(__typeof__(float)[4]) *)`.
fn c_type(rust: &str) -> String {
    let mut rest = rust;
    let c = parse(&mut rest);
    assert!(rest.is_empty(), "unread {rest:?} in {rust:?}");
    c
}

fn eat(rest: &mut &str, token: &str) -> bool {
    rest.strip_prefix(token).map(|tail| *rest = tail).is_some()
}

fn parse(rest: &mut &str) -> String {
    if eat(rest, "for<") {
        let end = rest.find("> ").expect("end of for<>");
        *rest = &rest[end + 2..];
    }
    if eat(rest, "*const ") {
        return format!("__typeof__(const __typeof__({}) *)", parse(rest));
    }
    if eat(rest, "*mut ") {
        return format!("__typeof__(__typeof__({}) *)", parse(rest));
    }
    if eat(rest, "&") {
        if eat(rest, "'") {
            let end = rest.find(' ').expect("end of a lifetime");
            *rest = &rest[end + 1..];
        }
        let constant = !eat(rest, "mut ");
        let qualifier = if constant { "const " } else { "" };
        return format!("__typeof__({qualifier}__typeof__({}) *)", parse(rest));
    }
    if eat(rest, "[") {
        let element = parse(rest);
        assert!(eat(rest, "; "), "array length in {rest:?}");
        let end = rest.find(']').expect("end of an array");
        let len = &rest[..end];
        *rest = &rest[end + 1..];
        return format!("__typeof__(__typeof__({element})[{len}])");
    }
    eat(rest, "unsafe ");
    if eat(rest, "extern \"") {
        let end = rest.find('"').expect("end of an ABI");
        let attribute = match &rest[..end] {
            "C" | "system" => "",
            "win64" => "__attribute__((ms_abi)) ",
            abi => panic!("no C calling convention for extern {abi:?}"),
        };
        *rest = &rest[end + 1..];
        assert!(eat(rest, " fn("), "fn( in {rest:?}");
        let mut params = Vec::new();
        while !eat(rest, ")") {
            params.push(format!("__typeof__({})", parse(rest)));
            eat(rest, ", ");
        }
        let ret = if eat(rest, " -> ") {
            format!("__typeof__({})", parse(rest))
        } else {
            "void".to_owned()
        };
        let params = if params.is_empty() {
            "void".to_owned()
        } else {
            params.join(", ")
        };
        return format!("__typeof__({ret} ({attribute}*)({params}))");
    }
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(rest.len());
    let path = &rest[..end];
    *rest = &rest[end..];
    if eat(rest, "<") {
        assert!(path.ends_with("::Option"), "generic {path} in a C ABI");
        let inner = parse(rest);
        assert!(eat(rest, ">"), "end of Option<> in {rest:?}");
        return inner;
    }
    let name = path.rsplit("::").next().unwrap_or(path);
    match name {
        "u8" | "Font" | "Align" | "PadVendor" => "uint8_t".to_owned(),
        "u16" => "uint16_t".to_owned(),
        "u32" => "uint32_t".to_owned(),
        "u64" => "uint64_t".to_owned(),
        "usize" => "uintptr_t".to_owned(),
        "i8" => "char".to_owned(),
        "i32" => "int32_t".to_owned(),
        "i64" => "int64_t".to_owned(),
        "f32" => "float".to_owned(),
        "f64" => "double".to_owned(),
        "bool" => "bool".to_owned(),
        "c_void" => "void".to_owned(),
        _ => format!("Pengvin{name}"),
    }
}

fn assertions() -> String {
    let mut c =
        String::from("#include \"pengvin_mod.h\"\n#define SAME __builtin_types_compatible_p\n");
    for layout in layouts() {
        let s = layout.c;
        writeln!(
            c,
            "_Static_assert(sizeof({s}) == {}, \"{s} size\");",
            layout.size
        )
        .unwrap();
        writeln!(
            c,
            "_Static_assert(_Alignof({s}) == {}, \"{s} align\");",
            layout.align
        )
        .unwrap();
        for field in layout.fields {
            let (f, offset, ty) = (field.c, field.offset, c_type(field.rust));
            writeln!(
                c,
                "_Static_assert(offsetof({s}, {f}) == {offset}, \"{s}.{f} offset\");"
            )
            .unwrap();
            writeln!(
                c,
                "_Static_assert(SAME(__typeof__((({s} *)0)->{f}), {ty}), \"{s}.{f} type\");"
            )
            .unwrap();
        }
    }
    for (name, value) in constants() {
        writeln!(c, "_Static_assert({name} == {value}u, \"{name}\");").unwrap();
    }
    for (entry, typedef, rust) in [
        ("pengvin_mod_v1", "PengvinModV1", type_name::<crate::Init>()),
        (
            "pengvin_mod_v2",
            "PengvinModV2",
            type_name::<crate::session::Init>(),
        ),
    ] {
        let ty = c_type(rust);
        writeln!(c, "_Static_assert(SAME({typedef}, {ty}), \"{typedef}\");").unwrap();
        writeln!(
            c,
            "_Static_assert(SAME(__typeof__(&{entry}), {ty}), \"{entry}\");"
        )
        .unwrap();
    }
    c
}

#[test]
fn c_header_matches_the_rust_abi() {
    let include = concat!(env!("CARGO_MANIFEST_DIR"), "/include");
    let mut cc = Command::new("cc")
        .args([
            "-std=c11",
            "-fsyntax-only",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
            include,
        ])
        .args(["-x", "c", "-"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("a C compiler as cc");
    cc.stdin
        .take()
        .unwrap()
        .write_all(assertions().as_bytes())
        .unwrap();
    let out = cc.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "include/pengvin_mod.h disagrees with the Rust ABI:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
