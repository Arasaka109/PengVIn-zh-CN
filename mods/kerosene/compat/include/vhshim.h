#pragma once
// SPDX-License-Identifier: GPL-3.0-or-later
// vhshim: ViceHook's plugin SDK and the old PengVIn Mods runtime's pv_* extensions on
// PengVIn's native Linux mod host (ABI v1, entry pengvin_mod_entry). The SDK functions
// themselves are declared by the SDK's main.h and by windows.h; this header is the shim's
// own seam between its Rust half (src/) and its C++ half (compat/).
//
// A port of a ViceHook plugin adds one file that defines the `.pengvin.mod` metadata and the
// start the Rust export pengvin_mod_entry calls, which calls vhshim_start (compat/runtime.cpp)
// with its attach and detach functions. See port/kerosene.cpp.
#include <cstddef>
#include <cstdint>

extern "C" {
typedef void (*VhshimScript)();
typedef void (*VhshimKeyboard)(uint32_t key, uint16_t repeats, uint8_t scan, int extended, int alt,
                               int wasDown, int isUp);

// Mirrors host::Port in src/host.rs.
struct VhshimPort {
    uint32_t size;
    uint32_t build;  // the title's PE timestamp the plugin was written for, 0 for any
    void *module;    // the HMODULE the plugin sees as its own
    int (*load)(void *module);
    void (*unload)(void *module);
    void (*runScript)(VhshimScript main);
    void (*callKeyboard)(VhshimKeyboard handler, uint32_t key, uint16_t repeats, uint8_t scan, int extended,
                         int alt, int wasDown, int isUp);
    void *(*swapGuard)(void *guard);
};

// Rust: src/host.rs and src/api.rs.
bool vhshim_attach(const void *host, void *callbacks, const VhshimPort *port);
void vhshim_wait(uint32_t ms);
bool vhshim_in_script();
bool vhshim_stopping();
bool vhshim_in_view();
void vhshim_window_size(int *width, int *height);
void vhshim_image(uintptr_t *base, size_t *size);
const char *vhshim_data_dir();
int vhshim_utf8_to_wide(const char *src, int n, wchar_t *out, int cap);
int vhshim_wide_to_utf8(const wchar_t *src, int n, char *out, int cap);

// C++: compat/runtime.cpp.
// Starts the shim for a plugin: installs the fault guard and attaches. False: refused.
bool vhshim_start(const void *host, void *callbacks, uint32_t build, void *module, int (*load)(void *),
                  void (*unload)(void *));
// The HMODULE GetModuleHandleW(L"ViceHook.dll") returns.
extern char vhshim_vicehook_module;
// The HMODULE of the plugin itself, for GetModuleFileNameW.
void *vhshim_plugin_module();
}
