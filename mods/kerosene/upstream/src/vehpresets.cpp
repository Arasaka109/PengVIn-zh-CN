// Kerosene - vehicle presets: police, taxi and news versions, and the factory presets (0.9.2).
//
// In GTA VI a police Lowline isn't a model of its own: it's model `lowline` on its police mod kit (0x5542604E, the
// plain one is 0xA547B790), with a lightbar, sirens, push bar, police rims and livery. The game builds it from a
// preset: applying one of the police kit's presets to a plain Lowline turns it into the police car, kit and parts
// (tested in game 2026-12-06). The presets of every model and which are police / taxi / news come from the game files
// (research\vehicles\NOTES.md) and are listed in vehicles.txt under "Police & Service".
//
// Natives (letilav0/VISE's reading of build 1.0.2.1; the first three checked in game):
//   0xC16C62D9131B10A7 _GET_POSSIBLE_PRESETS_FOR_VEHICLE (vehicle, out*): the presets of the car's current kit, as the
//                      game's managed array (a pointer to it lands in the first cell): {.., count at +0x10, .., 4-byte
//                      hashes from +0x28}
//   0x6641A3E95C5A9BCF _APPLY_VEHICLE_PRESET_BY_HASH (vehicle, preset): kit, parts and livery of that preset
//   0xA94B764BC661FD57 _GET_MOD_ITEMS_ON_VEHICLE (vehicle, out*): the parts fitted now (same array layout)
// Every call is checked with nativeExists first; arrays are read only after VirtualQuery says the memory is there.
//
// Presets that leave the car without a body (0.10.0): every preset of two police kits, Stockade's 0x9E5792E8 (0x526BC3A0
// police, 0x6459677B harpoons) and Tempesta's 0xBADBDC96 (0x691E2C3B). In GTA VI the body is a part too (the plain
// Stockade's D4F4F125), and applying a preset takes off every part the preset doesn't list (0x03815BE0); these presets
// don't list the body, so only the wheels, lights and their own parts were left (in game 2026-12-07: a plain Stockade
// has D4F4F125 9ECDD611 D055CA61 240DEA09, after 0x526BC3A0 9ECDD611 D055CA61 240DEA09 A47C7007). applyKeepingBody puts
// the parts it took off back on with the game's own add routine (vmods::addPart). The tracker-free fallback never
// picks one of these for a plain car (trackers.cpp).
#include "kerosene.h"

#include <algorithm>

