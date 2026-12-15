// Kerosene - Saved Vehicles (0.11.1): the vehicle you're in, 1:1, in a slot, and back any time.
//
// What a slot holds (Kerosene\vehicles_saved.ini, "slot.N = name|model|key|kit|preset|dirt|slots|parts"):
//   - the model, its key and its mod kit; the preset Kerosene put on it, if any (a police Lowline is the plain model on
//     its police kit: the kit comes back by applying one of that kit's presets, data\vehicle_parts.txt);
//   - every slot the game lists for it with the part in it, an empty slot as 0, so a part the new car brings that the
//     saved one didn't have (a tracker, a factory spoiler) comes off: paint, livery, rims, tires, sizes, body kit,
//     engine parts, tints, lights... (the game's own slot list, vmods::slotList; off build 1.0.2.1 every slot
//     vehicle_parts.txt names is read with the slot native instead, and only filled ones are kept);
//   - every part fitted (vmods::parts), so a part outside any slot (a police preset's light bar) is put back too;
//   - its dirt, when the game says it (no getter in 1.0.2.1: a dirt slot, when the car has one, is kept with the others).
// Spawning a slot uses the Spawner (its placement and its rules), then on the worker fiber: the kit, every slot as saved
// (the mod shop's fit, the game's add for a part the kit doesn't list, each checked: vshop::fit), the loose parts with
// the game's add, the dirt. The notification says how many parts took. "Put On This Vehicle" does the same to the car
// you're in when it's the same model.
// Slots: 10 to start, Add More Slots gives 10 more, up to 200 (as Saved NPCs).
#include "kerosene.h"

#include <algorithm>
#include <cstdlib>

