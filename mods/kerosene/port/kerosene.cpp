// SPDX-License-Identifier: GPL-3.0-or-later
// Kerosene as a PengVIn mod (ABI 2.5), on vhshim.
//
// Kerosene (MIT, ACDevkit) is compiled from its sources in upstream/. This file is the C++
// side of the port: the `.pengvin.mod` metadata, the start the Rust export pengvin_mod_v2
// (src/lib.rs) calls, and the SDK's three spawn functions, which ViceHook implemented and
// Kerosene's own spawn code provides here.
#include "kerosene.h"
#include "version.h"
#include <vhshim.h>

#include <cstddef>
#include <string>

extern "C" int pengvin_mod_load_v1(void *module);
extern "C" void pengvin_mod_unload_v1(void *module);

namespace {
// Read by PengVIn's launcher without loading the library: JSON, name up to 64 characters,
// author 64, version 32, description 320, no control characters.
constexpr char kJson[] =
    "{\"name\":\"Kerosene\",\"author\":\"ACDevkit\",\"version\":\"" KEROSENE_VERSION_STRING
    "\",\"description\":\"Adds a trainer and sandbox menu that F4 opens.\"}";
struct Metadata {
    char bytes[sizeof kJson - 1];  // without the terminating zero, as SixM writes it
};
constexpr Metadata metadata() {
    Metadata m{};
    for (size_t i = 0; i + 1 < sizeof kJson; ++i)
        m.bytes[i] = kJson[i];
    return m;
}
__attribute__((used, retain, section(".pengvin.mod"))) const Metadata kMetadata = metadata();

// The HMODULE Kerosene sees as its own (g_module): GetModuleFileNameW answers for it.
char g_self;

int load(void *module) {
    return pengvin_mod_load_v1(module);
}

void unload(void *module) {
    pengvin_mod_unload_v1(module);
}
}  // namespace

extern "C" bool kerosene_start(const void *session, void *listeners) {
    return vhshim_start(session, listeners, KEROSENE_GAME_BUILD, &g_self, load, unload);
}

BOOL spawnObject(uint64_t key, Vector3 pos, Object *out) {
    if (!out)
        return FALSE;
    std::string why;
    if (vspawn::object(key, pos, out, &why))
        return TRUE;
    util::log("spawnObject: %s", why.c_str());
    return FALSE;
}

BOOL spawnVehicle(uint64_t key, Vector3 pos, float heading, Vehicle *out) {
    if (!out)
        return FALSE;
    std::string why;
    if (vspawn::vehicle(key, pos, heading, out, &why))
        return TRUE;
    util::log("spawnVehicle: %s", why.c_str());
    return FALSE;
}

BOOL spawnPed(uint64_t key, Vector3 pos, float heading, Ped *out) {
    if (!out)
        return FALSE;
    std::string why;
    if (vspawn::ped(key, pos, heading, out, &why))
        return TRUE;
    util::log("spawnPed: %s", why.c_str());
    return FALSE;
}
