// Kerosene - Mod Shop and Wheels & Tires (0.11.1): every slot the vehicle you're in has, every part the game lists for
// it, the parts its other kits carry, and every part in the game for a slot.
//
// The base is Gamen0ut's pull request #133 (issue #128 by fraustiz; the method from menyoo-dx12, MIT): the game lists a
// car's slots (vmods::slotList) and the parts each slot accepts (vmods::slotParts). #133 used ten slots with numbered
// parts and fitted "the last listed" as the best everywhere, body parts included. Here:
//   - every slot the car has, grouped as a mod shop groups them (Performance, Body, Wheels & Tires, Paint & Wraps,
//     Lights, Windows & Interior, Police & Emergency, Plates, Advanced), named from the game files: a slot's hash is
//     joaat of its name in _common/modtypes, a part's name is the catalog's English name (data\vehicle_parts.txt,
//     tools/re/gen_vehicle_data.py);
//   - Full Upgrade changes performance only (engine, brakes, gearbox, suspension, intake, engine parts), and picks the
//     highest "Stage" / "Level" by name, the last listed only when the names don't say; the looks stay;
//   - Back to Stock puts back every slot Kerosene changed on that car (the last six cars are remembered);
//   - Parts for This Vehicle: the parts its other kits' presets carry (police bars, service liveries...: about 333 a model,
//     data\vehicle_model_parts.txt), and Every Part in the Game for that slot (the game's mod item catalog). Those aren't
//     in the car's kit, so the fit native refuses them: they go on with the game's own add routine (no kit check,
//     vmods::addPart). A part made for another model may not show on this one.
// Fitting is the mod shop's way: what's in the slot off, the new part on (fit native 0xF8D9720AB9633C40), checked in its
// slot 0.4 s later; a part the native didn't take is tried once more with the game's add. Everything on the UI fiber,
// except fits made by a job (Saved Vehicles), which only queue their checks.
#include "kerosene.h"

#include <algorithm>
#include <cstdlib>
#include <cstring>
#include <map>
#include <unordered_map>

