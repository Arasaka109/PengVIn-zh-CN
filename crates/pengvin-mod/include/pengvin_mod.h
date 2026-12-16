/* SPDX-License-Identifier: GPL-3.0-or-later
 *
 * pengvin_mod.h: the pengvin-mod ABI (crates/pengvin-mod) for C and C++ mods.
 *
 * A mod is a trusted Linux x86-64 shared library. It exports pengvin_mod_v2 (the session ABI)
 * or pengvin_mod_v1; the host prefers v2 when both are exported. Each struct and function
 * pointer here matches its Rust definition field for field: the Rust doc comments in
 * crates/pengvin-mod/src/{lib,hooks,hud,session}.rs are the contract, and the crate's tests fail
 * when this file and the Rust types disagree.
 *
 * Rules that apply everywhere: never let a C++ exception or a longjmp leave a callback. The host
 * lends the session, the ini path and every pointer argument for the duration of the call only;
 * copy what you keep. The function tables themselves stay valid for the process. A host older
 * than this header hands a shorter session: test a table with PENGVIN_HAS before using it.
 */
#ifndef PENGVIN_MOD_H
#define PENGVIN_MOD_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PENGVIN_MOD_EXPORT __attribute__((visibility("default")))
/* Win64 callbacks run on the title's stack with the title's calling convention. */
#define PENGVIN_WIN64 __attribute__((ms_abi))

/* True when the host's session is long enough to hold `table`. */
#define PENGVIN_HAS(session, table) \
    ((session)->size >= offsetof(PengvinSession, table) + sizeof((session)->table))

typedef struct PengvinSession PengvinSession;
typedef struct PengvinCanvas PengvinCanvas;
typedef struct PengvinOverlay PengvinOverlay;

/* ---- HUD panel (hud.rs) ---- */

typedef struct PengvinColour {
    uint8_t r, g, b, a;
} PengvinColour;

typedef uint8_t PengvinFont;
enum { PENGVIN_FONT_LABEL = 0, PENGVIN_FONT_VALUE = 1, PENGVIN_FONT_HEADING = 2 };

typedef uint8_t PengvinAlign;
enum { PENGVIN_ALIGN_LEFT = 0, PENGVIN_ALIGN_CENTER = 1, PENGVIN_ALIGN_RIGHT = 2 };

typedef struct PengvinText {
    int32_t x;
    int32_t baseline;
    PengvinFont font;
    PengvinAlign align;
    PengvinColour colour;
    /* Zero measures only. Positive values fit the line to this many pixels. */
    int32_t width;
} PengvinText;

typedef void (*PengvinRect)(void *context, int32_t x, int32_t y, int32_t w, int32_t h,
                            PengvinColour colour);
typedef void (*PengvinLine)(void *context, int32_t x0, int32_t y0, int32_t x1, int32_t y1,
                            int32_t thickness, PengvinColour colour);
typedef int32_t (*PengvinDrawText)(void *context, const uint8_t *text, size_t len,
                                   PengvinText style);

struct PengvinCanvas {
    float scale;
    int32_t caps[3];
    void *context;
    PengvinRect rect;
    PengvinLine line;
    PengvinDrawText text;
};

/* One opaque panel per mod, in HUD units (pixels at 1080p). */
typedef struct PengvinPanel {
    uint32_t x, y, width, height;
    PengvinColour ground;
    void (*draw)(PengvinCanvas *canvas);
} PengvinPanel;

/* Borrowed UTF-8, no trailing NUL required. */
typedef struct PengvinUtf8 {
    const uint8_t *data;
    size_t len;
} PengvinUtf8;

typedef struct PengvinMeshVertex {
    float x, y, u, v, r, g, b, a;
} PengvinMeshVertex;

typedef void (*PengvinShape)(uintptr_t ctx, float, float, float, float, float, float, float,
                             float, float);
typedef void (*PengvinOutline)(uintptr_t ctx, float, float, float, float, float, float, float,
                               float, float, float);

