// SPDX-License-Identifier: GPL-3.0-or-later
//
// pengvin_mod.hpp: C++ helpers over pengvin_mod.h, and two ready entry points. Define exactly one
// of them, in one translation unit:
//
//   PENGVIN_SCRIPT(f)  runs void f() as a script on the title's script thread. f loops and gives
//                      each frame back with pengvin::wait.
//   PENGVIN_TICK(f)    calls uint32_t f() on the script thread on the first frame, then again
//                      once the milliseconds it returned have passed (0: every frame).
//
// Both copy the session the host lends and refuse a host older than ABI 2.4, which every helper
// here needs. Use the helpers after the entry point ran, never from a static constructor.
// Anything else in the session (input, audio, events, hooks, file hooks) is pengvin::session.
#pragma once

#include "pengvin_mod.h"

#include <initializer_list>
#include <stdint.h>
#include <string.h>

// Hidden whatever the build flags: two mods must never share these variables.
#pragma GCC visibility push(hidden)
namespace pengvin {

// The host's session, copied by the entry point. Bytes past the host's size stay zero.
inline PengvinSession session{};
// The ini beside the library (<mods folder>/<name>.ini), or empty if its path did not fit.
inline char ini_path[4096]{};

// One line in <name>.log beside the library. Any thread.
inline void log(const char *line) {
    session.host.log(session.host.context, reinterpret_cast<const uint8_t *>(line), strlen(line));
}

// A toast in the corner of the screen. Any thread.
inline void notify(const char *text) {
    session.draw2d.notify(session.draw2d.ctx, reinterpret_cast<const uint8_t *>(text),
                          strlen(text));
}

// Drawing lasts one frame: draw on every frame, from a script or PENGVIN_TICK's function.
// Coordinates are fractions of the view (0..1), colours 0xRRGGBBAA.
inline void rect(float x, float y, float w, float h, uint32_t rgba) {
    session.draw2d.rect(session.draw2d.ctx, x, y, w, h, rgba);
}

// align: 0 left, 1 centre, 2 right. size is a fraction of the view's height.
inline void text(const char *line, float x, float y, float size, uint32_t rgba, int align = 0) {
    session.draw2d.text(session.draw2d.ctx, reinterpret_cast<const uint8_t *>(line), strlen(line),
                        x, y, size, rgba, align);
}

// In a script: give the frame back to the title and resume after at least ms milliseconds
// (0: next frame, at most 60000). False if the call cannot wait, as outside a script.
inline bool wait(uint32_t ms) {
    return session.fibers.wait(ms);
}

// A native's hash from its "NAMESPACE::NAME", 0 if this build of the title has none.
inline uint64_t native(const char *name) {
    return session.resolve(reinterpret_cast<const uint8_t *>(name), strlen(name));
}

// A float argument cell: its bits in the low half.
inline uint64_t cell(float value) {
    uint32_t bits;
    memcpy(&bits, &value, sizeof bits);
    return bits;
}

// Calls a native from a script or PENGVIN_TICK's function with up to 32 argument cells; the
// first four result cells land in out. False if the call could not be made.
inline bool invoke(uint64_t hash, std::initializer_list<uint64_t> args, uint64_t (&out)[4]) {
    return hash != 0 && session.invoke(hash, args.begin(), args.size(), out);
}

namespace detail {

inline bool adopt(const PengvinSession *host, const char *ini) {
    if (!host || host->major != 2 || !PENGVIN_HAS(host, draw2d))
        return false;
    memcpy(&session, host, host->size < sizeof session ? host->size : sizeof session);
    size_t len = ini ? strlen(ini) : 0;
    if (ini && len < sizeof ini_path)
        memcpy(ini_path, ini, len + 1);
    return true;
}

inline void (*script)() = nullptr;

inline void run_script(uintptr_t) {
    try {
        script();
    } catch (...) {
        log("the script ended with an uncaught C++ exception");
    }
}

inline uint32_t (*update)() = nullptr;
inline double due = 0;

inline void run_tick(uint32_t, double elapsed, bool) {
    due -= elapsed;
    if (!update || due > 0)
        return;
    try {
        due = update() / 1000.0;
    } catch (...) {
        update = nullptr;
        log("the tick function threw a C++ exception and is no longer called");
    }
}

}  // namespace detail
}  // namespace pengvin
#pragma GCC visibility pop

#define PENGVIN_SCRIPT(entry)                                                                     \
    extern "C" PENGVIN_MOD_EXPORT bool pengvin_mod_v2(const PengvinSession *pengvin_host,      \
                                                      const char *pengvin_ini, PengvinInstall *, \
                                                      PengvinListeners *) {                      \
        if (!::pengvin::detail::adopt(pengvin_host, pengvin_ini))                                \
            return false;                                                                         \
        ::pengvin::detail::script = entry;                                                        \
        return ::pengvin::session.fibers.spawn(::pengvin::session.fibers.ctx,                    \
                                               ::pengvin::detail::run_script, 0) != 0;            \
    }

#define PENGVIN_TICK(function)                                                                    \
    extern "C" PENGVIN_MOD_EXPORT bool pengvin_mod_v2(const PengvinSession *pengvin_host,      \
                                                      const char *pengvin_ini, PengvinInstall *, \
                                                      PengvinListeners *pengvin_listeners) {     \
        if (!::pengvin::detail::adopt(pengvin_host, pengvin_ini))                                \
            return false;                                                                         \
        ::pengvin::detail::update = function;                                                     \
        pengvin_listeners->tick = ::pengvin::detail::run_tick;                                    \
        return true;                                                                              \
    }
