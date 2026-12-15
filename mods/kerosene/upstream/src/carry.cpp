// Kerosene - weapon carry limits: how many weapons of each kind the player character may carry.
//
// GTA VI lets Jason and Lucia carry 2 long guns, 2 handguns and 1 weapon of a third, limited kind
// (research\weapons\NOTES.md). The room check counts against three numbers in the character's weapon inventory.
// RESEARCH ONLY (lab `carry`): raising them was tested in game on 2026-12-05 and adds no places to carry (still 2 rifles,
// 2 pistols), because the weapons sit on fixed places on the body. Nothing in the menu calls raise / restore.
//
// What the menu does use: weaponClass(), the carry class the game's room check reads for a weapon (Loadouts sorts
// weapons into long guns / handguns / melee with it). The room check (RVA 0x1614B50) gets the weapon's item
// definition from the lookup at RVA 0x0081790 (read only: a table search by hash) and reads
// [[definition + 0x28] + 0x10] + 0x30: 3 long gun, 2 handgun, 1 the one-of-a-kind slot, anything else not limited.
//
// The numbers (game build 1.0.2.1 only; the offsets are checked against the game's own code before anything is used):
//   CInventory  = the game's inventory lookup (RVA 0x0B44D50: CInventory* (manager, inventory id)), manager at
//                 RVA 0x0A922BD8; the id comes from INVENTORY::_INVENTORY_GET_INVENTORY_ID_FROM_PED.
//   weapon part = CInventory + 0x190. Its carry limits, filled from a constant table (0, 2, 2, 2, 2, 1, 1, 50) plus 50:
//     +0x234 long guns (default +0x23C = 2, most +0x24C = 50)    set by the game at RVA 0x1AAC8D0 (and the native
//                                                                 INVENTORY::_SET_LONGARM_CARRY_LIMIT)
//     +0x238 handguns  (default +0x240 = 2, most +0x250 = 50)    set by the game at RVA 0x1AACA00
//     +0x244 the third kind (default +0x248 = 1)                 read by the room check at RVA 0x1614B50
//   The room check (RVA 0x1614B50) compares the number carried of the weapon's kind against these, nothing else.
// Long guns go through the game's own native (it takes the game's lock). The other two are plain numbers that only
// grow here; lowering them back is a plain write too, so Kerosene never makes the game take weapons away
// (the game's own setters remove the extra ones when a limit drops).
// Found by letilav0/VISE (MIT, docs/re-deep/inventory-weapons-combat-1.0.2.1); checked again for this file.
#include "kerosene.h"

#include <cstring>

