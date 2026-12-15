// Kerosene - Spawn by Hash (Spawner > Spawn by Hash, 0.12.0): anything the game has, by its hash or its name.
//
// One box takes what you type or paste (Ctrl+V, Gamen0ut's #121): 0x8AB4E6C3, 8AB4E6C3, a 16-digit model key, a decimal
// hash (-1234567890), or a name (banshee, a_c_shark, "aviator"). Type is Auto (the game is asked what it is) or one
// kind forced. What it found is named before anything happens, and only the actions that kind has are offered, each
// through the path the rest of Kerosene already uses for it:
//   Vehicle     the Vehicle Spawner's spawn (its rules: Despawn Previous, Spawn Inside, No Trackers)
//   Ped         the Ped Spawner's spawn, or Model Changer's change (Wear Their Look or Become Them, as it's set there)
//   Object      a prop on the ground in front of you (game::createObject, as Kyuhl's Spooner #106 makes them), frozen if
//               asked, deleted from here
//   Clothing    the Wardrobe's own path on Jason / Lucia, the live look on anyone else (a model, the NPC Inspector's ped)
//   Part        the Mod Shop's fit, in the slot the game names for it (any part, named or not)
//   Weapon      the Weapons page's give
//   Preset      a vehicle preset (police, taxi, livery kits) on the car you're in
// Hashes: GTA VI's models (vehicles, peds, objects) are 64-bit keys, the low half of MurmurHash3_x64_128 of the name;
// items (clothing, parts, weapons, presets) are 32-bit. So 1-8 hex digits are an item, 9-16 a model key; a name is
// tried as a model (its key) and as an item (joaat), then searched for in every list Kerosene has by name.
// Recent: the last 20 used, in Kerosene\spawn_by_hash.ini. UI fiber (menu callbacks); spawning on the worker fiber.
#include "kerosene.h"

#include <cctype>
#include <cerrno>
#include <cmath>
#include <cstdlib>
#include <map>