/* Lent to the overlay listener for the call only. Output pixels, straight RGBA in 0..1. */
struct PengvinOverlay {
    uint32_t size;
    uintptr_t ctx;
    float width;
    float height;
    PengvinShape rect;
    PengvinOutline outline;
    PengvinShape line;
    void (*text)(uintptr_t ctx, float x, float y, PengvinUtf8 text, float scale, float r, float g,
                 float b, float a, int32_t align);
    void (*measure)(uintptr_t ctx, PengvinUtf8 text, float scale, float *width, float *height);
    int32_t (*image)(uintptr_t ctx, PengvinUtf8 path, float x, float y, float w, float h, float r,
                     float g, float b, float a);
    void (*push_clip)(uintptr_t ctx, float x, float y, float w, float h);
    void (*pop_clip)(uintptr_t ctx);
    uint32_t (*canvas_create)(uintptr_t ctx, uint32_t width, uint32_t height);
    int32_t (*canvas_update)(uintptr_t ctx, uint32_t id, const uint8_t *rgba, size_t len,
                             uint32_t stride);
    int32_t (*canvas_draw)(uintptr_t ctx, uint32_t id, float x, float y, float w, float h, float r,
                           float g, float b, float a);
    void (*canvas_destroy)(uintptr_t ctx, uint32_t id);
    /* ABI 2.5 */
    int32_t (*image_add)(uintptr_t ctx, PengvinUtf8 path, float x, float y, float w, float h,
                         float r, float g, float b, float a);
    int32_t (*image_release)(uintptr_t ctx, PengvinUtf8 path);
    int32_t (*image_load_memory)(uintptr_t ctx, uint64_t key, const uint8_t *bytes, size_t len,
                                 uint32_t *width, uint32_t *height);
    int32_t (*image_draw_memory)(uintptr_t ctx, uint64_t key, float x, float y, float w, float h,
                                 float r, float g, float b, float a, int32_t additive);
    int32_t (*image_release_memory)(uintptr_t ctx, uint64_t key);
    int32_t (*canvas_update_rect)(uintptr_t ctx, uint32_t id, uint32_t x, uint32_t y, uint32_t w,
                                  uint32_t h, const uint8_t *rgba, size_t len, uint32_t stride);
    int32_t (*canvas_draw_add)(uintptr_t ctx, uint32_t id, float x, float y, float w, float h,
                               float r, float g, float b, float a);
    void (*circle)(uintptr_t ctx, float cx, float cy, float radius, float r, float g, float b,
                   float a, float thickness);
    void (*triangle)(uintptr_t ctx, float x0, float y0, float x1, float y1, float x2, float y2,
                     float r, float g, float b, float a);
    void (*rect_gradient)(uintptr_t ctx, float x, float y, float w, float h,
                          const float (*corners)[4]);
    void (*draw_mesh)(uintptr_t ctx, uint32_t canvas, const PengvinMeshVertex *vertices,
                      size_t vertex_count, const uint32_t *indices, size_t index_count);
};

/* ---- Host, hooks and the v1 entry (lib.rs, hooks.rs) ---- */

typedef struct PengvinHost {
    uintptr_t base;
    uint32_t image_size;
    uint32_t timestamp;
    uintptr_t context;
    /* Guarded read of title memory: (address, out, len). */
    bool (*read)(uintptr_t address, uint8_t *out, size_t len);
    void (*log)(uintptr_t context, const uint8_t *line, size_t len);
    /* NULL releases the panel. */
    void (*show)(uintptr_t context, const PengvinPanel *panel);
} PengvinHost;

typedef struct PengvinCallbacks {
    void (*reload)(void);
    void (*keys)(const uint8_t *held, size_t count);
    bool (*captures)(uint8_t vk);
    uint32_t (*pad)(uint32_t buttons, float left_trigger, float right_trigger);
    bool (*wheel)(int32_t notches);
} PengvinCallbacks;

/* Saved Win64 registers, followed on the title stack by shadow space and stack arguments. */
typedef struct PengvinRegs {
    uint64_t r11, r10, r9, r8, rdx, rcx, rax, flags, ret;
} PengvinRegs;

typedef void(PENGVIN_WIN64 *PengvinBefore)(PengvinRegs *regs);