namespace carry {

#if defined(PENGVIN_NATIVE)
namespace {
constexpr uint32_t kImageSize = 0x0B06D000u;
constexpr uint64_t kManagerRva = 0x0A922BD8;   // CInventoryManager*
constexpr uint64_t kLookupRva = 0x00B44D50;    // CInventory* (manager, int id), takes the manager's own lock
constexpr uint64_t kWeaponPart = 0x190;
constexpr uint64_t kLong = 0x234, kShort = 0x238, kThird = 0x244;  // the three limits; the rest of the block is read as a whole
constexpr uint64_t kDefinitionRva = 0x00081790;  // item definition* (uint32 hash)
constexpr uint64_t kInvFromPed = 0x5C09919CEC2DCB5Dull;   // INVENTORY::_INVENTORY_GET_INVENTORY_ID_FROM_PED
constexpr uint64_t kSetLongLimit = 0x8534B36C6846E0EFull;  // INVENTORY::_SET_LONGARM_CARRY_LIMIT(int inventory, int limit)

struct Sig { uint32_t rva; uint8_t n; uint8_t b[24]; };
// Every offset above, as the game's own instructions use it.
const Sig kSigs[] = {
    // _SET_LONGARM_CARRY_LIMIT's body: lookup(manager at 0x0A922BD8, id), then the long-gun setter on +0x190
    {0x04AA1460, 22, {0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x89, 0xD6, 0x89, 0xCA, 0x48, 0x8B, 0x0D, 0x67, 0x17, 0xE8, 0x05,
                      0xE8, 0xDA, 0x38, 0x0A, 0xFC}},
    {0x04AA147E, 7, {0x48, 0x8D, 0x8F, 0x90, 0x01, 0x00, 0x00}},
    // the lookup itself
    {0x00B44D50, 14, {0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8D, 0xB1, 0x00, 0x78, 0x00, 0x00}},
    // the setters: mov eax,[rcx+0x24C] ... mov [rsi+0x234],ecx / mov eax,[rcx+0x250] ... mov [rsi+0x238],ecx
    {0x01AAC8E4, 6, {0x8B, 0x81, 0x4C, 0x02, 0x00, 0x00}},
    {0x01AAC907, 6, {0x89, 0x8E, 0x34, 0x02, 0x00, 0x00}},
    {0x01AACA14, 6, {0x8B, 0x81, 0x50, 0x02, 0x00, 0x00}},
    {0x01AACA37, 6, {0x89, 0x8E, 0x38, 0x02, 0x00, 0x00}},
    // the room check: sub edi,[rsi+0x234] / [rsi+0x238] / [rsi+0x244]
    {0x01614BF8, 6, {0x2B, 0xBE, 0x34, 0x02, 0x00, 0x00}},
    {0x01614C39, 6, {0x2B, 0xBE, 0x38, 0x02, 0x00, 0x00}},
    {0x01614CD4, 6, {0x2B, 0xBE, 0x44, 0x02, 0x00, 0x00}},
    // the definition lookup, and the room check reading the class from it: mov r14,[rdx+0x28] / mov rax,[r14+0x10] ... mov eax,[rax+0x30]
    {0x00081790, 16, {0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x85, 0xC9, 0x0F}},
    {0x01614B68, 4, {0x4C, 0x8B, 0x72, 0x28}},
    {0x01614BC0, 12, {0x49, 0x8B, 0x46, 0x10, 0xBF, 0xFF, 0xFF, 0xFF, 0xFF, 0x8B, 0x40, 0x30}},
    // the default table the limits are filled from: 0, 2, 2, 2, 2, 1, 1, 50
    {0x0616ED20, 24, {0, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0}},
};

using LookupFn = uint64_t(__fastcall*)(uint64_t manager, int id);
using DefinitionFn = uint64_t(__fastcall*)(uint32_t hash);

uint64_t g_base = 0;
int g_state = 0;  // 0 not checked, 1 usable, -1 not usable
bool g_faulted = false;
std::string g_why;

bool readable(uint64_t p, size_t n) {
    if (p < 0x10000 || p + n < p) return false;
    MEMORY_BASIC_INFORMATION mi;
    for (uint64_t q = p & ~0xFFFull; q < p + n; q += 0x1000)
        if (!VirtualQuery(reinterpret_cast<void*>(q), &mi, sizeof(mi)) || mi.State != MEM_COMMIT ||
            (mi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) || !(mi.Protect & 0xEE))
            return false;
    return true;
}
bool writable(uint64_t p, size_t n) {
    if (!readable(p, n)) return false;
    MEMORY_BASIC_INFORMATION mi;
    return VirtualQuery(reinterpret_cast<void*>(p), &mi, sizeof(mi)) &&
           (mi.Protect & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY));
}
bool peek(uint64_t p, void* out, size_t n) {
    if (!readable(p, n)) return false;
    memcpy(out, reinterpret_cast<const void*>(p), n);
    return true;
}

bool check() {
    if (g_state) return g_state > 0;
    g_state = -1;
    g_base = reinterpret_cast<uint64_t>(getGameBase());
    uint32_t pe = 0, stamp = 0, size = 0;
    if (!g_base || !peek(g_base + 0x3C, &pe, 4) || pe < 0x40 || pe > 0x1000 || !peek(g_base + pe + 8, &stamp, 4) ||
        !peek(g_base + pe + 0x18 + 0x38, &size, 4)) {
        g_why = "the game image can't be read";
        return false;
    }
    if (stamp != KEROSENE_GAME_BUILD || size != kImageSize) {
        g_why = util::fmt("needs game build 1.0.2.1 (this one is %08X)", stamp);
        return false;
    }
    for (const Sig& s : kSigs) {
        uint8_t now[24] = {};
        if (!peek(g_base + s.rva, now, s.n) || memcmp(now, s.b, s.n) != 0) {
            g_why = util::fmt("the game's code at %08X isn't the expected one", s.rva);
            util::log("carry: locked: the bytes at RVA %08X don't match", s.rva);
            return false;
        }
    }
    g_state = 1;
    return true;
}

// ---- guarded game access. No C++ objects live in these functions (SEH rules). ------------------------------
uint64_t guardedLookup(int id) {
    PV_TRY {
        const uint64_t manager = *reinterpret_cast<const uint64_t*>(g_base + kManagerRva);
        if (!manager) return 0;
        return reinterpret_cast<LookupFn>(g_base + kLookupRva)(manager, id);
    } PV_EXCEPT (EXCEPTION_EXECUTE_HANDLER) {
        return ~0ull;
    }
}
// -2 faulted, -1 no definition / not a weapon, else the class.
int guardedClass(uint32_t hash) {
    PV_TRY {
        const uint64_t def = reinterpret_cast<DefinitionFn>(g_base + kDefinitionRva)(hash);
        if (!def) return -1;
        const uint64_t a = *reinterpret_cast<const uint64_t*>(def + 0x28);
        if (!a) return -1;
        const uint64_t b = *reinterpret_cast<const uint64_t*>(a + 0x10);
        if (!b) return -1;
        return int(*reinterpret_cast<const uint32_t*>(b + 0x30));
    } PV_EXCEPT (EXCEPTION_EXECUTE_HANDLER) {
        return -2;
    }
}
bool guardedRead(uint64_t part, uint32_t out[9]) {
    PV_TRY {
        memcpy(out, reinterpret_cast<const void*>(part + 0x230), 9 * sizeof(uint32_t));
        return true;
    } PV_EXCEPT (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}
bool guardedWrite(uint64_t address, uint32_t value) {
    PV_TRY {
        *reinterpret_cast<volatile uint32_t*>(address) = value;
        return true;
    } PV_EXCEPT (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

void fault(const char* where) {
    g_faulted = true;
    util::log("carry: %s faulted; carry limits are left alone for this session", where);
}

// The player's weapon part, after checking it holds what the game puts there (the defaults and the most).
int g_lastInv = 0;
uint64_t part(const Ped& p, Limits* out) {
    if (g_faulted || !check() || !p.valid()) return 0;
    const int id = vh::invoke<int>(kInvFromPed, p);
    if (id == 0 || id == -1) return 0;
    const uint64_t inv = guardedLookup(id);
    if (inv == ~0ull) { fault("the inventory lookup"); return 0; }
    if (!inv) return 0;
    const uint64_t wp = inv + kWeaponPart;
    uint32_t v[9] = {};  // +0x230 .. +0x250
    if (!readable(wp + 0x230, sizeof(v))) return 0;
    if (!guardedRead(wp, v)) { fault("reading the limits"); return 0; }
    // defaults 2 / 2 / 1 and most 50 / 50: anything else isn't the table the game fills this from
    if (v[3] != 2 || v[4] != 2 || v[6] != 1 || v[7] != 50 || v[8] != 50) {
        if (id != g_lastInv) util::log("carry: inventory %08X doesn't look like a character's (%u %u %u %u %u); left alone", uint32_t(id), v[3], v[4], v[6], v[7], v[8]);
        g_lastInv = id;
        return 0;
    }
    g_lastInv = id;
    if (out) {
        out->inventory = id;
        out->longGuns = int(v[1]);
        out->handguns = int(v[2]);
        out->third = int(v[5]);
    }
    return wp;
}
}  // namespace

bool supported(std::string* why) {
    const bool ok = !g_faulted && check();
    if (why) *why = g_faulted ? std::string("turned off after a fault") : g_why;
    return ok;
}

bool read(const Ped& p, Limits* out) { return part(p, out) != 0; }

int weaponClass(uint32_t hash) {
    if (g_faulted || !check() || !hash) return -1;
    const int c = guardedClass(hash);
    if (c == -2) { fault("the weapon definition lookup"); return -1; }
    return (c >= 0 && c <= 16) ? c : -1;  // anything stranger isn't the field we think it is
}

bool raise(const Ped& p, int to) {
    Limits now;
    const uint64_t wp = part(p, &now);
    if (!wp) return false;
    to = std::max(1, std::min(kMost, to));
    if (now.longGuns < to) vh::invoke<BOOL>(kSetLongLimit, now.inventory, to);  // the game's own setter, under its lock
    if (now.handguns < to && writable(wp + kShort, 4) && !guardedWrite(wp + kShort, uint32_t(to))) { fault("the handgun limit"); return false; }
    if (now.third < to && writable(wp + kThird, 4) && !guardedWrite(wp + kThird, uint32_t(to))) { fault("the third limit"); return false; }
    Limits after;
    if (!part(p, &after)) return false;
    if (now.longGuns < to || now.handguns < to || now.third < to)
        util::log("carry: inventory %08X limits %d/%d/%d -> %d/%d/%d", uint32_t(now.inventory), now.longGuns, now.handguns, now.third,
                  after.longGuns, after.handguns, after.third);
    return after.longGuns >= to && after.handguns >= to && after.third >= to;
}

bool restore(const Ped& p) {
    Limits now;
    const uint64_t wp = part(p, &now);
    if (!wp) return false;
    // Plain writes back to the game's defaults: nothing you carry is taken away (the game's setters would).
    bool ok = guardedWrite(wp + kLong, 2) && guardedWrite(wp + kShort, 2) && guardedWrite(wp + kThird, 1);
    if (!ok) { fault("restoring the limits"); return false; }
    util::log("carry: inventory %08X limits back to 2/2/1 (from %d/%d/%d)", uint32_t(now.inventory), now.longGuns, now.handguns, now.third);
    return true;
}
#else
bool supported(std::string* why) { if (why) *why = "Windows build only"; return false; }
bool read(const Ped&, Limits*) { return false; }
int weaponClass(uint32_t) { return -1; }
bool raise(const Ped&, int) { return false; }
bool restore(const Ped&) { return false; }
#endif

}  // namespace carry