namespace hashspawn {
namespace {
enum Kind { Auto = 0, Veh, PedK, Obj, Cloth, Part, Weap, Preset, KindCount };
const char* const kKindNames[KindCount] = {"Auto", "Vehicle", "Ped / Character", "Object / Prop", "Clothing & Accessory",
                                           "Vehicle Part", "Weapon", "Vehicle Preset"};
const char* const kKindShort[KindCount] = {"", "Vehicle", "Ped", "Object", "Clothing", "Vehicle Part", "Weapon", "Vehicle Preset"};
bool modelKind(int k) { return k == Veh || k == PedK || k == Obj; }

constexpr uint64_t kGetModelDimensions = 0x2FAB58182347222Aull;
constexpr size_t kRecentMost = 20, kResultsPerList = 40;
constexpr double kObjectLoadMs = 6000;

// ---- what was typed ---------------------------------------------------------------------------------------------
struct Parsed {
    enum Form { Empty, Bad, Number, Name } form = Empty;
    uint64_t value = 0;
    bool wide = false;  // a 64-bit model key (9+ hex digits, or a decimal above 32 bits)
    std::string name;   // Name: as typed (trimmed)
};

bool isHex(char c) { return std::isxdigit(static_cast<unsigned char>(c)) != 0; }
bool isDigit(char c) { return std::isdigit(static_cast<unsigned char>(c)) != 0; }

// 0x / 0X hex; plain hex with a letter a-f; digits: 8 or 16 of them are hex (the way hashes are printed), a minus sign or
// any other length is decimal; anything else is a name. Quotes, commas and spaces around it are dropped (a paste from a
// list or the log).
Parsed parse(std::string s) {
    Parsed p;
    s = util::trim(s);
    while (!s.empty() && (s.back() == ',' || s.back() == ';' || s.back() == '"' || s.back() == '\'')) s.pop_back();
    while (!s.empty() && (s.front() == '"' || s.front() == '\'' || s.front() == '#')) s.erase(s.begin());
    s = util::trim(s);
    if (s.empty()) return p;
    auto hexValue = [&p](const std::string& d) {
        if (d.empty() || d.size() > 16) { p.form = Parsed::Bad; return p; }
        for (char c : d) if (!isHex(c)) { p.form = Parsed::Bad; return p; }
        p.form = Parsed::Number;
        p.value = std::strtoull(d.c_str(), nullptr, 16);
        p.wide = d.size() > 8;
        return p;
    };
    if (s.size() > 1 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) return hexValue(s.substr(2));
    const bool neg = s[0] == '-';
    const std::string body = neg ? s.substr(1) : s;
    bool allHex = !body.empty(), allDigits = !body.empty();
    for (char c : body) {
        allHex = allHex && isHex(c);
        allDigits = allDigits && isDigit(c);
    }
    if (!neg && allHex && !allDigits) return hexValue(body);
    if (!neg && allDigits && (body.size() == 8 || body.size() == 16)) return hexValue(body);
    if (allDigits && body.size() <= 20) {
        errno = 0;
        if (neg) {
            const long long v = std::strtoll(s.c_str(), nullptr, 10);
            if (errno) { p.form = Parsed::Bad; return p; }
            p.form = Parsed::Number;
            p.wide = v < INT32_MIN;
            p.value = p.wide ? uint64_t(v) : uint64_t(uint32_t(int32_t(v)));  // a signed 32-bit hash, as GTA tools print
        } else {
            const unsigned long long v = std::strtoull(s.c_str(), nullptr, 10);
            if (errno) { p.form = Parsed::Bad; return p; }
            p.form = Parsed::Number;
            p.value = v;
            p.wide = v > 0xFFFFFFFFull;
        }
        return p;
    }
    p.form = Parsed::Name;
    p.name = s;
    return p;
}

std::string hexOf(uint64_t v, bool wide) {
    return wide ? util::fmt("0x%016llX", (unsigned long long)v) : util::fmt("0x%08X", uint32_t(v));
}

// ---- what it is ---------------------------------------------------------------------------------------------------
struct Found {
    int kind = Auto;       // Auto: nothing usable (why says why)
    uint64_t value = 0;    // the model key or the item hash
    std::string label;     // its name ("Banshee", "Aviators (Gold)"), or its hash
    std::string detail;    // what else is known ("Eyewear", "a_c_shark", "Spoilers")
    std::string why;       // when nothing was found, or a warning
    bool known = true;     // Kerosene's lists name it (else the game says it exists, or it's tried anyway)
};
struct Result { int kind; uint64_t value; std::string label; };

std::string g_text;
int g_kind = Auto;
Found g_found;
std::vector<Result> g_results;  // a name that matched several things
std::vector<Result> g_recent;
bool g_recentLoaded = false;
int g_page = -1, g_resultsPage = -1, g_recentPage = -1;

// Objects spawned here (only these are deleted from here).
std::vector<Object> g_objects;
bool g_freeze = true;

std::wstring recentPath() { return util::dataDir() + L"spawn_by_hash.ini"; }
void loadRecent() {
    if (g_recentLoaded) return;
    g_recentLoaded = true;
    util::Ini ini;
    if (!ini.load(recentPath())) return;
    for (size_t i = 0; i < kRecentMost; ++i) {
        const std::vector<std::string> f = util::split(ini.get(util::fmt("recent.%zu", i)), '|');
        if (f.size() < 3) continue;
        const int kind = std::atoi(f[0].c_str());
        const Parsed p = parse(f[1]);
        if (kind <= Auto || kind >= KindCount || p.form != Parsed::Number) continue;
        std::string label = f[2];
        for (size_t j = 3; j < f.size(); ++j) label += "|" + f[j];  // a name with a bar in it
        g_recent.push_back({kind, p.value, label});
    }
}
void saveRecent() {
    util::Ini ini;
    for (size_t i = 0; i < g_recent.size(); ++i) {
        const Result& r = g_recent[i];
        ini.set(util::fmt("recent.%zu", i), util::fmt("%d|%s|%s", r.kind, hexOf(r.value, modelKind(r.kind)).c_str(), r.label.c_str()));
    }
    ini.saveSoon(recentPath(), "# Kerosene: Spawner > Spawn by Hash, the last ones used (type|hash|name)\n");
}
void remember(const Found& f) {
    loadRecent();
    g_recent.erase(std::remove_if(g_recent.begin(), g_recent.end(),
                                  [&f](const Result& r) { return r.kind == f.kind && r.value == f.value; }),
                   g_recent.end());
    g_recent.insert(g_recent.begin(), {f.kind, f.value, f.label});
    if (g_recent.size() > kRecentMost) g_recent.resize(kRecentMost);
    saveRecent();
}

// A model's name and what else is known about it.
void nameModel(Found& f) {
    if (f.kind == Veh) {
        const std::string n = models::vehicleName(f.value);
        if (!n.empty()) { f.label = n; return; }
    }
    if (f.kind == PedK) {
        if (const models::Model* m = models::find(models::PEDS, f.value)) {
            f.label = peds::nameOf(f.value);  // the Ped Spawner's name for it
            f.detail = m->name + " (" + i18n::name("category", m->category, m->category) + ")";
            return;
        }
    }
    f.known = false;
    f.label = hexOf(f.value, true);
}

// Model kinds. The game answers for most keys without loading them (the lists are checked that way), but not for every
// model: one that isn't streamed in can answer "no model" until it's requested. So a key the quick check doesn't know is
// asked again with the model loaded, on the worker (the Ped Spawner's way: load, then ask), once a session; the answer
// is kept, and the page is rebuilt when it comes.
std::map<uint64_t, int> g_loadedKind;  // key -> what the game said with it loaded (Auto: nothing)
constexpr size_t kLoadedMost = 256;    // answers kept (a key asked again after that is loaded again)
uint64_t g_checking = 0;               // the key being loaded and asked now (0: none)
void resolve();
void checkLoaded(uint64_t key) {
    if (g_checking) return;  // one at a time; the page asks again when it's done
    g_checking = key;
    const bool posted = jobs::post("Checking a model", [key] {
        const bool loaded = game::loadModel(key, 3000);
        const bool veh = game::modelIsVehicle(key), ped = !veh && game::modelIsPed(key);
        const int is = veh ? Veh : ped ? PedK : game::modelValid(key) ? Obj : Auto;
        game::releaseModel(key);
        if (g_loadedKind.size() >= kLoadedMost) g_loadedKind.clear();  // keys typed in one session: kept bounded
        g_loadedKind[key] = is;
        util::log("spawn by hash: 0x%016llX loaded %d: %s", (unsigned long long)key, int(loaded), is == Auto ? "no model" : kKindShort[is]);
        g_checking = 0;
        resolve();  // whatever the box holds now (it may have changed while this ran)
        ui::refresh();
    });
    if (!posted) g_checking = 0;
}
bool resolveModel(uint64_t key, int want, Found& f, bool* exists = nullptr, bool* pending = nullptr, bool mayLoad = true) {
    const bool veh = game::modelIsVehicle(key), ped = !veh && game::modelIsPed(key);
    const bool valid = veh || ped || game::modelValid(key);
    int is = veh ? Veh : ped ? PedK : valid ? Obj : Auto;
    if (is == Auto) {
        const auto known = g_loadedKind.find(key);
        if (known != g_loadedKind.end()) is = known->second;
        else if (mayLoad) {
            checkLoaded(key);
            if (pending) *pending = true;
            f.value = key;
            f.why = "Asking the game (loading the model)...";
            return false;
        }
    }
    if (exists) *exists = is != Auto;
    f.value = key;
    if (is == Auto) {
        f.why = "The game has no model with this key.";
        return false;
    }
    if (want != Auto && want != is) {
        f.why = util::fmt(i18n::tr("That's a %s, not a %s: Type Auto takes it as what it is.").c_str(),
                          util::lower(i18n::tr(kKindShort[is])).c_str(), util::lower(i18n::tr(kKindShort[want])).c_str());
        return false;
    }
    f.kind = is;
    nameModel(f);
    return true;
}

// Item kinds. Clothing Kerosene doesn't list can still go on (the game decides per body), and a preset can't be
// checked before it's applied: both are offered when asked for, flagged as unknown.
bool resolveItem(uint32_t h, int want, Found& f) {
    f.value = h;
    auto clothing = [&](bool forced) {
        const int k = wardrobe::itemKind(h);
        if (!k && !forced) return false;
        f.kind = Cloth;
        f.known = k != 0;
        f.label = k ? wardrobe::itemLabel(h) : hexOf(h, false);
        f.detail = wardrobe::itemGroup(h);
        if (!k) f.why = "Not in Kerosene's lists: the game decides when you put it on (a piece made for the other body won't go on).";
        return true;
    };
    auto part = [&]() {
        const uint32_t slot = vshop::slotOf(h);
        if (!slot) return false;
        f.kind = Part;
        f.known = vshop::named(h);
        f.label = vshop::partName(h);
        f.detail = vshop::slotName(slot);
        return true;
    };
    auto weapon = [&]() {
        if (!weapons::valid(h)) return false;
        f.kind = Weap;
        f.label = weapons::label(h);
        f.known = !f.label.empty();
        if (!f.known) f.label = hexOf(h, false);
        return true;
    };
    switch (want) {
        case Cloth: return clothing(true);
        case Part:
            if (part()) return true;
            f.why = "The game has no vehicle part with this hash.";
            return false;
        case Weap:
            if (weapon()) return true;
            f.why = "The game has no weapon with this hash.";
            return false;
        case Preset:
            f.kind = Preset;
            f.known = false;
            f.label = hexOf(h, false);
            f.why = "Presets are checked when applied: get in the vehicle it's for.";
            return true;
        default:  // Auto: what Kerosene names first, then what the game says
            if (clothing(false) || weapon() || part()) return true;
            f.why = "Kerosene doesn't know this hash and the game says it's no weapon or vehicle part. Pick a Type to try it "
                    "anyway (Clothing & Accessory: pieces outside Kerosene's lists still go on).";
            return false;
    }
}

// Every list Kerosene has by name, for what was typed (the Type narrows it).
std::vector<Result> search(const std::string& text, int want) {
    std::vector<Result> out;
    auto add = [&](int kind, const std::vector<std::pair<uint32_t, std::string>>& v) {
        for (const auto& [h, n] : v) out.push_back({kind, h, n});
    };
    if (want == Auto || want == Cloth) add(Cloth, wardrobe::findItems(text, kResultsPerList));
    if (want == Auto || want == Weap) add(Weap, weapons::findWeapons(text, kResultsPerList));
    if (want == Auto || want == Part) add(Part, vshop::findParts(text, kResultsPerList));
    if (want == Auto || want == Veh || want == PedK) {
        std::vector<std::string> words;
        for (const std::string& w : util::split(util::lower(text), ' ')) if (!w.empty()) words.push_back(w);
        for (int k = 0; k < 2; ++k) {
            const int kind = k == 0 ? Veh : PedK;
            if (want != Auto && want != kind) continue;
            size_t n = 0;
            for (const models::Model& m : models::list(k == 0 ? models::VEHICLES : models::PEDS)) {
                if (n >= kResultsPerList) break;
                const std::string shown = k == 0 ? models::vehicleName(m) : peds::nameOf(m.key);
                const std::string a = util::lower(shown), b = util::lower(m.name);
                bool all = !words.empty();
                for (const std::string& w : words) if (a.find(w) == std::string::npos && b.find(w) == std::string::npos) { all = false; break; }
                if (!all) continue;
                bool dup = false;
                for (const Result& r : out) if (r.kind == kind && r.value == m.key) { dup = true; break; }
                if (dup) continue;
                out.push_back({kind, m.key, shown});
                ++n;
            }
        }
    }
    return out;
}

void resolve() {
    g_found = Found{};
    g_results.clear();
    const Parsed p = parse(g_text);
    if (p.form == Parsed::Empty) return;
    if (p.form == Parsed::Bad) {
        g_found.why = "That's not a hash: use 0x and up to 16 hex digits (0x8AB4E6C3), a decimal number, or a name.";
        return;
    }
    if (p.form == Parsed::Number) {
        if (modelKind(g_kind) && !p.wide) {
            g_found.why = "Vehicles, peds and objects use 16-digit model keys (0x...16 digits), or type the model's name.";
            return;
        }
        if (!modelKind(g_kind) && g_kind != Auto && p.wide) {
            g_found.why = "Clothing, parts, weapons and presets use 8-digit hashes; a 16-digit key is a model.";
            return;
        }
        if (p.wide) resolveModel(p.value, g_kind, g_found);
        else resolveItem(uint32_t(p.value), g_kind, g_found);
        return;
    }
    // A name: a model's own name, then an item's (joaat), then every list by name. Only a name that looks like a model's
    // (one word with _ or a digit: crr_alligator_american_m_00) is worth loading to ask again; plain words go to search.
    bool modelLike = p.name.find(' ') == std::string::npos;
    if (modelLike) {
        bool sign = false;
        for (char c : p.name) sign = sign || c == '_' || isDigit(c);
        modelLike = sign;
    }
    if (g_kind == Auto || modelKind(g_kind)) {
        Found f;
        bool exists = false, pending = false;
        // Found, or a model of another kind than the Type asks for (it says which), or the game still being asked:
        // either way, that's the answer for now.
        if (resolveModel(util::modelKey(util::lower(p.name)), g_kind, f, &exists, &pending, modelLike) || exists || pending) {
            if (f.kind != Auto && !f.known) f.label = util::lower(p.name);  // a model no list names (a prop): its name, not its key
            g_found = f;
            return;
        }
    }
    if (g_kind == Auto || g_kind == Cloth || g_kind == Part || g_kind == Weap) {
        Found f;
        const uint32_t h = util::joaat(p.name.c_str());
        // Forced Clothing only takes a hash Kerosene knows for a name (any 32-bit value would "resolve" otherwise).
        const bool hit = g_kind == Cloth ? wardrobe::itemKind(h) != 0 && resolveItem(h, Cloth, f) : resolveItem(h, g_kind, f);
        if (hit) { g_found = f; return; }
    }
    g_results = search(p.name, g_kind);
    if (g_results.size() == 1) {
        const Result r = g_results.front();
        g_results.clear();
        if (modelKind(r.kind)) resolveModel(r.value, r.kind, g_found);
        else resolveItem(uint32_t(r.value), r.kind, g_found);
        return;
    }
    g_found.why = g_results.empty() ? "Nothing by that name: check the spelling, or paste its hash."
                                    : util::fmt(i18n::tr("%zu matches: pick one in Search Results.").c_str(), g_results.size());
}

std::string foundText() {
    if (g_found.kind == Auto) {
        if (g_text.empty()) return std::string();
        if (g_checking) return "...";
        return i18n::tr(g_results.empty() ? "nothing" : "several");
    }
    return i18n::tr(kKindShort[g_found.kind]) + ": " + g_found.label;
}
std::string foundDesc() {
    if (g_found.kind == Auto)
        return g_found.why.empty() ? i18n::tr("Type or paste a hash or a name above.") : i18n::tr(g_found.why);
    std::string d = hexOf(g_found.value, modelKind(g_found.kind));
    if (!g_found.detail.empty()) d += " - " + g_found.detail;
    if (!g_found.why.empty()) d += ". " + i18n::tr(g_found.why);
    return d;
}

// ---- actions --------------------------------------------------------------------------------------------------------
// A prop on the ground in front of you, past its own size, facing you; kept (a mission entity) until deleted here.
void spawnObject(uint64_t key, const std::string& label) {
    jobs::post(util::fmt("Spawning %s", label.c_str()).c_str(), [key, label] {
        const Ped me = game::me();
        if (!game::exists(me)) return;
        if (!game::loadModel(key, int(kObjectLoadMs))) {
            game::releaseModel(key);
            return util::notify("%s didn't load (the game has the key, but not as something it can place)", label.c_str());
        }
        float ahead = 2.5f;
        alignas(16) float mn[8] = {}, mx[8] = {};
        if (game::nativeOk(kGetModelDimensions)) {
            vh::invoke<void>(kGetModelDimensions, key, reinterpret_cast<Any>(mn), reinterpret_cast<Any>(mx));
            const float half = std::max(std::max(std::fabs(mn[0]), std::fabs(mx[0])), std::max(std::fabs(mn[1]), std::fabs(mx[1])));
            if (std::isfinite(half) && half > 0.f && half < 30.f) ahead = std::min(30.f, 1.5f + half);
        }
        Vector3 pos = game::offset(me, 0.f, ahead, 0.f);
        float z = 0;
        if (game::groundZ(pos, &z) && std::fabs(z - pos.z) < 6.f) pos.z = z;
        Object o;
        bool ok = game::createObject(key, pos, &o);
        if (!ok) {
            util::log("spawn by hash: object 0x%016llX: first attempt failed, retrying once", (unsigned long long)key);
            WAIT(250);
            ok = game::createObject(key, pos, &o);
        }
        game::releaseModel(key);
        if (!ok || !game::exists(o)) return util::notify("Couldn't spawn %s (ViceHook.log)", label.c_str());
        ENTITY::SET_ENTITY_AS_MISSION_ENTITY(o, TRUE, TRUE);
        ENTITY::SET_ENTITY_HEADING(o, game::heading(me) + 3.14159265f);
        OBJECT::PLACE_OBJECT_ON_GROUND_PROPERLY(o, FALSE, FALSE);
        if (g_freeze) ENTITY::FREEZE_ENTITY_POSITION(o, TRUE);
        g_objects.erase(std::remove_if(g_objects.begin(), g_objects.end(), [](const Object& x) { return !game::exists(x); }),
                        g_objects.end());
        g_objects.push_back(o);
        util::notify("%s spawned", label.c_str());
    });
}
void deleteObjects(bool all) {
    jobs::post("Deleting objects", [all] {
        int n = 0;
        while (!g_objects.empty()) {
            Object o = g_objects.back();
            g_objects.pop_back();
            if (game::exists(o) && game::deleteEntity(o)) ++n;
            if (!all && n) break;
        }
        util::notify(n ? (n == 1 ? "Deleted %d object" : "Deleted %d objects") : "No spawned objects to delete", n);
    });
}
size_t liveObjects() {
    size_t n = 0;
    for (const Object& o : g_objects) n += game::exists(o) ? 1 : 0;
    return n;
}

void applyPreset(uint32_t preset, const std::string& label) {
    const Vehicle v = game::vehicle();
    if (!game::exists(v)) return util::notify("Get in a vehicle first");
    jobs::post(util::fmt("Applying %s", label.c_str()).c_str(), [v, preset, label] {
        if (!game::exists(v)) return;
        if (vpresets::applyKeepingBody(v, preset)) {
            vshop::forgetCar();
            util::notify("%s applied", label.c_str());
        } else {
            util::notify("The game didn't apply %s to this vehicle (a preset only fits its own model's kits)", label.c_str());
        }
    });
}

std::string carText() {
    const Vehicle v = game::vehicle();
    if (!game::exists(v)) return i18n::tr("not in a vehicle");
    const std::string n = models::vehicleName(game::modelOf(v));
    return n.empty() ? hexOf(game::modelOf(v), true) : n;
}
std::string selectedText() {
    const Ped p = npc::selected();
    if (!game::exists(p)) return i18n::tr("none");
    return peds::nameOf(game::modelOf(p));
}

// The rows for what was found. Each acts on what's found at the moment it's pressed (the page is rebuilt on a change).
void actions(ui::Menu& m) {
    const Found f = g_found;
    const std::string l = f.label;
    switch (f.kind) {
        case Veh:
            m.action("Spawn Vehicle", "As the Vehicle Spawner spawns: its rules (Despawn Previous, Spawn Inside, No Trackers) apply.",
                     [f, l] { remember(f); vehicles::spawnKey(f.value, l); });
            break;
        case PedK:
            m.action("Spawn Ped", "In front of you, facing you, as the Ped Spawner does. The NPC Inspector selects it.",
                     [f, l] { remember(f); peds::spawnKey(f.value, l); })
                .action("Become", "As Model Changer does: Wear Their Look (you stay Jason or Lucia in their look) or Become Them, "
                        "whichever Model Changer is set to. Restore Original Character brings you back.",
                        [f, l] { remember(f); peds::becomeKey(f.value, l); });
            break;
        case Obj:
            m.action("Spawn Object", "On the ground in front of you, past its own size. It stays until you delete it here.",
                     [f, l] { remember(f); spawnObject(f.value, l); });
            break;
        case Cloth:
            m.action("Wear It", "On you: Jason or Lucia through their wardrobe (it stays), anyone else on their look.",
                     [f] { remember(f); wardrobe::wearItem(game::me(), uint32_t(f.value)); })
                .action("Take It Off", "Off you.", [f] { wardrobe::takeOffItem(game::me(), uint32_t(f.value)); })
                .action("Put It on Selected NPC", "On the ped the NPC Inspector has selected (a ped you spawned is selected).",
                        [f] {
                            const Ped p = npc::selected();
                            if (!game::exists(p)) return util::notify("Select a ped in the NPC Inspector first (or spawn one)");
                            remember(f);
                            wardrobe::wearItem(p, uint32_t(f.value));
                        })
                .val(selectedText);
            break;
        case Part:
            m.action("Fit to Your Vehicle", "In its slot, with the Mod Shop's fit: a part made for another model goes on too (it "
                     "may not show on this one). Back to Stock is in the Mod Shop.", [f, l] {
                         const int r = vshop::fitByHash(uint32_t(f.value));
                         if (r < 0) return util::notify("Get in a vehicle first");
                         if (r == 0) return util::notify("The game says %s isn't a vehicle part", l.c_str());
                         remember(f);
                     })
                .val(carText);
            break;
        case Weap:
            m.action("Give Weapon", "Into your hands with full ammo, as the Weapons page gives: if that kind is full, it replaces "
                     "one; nothing is dropped.", [f] { remember(f); weapons::giveMe(uint32_t(f.value)); });
            break;
        case Preset:
            m.action("Apply to Your Vehicle", "The game's preset (a police, taxi or livery kit and its parts) on the car you're in.",
                     [f, l] { remember(f); applyPreset(uint32_t(f.value), l); })
                .val(carText);
            break;
        default:
            break;
    }
}

void enterText() {
    ui::textInput(i18n::tr("Hash or name (Ctrl+V pastes):"), g_text, [](const std::string& typed) {
        g_text = util::trim(typed);
        resolve();
        ui::refresh();
    });
}

// Loads a hash into the page (Recent, Search Results) and goes back to it.
void load(const Result& r) {
    g_text = hexOf(r.value, modelKind(r.kind));
    g_kind = r.kind;
    resolve();
    ui::pop();
}

void buildPage(ui::Menu& m) {
    loadRecent();
    m.action("Hash or Name", "A hash (0x8AB4E6C3, or a 16-digit model key), a decimal hash, or a name (banshee, a_c_shark, "
             "aviator). Ctrl+V pastes.", enterText)
        .val([] { return g_text.empty() ? i18n::tr("(type or paste)") : g_text; });
    const std::vector<std::string> kinds(std::begin(kKindNames), std::end(kKindNames));  // the menu translates list options
    m.list("Type", &g_kind, kinds, "Auto asks the game what it is. Pick one to say what you mean (a clothing piece Kerosene "
           "doesn't list, a vehicle preset).", [] { resolve(); ui::refresh(); }).noSave();
    m.info("Found", foundDesc(), foundText);
    actions(m);
    if (!g_results.empty())
        m.link("Search Results", g_resultsPage, "Everything by that name: pick one to load it.")
            .val([] { return util::fmt("%zu", g_results.size()); });
    m.link("Recent", g_recentPage, "The last ones you used (kept between sessions): pick one to load it.")
        .val([] { return g_recent.empty() ? std::string() : util::fmt("%zu", g_recent.size()); });
    if (g_found.kind == Obj || !g_objects.empty()) {
        m.toggle("Freeze Objects", &g_freeze, "Objects spawned from now on stay where they land (off: they fall, roll and can be "
                 "pushed).");
        m.action("Delete Last Object", "The last object spawned here.", [] { deleteObjects(false); })
            .action("Delete All Objects", "Every object spawned here that's still in the world.", [] { deleteObjects(true); })
            .val([] { const size_t n = liveObjects(); return n ? util::fmt("%zu", n) : std::string(); });
    }
    if (!g_text.empty())
        m.action("Clear", "Empty the box.", [] {
            g_text.clear();
            resolve();
            ui::refresh();
        });
}

void buildResults(ui::Menu& m) {
    if (g_results.empty()) { m.info("No results", "Type a name on Spawn by Hash."); return; }
    for (const Result& r : g_results)
        m.action(r.label, util::fmt(i18n::tr("%s, %s. Press to load it.").c_str(), i18n::tr(kKindShort[r.kind]).c_str(),
                                     hexOf(r.value, modelKind(r.kind)).c_str()), [r] { load(r); })
            .val([k = r.kind] { return i18n::tr(kKindShort[k]); });
}

void buildRecent(ui::Menu& m) {
    loadRecent();
    if (g_recent.empty()) { m.info("Nothing yet", "What you spawn, wear, fit or give from Spawn by Hash shows here."); return; }
    for (const Result& r : g_recent)
        m.action(r.label, util::fmt(i18n::tr("%s, %s. Press to load it.").c_str(), i18n::tr(kKindShort[r.kind]).c_str(),
                                     hexOf(r.value, modelKind(r.kind)).c_str()), [r] { load(r); })
            .val([k = r.kind] { return i18n::tr(kKindShort[k]); });
    m.action("Clear Recent", "Forget them all.", [] {
        g_recent.clear();
        saveRecent();
        ui::refresh();
    });
}
}  // namespace

int buildMenu() {
    if (g_page >= 0) return g_page;
    g_page = ui::create("Spawn by Hash", "spawn_by_hash");
    g_resultsPage = ui::create("Search Results", "spawn_by_hash");
    g_recentPage = ui::create("Recent", "spawn_by_hash");
    for (int id : {g_page, g_resultsPage, g_recentPage}) ui::get(id).remember = false;
    ui::get(g_page).rebuild = buildPage;
    ui::get(g_resultsPage).rebuild = buildResults;
    ui::get(g_recentPage).rebuild = buildRecent;
    return g_page;
}

void preset(int kind) {
    if (kind < Auto || kind >= KindCount) return;
    if (g_kind != kind) {
        g_kind = kind;
        resolve();
    }
}

// The simulator: what the box makes of a text, and the page's state.
std::string testParse(const std::string& s) {
    const Parsed p = parse(s);
    switch (p.form) {
        case Parsed::Empty: return "empty";
        case Parsed::Bad: return "bad";
        case Parsed::Name: return "name:" + p.name;
        default: return hexOf(p.value, p.wide);
    }
}
void testSet(const std::string& text, int kind) {
    g_text = text;
    g_kind = kind;
    resolve();
}
int testFoundKind() { return g_found.kind; }
std::string testFoundLabel() { return g_found.label; }
std::string testFoundWhy() { return g_found.why; }
size_t testResults() { return g_results.size(); }
size_t testRecent() { loadRecent(); return g_recent.size(); }
size_t testObjects() { return liveObjects(); }
}  // namespace hashspawn