typedef struct PengvinHook {
    PengvinBefore before;
    const uint64_t *gate;
    uintptr_t call_target;
    bool skippable;
} PengvinHook;

/* Full Win64 register frame (0x190 bytes). */
typedef struct PengvinRegsEx {
    uint8_t xmm[16][16];
    uint64_t rsp, r15, r14, r13, r12, rbp, rdi, rsi, rbx;
    uint64_t r11, r10, r9, r8, rdx, rcx, rax, flags, ret;
} PengvinRegsEx;

typedef void(PENGVIN_WIN64 *PengvinCallbackEx)(PengvinRegsEx *regs);

typedef struct PengvinHookEx {
    uint32_t size; /* sizeof(PengvinHookEx) */
    PengvinCallbackEx before;
    PengvinCallbackEx after;
    const uint64_t *gate;
    uintptr_t call_target;
    bool skippable;
} PengvinHookEx;

/* (context, address, expected, len, replacement or NULL, hook or NULL) */
typedef bool (*PengvinStage)(void *context, uintptr_t address, const uint8_t *expected,
                             size_t len, const uint8_t *replacement, const PengvinHook *hook);
typedef bool (*PengvinStageEx)(void *context, uintptr_t address, const uint8_t *expected,
                               size_t len, const PengvinHookEx *hook);

/* Exclusively lent to the entry point. stage_ex is NULL on a host without extended hooks. */
typedef struct PengvinInstall {
    void *context;
    PengvinStage stage;
    PengvinStageEx stage_ex;
} PengvinInstall;

typedef bool (*PengvinModV1)(PengvinHost host, const char *ini, PengvinInstall *install,
                             PengvinCallbacks *callbacks);

/* ---- The session (session.rs) ---- */

typedef struct PengvinPad {
    uint32_t buttons;
    float left_trigger, right_trigger, left_x, left_y, right_x, right_y;
} PengvinPad;

typedef struct PengvinListeners {
    uint32_t size;
    PengvinCallbacks input;
    /* Once per eligible title frame: frame, seconds since the previous tick, player present. */
    void (*tick)(uint32_t frame, double elapsed, bool player);
    void (*shutdown)(void);
    uint32_t (*gamepad)(uint32_t slot, bool connected, PengvinPad pad);
    bool (*mouse)(uint8_t buttons, int32_t dx, int32_t dy, int32_t wheel);
    /* ABI 2.1 */
    void (*overlay)(const PengvinOverlay *overlay);
    /* ABI 2.5 */
    uint32_t (*gamepad_mut)(uint32_t slot, bool connected, PengvinPad *pad);
} PengvinListeners;

typedef struct PengvinAudio {
    uintptr_t ctx;
    bool (*play_file)(uintptr_t ctx, const char *path, float gain);
    bool (*play_pcm)(uintptr_t ctx, uint32_t rate, uint16_t channels, const float *samples,
                     size_t len, float gain);
    void (*volume)(uintptr_t ctx, float gain);
    void (*stop)(uintptr_t ctx);
} PengvinAudio;

#define PENGVIN_EVENT_DEFERRED (1u << 0)
#define PENGVIN_EVENT_EXCLUDE_SELF (1u << 1)

typedef void (*PengvinEventFn)(uintptr_t user, const uint8_t *name, size_t name_len,
                               const uint8_t *payload, size_t payload_len);

typedef struct PengvinEvents {
    uintptr_t ctx;
    uint64_t (*subscribe)(uintptr_t ctx, const uint8_t *name, size_t len, PengvinEventFn callback,
                          uintptr_t user);
    bool (*unsubscribe)(uintptr_t ctx, uint64_t handle);
    bool (*emit)(uintptr_t ctx, const uint8_t *name, size_t name_len, const uint8_t *payload,
                 size_t payload_len, uint32_t flags);
} PengvinEvents;

typedef struct PengvinStreams {
    uintptr_t ctx;
    uint32_t (*open)(uintptr_t ctx, uint32_t rate, uint16_t channels, float gain);
    size_t (*write)(uintptr_t ctx, uint32_t handle, const float *samples, size_t len);
    size_t (*queued)(uintptr_t ctx, uint32_t handle);
    void (*volume)(uintptr_t ctx, uint32_t handle, float gain);
    void (*close)(uintptr_t ctx, uint32_t handle);
} PengvinStreams;