namespace vpresets {
namespace {
constexpr uint64_t kPossible = 0xC16C62D9131B10A7ull;
constexpr uint64_t kApply = 0x6641A3E95C5A9BCFull;
constexpr uint64_t kItemsOn = 0xA94B764BC661FD57ull;
constexpr uint32_t kBodyless[] = {0x526BC3A0u, 0x6459677Bu, 0x691E2C3Bu};  // sorted (binary search)
// What each of them must keep: the parts of the model's plain kit that its police kit doesn't have at all (each kit's
// item list in vehicleinfo.zmt, research/vehicles/NOTES.md). Everything else the preset takes off (the plain livery
// and trim: D7D5E0F2 C4DEF766 4C36BF72 on a Stockade) is meant to go, and putting it back gave a Gruppe Sechs van.
// Stockade: its plain kit DE7B4163 has 11 items the police kit 9E5792E8 lacks; a spawned Stockade carries D4F4F125,
// the body. Tempesta: of the four parts that brought its body back in game, 5CB36189 and F4594156 are plain-kit
// parts (the police kit BADBDC96 has 7 items, none of them); EBB4160E and 0F25DCF9 aren't kit parts.
struct Keep { uint32_t preset; uint32_t items[11]; };
constexpr Keep kKeep[] = {
    {0x526BC3A0u, {0xD4F4F125u, 0x88201601u, 0xF4E59FE4u, 0x44FD5428u, 0x41158B4Cu, 0x720D918Du, 0xF53E76ADu, 0xBE101AADu,
                   0xE2FFD230u, 0x004DED54u, 0x7633AF9Du}},
    {0x6459677Bu, {0xD4F4F125u, 0x88201601u, 0xF4E59FE4u, 0x44FD5428u, 0x41158B4Cu, 0x720D918Du, 0xF53E76ADu, 0xBE101AADu,
                   0xE2FFD230u, 0x004DED54u, 0x7633AF9Du}},
    {0x691E2C3Bu, {0x5CB36189u, 0xF4594156u}},
};
bool keeps(uint32_t preset, uint32_t item) {
    for (const Keep& k : kKeep)
        if (k.preset == preset)
            for (uint32_t i : k.items) if (i && i == item) return true;
    return false;
}

bool readablePtr(uint64_t p, size_t n) {
    if (p < 0x10000 || p + n < p) return false;
#ifdef PENGVIN_NATIVE
    MEMORY_BASIC_INFORMATION mi;
    for (uint64_t q = p & ~0xFFFull; q < p + n; q += 0x1000)
        if (!VirtualQuery(reinterpret_cast<void*>(q), &mi, sizeof(mi)) || mi.State != MEM_COMMIT ||
            (mi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) || !(mi.Protect & 0xEE))
            return false;
#endif
    return true;
}

// The game's managed array of 32-bit hashes (seen in game: 4-byte elements from +0x28, the count at +0x10).
std::vector<uint32_t> readHashes(uint64_t arr) {
    std::vector<uint32_t> out;
    if (!readablePtr(arr, 0x28)) return out;
    const uint64_t count = reinterpret_cast<const uint64_t*>(arr)[2];
    if (count == 0 || count > 1024 || !readablePtr(arr + 0x28, size_t(count) * 4)) return out;
    const uint32_t* d = reinterpret_cast<const uint32_t*>(arr + 0x28);
    for (uint64_t i = 0; i < count; ++i)
        if (d[i]) out.push_back(d[i]);
    return out;
}

std::vector<uint32_t> arrayCall(uint64_t native, const Vehicle& v) {
    if (!game::exists(v) || !game::nativeOk(native)) return {};
    alignas(16) uint64_t buf[8] = {};
    vh::invoke<void>(native, v, reinterpret_cast<Any>(buf));
    return readHashes(buf[0]);
}

bool sameSet(std::vector<uint32_t> a, std::vector<uint32_t> b) {
    std::sort(a.begin(), a.end());
    std::sort(b.begin(), b.end());
    return a == b;
}
}  // namespace

bool supported() { return game::nativeOk(kPossible) && game::nativeOk(kApply); }

bool bodyless(uint32_t preset) { return std::binary_search(std::begin(kBodyless), std::end(kBodyless), preset); }

std::vector<uint32_t> possible(const Vehicle& v) { return arrayCall(kPossible, v); }

std::vector<uint32_t> items(const Vehicle& v) { return arrayCall(kItemsOn, v); }

bool apply(const Vehicle& v, uint32_t preset) {
    if (!game::exists(v) || !preset || !game::nativeOk(kApply)) return false;
    vh::invoke<void>(kApply, v, uint64_t(preset));
    return true;
}

bool applyKeepingBody(const Vehicle& v, uint32_t preset) {
    if (!bodyless(preset)) return apply(v, preset);
    // The game's own list (vmods::parts) holds every item of the car, paint and livery included (a Stockade has ~110).
    // Only the parts in kKeep go back (the body): put back more and the plain livery returns (a Gruppe Sechs van).
    vmods::Info in;
    std::vector<vmods::Part> before, now;
    const std::vector<uint32_t> modsBefore = items(v);
    const bool readable = vmods::inspect(v, &in) && vmods::parts(in, &before) && !before.empty();
    if (!apply(v, preset)) return false;
    if (!readable) {
        util::log("presets: 0x%08X applied; this build can't read the car's parts, so its body can't be put back", preset);
        return true;
    }
    auto has = [](const std::vector<vmods::Part>& l, uint32_t h) {
        for (const vmods::Part& p : l) if (p.hash == h) return true;
        return false;
    };
    auto list = [](const std::vector<uint32_t>& l) {
        std::string s;
        for (uint32_t h : l) s += util::fmt(" %08X", h);
        return s.empty() ? std::string(" none") : s;
    };
    // The game swaps the parts over the next frames: wait until the list changes (at most ~1 s).
    bool changed = false;
    for (int f = 0; f < 30 && game::exists(v); ++f) {
        WAIT(0);
        if (!vmods::inspect(v, &in) || !vmods::parts(in, &now)) continue;
        for (const vmods::Part& p : before) changed = changed || !has(now, p.hash);
        for (const vmods::Part& p : now) changed = changed || !has(before, p.hash);
        if (changed) break;
    }
    if (!changed) {
        util::log("presets: 0x%08X: the parts didn't change (%zu), nothing to put back", preset, before.size());
        return true;
    }
    std::vector<uint32_t> back;
    for (const vmods::Part& p : before)
        if (!has(now, p.hash) && keeps(preset, p.hash) && vmods::addPart(in, p.def))
            back.push_back(p.hash);
    for (int f = 0; f < 5 && game::exists(v); ++f) WAIT(0);
    util::log("presets: 0x%08X keeps the body: mod items before%s | put back%s | now%s (%zu -> %zu items in all)", preset,
              list(modsBefore).c_str(), list(back).c_str(), list(items(v)).c_str(), before.size(), now.size());
    return true;
}

uint32_t kitOf(const Vehicle& v) {
    vmods::Info info;
    return vmods::inspect(v, &info) ? vmods::kit(info) : 0;
}

uint32_t matchParts(const Vehicle& v, const std::vector<uint32_t>& candidates, const std::vector<uint32_t>& parts) {
    for (uint32_t p : candidates) {
        if (!apply(v, p)) continue;
        if (sameSet(items(v), parts)) return p;
    }
    return 0;
}

// "name=Police Lowline;preset=0x..;presets=0x..,0x..;items=0x..,0x.." (vehicles.txt's 4th column) and back.
std::string encode(const Setup& s) {
    std::string out;
    auto sep = [&] { if (!out.empty()) out += ";"; };
    auto list = [&](const char* key, const std::vector<uint32_t>& v) {
        if (v.empty()) return;
        sep();
        out += key;
        for (size_t i = 0; i < v.size(); ++i) out += util::fmt(i ? ",0x%08X" : "0x%08X", v[i]);
    };
    if (!s.name.empty()) {
        std::string n = s.name;
        for (char& c : n) if (c == ';' || c == '|' || c == '=') c = ' ';
        out += "name=" + util::trim(n);
    }
    if (s.preset) { sep(); out += util::fmt("preset=0x%08X", s.preset); }
    list("presets=", s.presets);
    list("items=", s.items);
    return out;
}

Setup decode(const std::string& text) {
    Setup s;
    auto list = [](const std::string& val, std::vector<uint32_t>* v) {
        for (const std::string& it : util::split(val, ','))
            if (uint32_t h = uint32_t(strtoull(util::trim(it).c_str(), nullptr, 0))) v->push_back(h);
    };
    for (const std::string& part : util::split(text, ';')) {
        const std::string p = util::trim(part);
        const size_t eq = p.find('=');
        if (eq == std::string::npos) continue;
        const std::string k = util::lower(util::trim(p.substr(0, eq))), val = util::trim(p.substr(eq + 1));
        if (k == "preset") s.preset = uint32_t(strtoull(val.c_str(), nullptr, 0));
        else if (k == "name") s.name = val;
        else if (k == "presets") list(val, &s.presets);
        else if (k == "items") list(val, &s.items);
    }
    return s;
}
}  // namespace vpresets
