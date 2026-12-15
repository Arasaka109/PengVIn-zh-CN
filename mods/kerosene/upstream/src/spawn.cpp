// Kerosene - entity creation that works when ViceHook's spawn* calls can't.
//
// GTA VI creates entities through async natives that need a token for the *calling script program's*
// create-task type (vicehook/docs/SPAWNING.md). ViceHook finds that program through the game's TLS
// block at gs:[0x58][16]. On VIctory builds where the game's TLS slot is a different one, ViceHook finds no
// program and every spawnVehicle / spawnPed fails with "no ... task type in this script program".
// Seen in game on 2026-12-02: slot 16 had no script context, slot 33 had the context, a program with
// 4 type ranges, and the vehicle / ped / object task types (tokens 32118 / 30611 / 30751).
//
// So Kerosene finds the slot itself: the TLS slot whose block has a script context at +0x1478 whose vtable
// and fn[4] lie in the game image, and whose fn[4] returns a program with type ranges. Everything after
// that is ViceHook's own sequence (spawn.cpp): token lookup, create native, pin the task with the engine's
// strong-handle helper, wait for status 5, read the entity at +0x28, release the pin. Addresses are for
// build 1.0.2.1 (the only build ViceHook supports).
#include "kerosene.h"

#ifdef _WIN32
#include <intrin.h>
#endif

