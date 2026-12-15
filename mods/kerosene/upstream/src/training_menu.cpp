// Kerosene - Training Levels (Player > Jason & Lucia > Training Levels; Daniel210191, pull request #134, asked for by
// EgoHeroic in issue #168): Jason's and
// Lucia's strength, cardio and focus, each with its level, points and (strength, cardio) completed workouts, and a lock
// per character and skill. Menu fields are views of the game's record; a lock stores an exact level / points /
// workouts snapshot in training.ini and puts it back when the game moves it.
// Health & Fitness (0.12.0): max health and max stamina (codeApe-7's PR #160), muscle and weight (Syarx's PR #100),
// the live health of the lead you're playing, and Max Out Training.
// The record is searched for only while one of these pages is open or a lock is on (the search reads the story VM's
// arena, up to 64 MiB, in 1 MiB steps). UI fiber (trainingMenu::tick from the main loop, menu callbacks).
#include "kerosene.h"
#include "training_data.h"
#include <charconv>

namespace trainingMenu {
namespace {
struct Setting {
    bool locked = false;
    training::Value target{};
    int level = 1, sessions = 0;
};
Setting settings[2][3];
constexpr training::Skill skills[] = {training::Strength, training::Cardio, training::Focus};
constexpr const char *levelLabels[] = {"Strength Level", "Cardio Level", "Focus Level"};
constexpr const char *pointLabels[] = {"Strength Points", "Cardio Points", "Focus Points"};
constexpr const char *lockLabels[] = {"Lock Current Strength", "Lock Current Cardio", "Lock Current Focus"};
constexpr const char *names[] = {"Jason", "Lucia"};
int root = -1, pages[] = {-1, -1};
unsigned located = 0;
bool loaded = false;
double nextCheck = 0;
constexpr double kReadoutEvery = 0.5;  // the Health & Fitness rows read the game at most this often
struct Readout {
    double at = -1;
    training::Fitness fitness;
    int health = -1, maxHealth = -1;  // the live ped's, for the lead you're playing
} readouts[2];

std::wstring path() { return util::dataDir() + L"training.ini"; }
std::string prefix(int who, training::Skill skill) {
    return std::string(who ? "lucia." : "jason.") + (skill == training::Strength ? "strength."
                                                     : skill == training::Cardio ? "cardio."
                                                                                 : "focus.");
}
void save() {
    util::Ini ini;
    for (int who = 0; who < 2; ++who)
        for (auto skill : skills) {
            const auto &s = settings[who][skill];
            if (!s.locked)
                continue;
            const auto k = prefix(who, skill);
            ini.seti(k + "level", s.target.level);
            ini.seti(k + "points", s.target.points);
            ini.seti(k + "sessions", s.target.sessions);
        }
    if (!ini.save(path(), "# Kerosene training locks\n"))
        util::notify("Training locks could not be saved.");
}
bool wholeNumber(const std::string &text, int &value) {
    auto parsed = std::from_chars(text.data(), text.data() + text.size(), value);
    return parsed.ec == std::errc{} && parsed.ptr == text.data() + text.size() && value >= 0;
}
void load() {
    if (loaded)
        return;
    loaded = true;
    util::Ini ini;
    if (!ini.load(path()))
        return;
    for (int who = 0; who < 2; ++who)
        for (auto skill : skills) {
            const auto k = prefix(who, skill);
            training::Value value;
            if (wholeNumber(ini.get(k + "level"), value.level) && wholeNumber(ini.get(k + "points"), value.points) &&
                wholeNumber(ini.get(k + "sessions"), value.sessions) && training::allowed(who, skill, value)) {
                settings[who][skill].locked = true;
                settings[who][skill].target = value;
            }
        }
}
bool onPage() {
    if (!ui::isOpen())
        return false;
    const int id = ui::currentMenu();
    return id == root || id == pages[0] || id == pages[1];
}
bool anyLocked() {
    for (const auto &character : settings)
        for (const auto &setting : character)
            if (setting.locked)
                return true;
    return false;
}
void unavailable() {
    util::notify("Training data is not ready.");
    ui::refresh();
}
void change(int who, training::Skill skill, bool levelChanged) {
    auto &s = settings[who][skill];
    training::Value v;
    if (!training::read(who, skill, v))
        return unavailable();
    if (levelChanged && v.level != s.level - 1)
        v = {s.level - 1, 0, 0};
    else if (!levelChanged)
        v.sessions = s.sessions;
    if (!training::write(who, skill, v))
        return unavailable();
    if (s.locked) {
        s.target = v;
        save();
    }
    readouts[who].at = -1;
    ui::refresh();
}
void toggle(int who, training::Skill skill) {
    auto &s = settings[who][skill];
    if (s.locked && !training::read(who, skill, s.target)) {
        s.locked = false;
        return unavailable();
    }
    save();
    ui::refresh();
}
void editPoints(int who, training::Skill skill) {
    training::Value initial;
    if (!training::read(who, skill, initial))
        return unavailable();
    ui::textInput(i18n::tr(pointLabels[skill]), std::to_string(initial.points), [who, skill, initial](const std::string &raw) {
        const std::string text = util::trim(raw);
        int points = 0;
        if (!wholeNumber(text, points))
            return util::notify("Enter a non-negative whole number.");
        training::Value v;
        if (!training::read(who, skill, v) || v.level != initial.level)
            return unavailable();
        v.points = points;
        if (!training::write(who, skill, v))
            return unavailable();
        auto &s = settings[who][skill];
        if (s.locked) {
            s.target = v;
            save();
        }
        ui::refresh();
    });
}
// Who the player is now, in this file's numbering (0 Jason, 1 Lucia), -1 neither (a model, an NPC).
int playingAs() {
    const int lead = game::lead();  // 1 Jason, 0 Lucia, -1 neither: another model or an NPC is never a lead's ped
    return lead == 1 ? 0 : lead == 0 ? 1 : -1;
}
const Readout &readout(int who) {
    Readout &r = readouts[who];
    const double now = util::now();
    if (r.at >= 0 && now - r.at < kReadoutEvery)
        return r;
    r = Readout{};
    r.at = now;
    training::fitness(who, r.fitness);
    if (playingAs() == who) {
        const Ped p = game::me();
        if (p.valid() && game::exists(p)) {
            r.health = ENTITY::GET_ENTITY_HEALTH(p);
            r.maxHealth = ENTITY::GET_ENTITY_MAX_HEALTH(p, FALSE);
        }
    }
    return r;
}
std::string number(int v) { return v >= 0 ? std::to_string(v) : std::string("-"); }
std::string levels(int who) {
    training::Value str, card, focus;
    if (!(located & (1u << who)) || !training::read(who, training::Strength, str) ||
        !training::read(who, training::Cardio, card) || !training::read(who, training::Focus, focus))
        return std::string();
    return util::fmt("%d / %d / %d", str.level + 1, card.level + 1, focus.level + 1);
}
void healthRows(ui::Menu &m, int who) {
    m.info("Max Health", "The character's maximum health. Each strength level adds 10, as the game's own workouts do.",
           [who] { return number(readout(who).fitness.maxHealth); })
        .info("Max Stamina", "The character's maximum stamina. Each cardio level adds 10, as the game's own workouts do.",
              [who] { return number(readout(who).fitness.maxStamina); })
        .info("Muscle / Weight", "The body the game shows for this character's strength and weight (0 to 100).", [who] {
            const auto &f = readout(who).fitness;
            return number(f.muscle) + " / " + number(f.weight);
        });
    if (playingAs() == who)
        m.info("Health", "Your health right now, and the most it can be.", [who] {
            const auto &r = readout(who);
            return r.health >= 0 && r.maxHealth > 0 ? util::fmt("%d / %d", r.health, r.maxHealth) : std::string("-");
        });
}
// Max Out Training: every skill at its highest regular level (4 in the Fitness app), its progress at zero. A level
// already above that (Lucia's special strength) stays.
void maxOut(int who) {
    int changed = 0;
    bool failed = false;
    for (auto skill : skills) {
        training::Value v;
        if (!training::read(who, skill, v)) {
            failed = true;
            break;
        }
        if (v.level >= training::kTopRegular)
            continue;
        v = {training::kTopRegular, 0, 0};
        if (!training::write(who, skill, v)) {
            failed = true;
            break;
        }
        ++changed;
        auto &s = settings[who][skill];
        if (s.locked)
            s.target = v;  // a lock holds what Max Out set
    }
    if (changed && anyLocked())
        save();
    readouts[who].at = -1;
    if (failed)
        return unavailable();
    util::notify(changed ? "%s: strength, cardio and focus at level 4" : "%s: training is already at the top",
                 i18n::tr(names[who]).c_str());
    ui::refresh();
}
void addSkill(ui::Menu &m, int who, training::Skill skill, training::Value current) {
    auto &s = settings[who][skill];
    s.level = current.level + 1;
    s.sessions = current.sessions;
    m.integer(levelLabels[skill], &s.level, 1, training::highest(who, skill) + 1, 1, "%d",
              "Set the training level. Changing level starts its workout progress at zero.", [=] { change(who, skill, true); });
    if (skill != training::Focus)
        m.integer(skill == training::Strength ? "Strength Workouts" : "Cardio Workouts", &s.sessions, 0, 3, 1, "%d",
                  "Completed workouts within this level. Adjust these without changing level.", [=] { change(who, skill, false); });
    m.action(pointLabels[skill], "Points earned in this level. Enter a whole number. The game decides when you level up.",
             [=] { editPoints(who, skill); })
        .val([=] {
            training::Value v;
            return training::read(who, skill, v) ? std::to_string(v.points) : std::string();
        })
        .toggle(lockLabels[skill], &s.locked,
                "Keep the current level and progress between sessions. Changing a value here also changes what is held.",
                [=] { toggle(who, skill); });
}
} // namespace

int buildMenu() {
    load();
    root = ui::create("Training Levels", "training_levels");
    for (int who = 0; who < 2; ++who) {
        pages[who] = ui::create(names[who], who ? "training_lucia" : "training_jason");
        auto &page = ui::get(pages[who]);
        page.remember = false;
        page.rebuild = [who](ui::Menu &m) {
            training::Value str, card, focus;
            if ((located & (1u << who)) && training::read(who, training::Strength, str) &&
                training::read(who, training::Cardio, card) && training::read(who, training::Focus, focus)) {
                addSkill(m, who, training::Strength, str);
                addSkill(m, who, training::Cardio, card);
                addSkill(m, who, training::Focus, focus);
                m.action("Max Out Training", "Strength, cardio and focus at level 4, the highest the workouts give, with "
                         "their progress at zero. Max health and stamina go up with them.", [who] { maxOut(who); });
            } else {
                m.info("Training data is not ready.", getGameVersion() != KEROSENE_GAME_BUILD
                                                          ? "Training levels require GTA VI game build 1.0.2.1."
                                                          : "Training controls appear when the game loads this character's data.");
                // A stored lock must always be possible to turn off, including on an unsupported build.
                for (auto skill : skills) {
                    auto &s = settings[who][skill];
                    if (s.locked)
                        m.toggle(lockLabels[skill], &s.locked, "Turn off this saved lock.", [=] { toggle(who, skill); });
                }
            }
            healthRows(m, who);
            m.info("Updating body appearance",
                   "After changing strength, save once and reload that same save to refresh the visible body.");
        };
    }
    ui::get(root).remember = false;
    ui::get(root)
        .link("Jason", pages[0], "Set this character's strength, cardio and focus, or hold the values they have now.")
        .val([] { return levels(0); })
        .link("Lucia", pages[1], "Set this character's strength, cardio and focus, or hold the values they have now.")
        .val([] { return levels(1); });
    return root;
}
void tick(double now) {
    if (!loaded || now < nextCheck)
        return;
    // A character switch with a page open: the live Health row follows whoever you are now.
    static int s_playing = -2;
    const int playingNow = onPage() ? playingAs() : -2;
    if (playingNow != s_playing) {
        if (playingNow != -2 && s_playing != -2)
            ui::refresh();
        s_playing = playingNow;
    }
    unsigned wanted = 0;
    for (int who = 0; who < 2; ++who) {
        if (onPage() && (ui::currentMenu() == root || ui::currentMenu() == pages[who]))
            wanted |= 1u << who;
        for (auto skill : skills)
            if (settings[who][skill].locked)
                wanted |= 1u << who;
    }
    if (!wanted) {
        // Nothing to show or hold: no search (it reads up to 64 MiB of the game). What was found is checked again,
        // cheaply, the next time a page opens or a lock goes on.
        nextCheck = now + 0.1;
        return;
    }
    const unsigned wasReady = located;
    located = training::ready(now, wanted);
    nextCheck = now + ((wanted & ~located) ? 0.03 : 0.75);
    if (wasReady != located)
        util::log("training: available characters: Jason=%d Lucia=%d", int(located & 1u), int((located >> 1) & 1u));
    if (wasReady != located && onPage())
        ui::refresh();
    if (!located)
        return;
    for (int who = 0; who < 2; ++who)
        for (auto skill : skills) {
            auto &s = settings[who][skill];
            const bool showing = onPage() && ui::currentMenu() == pages[who];
            if (!s.locked && !showing)
                continue;
            training::Value v;
            if (!training::read(who, skill, v))
                continue;
            if (s.locked && !(v == s.target) && training::write(who, skill, s.target))
                v = s.target;
            if (showing) {
                s.level = v.level + 1;
                s.sessions = v.sessions;
            }
        }
}
void reset() {
    const bool hadLocks = anyLocked();
    for (auto &character : settings)
        for (auto &setting : character)
            setting.locked = false;
    if (hadLocks)
        save();
    located = 0;
    nextCheck = 0;
    training::forgetLocation();
}
} // namespace trainingMenu
