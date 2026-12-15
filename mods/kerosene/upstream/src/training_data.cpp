// Kerosene - Training Levels, the game side (Daniel210191, pull request #134): Jason's and Lucia's
// ScriptCharacterPhysique in the Xbox 1.0.2.1 story VM, the record the phone's Fitness app shows.
//
// Strength and cardio are {level, points, completed workouts}, focus {level, points}; levels count from 0 (the app
// shows 1). The record is found through the story VM's character map (key -> scoped owner -> physique), never kept
// across a change of arena, and every write compares the bytes it replaces first. Lucia's strength index 4 is her one
// special body (type 16 at any weight). Checked in game: Lucia's strength and body after a save and reload.
// Rewards and attribute readouts (0.12.0): max health 30 and max stamina 31 with the +10 per level, from codeApe-7's
// PR #160; muscle 29, weight 14, the character keys and the setter 0xC9441974E6FA0BD7, from Syarx's PR #100 (after
// worldsmith by worldsmithh, research only). research/training/NOTES.md, release/THIRD-PARTY.txt.
#include "kerosene.h"
#include "training_data.h"
#include <algorithm>
#include <cstddef>
#include <cstring>

namespace training {
namespace {
struct Record {
    uint32_t character;
    int body, weight, weightPoints;
    float weightChange;
    Value strength, cardio;
    int focusLevel, focusPoints, updateStamp;
};
static_assert(sizeof(Value) == 12 && offsetof(Record, strength) == 20 && offsetof(Record, cardio) == 32);
// On Xbox game build 1.0.2.1 the mapped game image owns the story VM arena. Its character
// map links each key to a scoped character object and that object's physique.
// A saved copy of the physique alone cannot satisfy this chain.
struct Arena {
    uintptr_t base, size, mapType;
    bool contains(uintptr_t p, size_t n) const { return p >= base && n <= size && p - base <= size - n; }
};
struct MapHeader {
    uintptr_t type;
    uint32_t count, capacity;
    uintptr_t stride, flags, descriptor;
};
struct Entry {
    uint64_t bucket, key;
    uintptr_t owner;
};
struct Owner {
    uint8_t prefix[12];
    uint32_t character, index, scope;
    uint8_t otherFields[56];
    uintptr_t physique;
};
static_assert(sizeof(MapHeader) == 40 && sizeof(Entry) == 24 && offsetof(Owner, physique) == 0x50);
constexpr unsigned scopes[] = {0x25350e5cu, 0xb3634b85u};
struct Binding {
    uintptr_t map = 0;
    unsigned slot = 0;
};
Arena arena{};
Binding bound[2]{}, found[2]{};
bool ambiguous[2]{};
uintptr_t scanOffset = 0;
int missedPasses = 0;  // full searches in a row that didn't find a lead that's wanted: the pause between them grows
double retryAt = 0;
#if defined(_WIN32) || defined(PENGVIN_NATIVE)
bool copyBytes(uintptr_t p, void *dest, size_t n) {
#ifdef PENGVIN_NATIVE
    PV_TRY {
        std::memcpy(dest, reinterpret_cast<const void *>(p), n);
        return true;
    } PV_EXCEPT (...) { return false; }
#else
    SIZE_T got = 0;
    return ReadProcessMemory(GetCurrentProcess(), reinterpret_cast<const void *>(p), dest, n, &got) && got == n;
#endif
}
Arena currentArena() {
    const uintptr_t image = reinterpret_cast<uintptr_t>(getGameBase());
    uintptr_t base = 0, size = 0;
    if (!image || !copyBytes(image + 0xabce178, &base, sizeof(base)) || !copyBytes(image + 0xabce1b0, &size, sizeof(size)) || !base ||
        size < 4096 || size > 64 * 1024 * 1024 || base > UINTPTR_MAX - size)
        return {};
    // A runtime can suballocate the game heap or split it across multiple mappings.
    // Validate the entire guest-owned range before scanning or writing to it.
    const uintptr_t end = base + size;
    for (uintptr_t cursor = base; cursor < end;) {
        MEMORY_BASIC_INFORMATION region{};
        if (!VirtualQuery(reinterpret_cast<const void *>(cursor), &region, sizeof(region)) || region.State != MEM_COMMIT ||
            (region.Type != MEM_PRIVATE && region.Type != MEM_MAPPED) ||
            (region.Protect != PAGE_READWRITE && region.Protect != PAGE_WRITECOPY))
            return {};
        const uintptr_t next = uintptr_t(region.BaseAddress) + region.RegionSize;
        if (next <= cursor)
            return {};
        cursor = next;
    }
    return {base, size, image + 0xabc4750};
}
#else
Arena testArena{};
size_t testScanned = 0;  // bytes the search has read (the simulator checks it stays idle)
Arena currentArena() { return testArena; }
bool copyBytes(uintptr_t p, void *dest, size_t n) {
    if (!testArena.contains(p, n))
        return false;
    std::memcpy(dest, reinterpret_cast<const void *>(p), n);
    return true;
}
#endif
template <class T> bool loadAt(uintptr_t p, T &out) { return arena.contains(p, sizeof(out)) && copyBytes(p, &out, sizeof(out)); }
bool headerAt(uintptr_t p, MapHeader &h) {
    return loadAt(p, h) && h.type == arena.mapType && h.stride == sizeof(Entry) && h.count && h.count <= h.capacity &&
           h.capacity <= 256 && arena.contains(p, sizeof(h) + h.capacity * sizeof(Entry));
}
bool resolve(Binding b, int who, Record &r, uintptr_t &field) {
    MapHeader h;
    Entry e;
    Owner owner;
    if (!b.map || !headerAt(b.map, h) || b.slot >= h.capacity || !loadAt(b.map + sizeof(h) + b.slot * sizeof(e), e) ||
        e.key != characters[who] || !loadAt(e.owner, owner) || owner.character != characters[who] || owner.index != unsigned(who) ||
        owner.scope != scopes[who] || !arena.contains(owner.physique, sizeof(uintptr_t) + sizeof(Record)))
        return false;
    field = owner.physique + sizeof(uintptr_t);
    return loadAt(field, r) && r.character == characters[who] && allowed(who, Strength, r.strength) &&
           allowed(who, Cardio, r.cardio) && r.weight >= 0 && r.weight <= 3 && r.body >= 0 &&
           r.body <= 4 * highest(who, Strength) + 3 && r.focusLevel >= 0 && r.focusLevel <= 3 && r.focusPoints >= 0;
}
void inspectMap(uintptr_t p) {
    MapHeader h;
    if (!headerAt(p, h))
        return;
    Entry entries[256];
    if (!copyBytes(p + sizeof(h), entries, h.capacity * sizeof(Entry)))
        return;
    for (unsigned i = 0; i < h.capacity; ++i) {
        const int who = entries[i].key == characters[0] ? 0 : entries[i].key == characters[1] ? 1 : -1;
        if (who < 0)
            continue;
        Binding candidate{p, i};
        Record r;
        uintptr_t address, previous;
        if (!resolve(candidate, who, r, address))
            continue;
        if (found[who].map && (!resolve(found[who], who, r, previous) || previous != address))
            ambiguous[who] = true;
        found[who] = candidate;
    }
}
void syncStat(int who, Skill skill, int level) {
    unsigned id[4] = {0x29bf0dee,
                      skill == Strength ? 0xba36579au
                      : skill == Cardio ? 0x151fa137u
                                        : 0xe391e9e5u,
                      who == 0 ? 0x25350e5cu : 0xb3634b85u, ~0u};
    const Any key = reinterpret_cast<Any>(id);
    alignas(16) int64_t old = -1;
    if (STATS::STAT_ID_IS_VALID(key) && STATS::STAT_ID_GET_INT(key, reinterpret_cast<Any>(&old)) && int(old) != level)
        STATS::STAT_ID_SET_INT(key, level);
}
// Character attributes: a lead's id (0x0CDE8ACB5D22736D), then get / set an attribute's base rank on it. The two
// unnamed natives sit beside GET_ATTRIBUTE_RANK / SET_ATTRIBUTE_BASE_RANK in the 1.0.2.1 executable and take the same
// attribute numbers, for a character rather than a ped, so they work for the lead you aren't playing too.
constexpr uint64_t kCharId = 0x0cde8acb5d22736dull, kAttrGet = 0x5bea2e0b99571f5aull, kAttrSet = 0xc9441974e6fa0bd7ull;
constexpr int kAttrWeight = 14, kAttrMuscle = 29, kAttrMaxHealth = 30, kAttrMaxStamina = 31;
constexpr int kAttrMax = 1000;  // a rank above this is not a rank: nothing is written from it
int characterId(int who) {
    if (who < 0 || who > 1 || !game::nativeOk(kCharId) || !game::nativeOk(kAttrGet) || !game::nativeOk(kAttrSet))
        return -1;
    const int id = vh::invoke<int>(kCharId, characters[who]);
    return id < 0 ? -1 : id;
}
int attribute(int id, int which) { return vh::invoke<int>(kAttrGet, id, which); }
bool sane(int rank) { return rank >= 0 && rank <= kAttrMax; }
bool playing(int who) {
    return uint32_t(PLAYER::VI_GET_PLAYER_CHARACTER_HASH(PLAYER::GET_PLAYER_INDEX())) == characters[who];
}
// Writes a character attribute and, for the lead you're playing, the same rank on the live ped (the ped reads its
// character's ranks only when it is built).
void setAttribute(int who, int id, int which, int rank) {
    if (attribute(id, which) != rank)
        vh::invoke<void>(kAttrSet, id, which, rank);
    if (playing(who)) {
        const auto ped = PLAYER::PLAYER_PED_ID();
        if (ped.valid() && ATTRIBUTE::GET_ATTRIBUTE_RANK(ped, which) != rank)
            ATTRIBUTE::SET_ATTRIBUTE_BASE_RANK(ped, which, rank);
    }
}
void syncAppearance(int who, int level) {
    constexpr int muscleLook[] = {40, 60, 80, 90, 100};  // Lucia's: 40 60 80 90, and 100 at her special index 4
    const int id = characterId(who);
    if (id < 0 || level < 0 || level > highest(who, Strength))
        return;
    const int old = attribute(id, kAttrMuscle);
    const int target = who == 0 && level == kTopRegular ? 100 : muscleLook[level];  // Jason's: 40 60 80 100
    if (old < 0 || old > 100)
        return;
    setAttribute(who, id, kAttrMuscle, target);
}
// A level set here skips the game's settlement, and with it the reward item it would hand out (or take back): +10 to
// max health per regular strength level, +10 to max stamina per cardio level. Applied as the difference, so a level
// the game itself moved and a lock put back nets out the same as in play. Lucia's special strength index adds nothing.
void syncRewards(int who, Skill skill, int from, int to) {
    if (skill == Focus)
        return;
    const int steps = std::min(to, kTopRegular) - std::min(from, kTopRegular);
    const int id = steps ? characterId(who) : -1;
    if (id < 0)
        return;
    const int which = skill == Strength ? kAttrMaxHealth : kAttrMaxStamina;
    const int old = attribute(id, which);
    if (old < 1 || !sane(old))
        return;
    const int target = std::min(kAttrMax, std::max(1, old + steps * kRewardPerLevel));
    setAttribute(who, id, which, target);
    util::log("training: %s %s reward %d -> %d (%+d levels)", who ? "Lucia" : "Jason",
              skill == Strength ? "max health" : "max stamina", old, target, steps);
}
bool replaceBytes(uintptr_t field, const void *before, const void *after, size_t size) {
#if defined(PENGVIN_NATIVE)
    if (!arena.contains(field, size) || size > sizeof(Value)) return false;
    PV_TRY {
        auto *dest = reinterpret_cast<void *>(field);
        if (std::memcmp(dest, before, size)) return false;
        std::memcpy(dest, after, size);
        return true;
    } PV_EXCEPT (...) { return false; }
#elif defined(_WIN32)
    unsigned char current[sizeof(Value)];
    SIZE_T n = 0;
    auto *dest = reinterpret_cast<void *>(field);
    return size <= sizeof(current) && ReadProcessMemory(GetCurrentProcess(), dest, current, size, &n) && n == size &&
           !std::memcmp(before, current, size) && WriteProcessMemory(GetCurrentProcess(), dest, after, size, &n) && n == size;
#else
    if (!testArena.contains(field, size) || std::memcmp(reinterpret_cast<void *>(field), before, size))
        return false;
    std::memcpy(reinterpret_cast<void *>(field), after, size);
    return true;
#endif
}
} // namespace

void forgetLocation() {
    arena = {};
    bound[0] = bound[1] = found[0] = found[1] = {};
    ambiguous[0] = ambiguous[1] = false;
    scanOffset = 0;
    retryAt = 0;
    missedPasses = 0;
}
unsigned ready(double now, unsigned wanted) {
    if (getGameVersion() != KEROSENE_GAME_BUILD || !game::me().valid() || STREAMING::IS_PLAYER_SWITCH_IN_PROGRESS() ||
        CAM::IS_SCREEN_FADED_OUT()) {
        forgetLocation();
        return 0;
    }
    const Arena live = currentArena();
    if (live.base != arena.base || live.size != arena.size || live.mapType != arena.mapType) {
        forgetLocation();
        arena = live;
    }
    if (!arena.base)
        return 0;
    unsigned mask = 0;
    Record r;
    uintptr_t addr;
    for (int who = 0; who < 2; ++who) {
        if (resolve(bound[who], who, r, addr))
            mask |= 1u << who;
        else
            bound[who] = {};
    }
    if ((!scanOffset && !(wanted & ~mask)) || now < retryAt)
        return mask;
    // Search only the current arena, with a bounded amount of work per frame.
    static uintptr_t chunk[0x10000 / sizeof(uintptr_t)];
    for (int batch = 0; batch < 16 && scanOffset < arena.size; ++batch) {
        const size_t bytes = std::min<size_t>(sizeof(chunk), arena.size - scanOffset);
        const uintptr_t start = arena.base + scanOffset;
        if (!copyBytes(start, chunk, bytes)) {
            forgetLocation();
            return 0;
        }
#if !defined(_WIN32) && !defined(PENGVIN_NATIVE)
        testScanned += bytes;
#endif
        for (size_t i = 0; i < bytes / sizeof(uintptr_t); ++i)
            if (chunk[i] == arena.mapType)
                inspectMap(start + i * sizeof(uintptr_t));
        scanOffset += bytes;
    }
    if (scanOffset < arena.size)
        return mask;
    mask = 0;
    for (int who = 0; who < 2; ++who) {
        bound[who] = ambiguous[who] ? Binding{} : found[who];
        if (resolve(bound[who], who, r, addr))
            mask |= 1u << who;
        found[who] = {};
        ambiguous[who] = false;
    }
    scanOffset = 0;
    // A lead that's wanted and not found (not in this arena yet, or a lock for one who isn't loaded): 2 s before the next
    // full search, then 4, 8, 16, 30 s, so a lead who never turns up doesn't cost a 64 MiB search every 2 s all session.
    missedPasses = (wanted & ~mask) ? std::min(missedPasses + 1, 5) : 0;
    retryAt = now + std::min(30.0, 2.0 * double(1 << std::max(0, missedPasses - 1)));
    return mask;
}
Value skillValue(const Record &r, Skill skill) {
    return skill == Strength ? r.strength : skill == Cardio ? r.cardio : Value{r.focusLevel, r.focusPoints, 0};
}
bool read(int who, Skill skill, Value &result) {
    Record r;
    uintptr_t address;
    if (who < 0 || who > 1 || !resolve(bound[who], who, r, address))
        return false;
    result = skillValue(r, skill);
    return true;
}
bool write(int who, Skill skill, Value desired) {
    Record r;
    uintptr_t base;
    const auto live = currentArena();
    if (!arena.base || live.base != arena.base || live.size != arena.size || live.mapType != arena.mapType || who < 0 || who > 1 ||
        !allowed(who, skill, desired) || !resolve(bound[who], who, r, base))
        return false;
    const auto old = skillValue(r, skill);
    const size_t bytes = skill == Focus ? 2 * sizeof(int) : sizeof(Value);
    const uintptr_t field = base + (skill == Strength ? offsetof(Record, strength)
                                    : skill == Cardio ? offsetof(Record, cardio)
                                                      : offsetof(Record, focusLevel));
    if (!(old == desired) && !replaceBytes(field, &old, &desired, bytes))
        return false;
    if (skill == Strength) {
        // Types 0..15 cover four strength and four weight grades. Lucia's
        // fifth strength grade has just one presentation, type 16, at any weight.
        const int shape = std::min(16, 4 * desired.level + r.weight);
        if (shape != r.body && !replaceBytes(base + offsetof(Record, body), &r.body, &shape, sizeof(shape))) {
            if (!(old == desired))
                replaceBytes(field, &desired, &old, bytes);
            return false;
        }
    }
    if (old.level != desired.level) {
        syncStat(who, skill, desired.level);
        if (skill == Strength)
            syncAppearance(who, desired.level);
        syncRewards(who, skill, old.level, desired.level);
    }
    Value verify;
    return read(who, skill, verify) && verify == desired;
}
bool fitness(int who, Fitness &out) {
    out = {};
    const int id = characterId(who);
    if (id < 0)
        return false;
    auto get = [id](int which) {
        const int v = attribute(id, which);
        return sane(v) ? v : -1;
    };
    out = {get(kAttrMaxHealth), get(kAttrMaxStamina), get(kAttrMuscle), get(kAttrWeight)};
    return out.maxHealth >= 0 || out.maxStamina >= 0 || out.muscle >= 0 || out.weight >= 0;
}
#if !defined(_WIN32) && !defined(PENGVIN_NATIVE)
size_t testScannedBytes() { return testScanned; }
void setTestArena(void *data, size_t length, uintptr_t mapType) {
    forgetLocation();
    testArena = {reinterpret_cast<uintptr_t>(data), length, mapType};
}
#endif
} // namespace training