namespace vspawn {
namespace {
constexpr uint32_t kBuild = 1794606036u;
constexpr uint64_t kPinRva = 0x381A110, kUnpinRva = 0x205D410;
constexpr uint64_t kVehicleTask = 0xB160382E3F59FF92ull, kPedTask = 0x50C400F33D4A0D55ull;
constexpr uint64_t kCreateVehicle = 0xE964952958DEF7B3ull, kCreatePed = 0x84FAC91ED5FE7B56ull;
// Objects (0.12.0, Spawn by Hash): the game's object create task and VI_CREATE_OBJECT_ASYNC (vicehook/docs/SPAWNING.md),
// as Kyuhl wrote it first for his Spooner (pull request #106).
constexpr uint64_t kObjectTask = 0x5A67CA801EB43EC7ull, kCreateObject = 0xB5D931480F975EE7ull;
constexpr int kMaxFrames = 300;
constexpr int kGiveFrames = 90;  // an item give reports back within a few frames

uint64_t g_imgLo = 0, g_imgHi = 0;
int g_slot = 0;  // use the interpreter TLS pointer supplied by PengVIn

bool readable(uint64_t p, size_t n) {
    if (p < 0x10000 || p + n < p) return false;
    MEMORY_BASIC_INFORMATION mi;
    for (uint64_t q = p & ~0xFFFull; q < p + n; q += 0x1000) {
        if (!VirtualQuery(reinterpret_cast<void*>(q), &mi, sizeof(mi)) || mi.State != MEM_COMMIT ||
            (mi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) || !(mi.Protect & 0xEE))
            return false;
    }
    return true;
}
uint64_t rd64(uint64_t p) { return readable(p, 8) ? *reinterpret_cast<uint64_t*>(p) : 0; }
uint32_t rd32(uint64_t p) { return readable(p, 4) ? *reinterpret_cast<uint32_t*>(p) : 0; }

bool imageRange() {
    if (g_imgHi) return true;
    uint64_t base = reinterpret_cast<uint64_t>(getGameBase());
    if (!readable(base, 0x400)) return false;
    uint32_t pe = rd32(base + 0x3C);
    uint32_t size = rd32(base + pe + 0x18 + 0x38);  // OptionalHeader.SizeOfImage
    if (!size) return false;
    g_imgLo = base;
    g_imgHi = base + size;
    return true;
}
bool inImage(uint64_t p) { return p >= g_imgLo && p < g_imgHi; }

// The game's TLS block for this OS thread (fibers can move between OS threads at WAIT: call each time).
uint64_t blockAt(int) { return pv_tls_block(); }
uint64_t currentProgram(){return pv_script_program();}

uint32_t tokenFor(uint64_t prog, uint64_t typeHash) {
    static uint64_t cProg = 0, cHash = 0;
    static uint32_t cTok = 0;
    if (prog == cProg && typeHash == cHash) return cTok;
    uint64_t tab = rd64(prog + 0x148);
    uint32_t count = rd32(prog + 0x144);
    for (uint32_t i = 0; i < count && i < 64; ++i) {
        uint64_t e = tab + i * 24ull;
        if (!readable(e, 24)) break;
        uint64_t recs = rd64(rd64(e) + 0x30);
        uint32_t base = rd32(e + 0x10), end = rd32(e + 0x14);
        if (!recs || end <= base || end - base > 200000) continue;
        for (uint32_t first = base; first < end; first += 1024) {
            uint32_t n = std::min<uint32_t>(1024, end - first);
            uint64_t blk = recs + uint64_t(first - base) * 136;
            if (!readable(blk, size_t(n) * 136)) break;
            for (uint32_t t = 0; t < n; ++t)
                if (*reinterpret_cast<uint64_t*>(blk + uint64_t(t) * 136 + 0x10) == typeHash) {
                    cProg = prog, cHash = typeHash, cTok = first + t;
                    return cTok;
                }
        }
    }
    return 0;
}

// Where a strong handle's object is now (the GC moves objects): heap context [block + 0x1470],
// slots at +0x1610, stride at +0x161C, each slot `object | 1 << 56`.
uint64_t resolveStrong(uint32_t handle) {
    uint64_t blk = blockAt(g_slot);
    uint64_t heap = blk ? rd64(blk + 0x1470) : 0;
    if (!heap) return 0;
    uint64_t slots = rd64(heap + 0x1610);
    uint32_t stride = rd32(heap + 0x161C);
    if (!slots || !stride) return 0;
    return rd64(slots + uint64_t((handle >> 4) & 0xFFFFFF) * stride) & 0x00FFFFFFFFFFFFFFull;
}

bool finish(uint64_t task, Entity* out, const char* what, std::string* why) {
    *out = Entity{};
    if (!readable(task, 0x40)) { *why = "the create native returned no task"; return false; }
    uint64_t holder[4] = {};
    reinterpret_cast<void (__fastcall*)(void*, void*)>(g_imgLo + kPinRva)(holder, reinterpret_cast<void*>(task));
    uint32_t handle = uint32_t(holder[0]);
    if (!handle) { *why = "couldn't hold the task (pin gave no handle)"; return false; }
    for (int frame = 0; frame < kMaxFrames; ++frame) {
        uint64_t at = resolveStrong(handle);
        if (at && readable(at, 0x40)) {
            const uint64_t* q = reinterpret_cast<const uint64_t*>(at);
            if (((q[2] >> 16) & 0xFF) == 5) {
                uint64_t err = q[4], a = q[5], b = q[6];
                reinterpret_cast<void (__fastcall*)(void*, void*)>(g_imgLo + kUnpinRva)(holder, nullptr);  // only once done
                if (err) { *why = "the game refused it"; return false; }
                out->a = a;
                out->b = b;
                if (!out->valid()) { *why = "the task finished with no entity"; return false; }
                return true;
            }
        }
        WAIT(0);
    }
    // A running task must not be released (that corrupted the heap in ViceHook's tests): leave it pinned.
    *why = util::fmt("not done after %d frames", kMaxFrames);
    util::log("spawn: %s still running after %d frames (left pinned)", what, kMaxFrames);
    return false;
}

bool ready(std::string* why) {
    if (getGameVersion() != kBuild) { *why = "only build 1.0.2.1 is known"; return false; }
    if (!imageRange()) { *why = "game image not found"; return false; }
    return true;
}
}  // namespace

bool vehicle(uint64_t key, Vector3 pos, float heading, Vehicle* out, std::string* why) {
    std::string w;
    if (!why) why = &w;
    if (!ready(why)) return false;
    uint32_t token = pv_task_token(kVehicleTask,tokenFor);
    if (!token) { *why = "this script program has no vehicle task type"; return false; }
    // ViceHook's block (spawn.cpp): model +0x00, -1 at +0x1C, position +0x20, heading +0x30, flags 0x10100 +0x38,
    // -1.0f at +0x54, then the cancel token (0) and the type token.
    // (+0x08 is the game's per-model field: 0 works; a mod kit hash there never finishes, tested 2026-12-06. +0x1C
    // doesn't pick a version either: versions are presets, applied after creation, vehpresets.cpp.)
    uint64_t cells[14] = {key, 0, 0, 0xFFFFFFFF00000000ull};
    memcpy(&cells[4], &pos, 12);
    memcpy(&cells[6], &heading, 4);
    cells[7] = 0x10100;
    cells[10] = 0xBF80000000000000ull;
    cells[13] = token;
    nativeInit(kCreateVehicle);
    for (uint64_t c : cells) nativePush64(c);
    uint64_t task = nativeCall()[0];
    return finish(task, out, "vehicle", why);
}

bool ped(uint64_t key, Vector3 pos, float heading, Ped* out, std::string* why) {
    std::string w;
    if (!why) why = &w;
    if (!ready(why)) return false;
    uint32_t token = pv_task_token(kPedTask,tokenFor);
    if (!token) { *why = "this script program has no ped task type"; return false; }
    // The game's own calls: model, position, heading, true, false, true, (unread), per-call u64 (0 works),
    // -15793149, true, two cells {0, managed object} (0, 0 work), type token.
    uint64_t cells[14] = {key, 0, 0, 0, 1, 0, 1, 0, 0, static_cast<uint32_t>(-15793149), 1, 0, 0, token};
    memcpy(&cells[1], &pos, 16);
    memcpy(&cells[3], &heading, 4);
    nativeInit(kCreatePed);
    for (uint64_t c : cells) nativePush64(c);
    uint64_t task = nativeCall()[0];
    return finish(task, out, "ped", why);
}

// An object (a prop): ViceHook's call (spawn.cpp spawnObject), through the slot found here. The game's own calls: model,
// position, false, true, (unread), false, false, 0, the cancel token, the type token.
bool object(uint64_t key, Vector3 pos, Object* out, std::string* why) {
    std::string w;
    if (!why) why = &w;
    if (!ready(why)) return false;
    uint32_t token = pv_task_token(kObjectTask, tokenFor);
    if (!token) { *why = "this script program has no object task type"; return false; }
    uint64_t cells[11] = {key, 0, 0, 0, 1, 0, 0, 0, 0, 0, token};
    memcpy(&cells[1], &pos, 16);
    nativeInit(kCreateObject);
    for (uint64_t c : cells) nativePush64(c);
    uint64_t task = nativeCall()[0];
    return finish(task, out, "object", why);
}

// Give an inventory item (weapons are items for the story characters, whose inventory is persistent):
// VI_GIVE_ITEM_TO_PED_ASYNC (ped, 48-byte item block, cancel token, type token) -> task. The block is the one the
// scripts fill (ScriptHook VI's notes): +0x10 item hash, +0x18 count | -1 << 32, +0x24 reason "DEFAULT", +0x28 1.
bool giveItemRaw(const Ped& p, uint32_t item, uint64_t c3, uint64_t c4, uint64_t c5, std::string* why);
bool giveItem(const Ped& p, uint32_t item, int count, std::string* why) {
    return giveItemRaw(p, item, uint64_t(uint32_t(count)) | (0xFFFFFFFFull << 32), 0xE4DF46D5ull << 32, 1, why);
}
bool giveItemRaw(const Ped& p, uint32_t item, uint64_t c3, uint64_t c4, uint64_t c5, std::string* why) {
    std::string w;
    if (!why) why = &w;
    if (!ready(why)) return false;
    uint32_t token = pv_task_token(kVehicleTask,tokenFor);
    if (!token) { *why = "no task type for the report"; return false; }
    uint64_t b[6] = {0, 0, item, c3, c4, c5};
    nativeInit(0xF6B90B9A3B4F8493ull);
    nativePush64(p.a);
    nativePush64(p.b);
    for (uint64_t c : b) nativePush64(c);
    nativePush64(0);
    nativePush64(token);
    uint64_t task = nativeCall()[0];
    if (!readable(task, 0x40)) { *why = "no task came back"; return false; }
    uint64_t holder[4] = {};
    reinterpret_cast<void (__fastcall*)(void*, void*)>(g_imgLo + kPinRva)(holder, reinterpret_cast<void*>(task));
    if (!uint32_t(holder[0])) return true;
    for (int frame = 0; frame < kGiveFrames; ++frame) {
        uint64_t at = resolveStrong(uint32_t(holder[0]));
        uint32_t st = at && readable(at, 0x40) ? uint32_t((reinterpret_cast<const uint64_t*>(at)[2] >> 16) & 0xFF) : 0;
        if (frame < 2) util::log("give item %08X: frame %d status %u", item, frame, st);
        if (st >= 5) {
            reinterpret_cast<void (__fastcall*)(void*, void*)>(g_imgLo + kUnpinRva)(holder, nullptr);
            if (st != 5) *why = util::fmt("status %u", st);
            return st == 5;
        }
        WAIT(0);
    }
    *why = "still running";
    return true;
}

int slot() { return g_slot; }

}  // namespace vspawn
