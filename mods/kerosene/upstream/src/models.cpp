// Kerosene - vehicle and ped model lists.
//
// Lists come from Kerosene\vehicles.txt and Kerosene\peds.txt ("category|name" or "category|name|0xKEY"),
// with a built-in copy as fallback. Each name becomes the game's 64-bit model key (util::modelKey).
// In game, every model is checked once (IS_MODEL_A_VEHICLE / IS_MODEL_A_PED with the full key, a few per
// frame); the menu hides models the game rejects, so the list on screen only holds models that exist in
// your game build. Checking starts only after a known-good model passes, so a check made while the game
// is still loading can't reject everything.
#include "kerosene.h"

#include <algorithm>

#include "models_default.inc"

namespace models {
namespace {
std::vector<Model> g_list[2];
std::vector<Category> g_cats[2];
size_t g_next[2] = {0, 0};
int g_checked[2] = {0, 0}, g_accepted[2] = {0, 0};
bool g_calibrated[2] = {false, false};
constexpr uint64_t kKnownVehicle = 0x4A107770FE63D53Aull;  // "buffalo", from the game's model table
constexpr uint64_t kKnownPed = 0x6B13B6B43F959856ull;      // "player_story000_00", the protagonist

int categoryIndex(Kind k, const std::string& name) {
    auto& cats = g_cats[k];
    for (size_t i = 0; i < cats.size(); ++i)
        if (cats[i].name == name) return int(i);
    cats.push_back({name, {}});
    return int(cats.size() - 1);
}

void addLine(Kind k, const std::string& raw) {
    std::string l = util::trim(raw);
    if (l.empty() || l[0] == '#') return;
    std::vector<std::string> parts = util::split(l, '|');
    Model m;
    if (parts.size() == 1) {
        m.category = "Other";
        m.name = util::trim(parts[0]);
    } else {
        m.category = util::trim(parts[0]);
        m.name = util::trim(parts[1]);
    }
    if (m.name.empty()) return;
    if (parts.size() >= 3 && parts[2].size() > 2) m.key = strtoull(util::trim(parts[2]).c_str(), nullptr, 16);
    if (!m.key) m.key = util::modelKey(m.name);
    if (parts.size() >= 4) {
        // "title=" (0.11.1) is the game's English name, not a version: it's taken out, so a plain row stays plain.
        std::string setup;
        for (const std::string& kv : util::split(util::trim(parts[3]), ';')) {
            const std::string t = util::trim(kv);
            if (t.rfind("title=", 0) == 0) m.title = util::trim(t.substr(6));
            else if (!t.empty()) setup += (setup.empty() ? "" : ";") + t;
        }
        m.setup = setup;
    }
    // A model may be listed under several categories (polmav: Helicopters and Emergency), and captured several times
    // in different versions (a police and a plain Lowline).
    for (const Model& o : g_list[k])
        if (o.key == m.key && o.category == m.category && o.setup == m.setup) return;
    g_list[k].push_back(m);
    g_cats[k][size_t(categoryIndex(k, m.category))].items.push_back(int(g_list[k].size() - 1));
}

template <size_t N>
void loadKind(Kind k, const wchar_t* file, const char* const (&fallback)[N]) {
    g_list[k].clear();
    g_cats[k].clear();
    std::wstring path = util::dataDir() + file;
    std::vector<std::string> lines = util::readLines(path);
    if (k == PEDS && !lines.empty()) {
        // A peds.txt from before 0.10.0 has its 94 animals under one "Animals" heading, and an update that keeps the
        // old data folder (copying only Kerosene.asi) would hide the 310 by class and habitat. When the file has no
        // "Animals/<Class>/<Habitat>" line, its old Animals lines give way to the built-in ones.
        auto starts = [](const std::string& l, const char* p) { return util::trim(l).rfind(p, 0) == 0; };
        if (std::none_of(lines.begin(), lines.end(), [&](const std::string& l) { return starts(l, "Animals/"); })) {
            size_t old = lines.size();
            lines.erase(std::remove_if(lines.begin(), lines.end(), [&](const std::string& l) { return starts(l, "Animals|"); }),
                        lines.end());
            size_t added = 0;
            for (const char* l : fallback)
                if (starts(l, "Animals/")) lines.push_back(l), ++added;
            util::log("%s is from before 0.10.0: its %zu animals replaced by the built-in %zu (copy the new peds.txt to keep this quiet)",
                      util::toUtf8(path).c_str(), old - (lines.size() - added), added);
        }
    }
    if (!lines.empty()) {
        for (const std::string& l : lines) addLine(k, l);
        util::log("%s: %zu models in %zu categories", util::toUtf8(path).c_str(), g_list[k].size(), g_cats[k].size());
    }
    if (k == VEHICLES) {  // Add Current Vehicle to List writes here (0.9.2), so a new vehicles.txt never loses them
        const std::vector<std::string> mine = util::readLines(util::dataDir() + L"vehicles_captured.txt");
        for (const std::string& l : mine) addLine(k, l);
        if (!mine.empty()) util::log("vehicles_captured.txt: %zu lines", mine.size());
    }
    if (g_list[k].empty()) {
        for (const char* l : fallback) addLine(k, l);
        util::log("%s missing or empty: using the built-in list (%zu models)", util::toUtf8(path).c_str(), g_list[k].size());
    }
    for (const std::string& l : addons::dataLines(int(k))) addLine(k, l);  // categories of addons are "Addon: Category"
    g_next[k] = 0;
    g_checked[k] = g_accepted[k] = 0;
    g_calibrated[k] = false;
}
}  // namespace

void load() {
    loadKind(VEHICLES, L"vehicles.txt", kDefaultVehicles);
    loadKind(PEDS, L"peds.txt", kDefaultPeds);
}

std::vector<Model>& list(Kind k) { return g_list[k]; }
std::vector<Category>& categories(Kind k) { return g_cats[k]; }
int checked(Kind k) { return g_checked[k]; }
int accepted(Kind k) { return g_accepted[k]; }
bool validationDone() { return g_next[VEHICLES] >= g_list[VEHICLES].size() && g_next[PEDS] >= g_list[PEDS].size(); }

const Model* find(Kind k, uint64_t key) {
    for (const Model& m : g_list[k])
        if (m.key == key) return &m;
    return nullptr;
}

void validateSome(int budget) {
    if (!game::me().valid()) return;  // not in the world yet
    for (int k = 0; k < 2 && budget > 0; ++k) {
        Kind kind = Kind(k);
        if (!g_calibrated[k]) {
            bool ok = kind == VEHICLES ? game::modelIsVehicle(kKnownVehicle) : game::modelIsPed(kKnownPed);
            if (!ok) continue;  // the game can't answer yet; try again next frame
            g_calibrated[k] = true;
            util::log("model check calibrated for %s", kind == VEHICLES ? "vehicles" : "peds");
        }
        auto& lst = g_list[k];
        while (budget > 0 && g_next[k] < lst.size()) {
            Model& m = lst[g_next[k]++];
            --budget;
            if (m.state != 0) continue;
            bool ok = kind == VEHICLES ? game::modelIsVehicle(m.key) : game::modelIsPed(m.key);
            // Duplicates (same model in two categories) share the verdict.
            for (Model& o : lst)
                if (o.key == m.key) o.state = ok ? 1 : -1;
            ++g_checked[k];
            if (ok) ++g_accepted[k];
            if (ok && kind == VEHICLES && m.category != "Boats" && game::modelIsBoat(m.key)) {
                // The game says it's a boat: list it under Boats too.
                Model copy = m;
                copy.category = "Boats";
                lst.push_back(copy);
                g_cats[k][size_t(categoryIndex(kind, "Boats"))].items.push_back(int(lst.size() - 1));
            }
        }
    }
}

std::string vehicleName(const Model& m) {
    return i18n::name("vehicle", m.name, m.title.empty() ? prettyName(m.name) : m.title);
}
std::string vehicleName(uint64_t key) {
    for (const Model& m : g_list[VEHICLES])
        if (m.key == key && !m.title.empty()) return vehicleName(m);
    const Model* m = find(VEHICLES, key);
    return m ? vehicleName(*m) : std::string();
}

std::string prettyName(const std::string& name) {
    std::string out;
    bool cap = true;
    for (char c : name) {
        if (c == '_') { out += ' '; cap = true; continue; }
        out += cap && c >= 'a' && c <= 'z' ? char(c - 32) : c;
        cap = false;
    }
    return out;
}

}  // namespace models