namespace vshop {
namespace {
constexpr uint64_t kGetSlot = 0x5F92584040AFFA8Bull;
constexpr uint64_t kFit = 0xF8D9720AB9633C40ull;
constexpr uint64_t kRemove = 0xBAF45734DD937C4Eull;
constexpr uint64_t kItemSlot = 0xAC7E989CA0303B7Aull;  // (item) -> the slot it goes in

// ---- data\vehicle_parts.txt -------------------------------------------------------------------------------------
struct SlotInfo { uint32_t hash = 0; std::string group, name; };
std::vector<SlotInfo> g_slots;                       // in the Mod Shop's order
std::unordered_map<uint32_t, size_t> g_slotIndex;    // hash -> g_slots
std::unordered_map<uint32_t, std::string> g_parts;   // item hash -> English name
std::map<std::string, std::vector<Kit>> g_kits;      // model -> its kits, its own first
bool g_loaded = false;
bool g_missing = false;  // data\vehicle_parts.txt isn't there (Kerosene.asi copied without its data folder)

const char* const kGroups[] = {"Performance", "Body", "Wheels & Tires", "Paint & Wraps", "Lights", "Windows & Interior",
                               "Police & Emergency", "Plates", "Advanced"};
constexpr int kGroupCount = int(sizeof(kGroups) / sizeof(kGroups[0]));
constexpr int kWheels = 2, kAdvanced = 8;

void load() {
    if (g_loaded) return;
    g_loaded = true;
    const std::wstring path = util::dataDir() + L"vehicle_parts.txt";
    const std::vector<std::string> lines = util::readLines(path);
    for (const std::string& l : lines) {
        if (l.size() < 3 || l[1] != '|') continue;
        const std::vector<std::string> p = util::split(l, '|');
        if (l[0] == 'P' && p.size() >= 3) {
            g_parts[uint32_t(strtoul(p[1].c_str(), nullptr, 16))] = p[2];
        } else if (l[0] == 'S' && p.size() >= 4) {
            SlotInfo s;
            s.hash = uint32_t(strtoul(p[1].c_str(), nullptr, 16));
            s.group = p[2];
            s.name = p[3];
            if (!g_slotIndex.count(s.hash)) {
                g_slotIndex[s.hash] = g_slots.size();
                g_slots.push_back(s);
            }
        } else if (l[0] == 'K' && p.size() >= 4) {
            Kit k;
            k.kit = uint32_t(strtoul(p[2].c_str(), nullptr, 16));
            k.name = p[3];
            if (p.size() >= 5)
                for (const std::string& h : util::split(p[4], ','))
                    if (const uint32_t v = uint32_t(strtoul(util::trim(h).c_str(), nullptr, 16))) k.presets.push_back(v);
            g_kits[p[1]].push_back(k);
        }
    }
    util::log("mod shop: %s: %zu slots, %zu part names, %zu models' kits", util::toUtf8(path).c_str(), g_slots.size(),
              g_parts.size(), g_kits.size());
    if (g_slots.empty()) {
        g_missing = true;
        util::notify("Kerosene\\vehicle_parts.txt is missing: copy Kerosene's whole data folder, not only Kerosene.asi "
                     "(the Mod Shop can't name or group anything without it)");
    }
}

int groupOf(uint32_t slot) {
    load();
    const auto it = g_slotIndex.find(slot);
    if (it == g_slotIndex.end()) return kAdvanced;
    for (int g = 0; g < kGroupCount; ++g)
        if (g_slots[it->second].group == kGroups[g]) return g;
    return kAdvanced;
}

// ---- reading and fitting ------------------------------------------------------------------------------------------
bool natives() { return game::nativeOk(kGetSlot) && game::nativeOk(kFit) && game::nativeOk(kRemove); }
void nativeFit(const Vehicle& v, uint32_t item) { vh::invoke<void>(kFit, v, uint64_t(item), uint64_t(0)); }
void nativeRemove(const Vehicle& v, uint32_t item) { vh::invoke<void>(kRemove, v, uint64_t(item)); }

// The car's mod component, found once a second at most: finding it reads memory with VirtualQuery, about 3 ms a call under
// larp (research/vehicles/NOTES.md), and a group page reads every slot of the car.
struct InfoCache { Vehicle v; vmods::Info in; bool ok = false; double at = 0; };
InfoCache g_info;
const vmods::Info* infoOf(const Vehicle& v) {
    const double now = util::now();
    if (g_info.v != v || now >= g_info.at) {
        g_info.v = v;
        g_info.at = now + 1.0;
        g_info.ok = game::exists(v) && vmods::inspect(Entity(v), &g_info.in) && g_info.in.ecs;
    }
    return g_info.ok ? &g_info.in : nullptr;
}

bool gameAdd(const Vehicle& v, uint32_t item) {
    const vmods::Info* info = infoOf(v);
    if (!info || !info->compC1E) return false;
    const vmods::Info& in = *info;
    uint64_t def = 0;
    if (!vmods::findItems(&item, 1, &def) || !def) return false;
    return vmods::addPart(in, def);
}

// The parts Kerosene changed on a car, as they were before (Back to Stock). The last six cars.
struct Stock { Vehicle v; std::map<uint32_t, uint32_t> items; };
std::vector<Stock> g_stock;
Stock* stockOf(const Vehicle& v, bool make) {
    for (Stock& s : g_stock)
        if (s.v == v) return &s;
    if (!make) return nullptr;
    if (g_stock.size() >= 6) g_stock.erase(g_stock.begin());
    g_stock.push_back({v, {}});
    return &g_stock.back();
}
void rememberStock(const Vehicle& v, uint32_t slot, int64_t cur) {
    if (cur < 0) return;  // unknown: nothing to put back
    Stock* s = stockOf(v, true);
    if (!s->items.count(slot)) s->items[slot] = uint32_t(cur);
}

// Fits waiting for their check, and batches (Full Upgrade, a saved vehicle) that say how many took when all are checked.
struct Pending { Vehicle v; uint32_t slot = 0, item = 0; double at = 0; bool added = false; int batch = 0; };
struct Batch { int id = 0; std::string what; int total = 0, done = 0, took = 0; };
std::vector<Pending> g_pending;
std::vector<Batch> g_batches;
int g_nextBatch = 1, g_openBatch = 0;
bool g_saidRefused = false;

void finish(int batch, bool took) {
    if (!batch) return;
    for (size_t i = 0; i < g_batches.size(); ++i) {
        Batch& b = g_batches[i];
        if (b.id != batch) continue;
        ++b.done;
        b.took += took ? 1 : 0;
        if (b.done >= b.total) {
            util::log("mod shop: %s: %d of %d parts in their slots", b.what.c_str(), b.took, b.total);
            util::notify(i18n::tr("%s: %d of %d parts on").c_str(), b.what.c_str(), b.took, b.total);
            g_batches.erase(g_batches.begin() + long(i));
        }
        return;
    }
}

// ---- the car's slots and parts ------------------------------------------------------------------------------------
// Read for the car you're in when a page opens (the game's own lists, vmods); empty off build 1.0.2.1.
struct Car {
    Vehicle v;
    uint64_t model = 0;
    bool readable = false;
    std::vector<uint32_t> slots;
    std::map<uint32_t, std::vector<uint32_t>> parts;
};
Car g_car;
const Car& car(bool fresh) {
    const Vehicle v = game::vehicle();
    if (!fresh && v == g_car.v && game::exists(v)) return g_car;
    g_car = Car{};
    g_car.v = v;
    if (!game::exists(v)) return g_car;
    g_car.model = game::modelOf(v);
    const vmods::Info* in = infoOf(v);
    if (!in || !vmods::slotList(*in, &g_car.slots)) return g_car;
    g_car.readable = true;
    for (uint32_t s : g_car.slots) vmods::slotParts(*in, s, &g_car.parts[s]);
    // What the game listed, once per car (ViceHook.log): every slot, how many parts, and the part in it.
    static Vehicle s_logged;
    if (s_logged != v) {
        s_logged = v;
        size_t withParts = 0, total = 0;
        std::string line;
        for (uint32_t s : g_car.slots) {
            const size_t n = g_car.parts[s].size();
            withParts += n ? 1 : 0;
            total += n;
            line += util::fmt(" %s=%zu", slotName(s).c_str(), n);
        }
        util::log("mod shop: %s: %zu slots, %zu with parts listed, %zu parts:%s", models::vehicleName(g_car.model).c_str(),
                  g_car.slots.size(), withParts, total, line.c_str());
    }
    return g_car;
}
const std::vector<uint32_t>& listed(uint32_t slot) {
    static const std::vector<uint32_t> none;
    const auto it = g_car.parts.find(slot);
    return it == g_car.parts.end() ? none : it->second;
}
bool hasSlot(uint32_t slot) { return std::find(g_car.slots.begin(), g_car.slots.end(), slot) != g_car.slots.end(); }

// Parts for This Vehicle: its model's parts across all its kits (data\vehicle_model_parts.txt), by the slot the game
// says each goes in. Read for one model at a time.
uint64_t g_mpModel = 0;
std::map<uint32_t, std::vector<uint32_t>> g_modelParts;
const std::vector<uint32_t>& modelParts(uint32_t slot) {
    static const std::vector<uint32_t> none;
    if (g_mpModel != g_car.model) {
        g_mpModel = g_car.model;
        g_modelParts.clear();
        const models::Model* m = models::find(models::VEHICLES, g_car.model);
        if (m && game::nativeOk(kItemSlot)) {
            const std::string prefix = util::lower(m->name) + "|";
            for (const std::string& l : util::readLines(util::dataDir() + L"vehicle_model_parts.txt")) {
                if (l.compare(0, prefix.size(), prefix) != 0) continue;
                int n = 0;
                for (const std::string& h : util::split(l.substr(prefix.size()), ',')) {
                    const uint32_t item = uint32_t(strtoul(h.c_str(), nullptr, 16));
                    if (!item) continue;
                    const uint32_t s = vh::invoke<uint32_t>(kItemSlot, uint64_t(item));
                    if (s && s != item) g_modelParts[s].push_back(item), ++n;
                }
                util::log("mod shop: %s: %d parts of its kits in %zu slots", m->name.c_str(), n, g_modelParts.size());
                break;
            }
        }
    }
    const auto it = g_modelParts.find(slot);
    return it == g_modelParts.end() ? none : it->second;
}

// Every Part in the Game: the catalog by slot. The slot each item's meta names is used when the game's own slot native
// agrees with it on a sample; otherwise the native is asked for every item, a thousand a frame (vshop::tick).
std::vector<vmods::CatalogItem> g_catalog;
std::unordered_map<uint32_t, std::vector<uint32_t>> g_bySlot;
int g_catalogState = 0;  // 0 not read, 1 reading by native, 2 ready, -1 unreadable
size_t g_classifyAt = 0;
void readCatalog() {
    if (g_catalogState) return;
    if (!vmods::catalog(&g_catalog) || g_catalog.empty()) {
        g_catalogState = -1;
        return;
    }
    int sample = 0, agree = 0;
    if (game::nativeOk(kItemSlot))
        for (size_t i = 0; i < g_catalog.size() && sample < 64; i += std::max<size_t>(1, g_catalog.size() / 64)) {
            if (!g_catalog[i].slot) continue;
            ++sample;
            agree += vh::invoke<uint32_t>(kItemSlot, uint64_t(g_catalog[i].hash)) == g_catalog[i].slot ? 1 : 0;
        }
    const bool trustMeta = sample >= 8 && agree * 10 >= sample * 9;
    util::log("mod shop: catalog %zu mod items; the meta's slot agrees with the game's on %d of %d: %s", g_catalog.size(), agree,
              sample, trustMeta ? "used as it is" : "every item asked instead");
    if (trustMeta || !game::nativeOk(kItemSlot)) {
        for (const vmods::CatalogItem& c : g_catalog)
            if (c.slot) g_bySlot[c.slot].push_back(c.hash);
        g_catalogState = 2;
    } else {
        g_catalogState = 1;
        g_classifyAt = 0;
    }
}

// ---- names --------------------------------------------------------------------------------------------------------
// A colour in words, from the RGB the game gives a paint: hue, and dark / light / pale, or a grey by its lightness.
std::string colourWords(int r, int g, int b) {
    const float R = r / 255.f, G = g / 255.f, B = b / 255.f;
    const float mx = std::max(R, std::max(G, B)), mn = std::min(R, std::min(G, B)), l = (mx + mn) / 2.f, d = mx - mn;
    const float s = d < 1e-4f ? 0.f : d / (1.f - std::fabs(2.f * l - 1.f));
    if (s < 0.12f || d < 0.06f) {
        if (l < 0.08f) return i18n::tr("Black");
        if (l > 0.92f) return i18n::tr("White");
        if (l < 0.3f) return i18n::tr("Dark Grey");
        if (l > 0.62f) return i18n::tr("Silver");
        return i18n::tr("Grey");
    }
    float h = 0.f;
    if (mx == R) h = std::fmod((G - B) / d, 6.f);
    else if (mx == G) h = (B - R) / d + 2.f;
    else h = (R - G) / d + 4.f;
    h *= 60.f;
    if (h < 0.f) h += 360.f;
    static const struct { float to; const char* name; } kHues[] = {
        {12, "Red"}, {40, "Orange"}, {52, "Gold"}, {68, "Yellow"}, {90, "Lime"}, {150, "Green"}, {175, "Teal"}, {195, "Cyan"},
        {215, "Sky Blue"}, {245, "Blue"}, {270, "Indigo"}, {290, "Purple"}, {320, "Magenta"}, {345, "Pink"}, {361, "Red"}};
    const char* hue = "Red";
    for (const auto& k : kHues) if (h < k.to) { hue = k.name; break; }
    // The whole name is one text ("Dark Red", "Muted Light Blue"), so each language words it its own way (the order of
    // the words, agreement) and "Light" here never shares a translation with the weather's "Light".
    std::string name = hue;
    if (name == "Orange" && l < 0.35f) name = "Brown";
    else if (name == "Red" && l > 0.7f) name = "Pink";
    else if (l < 0.35f) name = "Dark " + name;
    else if (l > 0.75f) name = "Pale " + name;
    else if (l > 0.6f) name = "Light " + name;
    if (s < 0.3f && l >= 0.35f && l <= 0.75f) name = "Muted " + name;
    return i18n::tr(name);
}

// The colour the game gives an item, asked once (-1: none: it isn't a colour).
std::unordered_map<uint32_t, int32_t> g_colours;
int32_t colourOf(uint32_t item) {
    const auto it = g_colours.find(item);
    if (it != g_colours.end()) return it->second;
    uint8_t r = 0, g = 0, b = 0;
    const int32_t c = vmods::itemColour(item, &r, &g, &b) ? int32_t((r << 16) | (g << 8) | b) : -1;
    g_colours[item] = c;
    return c;
}

bool named(uint32_t item) {
    load();
    return g_parts.count(item) > 0;
}

// What a part is called on a page: the game's name (a paint with its colour: "Jade #2E8B57"); a colour the game has no
// name for by its colour ("Dark Red #8B1E1E"); a part of the model's own with no name in the game's files by its slot and
// place ("Spoiler 3 (factory)", *unnamed counts them on the page; without it "Factory part").
std::string label(uint32_t slot, uint32_t item, int* unnamed) {
    if (!item) return i18n::tr("None");
    const int32_t c = colourOf(item);
    const std::string hex = c >= 0 ? util::fmt(" #%06X", unsigned(c)) : std::string();
    if (named(item)) return partName(item) + hex;
    if (c >= 0) return colourWords((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF) + hex;
    if (!unnamed) return i18n::tr("Factory part");
    return util::fmt(i18n::tr("%s %d (factory)").c_str(), slotName(slot).c_str(), ++*unnamed);
}
std::string itemName(uint32_t item) { return label(0, item, nullptr); }

// What a page shows: the car you're in, its name.
std::string carName() {
    const std::string n = models::vehicleName(g_car.model);
    return n.empty() ? util::fmt("0x%016llX", (unsigned long long)g_car.model) : n;
}

// The item in the open slot page's slot, read at most every 0.3 s (each read walks the game's mod component).
uint32_t g_slot = 0;  // the slot page's slot
struct Cur { Vehicle v; uint32_t slot = 0; int64_t item = -1; double at = 0; };
Cur g_cur;
int64_t current(uint32_t slot) {
    const double now = util::now();
    const Vehicle v = game::vehicle();
    if (g_cur.v != v || g_cur.slot != slot || now >= g_cur.at) g_cur = {v, slot, game::exists(v) ? readSlot(v, slot) : -1, now + 0.3};
    return g_cur.item;
}

// ---- Full Upgrade, Back to Stock, Random Look --------------------------------------------------------------------------
// Performance slots Full Upgrade fills: not nitrous (a button to fire), weight, drivetrain or pro builds (whole looks).
bool upgradeSlot(uint32_t slot) {
    static const uint32_t skip[] = {util::joaat("boost"), util::joaat("weight"), util::joaat("drive"), util::joaat("probuild_presets")};
    for (uint32_t s : skip) if (s == slot) return false;
    return groupOf(slot) == 0;
}
// The best of a slot's parts: the highest "Stage N" / "Level N" / "N" in its name, else the last the game lists.
uint32_t best(const std::vector<uint32_t>& parts) {
    uint32_t pick = parts.empty() ? 0 : parts.back();
    int top = -1;
    for (uint32_t p : parts) {
        const std::string n = util::lower(partName(p));
        int rank = -1;
        for (const char* w : {"stage ", "level ", "tier "}) {
            const size_t at = n.find(w);
            if (at != std::string::npos) rank = atoi(n.c_str() + at + strlen(w));
        }
        if (rank > top) top = rank, pick = p;
    }
    return pick;
}

Vehicle needCar() {
    const Vehicle v = game::vehicle();
    if (!game::exists(v)) { util::notify("Get in a vehicle first"); return Vehicle{}; }
    if (!natives()) { util::notify("This game build doesn't have the mod item natives"); return Vehicle{}; }
    return v;
}

void fullUpgrade() {
    const Vehicle v = needCar();
    if (!v.valid()) return;
    const Car& c = car(true);
    if (!c.readable) return util::notify("The parts list can't be read on this game build (1.0.2.1 only)");
    beginBatch(i18n::tr("Full Upgrade"));
    int n = 0, already = 0;
    for (uint32_t s : c.slots) {
        if (!upgradeSlot(s) || listed(s).empty()) continue;
        const uint32_t item = best(listed(s));
        util::log("mod shop: Full Upgrade: %s (%08X): %s (%08X) of %zu", slotName(s).c_str(), s, partName(item).c_str(), item, listed(s).size());
        if (readSlot(v, s) == int64_t(item)) { ++already; continue; }
        fit(v, s, item, false);
        ++n;
    }
    endBatch();
    if (!n) util::notify(already ? i18n::tr("Already fully upgraded (%d slots)").c_str() : i18n::tr("The game lists no upgrade parts for this vehicle").c_str(), already);
}

void backToStock() {
    const Vehicle v = needCar();
    if (!v.valid()) return;
    Stock* s = stockOf(v, false);
    if (!s || s->items.empty()) return util::notify("Kerosene hasn't changed this vehicle's parts");
    const std::map<uint32_t, uint32_t> items = s->items;
    beginBatch(i18n::tr("Back to Stock"));
    int n = 0;
    for (const auto& kv : items)
        if (readSlot(v, kv.first) != int64_t(kv.second)) { fit(v, kv.first, kv.second, true); ++n; }
    endBatch();
    if (!n) util::notify("Already on its own parts");
}

// A random part in every slot of the looks (body, rims, tires, livery, lights): the performance and the sizes stay.
void randomLook() {
    const Vehicle v = needCar();
    if (!v.valid()) return;
    const Car& c = car(true);
    if (!c.readable) return util::notify("The parts list can't be read on this game build (1.0.2.1 only)");
    static const uint32_t looks[] = {util::joaat("wheels"), util::joaat("tyre_presets"), util::joaat("livery"),
                                     util::joaat("livery_layer_2"), util::joaat("tyres_sidewall_sticker")};
    static bool s_seeded = false;
    if (!s_seeded) { s_seeded = true; srand(unsigned(GetTickCount())); }
    beginBatch(i18n::tr("Random Look"));
    for (uint32_t s : c.slots) {
        const int g = groupOf(s);
        bool pick = g == 1 || g == 4;
        for (uint32_t l : looks) pick = pick || l == s;
        const std::vector<uint32_t>& parts = listed(s);
        if (!pick || parts.size() < 2) continue;
        fit(v, s, parts[size_t(rand()) % parts.size()], false);
    }
    endBatch();
}

// ---- pages -----------------------------------------------------------------------------------------------------------
int g_root = -1, g_groupPage = -1, g_slotPage = -1, g_moreParts = -1, g_everyPart = -1, g_wheels = -1;
int g_group = 0;
bool g_everything = false;  // Show Every Slot: slots this car doesn't list too, and Every Part in the Game
bool g_bulletproof = false;

std::string countText(size_t n) { return n ? util::fmt("%zu", n) : std::string(); }

int g_unnamedOnPage = 0;  // the unnamed parts numbered on the page being built
void partRow(ui::Menu& m, uint32_t slot, uint32_t item, bool anyPart, const char* desc) {
    m.action(label(slot, item, &g_unnamedOnPage), desc, [slot, item, anyPart] {
         const Vehicle v = needCar();
         if (v.valid()) fit(v, slot, item, anyPart);
     })
        .val([slot, item] { return current(slot) == int64_t(item) ? i18n::tr("Fitted") : std::string(); });
}

void buildSlot(ui::Menu& m) {
    load();
    g_unnamedOnPage = 0;
    const Car& c = car(false);
    m.title = slotName(g_slot);
    if (!game::exists(c.v)) { m.info("Get in a vehicle", "The parts listed are the ones the vehicle you're in accepts."); return; }
    const std::vector<uint32_t>& parts = listed(g_slot);
    if (Stock* s = stockOf(c.v, false))
        if (s->items.count(g_slot)) {
            const uint32_t own = s->items[g_slot];
            m.action(util::fmt(i18n::tr("Stock: %s").c_str(), itemName(own).c_str()), "What this vehicle had in this slot before "
                     "Kerosene changed it.", [own] {
                const Vehicle v = needCar();
                if (v.valid()) fit(v, g_slot, own, true);
            });
        }
    m.action("Remove", "Takes the part in this slot off, leaving the slot empty (some slots, like the body or the rims, "
             "need a part: the game may put one back).", [] {
         const Vehicle v = needCar();
         if (v.valid()) fit(v, g_slot, 0, false);
     })
        .val([] { return current(g_slot) == 0 ? i18n::tr("Empty") : std::string(); });
    // Named parts first (in the game's order), then colours, then the model's own parts with no name in the game's files.
    std::vector<uint32_t> order = parts;
    std::stable_sort(order.begin(), order.end(), [](uint32_t a, uint32_t b) {
        auto rank = [](uint32_t i) { return named(i) ? 0 : colourOf(i) >= 0 ? 1 : 2; };
        return rank(a) < rank(b);
    });
    for (uint32_t item : order) partRow(m, g_slot, item, false, "A part the game lists for this vehicle. On at once, as in a mod shop.");
    size_t more = 0;
    for (uint32_t item : modelParts(g_slot)) more += std::find(parts.begin(), parts.end(), item) == parts.end() ? 1 : 0;
    if (parts.empty()) {
        // Nothing the shop sells here: this model's other versions' parts right on the page, else the game's whole list for
        // the slot, so the page is never empty (both go on with the game's add routine).
        for (uint32_t item : modelParts(g_slot))
            partRow(m, g_slot, item, true, "A part of one of this model's other versions. Put on with the game's own add routine.");
        if (!more) {
            readCatalog();
            const auto it = g_bySlot.find(g_slot);
            if (g_catalogState == 2 && it != g_bySlot.end() && !it->second.empty()) {
                std::vector<std::pair<std::string, uint32_t>> rows;
                for (uint32_t item : it->second) rows.emplace_back(itemName(item), item);
                std::sort(rows.begin(), rows.end());
                for (size_t i = 0; i < rows.size() && i < 300; ++i)
                    partRow(m, g_slot, rows[i].second, true, "A part from the game's catalog. Put on with the game's own add routine.");
                if (rows.size() > 300) m.info("More", "Every Part in the Game below has them all, with a search.",
                                              [n = rows.size() - 300] { return util::fmt("+%zu", n); });
            } else {
                m.info("No parts listed", c.readable ? "The game lists no part for this slot on this vehicle." :
                       "The parts list is read from the game: build 1.0.2.1 only.");
            }
        }
        more = 0;  // shown above already
    }
    if (more)
        m.link("Parts for This Vehicle", g_moreParts, "Parts made for this model that its kit doesn't sell here: from its "
               "police, taxi, service and special versions (light bars, bumpers, liveries...). Put on with the game's own "
               "add routine.")
            .val([more] { return countText(more); })
            .exp();
    m.link("Every Part in the Game", g_everyPart, "Every part the game has for this slot, from every vehicle. Parts made for "
           "another model may not show on this one, or sit in the wrong place. Search to narrow the list.",
           [] { ui::get(g_everyPart).filter.clear(); })
        .exp();
}

void buildMoreParts(ui::Menu& m) {
    g_unnamedOnPage = 0;
    const Car& c = car(false);
    m.title = slotName(g_slot);
    if (!game::exists(c.v)) { m.info("Get in a vehicle", ""); return; }
    const std::vector<uint32_t>& parts = listed(g_slot);
    for (uint32_t item : modelParts(g_slot))
        if (std::find(parts.begin(), parts.end(), item) == parts.end())
            partRow(m, g_slot, item, true, "A part of one of this model's other versions. Put on with the game's own add routine.");
}

void buildEveryPart(ui::Menu& m) {
    g_unnamedOnPage = 0;
    const Car& c = car(false);
    m.title = slotName(g_slot);
    m.action("Search...", "Type part of a name (\"carbon\", \"stage\", \"drift\").", [] {
         ui::textInput(i18n::tr("Search parts:"), ui::get(g_everyPart).filter, [](const std::string& s) {
             ui::get(g_everyPart).filter = util::trim(s);
             ui::refresh();
         });
     })
        .val([] { return ui::get(g_everyPart).filter.empty() ? i18n::tr("(type)") : "\"" + ui::get(g_everyPart).filter + "\""; });
    if (!game::exists(c.v)) { m.info("Get in a vehicle", ""); return; }
    readCatalog();
    if (g_catalogState < 0) { m.info("Catalog", "The game's mod item catalog is read from memory: build 1.0.2.1 only.", [] { return i18n::tr("unavailable"); }); return; }
    if (g_catalogState == 1) {
        m.info("Reading the game's catalog...", "Once, a moment the first time.",
               [] { return util::fmt("%zu%%", g_catalog.empty() ? size_t(0) : g_classifyAt * 100 / g_catalog.size()); });
        return;
    }
    const auto it = g_bySlot.find(g_slot);
    if (it == g_bySlot.end() || it->second.empty()) { m.info("No parts", "The game's catalog has no part for this slot."); return; }
    const std::string f = util::lower(m.filter);
    std::vector<std::pair<std::string, uint32_t>> rows;
    for (uint32_t item : it->second) {
        const std::string n = itemName(item);
        if (!f.empty() && util::lower(n).find(f) == std::string::npos) continue;
        rows.emplace_back(n, item);
    }
    std::sort(rows.begin(), rows.end());
    constexpr size_t kMax = 800;
    m.info("Parts", "In this slot, in the whole game (named ones first by name).", [n = rows.size()] { return util::fmt("%zu", n); });
    for (size_t i = 0; i < rows.size() && i < kMax; ++i)
        partRow(m, g_slot, rows[i].second, true, "A part from the game's catalog. Put on with the game's own add routine.");
    if (rows.size() > kMax) m.info("More", "Search to narrow the list.", [n = rows.size() - kMax] { return util::fmt("+%zu", n); });
}

// A group's slots: the car's own, or every slot of the group with Show Every Slot.
std::vector<uint32_t> groupSlots(int g) {
    std::vector<uint32_t> out;
    load();
    for (const SlotInfo& s : g_slots)
        if (groupOf(s.hash) == g && (hasSlot(s.hash) || g_everything)) out.push_back(s.hash);
    for (uint32_t s : g_car.slots)  // a slot the game lists that vehicle_parts.txt doesn't know: Advanced
        if (!g_slotIndex.count(s) && g == kAdvanced) out.push_back(s);
    return out;
}

void slotLinks(ui::Menu& m, std::vector<uint32_t> slots) {
    // Slots with parts the game lists first (in the Mod Shop's order), the rest after them.
    std::stable_sort(slots.begin(), slots.end(), [](uint32_t a, uint32_t b) { return !listed(a).empty() && listed(b).empty(); });
    for (uint32_t s : slots) {
        const int64_t cur = readSlot(g_car.v, s);
        const size_t n = listed(s).size();
        std::string desc = hasSlot(s) ? util::fmt(i18n::tr("%zu parts listed for this vehicle.").c_str(), n)
                                      : i18n::tr("This vehicle doesn't list this slot: parts go on with the game's add routine and may not show.");
        m.link(slotName(s), g_slotPage, desc, [s] { g_slot = s; })
            .val([cur] { return cur > 0 ? itemName(uint32_t(cur)) : cur == 0 ? i18n::tr("None") : std::string(); });
        if (!hasSlot(s)) m.exp();
    }
}

void buildGroup(ui::Menu& m) {
    const Car& c = car(true);
    m.title = kGroups[g_group];
    if (!game::exists(c.v)) { m.info("Get in a vehicle", "The Mod Shop shows the vehicle you're in."); return; }
    const std::vector<uint32_t> slots = groupSlots(g_group);
    if (slots.empty()) m.info("Nothing here", "This vehicle has no slot of this kind (Show Every Slot lists the ones it doesn't have).");
    slotLinks(m, slots);
}

void buildWheels(ui::Menu& m) {
    const Car& c = car(true);
    if (!game::exists(c.v)) { m.info("Get in a vehicle", "Rims, tires, sizes, camber and stance of the vehicle you're in."); return; }
    m.info(carName(), c.readable ? "The vehicle you're in." : "The parts list is read from the game: build 1.0.2.1 only.");
    slotLinks(m, groupSlots(kWheels));
    m.toggle("Bulletproof Tires", &g_bulletproof, "The tires of the vehicle you're in can't burst (any vehicle you get into while "
             "this is on).", [] {
         const Vehicle v = game::vehicle();
         if (!g_bulletproof && game::exists(v)) VEHICLE::SET_VEHICLE_TYRES_CAN_BURST(v, TRUE);
     })
        .action("Fix Tires", "Repairs every tire.", [] {
            const Vehicle v = game::vehicle();
            if (!game::exists(v)) return util::notify("Get in a vehicle first");
            for (int t = 0; t < 8; ++t) VEHICLE::SET_VEHICLE_TYRE_FIXED(v, t);
            util::notify("Tires fixed");
        })
        .toggle("Show Every Slot", &g_everything, "Also the wheel and tire slots this vehicle doesn't list (wheel size, camber, "
                "width... on any car), and Every Part in the Game: the game's add routine puts them on without the shop's "
                "check, so some may not show.", [] { ui::refresh(); })
        .exp();
}

void buildRoot(ui::Menu& m) {
    load();
    const Car& c = car(true);
    if (!game::exists(c.v)) {
        m.info("Get in a vehicle", "The Mod Shop changes the vehicle you're in: every slot it has and every part the game lists "
               "for it.");
        return;
    }
    if (g_missing)
        m.info("vehicle_parts.txt is missing", "Copy Kerosene's whole data folder into mods\\Kerosene (not only Kerosene.asi): "
               "without it the Mod Shop can't name or group the parts.");
    m.info(carName(), c.readable ? util::fmt(i18n::tr("%zu slots read from the game.").c_str(), c.slots.size())
                                 : i18n::tr("The parts list is read from the game: build 1.0.2.1 only."));
    m.action("Full Upgrade", "The best engine, brakes, gearbox, suspension, intake and engine parts the game lists for this "
             "vehicle (the highest stage or level by name). The looks stay as they are.", [] { fullUpgrade(); })
        .action("Back to Stock", "Puts back every part Kerosene changed on this vehicle (the last six vehicles you changed).",
                [] { backToStock(); })
        .action("Random Look", "A random part the game lists in every body, rim, tire, livery and light slot. Again for another "
                "look; Back to Stock undoes it.", [] { randomLook(); });
    for (int g = 0; g < kGroupCount; ++g) {
        size_t n = 0;
        for (uint32_t s : c.slots) n += groupOf(s) == g ? 1 : 0;
        if (!n && !g_everything) continue;
        if (g == kWheels) {
            m.link(kGroups[g], g_wheels, "Rims, tires, wheel and rim size, width, camber, track width, offset, ride height, "
                   "tire grip, sidewall and tread, brake discs and calipers; Bulletproof Tires.")
                .val([n] { return countText(n); });
            continue;
        }
        m.link(kGroups[g], g_groupPage, util::fmt(i18n::tr("%zu slots on this vehicle.").c_str(), n), [g] { g_group = g; })
            .val([n] { return countText(n); });
    }
    m.toggle("Show Every Slot", &g_everything, "Also the slots this vehicle doesn't list, so any part can go on any car: "
             "the game's add routine puts them on without the shop's check, so some may not show.", [] { ui::refresh(); })
        .exp();
}
}  // namespace

// ---- shared ---------------------------------------------------------------------------------------------------------
std::string slotName(uint32_t slot) {
    load();
    const auto it = g_slotIndex.find(slot);
    return it == g_slotIndex.end() ? util::fmt(i18n::tr("Slot %08X").c_str(), slot) : i18n::tr(g_slots[it->second].name);
}

std::string partName(uint32_t item) {
    load();
    const auto it = g_parts.find(item);
    return it == g_parts.end() ? util::fmt(i18n::tr("Part %08X").c_str(), item) : it->second;
}

// Spawn by Hash (0.12.0): a part by its item hash. The slot is the game's own answer (kItemSlot), so any part works,
// named or not; 0 when the game says it's no mod part (or the native is missing off build 1.0.2.1).
uint32_t slotOf(uint32_t item) {
    if (!item || !game::nativeOk(kItemSlot)) return 0;
    return vh::invoke<uint32_t>(kItemSlot, uint64_t(item));
}
bool named(uint32_t item) {
    load();
    return g_parts.count(item) > 0;
}
int fitByHash(uint32_t item) {
    const uint32_t slot = slotOf(item);
    if (!slot) return 0;
    const Vehicle v = game::vehicle();
    if (!game::exists(v)) return -1;
    fit(v, slot, item, true);  // the game's own add first: a part this car's kit doesn't list goes on too
    return 1;
}
std::vector<std::pair<uint32_t, std::string>> findParts(const std::string& text, size_t most) {
    load();
    std::vector<std::pair<uint32_t, std::string>> out;
    std::vector<std::string> words;
    for (const std::string& w : util::split(util::lower(util::trim(text)), ' ')) if (!w.empty()) words.push_back(w);
    if (words.empty()) return out;
    for (const auto& [item, name] : g_parts) {
        const std::string l = util::lower(name);
        bool all = true;
        for (const std::string& w : words) if (l.find(w) == std::string::npos) { all = false; break; }
        if (all) out.emplace_back(item, name);
    }
    std::sort(out.begin(), out.end(), [](const auto& a, const auto& b) { return a.second < b.second; });
    if (out.size() > most) out.resize(most);
    return out;
}

const std::vector<Kit>& kitsOf(const std::string& model) {
    static const std::vector<Kit> none;
    load();
    const auto it = g_kits.find(util::lower(model));
    return it == g_kits.end() ? none : it->second;
}

std::vector<uint32_t> knownSlots() {
    load();
    std::vector<uint32_t> out;
    for (const SlotInfo& s : g_slots) out.push_back(s.hash);
    return out;
}

int64_t readSlot(const Vehicle& v, uint32_t slot) {
    uint32_t item = 0;
    if (const vmods::Info* in = infoOf(v))
        if (vmods::slot(*in, slot, &item)) return item;
    if (!game::nativeOk(kGetSlot)) return -1;
    const uint32_t r = vh::invoke<uint32_t>(kGetSlot, v, uint64_t(slot));
    return r == slot ? -1 : int64_t(r);
}

void forgetCar() { g_info = InfoCache{}; }

void beginBatch(const std::string& what) { g_batches.push_back({g_openBatch = g_nextBatch++, what, 0, 0, 0}); }
void endBatch() {
    for (size_t i = 0; i < g_batches.size(); ++i)
        if (g_batches[i].id == g_openBatch && g_batches[i].total == 0) g_batches.erase(g_batches.begin() + long(i));
    g_openBatch = 0;
}

void fit(const Vehicle& v, uint32_t slot, uint32_t item, bool anyPart) {
    if (!game::exists(v)) return;
    const int64_t cur = readSlot(v, slot);
    if (cur == int64_t(item)) return;
    rememberStock(v, slot, cur);
    if (cur > 0) nativeRemove(v, uint32_t(cur));
    bool added = false;
    if (item) {
        if (anyPart) added = gameAdd(v, item);
        if (!added) nativeFit(v, item);
    }
    util::log("mod shop: %s %s: %08llX -> %08X (%s)", slotName(slot).c_str(), item ? partName(item).c_str() : "off",
              (unsigned long long)(cur < 0 ? 0 : cur), item, added ? "the game's add" : item ? "fit native" : "removed");
    g_pending.push_back({v, slot, item, util::now() + 0.4, added || !item, g_openBatch});
    for (Batch& b : g_batches) if (b.id == g_openBatch) ++b.total;
    if (g_cur.v == v && g_cur.slot == slot) g_cur.at = 0;  // the page reads it again
}

int buildMenu() {
    if (g_root >= 0) return g_root;
    g_root = ui::create("Mod Shop", "vehicle_shop");
    g_groupPage = ui::create("Mod Shop", "vehicle_shop");
    g_slotPage = ui::create("Slot", "vehicle_shop");
    g_moreParts = ui::create("Parts for This Vehicle", "vehicle_shop");
    g_everyPart = ui::create("Every Part in the Game", "vehicle_shop");
    g_wheels = ui::create("Wheels & Tires", "vehicle_wheels");
    for (int id : {g_root, g_groupPage, g_slotPage, g_moreParts, g_everyPart}) ui::get(id).remember = false;
    ui::get(g_wheels).rememberAs = "vehicle_shop";
    ui::get(g_root).rebuild = buildRoot;
    ui::get(g_groupPage).rebuild = buildGroup;
    ui::get(g_slotPage).rebuild = buildSlot;
    ui::get(g_moreParts).rebuild = buildMoreParts;
    ui::get(g_everyPart).rebuild = buildEveryPart;
    ui::get(g_wheels).rebuild = buildWheels;
    return g_root;
}

int wheelsMenu() {
    buildMenu();
    return g_wheels;
}

void tick(double now) {
    if (g_catalogState == 1) {  // the catalog by the game's slot native, a thousand a frame
        for (int k = 0; k < 1000 && g_classifyAt < g_catalog.size(); ++k, ++g_classifyAt) {
            const uint32_t h = g_catalog[g_classifyAt].hash;
            const uint32_t s = vh::invoke<uint32_t>(kItemSlot, uint64_t(h));
            if (s && s != h) g_bySlot[s].push_back(h);
        }
        if (g_classifyAt >= g_catalog.size()) {
            g_catalogState = 2;
            util::log("mod shop: catalog read by the slot native: %zu slots", g_bySlot.size());
            if (ui::isOpen() && ui::currentMenu() == g_everyPart) ui::refresh();
        }
    }
    for (size_t i = 0; i < g_pending.size();) {
        Pending& p = g_pending[i];
        if (now < p.at) { ++i; continue; }
        if (!game::exists(p.v)) {
            finish(p.batch, false);
            g_pending.erase(g_pending.begin() + long(i));
            continue;
        }
        const int64_t got = readSlot(p.v, p.slot);
        const bool took = p.item ? got == int64_t(p.item) : got <= 0;
        if (!took && p.item && !p.added && gameAdd(p.v, p.item)) {  // the native refused it: the game's add, once
            util::log("mod shop: %s: %08X wasn't taken by the fit native (the slot holds %08llX): the game's add instead",
                      slotName(p.slot).c_str(), p.item, (unsigned long long)got);
            p.added = true;
            p.at = now + 0.4;
            ++i;
            continue;
        }
        if (!took) {
            util::log("mod shop: %s: %s (%08X) didn't show in its slot (it holds %08llX)", slotName(p.slot).c_str(),
                      partName(p.item).c_str(), p.item, (unsigned long long)got);
            if (!p.batch && !g_saidRefused) {
                g_saidRefused = true;  // once a session: the log has every one
                util::notify("The game didn't take %s on this vehicle (some parts and vehicles can't be changed)", partName(p.item).c_str());
            }
        }
        finish(p.batch, took);
        g_pending.erase(g_pending.begin() + long(i));
        if (ui::isOpen()) g_cur.at = 0;
    }
    // Bulletproof Tires, on whatever you drive (twice a second).
    static double s_next = 0;
    if (g_bulletproof && now >= s_next) {
        s_next = now + 0.5;
        const Vehicle v = game::vehicle();
        if (game::exists(v)) VEHICLE::SET_VEHICLE_TYRES_CAN_BURST(v, FALSE);
    }
}

}  // namespace vshop