typedef void (*PengvinPcmTapFn)(uintptr_t user, uint32_t rate, uint16_t channels, float *samples,
                                size_t len);

typedef struct PengvinApuTap {
    uintptr_t ctx;
    /* `register` and `unregister` in Rust; `register` is a C keyword. */
    uint64_t (*register_tap)(uintptr_t ctx, PengvinPcmTapFn callback, uintptr_t user);
    bool (*unregister_tap)(uintptr_t ctx, uint64_t handle);
} PengvinApuTap;

#define PENGVIN_BLOCK_KEYBOARD (1u << 0)
#define PENGVIN_BLOCK_PAD_NAV (1u << 1)
#define PENGVIN_BLOCK_ALL_PAD (1u << 2)
#define PENGVIN_BLOCK_MOUSE (1u << 3)

#define PENGVIN_VK_GAMEPAD_A 0xC3u
#define PENGVIN_VK_GAMEPAD_B 0xC4u
#define PENGVIN_VK_GAMEPAD_X 0xC5u
#define PENGVIN_VK_GAMEPAD_Y 0xC6u
#define PENGVIN_VK_GAMEPAD_RIGHT_SHOULDER 0xC7u
#define PENGVIN_VK_GAMEPAD_LEFT_SHOULDER 0xC8u
#define PENGVIN_VK_GAMEPAD_LEFT_TRIGGER 0xC9u
#define PENGVIN_VK_GAMEPAD_RIGHT_TRIGGER 0xCAu
#define PENGVIN_VK_GAMEPAD_DPAD_UP 0xCBu
#define PENGVIN_VK_GAMEPAD_DPAD_DOWN 0xCCu
#define PENGVIN_VK_GAMEPAD_DPAD_LEFT 0xCDu
#define PENGVIN_VK_GAMEPAD_DPAD_RIGHT 0xCEu
#define PENGVIN_VK_GAMEPAD_MENU 0xCFu
#define PENGVIN_VK_GAMEPAD_VIEW 0xD0u
#define PENGVIN_VK_GAMEPAD_LEFT_THUMBSTICK_BUTTON 0xD1u
#define PENGVIN_VK_GAMEPAD_RIGHT_THUMBSTICK_BUTTON 0xD2u

/* ABI 2.4 */
typedef struct PengvinNativesExt {
    bool (*exists)(uint64_t hash);
    /* Up to 32 argument and 16 return cells, script thread only. */
    bool (*invoke16)(uint64_t hash, const uint64_t *args, size_t len, uint64_t *out);
    uintptr_t (*script_thread)(void);
} PengvinNativesExt;

typedef void (*PengvinFiberFn)(uintptr_t user);

/* ABI 2.4. Cooperative fibers on the script tick thread (1 MiB stacks). */
typedef struct PengvinFibers {
    uintptr_t ctx;
    uint64_t (*spawn)(uintptr_t ctx, PengvinFiberFn entry, uintptr_t user);
    bool (*cancel)(uintptr_t ctx, uint64_t handle);
    /* From inside a fiber: resume after at least ms milliseconds (0..=60000; 0 = next tick). */
    bool (*wait)(double ms);
} PengvinFibers;

/* (user, vk, down, modifiers): bit 0 Shift, bit 1 Ctrl, bit 2 Alt. */
typedef void (*PengvinKeyEdgeFn)(uintptr_t user, uint32_t vk, bool down, uint32_t modifiers);

/* ABI 2.4 */
typedef struct PengvinInputExt {
    uintptr_t ctx;
    void (*block_input)(uint32_t mask);
    bool (*pad_state)(PengvinPad *out);
    bool (*in_view)(void);
    uint64_t (*subscribe_key_edges)(uintptr_t ctx, PengvinKeyEdgeFn callback, uintptr_t user);
    bool (*unsubscribe_key_edges)(uintptr_t ctx, uint64_t handle);
} PengvinInputExt;