namespace vsaved {
namespace {
constexpr int kStartSlots = 10, kMaxSlots = 200;
constexpr const char* kHeader =
    "# Kerosene saved vehicles (Vehicle > Saved Vehicles): slot.N = name|model|key|kit|preset|dirt|slot:part,...|part,...\n"
    "# Hashes in hex. An empty slot is slot:0. count = how many slots the page shows (10 to 200).\n";

std::wstring path() { return util::dataDir() + L"vehicles_saved.ini"; }

struct Saved {
    std::string name, model;
    uint64_t key = 0;
    uint32_t kit = 0, preset = 0;
    float dirt = -1.f;
    std::vector<std::pair<uint32_t, uint32_t>> slots;  // slot, part (0: empty)
    std::vector<uint32_t> parts;                       // every part fitted
    bool empty() const { return !key; }
};

int g_count = 0;
int slots() {
    if (!g_count) {
        util::Ini ini;
        ini.load(path());
        g_count = std::max(kStartSlots, std::min(kMaxSlots, ini.geti("count", kStartSlots)));
    }
    return g_count;
}

std::string clean(std::string s) {
    for (char& c : s) if (c == '|' || c == '\r' || c == '\n') c = ' ';
    return util::trim(s);
}

std::string encode(const Saved& s) {
    std::string sl, pa;
    for (const auto& kv : s.slots) sl += util::fmt(sl.empty() ? "%X:%X" : ",%X:%X", kv.first, kv.second);
    for (uint32_t p : s.parts) pa += util::fmt(pa.empty() ? "%X" : ",%X", p);
    return util::fmt("%s|%s|%016llX|%08X|%08X|%.2f|", clean(s.name).c_str(), s.model.c_str(), (unsigned long long)s.key, s.kit,
                     s.preset, s.dirt) + sl + "|" + pa;
}

Saved decode(const std::string& line) {
    Saved s;
    const std::vector<std::string> f = util::split(line, '|');
    if (f.size() < 3) return s;
    s.name = util::trim(f[0]);
    s.model = util::trim(f[1]);
    s.key = strtoull(util::trim(f[2]).c_str(), nullptr, 16);
    if (f.size() > 3) s.kit = uint32_t(strtoul(f[3].c_str(), nullptr, 16));
    if (f.size() > 4) s.preset = uint32_t(strtoul(f[4].c_str(), nullptr, 16));
    if (f.size() > 5) s.dirt = float(atof(f[5].c_str()));
    if (f.size() > 6)
        for (const std::string& kv : util::split(f[6], ',')) {
            const size_t c = kv.find(':');
            if (c == std::string::npos) continue;
            const uint32_t slot = uint32_t(strtoul(kv.substr(0, c).c_str(), nullptr, 16));
            if (slot) s.slots.emplace_back(slot, uint32_t(strtoul(kv.substr(c + 1).c_str(), nullptr, 16)));
        }
    if (f.size() > 7)
        for (const std::string& h : util::split(f[7], ','))
            if (const uint32_t p = uint32_t(strtoul(h.c_str(), nullptr, 16))) s.parts.push_back(p);
    return s;
}

Saved read(int slot) {
    util::Ini ini;
    ini.load(path());
    const std::string v = ini.get(util::fmt("slot.%d", slot));
    return v.empty() ? Saved{} : decode(v);
}

int g_used = -1;  // slots in use, read again after a write (the Vehicle page shows it every frame)
int used() {
    if (g_used >= 0) return g_used;
    util::Ini ini;
    ini.load(path());
    int n = 0;
    for (int i = 1, most = slots(); i <= most; ++i) n += ini.get(util::fmt("slot.%d", i)).empty() ? 0 : 1;
    return g_used = n;
}

// What the vehicle you're in is, every part of it.
bool capture(const Vehicle& v, Saved* out, std::string* why) {
    *out = Saved{};
    out->key = game::modelOf(v);
    const models::Model* m = models::find(models::VEHICLES, out->key);
    out->model = m ? m->name : util::fmt("0x%016llX", (unsigned long long)out->key);
    out->name = m ? models::vehicleName(*m) : out->model;
    out->preset = vehicles::presetOf(v);
    out->dirt = -1.f;  // no dirt getter in this build: the dirt slot (if the car has one) is saved with the others
    vmods::Info in;
    std::vector<uint32_t> list;
    const bool fromGame = vmods::inspect(Entity(v), &in) && in.ecs && vmods::slotList(in, &list) && !list.empty();
    if (fromGame) out->kit = vmods::kit(in);
    if (!fromGame) list = vshop::knownSlots();
    for (uint32_t s : list) {
        const int64_t item = vshop::readSlot(v, s);
        if (item < 0) continue;            // unknown: not kept
        if (item == 0 && !fromGame) continue;  // off the game's list, an empty slot may not be a slot of this car at all
        out->slots.emplace_back(s, uint32_t(item));
    }
    std::vector<vmods::Part> parts;
    if (vmods::inspect(Entity(v), &in) && vmods::parts(in, &parts))
        for (const vmods::Part& p : parts) out->parts.push_back(p.hash);
    if (out->slots.empty() && out->parts.empty() && !out->preset) {
        *why = i18n::tr("its parts can't be read on this game build: only the model is saved");
    }
    util::log("saved vehicles: %s (%s): kit %08X, preset %08X, %zu slots (%s), %zu parts, dirt %.2f", out->name.c_str(),
              out->model.c_str(), out->kit, out->preset, out->slots.size(), fromGame ? "the game's list" : "every known slot",
              out->parts.size(), out->dirt);
    return true;
}

bool write(int slot, const Saved& s) {
    util::Ini ini;
    ini.load(path());
    ini.set(util::fmt("slot.%d", slot), s.empty() ? std::string() : encode(s));
    if (ini.geti("count", 0) != slots()) ini.seti("count", slots());
    g_used = -1;
    return ini.save(path(), kHeader);
}

void saveInto(int slot, bool askName) {
    const Vehicle v = game::vehicle();
    if (!game::exists(v)) return util::notify("Get in the vehicle you want to save first");
    if (slot <= 0) {
        for (int i = 1, most = slots(); i <= most && slot <= 0; ++i)
            if (read(i).empty()) slot = i;
        if (slot <= 0) return util::notify("All %d slots are full: replace one, delete one, or Add More Slots", slots());
    }
    Saved s;
    std::string why;
    capture(v, &s, &why);
    auto finish = [slot, why](Saved s) {
        if (!write(slot, s)) return util::notify("Couldn't write vehicles_saved.ini");
        if (!why.empty()) util::notify("Saved %s in slot %d (%s)", s.name.c_str(), slot, why.c_str());
        else util::notify(i18n::tr("Saved %s in slot %d: %zu parts, 1:1").c_str(), s.name.c_str(), slot, s.parts.size());
        ui::refresh();
    };
    if (!askName) return finish(s);
    ui::textInput(i18n::tr("Name it:"), s.name, [s, finish](const std::string& typed) {
        Saved c = s;
        if (!util::trim(typed).empty()) c.name = util::trim(typed);
        finish(c);
    });
}

// Puts a saved vehicle's version and parts on a car of its model. Worker fiber: waits frames between the steps.
void restore(const Vehicle& v, const Saved& s) {
    if (!game::exists(v)) return;
    for (int i = 0; i < 3 && game::exists(v); ++i) WAIT(0);
    // 1. The kit: its preset, else the first preset of the saved kit, when the car isn't on that kit already.
    vmods::Info in;
    uint32_t kitNow = vmods::inspect(Entity(v), &in) ? vmods::kit(in) : 0;
    uint32_t preset = s.preset;
    if (!preset && s.kit && kitNow && kitNow != s.kit)
        for (const vshop::Kit& k : vshop::kitsOf(s.model))
            if (k.kit == s.kit && !k.presets.empty()) preset = k.presets.front();
    if (preset && vpresets::supported()) {
        vpresets::applyKeepingBody(v, preset);
        for (int i = 0; i < 5 && game::exists(v); ++i) WAIT(0);
        vshop::forgetCar();
    }
    if (!game::exists(v)) return;
    // 2. Every slot as it was (the checks count them: vshop::tick).
    vshop::beginBatch(s.name);
    for (const auto& kv : s.slots)
        if (vshop::readSlot(v, kv.first) != int64_t(kv.second)) vshop::fit(v, kv.first, kv.second, false);
    vshop::endBatch();
    // 3. Parts outside the slots (a police light bar): the game's add.
    std::vector<vmods::Part> now;
    int loose = 0;
    if (vmods::inspect(Entity(v), &in) && vmods::parts(in, &now)) {
        std::vector<uint32_t> missing;
        for (uint32_t p : s.parts) {
            bool on = false;
            for (const vmods::Part& q : now) on = on || q.hash == p;
            for (const auto& kv : s.slots) on = on || kv.second == p;  // a slot's part: step 2 has it
            if (!on) missing.push_back(p);
        }
        if (!missing.empty()) {
            std::vector<uint64_t> defs(missing.size());
            vmods::findItems(missing.data(), int(missing.size()), defs.data());
            for (uint64_t d : defs) loose += d && vmods::addPart(in, d) ? 1 : 0;
        }
    }
    if (s.dirt >= 0.f) VEHICLE::SET_VEHICLE_DIRT_LEVEL(v, s.dirt);
    util::log("saved vehicles: %s back: preset %08X (kit was %08X, saved %08X), %zu slots, %d loose parts added", s.name.c_str(),
              preset, kitNow, s.kit, s.slots.size(), loose);
}

void spawnSlot(int slot) {
    const Saved s = read(slot);
    if (s.empty()) return util::notify("Slot %d is empty", slot);
    // Always a version (a name at least): No Trackers then keeps its look and never swaps in a tracker-free preset.
    vehicles::spawnWith(s.key, s.name, vpresets::encode([&] { vpresets::Setup x; x.name = s.name; x.preset = s.preset; return x; }()),
                        [s](const Vehicle& v) {
                            Saved c = s;
                            c.preset = 0;  // the Spawner put it on already
                            restore(v, c);
                        });
}

void putOnCurrent(int slot) {
    const Saved s = read(slot);
    if (s.empty()) return util::notify("Slot %d is empty", slot);
    const Vehicle v = game::vehicle();
    if (!game::exists(v)) return util::notify("Get in a vehicle first");
    if (game::modelOf(v) != s.key) return util::notify("%s is another model: spawn it instead", s.name.c_str());
    jobs::post(i18n::tr("Putting a saved vehicle's parts on").c_str(), [v, s] { restore(v, s); });
}

std::string describe(const Saved& s) {
    return util::fmt(i18n::tr("%s: %zu slots and %zu parts saved 1:1. Select to spawn it; Right: put it on the vehicle you're in "
                              "(same model).").c_str(), s.model.c_str(), s.slots.size(), s.parts.size());
}

int g_page = -1, g_saveAs = -1, g_rename = -1, g_delete = -1;

void buildPage(ui::Menu& m) {
    m.action("Save Current Vehicle", util::fmt(i18n::tr("Saves the vehicle you're in, exactly as it is (model, version, paint, wrap, "
             "every part, wheels and tires), into the first free slot of %d. You name it.").c_str(), slots()),
             [] { saveInto(0, true); });
    m.link("Save Current As...", g_saveAs, "Saves the vehicle you're in into a slot you pick, replacing what's there.");
    util::Ini ini;
    ini.load(path());
    int n = 0;
    for (int i = 1, most = slots(); i <= most; ++i) {
        const std::string v = ini.get(util::fmt("slot.%d", i));
        if (v.empty()) continue;
        ++n;
        const Saved s = decode(v);
        m.action(util::fmt("%d. %s", i, s.name.c_str()), describe(s), [i] { spawnSlot(i); })
            .right([i] { putOnCurrent(i); }, "Put On This Vehicle");
    }
    if (!n) m.info("No Saved Vehicles", "Sit in a vehicle and press Save Current Vehicle: everything on it is saved 1:1.");
    m.link("Rename a Slot...", g_rename, "Gives a saved vehicle a new name.")
        .link("Delete a Slot...", g_delete, "Empties a slot.")
        .info("Slots Used", "Saved vehicles are kept between game sessions (Kerosene\\vehicles_saved.ini).",
              [n] { return util::fmt("%d / %d", n, slots()); });
    if (slots() < kMaxSlots)
        m.action("Add More Slots", util::fmt(i18n::tr("10 more Saved Vehicle slots (%d now, up to %d).").c_str(), slots(), kMaxSlots), [] {
            util::Ini ini;
            ini.load(path());
            g_count = std::min(kMaxSlots, slots() + 10);
            ini.seti("count", g_count);
            ini.save(path(), kHeader);
            util::notify(i18n::tr("%d Saved Vehicle slots").c_str(), g_count);
            ui::refresh();
        });
}

// Save Current As / Rename / Delete: every slot, with what's in it.
void buildPicker(ui::Menu& m, int kind) {
    util::Ini ini;
    ini.load(path());
    for (int i = 1, most = slots(); i <= most; ++i) {
        const std::string v = ini.get(util::fmt("slot.%d", i));
        const Saved s = v.empty() ? Saved{} : decode(v);
        if (kind != 0 && s.empty()) continue;
        const std::string label = s.empty() ? util::fmt(i18n::tr("%d. (empty)").c_str(), i) : util::fmt("%d. %s", i, s.name.c_str());
        if (kind == 0)
            m.action(label, s.empty() ? i18n::tr("Saves the vehicle you're in here.") : i18n::tr("Replaces this one with the vehicle you're in."),
                     [i] { saveInto(i, true); ui::pop(); });
        else if (kind == 1)
            m.action(label, "Type a new name.", [i, s] {
                ui::textInput(i18n::tr("New name:"), s.name, [i](const std::string& typed) {
                    Saved c = read(i);
                    if (c.empty() || util::trim(typed).empty()) return;
                    c.name = util::trim(typed);
                    write(i, c);
                    ui::refresh();
                });
            });
        else
            m.action(label, "Empties this slot.", [i, s] {
                if (!write(i, Saved{})) return util::notify("Couldn't write vehicles_saved.ini");
                util::notify("Deleted %s from slot %d", s.name.c_str(), i);
                ui::refresh();
            });
    }
    if (kind != 0 && m.items.empty()) m.info("No Saved Vehicles", "");
}
}  // namespace

std::string usedText() {
    const int n = used();
    return n ? util::fmt("%d / %d", n, slots()) : std::string();
}

int buildMenu() {
    if (g_page >= 0) return g_page;
    g_page = ui::create("Saved Vehicles", "vehicle_saved");
    g_saveAs = ui::create("Save Current As...", "vehicle_saved");
    g_rename = ui::create("Rename a Slot...", "vehicle_saved");
    g_delete = ui::create("Delete a Slot...", "vehicle_saved");
    for (int id : {g_page, g_saveAs, g_rename, g_delete}) ui::get(id).remember = false;
    ui::get(g_page).rebuild = buildPage;
    ui::get(g_saveAs).rebuild = [](ui::Menu& m) { buildPicker(m, 0); };
    ui::get(g_rename).rebuild = [](ui::Menu& m) { buildPicker(m, 1); };
    ui::get(g_delete).rebuild = [](ui::Menu& m) { buildPicker(m, 2); };
    return g_page;
}

}  // namespace vsaved