/* ABI 2.4. Drawn on the script tick: issue every frame. Coordinates are fractions of the view
 * (0..1), colours 0xRRGGBBAA, align 0 left, 1 centre, 2 right. */
typedef struct PengvinDraw2d {
    uintptr_t ctx;
    void (*rect)(uintptr_t ctx, float x, float y, float w, float h, uint32_t rgba);
    void (*text)(uintptr_t ctx, const uint8_t *text, size_t len, float x, float y, float size,
                 uint32_t rgba, int32_t align);
    int32_t (*create_texture)(uintptr_t ctx, const uint8_t *path, size_t len);
    void (*draw_image)(uintptr_t ctx, int32_t id, float x, float y, float w, float h,
                       float alpha);
    void (*notify)(uintptr_t ctx, const uint8_t *text, size_t len);
} PengvinDraw2d;

/* (user, vk, down, was_down, repeats, modifiers) */
typedef void (*PengvinKeyEdgeExFn)(uintptr_t user, uint32_t vk, bool down, bool was_down,
                                   uint32_t repeats, uint32_t modifiers);
typedef bool (*PengvinScriptStartFilterFn)(uintptr_t user, uint32_t script);
typedef void (*PengvinReplyFn)(uintptr_t reply_ctx, const uint8_t *text, size_t len);
typedef void (*PengvinCommandFn)(uintptr_t user, const uint8_t *args, size_t len,
                                 PengvinReplyFn reply, uintptr_t reply_ctx);
typedef void (*PengvinFarewellFn)(uintptr_t user, uint32_t reason);

typedef uint8_t PengvinPadVendor;
enum {
    PENGVIN_PAD_GENERIC = 0,
    PENGVIN_PAD_XBOX = 1,
    PENGVIN_PAD_PLAYSTATION = 2,
    PENGVIN_PAD_SWITCH = 3
};

/* ABI 2.5 */
typedef struct PengvinHostExt {
    bool (*write)(uintptr_t address, const uint8_t *bytes, size_t len);
    bool (*is_readable)(uintptr_t address, size_t len);
    /* (target, args, count <= 8, out_rax, out_signal) */
    bool (*call_win64)(uintptr_t target, const uint64_t *args, size_t count, uint64_t *out_rax,
                       uint32_t *out_signal);
    uintptr_t (*find_pattern)(uintptr_t start, size_t len, const uint8_t *pattern,
                              size_t pattern_len);
    uintptr_t (*title_tls_block)(void);
    uint32_t (*win32_tid)(void);
} PengvinHostExt;

/* ABI 2.5 */
typedef struct PengvinHooksExt {
    uintptr_t (*trampoline_for)(uintptr_t target);
    uintptr_t (*alloc_near_stub)(const uint8_t *code, size_t len);
    uintptr_t (*runtime_hook)(uintptr_t target, uintptr_t detour, const uint8_t *expected,
                              size_t len);
    bool (*runtime_unhook)(uintptr_t target);
} PengvinHooksExt;

/* ABI 2.5 */
typedef struct PengvinInputV25 {
    uintptr_t ctx;
    void (*block_key)(uintptr_t ctx, uint8_t vk);
    uint64_t (*subscribe_key_edges_ex)(uintptr_t ctx, PengvinKeyEdgeExFn callback,
                                       uintptr_t user);
    void (*set_want_text)(uintptr_t ctx, bool want);
    size_t (*drain_typed)(uint32_t *out, size_t cap);
    void (*pointer_abs)(float *x, float *y, float *width, float *height);
    void (*set_cursor_visible)(uintptr_t ctx, bool visible);
    bool (*inject_key)(uintptr_t ctx, uint8_t vk, bool down);
    uint8_t (*pad_vendor)(uint32_t slot);
} PengvinInputV25;

/* ABI 2.5 */
typedef struct PengvinAudioV25 {
    uintptr_t ctx;
    bool (*stream_pause)(uintptr_t ctx, uint32_t handle, bool paused);
    bool (*stream_flush)(uintptr_t ctx, uint32_t handle);
    bool (*clip_play_file_slot)(uintptr_t ctx, uint32_t slot, const char *path, float gain);
    bool (*clip_play_pcm_slot)(uintptr_t ctx, uint32_t slot, uint32_t rate, uint16_t channels,
                               const float *samples, size_t len, float gain);
    void (*clip_volume_slot)(uintptr_t ctx, uint32_t slot, float gain);
    void (*clip_stop_slot)(uintptr_t ctx, uint32_t slot);
    bool (*clip_is_playing_slot)(uintptr_t ctx, uint32_t slot);
    void (*spatial_set_listener)(uintptr_t ctx, float x, float y, float z, float heading);
    uint32_t (*spatial_play_at)(uintptr_t ctx, const float *samples, size_t len, uint32_t rate,
                                uint16_t channels, float x, float y, float z, float gain,
                                float min_distance, float max_distance);
    bool (*spatial_move_voice)(uintptr_t ctx, uint32_t voice, float x, float y, float z);
    bool (*spatial_set_volume)(uintptr_t ctx, uint32_t voice, float gain);
    bool (*spatial_set_filter)(uintptr_t ctx, uint32_t voice, float cutoff);
    bool (*spatial_stop_voice)(uintptr_t ctx, uint32_t voice);
    bool (*spatial_is_playing)(uintptr_t ctx, uint32_t voice);
} PengvinAudioV25;

/* ABI 2.5 */
typedef struct PengvinDraw2dV25 {
    uintptr_t ctx;
    void (*notify_for)(uintptr_t ctx, const uint8_t *text, size_t len, uint32_t ms);
    int32_t (*create_texture_memory)(uintptr_t ctx, const uint8_t *bytes, size_t len);
    bool (*release_texture)(uintptr_t ctx, int32_t id);
    void (*draw_image_add)(uintptr_t ctx, int32_t id, float x, float y, float w, float h,
                           uint32_t rgba_overdrive);
    void (*line)(uintptr_t ctx, float x0, float y0, float x1, float y1, float thickness,
                 uint32_t rgba);
    void (*circle)(uintptr_t ctx, float cx, float cy, float radius, uint32_t rgba);
} PengvinDraw2dV25;

typedef void (*PengvinVkVoidFunction)(void);
typedef PengvinVkVoidFunction (*PengvinVkGetDeviceProcAddr)(uintptr_t device, const char *name);

typedef struct PengvinPreUpscaleFrame {
    uint32_t size;
    uintptr_t device;
    uintptr_t physical_device;
    PengvinVkGetDeviceProcAddr get_device_proc_addr;
    uintptr_t cmd;
    uint64_t color_image;
    uint32_t color_width;
    uint32_t color_height;
    uint64_t depth_image;
    uint64_t motion_image;
    uint64_t output_image;
} PengvinPreUpscaleFrame;

typedef void (*PengvinPreUpscaleHookFn)(uintptr_t user, const PengvinPreUpscaleFrame *frame);

/* ABI 2.5 */
typedef struct PengvinWorldExt {
    uintptr_t ctx;
    uint64_t (*register_script_start_filter)(PengvinScriptStartFilterFn filter, uintptr_t user);
    bool (*unregister_script_start_filter)(uint64_t handle);
    void (*set_bare_content)(uintptr_t ctx, bool bare);
    uint64_t (*register_command)(const uint8_t *name, size_t len, PengvinCommandFn callback,
                                 uintptr_t user);
    bool (*unregister_command)(uint64_t handle);
    uint64_t (*register_farewell)(PengvinFarewellFn callback, uintptr_t user);
    bool (*unregister_farewell)(uint64_t handle);
    /* Copies up to max (lo, hi) handle pairs of a kind: 0 ped, 1 vehicle, 2 object, 3 pickup. */
    size_t (*world_get_all)(uint32_t kind, uint64_t (*out)[2], size_t max);
    uintptr_t (*entity_ptr)(uint64_t lo, uint64_t hi);
    uint64_t (*vfs_register_override)(const uint8_t *suffix, size_t len, uint64_t file_offset,
                                      const uint8_t *bytes, size_t bytes_len);
    bool (*vfs_unregister_override)(uint64_t handle);
    uint64_t (*register_pre_upscale)(PengvinPreUpscaleHookFn callback, uintptr_t user);
    bool (*unregister_pre_upscale)(uint64_t handle);
} PengvinWorldExt;

#define PENGVIN_PLAN_AS_USUAL 0u
#define PENGVIN_PLAN_PREFIX 1u
#define PENGVIN_PLAN_SKIP 2u
#define PENGVIN_PATH_DSTORAGE 0u
#define PENGVIN_PATH_READFILE 1u
#define PENGVIN_COMPRESSION_ZLIB 1u
#define PENGVIN_COMPRESSION_BCPACK 2u
/* The smallest PengvinFileWatcher.size a host accepts. */
#define PENGVIN_FILE_WATCHER_SIZE_V2_6 40u

typedef struct PengvinReadInfo {
    uint32_t size;
    uint32_t path_kind;
    uint32_t compression;
    uint64_t offset;
    uint64_t source_size;
    uint64_t destination_size;
    uint64_t destination;
    const uint8_t *name;
    size_t name_len;
} PengvinReadInfo;

typedef struct PengvinReadPlan {
    uint32_t kind;
    uint64_t len;
    uint64_t cookie;
} PengvinReadPlan;

typedef struct PengvinFileWatcher {
    uint32_t size; /* sizeof(PengvinFileWatcher) */
    uint64_t (*on_open)(uintptr_t user, const uint8_t *path, size_t path_len, uint64_t file_len);
    void (*on_close)(uintptr_t user, uint64_t token);
    PengvinReadPlan (*before_read)(uintptr_t user, uint64_t token, const PengvinReadInfo *read);
    int64_t (*after_read)(uintptr_t user, uint64_t token, const PengvinReadInfo *read,
                          uint8_t *out, size_t out_len, size_t filled, uint64_t cookie);
} PengvinFileWatcher;

/* ABI 2.6 */
typedef struct PengvinFileHooks {
    uintptr_t ctx;
    uint64_t (*watch)(uintptr_t ctx, const PengvinFileWatcher *watcher, uintptr_t user);
    bool (*unwatch)(uintptr_t ctx, uint64_t handle);
} PengvinFileHooks;

/* Lent to pengvin_mod_v2 for the call only: copy min(size, sizeof) bytes to keep it. */
struct PengvinSession {
    uint32_t size;
    uint16_t major;
    uint16_t minor;
    PengvinHost host;
    /* "NAMESPACE::NAME" to a native hash, 0 if unknown. */
    uint64_t (*resolve)(const uint8_t *name, size_t len);
    /* Script thread only. Up to 32 argument and 4 return cells. */
    bool (*invoke)(uint64_t hash, const uint64_t *args, size_t len, uint64_t *out);
    bool (*focus)(uintptr_t context, bool active);
    /* ABI 2.2 */
    PengvinAudio audio;
    /* ABI 2.3 */
    const char *data_dir;
    PengvinEvents events;
    PengvinStreams streams;
    PengvinApuTap apu;
    /* ABI 2.4 */
    PengvinNativesExt natives_ext;
    PengvinFibers fibers;
    PengvinInputExt input_ext;
    PengvinDraw2d draw2d;
    /* ABI 2.5 */
    PengvinHostExt host_ext;
    PengvinHooksExt hooks_ext;
    PengvinInputV25 input_v25;
    PengvinAudioV25 audio_v25;
    PengvinDraw2dV25 draw2d_v25;
    PengvinWorldExt world_ext;
    /* ABI 2.6 */
    PengvinFileHooks file_hooks;
};

typedef bool (*PengvinModV2)(const PengvinSession *session, const char *ini,
                             PengvinInstall *install, PengvinListeners *listeners);

/* The entry points the host looks up. Define one (or both) in exactly one translation unit. */
PENGVIN_MOD_EXPORT bool pengvin_mod_v1(PengvinHost host, const char *ini, PengvinInstall *install,
                                       PengvinCallbacks *callbacks);
PENGVIN_MOD_EXPORT bool pengvin_mod_v2(const PengvinSession *session, const char *ini,
                                       PengvinInstall *install, PengvinListeners *listeners);

#ifdef __cplusplus
}
#endif

#endif
