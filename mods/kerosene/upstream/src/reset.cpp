// Kerosene - Reset Kerosene (0.12.0): Kerosene back to how it came, and Jason and Lucia back to how they were before it.
//
// Issue #101 by tomycrosound: "a button that restores all Kerosene settings to factory defaults and resets all characters
// to their original default state, exactly as they were before installing the mod". Settings > Reset Kerosene:
//   Reset Settings to Defaults  every option back to its default: the switches, numbers and lists, Remembered Options,
//                               hotkeys and pad combos, Key Bindings, the menu's position, size, colours and theme, the
//                               language, NEW tags, Experimental Options, the Training Levels locks and Body Shape.
//                               Effects are switched off first (as Turn Everything Off, Body Shape's own body back),
//                               ViceHook's Reload Plugins key goes back to Insert, then the files that hold them
//                               (settings.ini, training.ini, bodyshape.ini) are moved into Kerosene\backup\reset-<time>\
//                               and Kerosene reloads (ViceHook's plugin reload), so every module starts from the defaults
//                               it has built in: nothing is left over from a value missed by a list of resets here.
//                               Until the reload, writes to those files are dropped (util::holdFiles), so a module saving
//                               its options on the way out can't put the old file back.
//   Reset Characters to Original  Jason and Lucia back as they were before Kerosene: Stay Undressed off, Body Shape and the
//                               Training Levels locks off, out of any model or character's look, then each from their first
//                               good restore point (Restore Character (Failsafe): the first whole look Kerosene ever saw of
//                               them, else the latest), the other lead first so you end on the one you play (0.12.0:
//                               or on the one Match Body swapped you away from, as before Kerosene).
//   Reset Everything            the characters first, then the settings.
// Kept: saved outfits, Saved NPCs, saved vehicles, places, loadouts, Saved Character Looks, Spawn by Hash's Recent and the
// restore points: they're yours, not settings. The game's own progress (cash, training levels, story) is never set back.
// Each action asks for a second press within 5 s. With a ViceHook that can't reload plugins, the reset finishes at the next
// game start (the old files stay moved aside, writes to them stay dropped meanwhile, and you're told).
#include "kerosene.h"

#include <ctime>

namespace resetkero {
namespace {
constexpr double kConfirm = 5.0;  // seconds to press a reset again
const wchar_t* const kSettingsFiles[] = {L"settings.ini", L"training.ini", L"bodyshape.ini"};

int g_armed = -1;           // which action was pressed once (0 everything, 1 settings, 2 characters)
double g_armedAt = 0;
bool g_busy = false;        // a reset is running
std::string g_lastBackup;   // this session's backup folder, for the page

// A second press within kConfirm of the first runs it; the first says what will happen.
bool confirmed(int which, const char* what) {
    const double now = util::now();
    if (g_armed == which && now - g_armedAt <= kConfirm) {
        g_armed = -1;
        return true;
    }
    g_armed = which;
    g_armedAt = now;
    util::notify("%s", i18n::tr(what).c_str());
    return false;
}

std::wstring stamp() {
    const std::time_t t = std::time(nullptr);
    char b[32] = "reset";
    if (const std::tm* lt = std::localtime(&t)) std::strftime(b, sizeof b, "reset-%Y%m%d-%H%M%S", lt);
    return util::toWide(b);
}

// UI fiber: switch every effect off, the way Turn Everything Off does, plus what only a reset undoes.
void effectsOff() {
    freecam::ghost(false);
    freecam::setActive(false);
    noclip::off();
    spooner::off();
    firstperson::off();
    player::reset();
    world::reset();
    sandbox::reset();
    visuals::reset();
    npc::reset();
    vautodrive::reset();
    addons::event(KEROSENE_EVENT_EFFECTS_OFF);
}

// UI fiber: the settings files moved aside and Kerosene reloaded. False when nothing could be moved.
bool settingsNow() {
    effectsOff();
    bodyshape::off();       // the character's own body back while the module still knows what it wrote
    trainingMenu::reset();  // the locks off (it saves training.ini, held below)
    if (ui::vhKeysChangeable() && ui::vhKey(1) != VK_INSERT) ui::vhSetKey(1, VK_INSERT);  // ViceHook's reload key, as shipped
    const std::wstring dir = util::dataDir();
    std::vector<std::wstring> files;
    for (const wchar_t* f : kSettingsFiles) files.push_back(dir + f);
    const bool reloads = ui::vhReloadable();
    // Until the reload (or, without one, until the game restarts) nothing may write them again.
    util::holdFiles(files, reloads ? 120.0 : 1e12);
    const std::wstring backup = dir + L"backup\\" + stamp() + L"\\";
    CreateDirectoryW((dir + L"backup").c_str(), nullptr);
    CreateDirectoryW(backup.substr(0, backup.size() - 1).c_str(), nullptr);
    int moved = 0, missing = 0;
    for (size_t i = 0; i < files.size(); ++i) {
        if (!util::fileExists(files[i])) { ++missing; continue; }
        if (MoveFileExW(files[i].c_str(), (backup + kSettingsFiles[i]).c_str(), MOVEFILE_REPLACE_EXISTING)) ++moved;
        else util::log("reset: could not move %s aside", util::toUtf8(files[i]).c_str());
    }
    g_lastBackup = "Kerosene\\backup\\" + util::toUtf8(backup.substr(dir.size() + 7, backup.size() - dir.size() - 8));
    util::log("reset: settings back to defaults: %d file%s moved to %s (%d not there)%s", moved, moved == 1 ? "" : "s", g_lastBackup.c_str(), missing,
              reloads ? ", reloading Kerosene" : ", this ViceHook can't reload plugins: at the next game start");
    if (moved + missing < int(files.size())) {
        util::notify(i18n::tr("Reset Kerosene: a settings file couldn't be moved aside (see ViceHook.log)").c_str());
        return false;
    }
    if (reloads) {
        util::notify(i18n::tr("Kerosene's settings are back to their defaults (the old ones are in %s). Reloading Kerosene...").c_str(),
                     g_lastBackup.c_str());
        ui::vhReload();
    } else {
        util::notify(i18n::tr("Kerosene's settings are back to their defaults (the old ones are in %s). Restart the game to finish: until then nothing is saved").c_str(),
                     g_lastBackup.c_str());
    }
    return true;
}

// Worker fiber: Jason and Lucia back as they were before Kerosene. How many were restored.
int charactersNow() {
    wardrobe::stayUndressedOff("you reset your characters");
    const int n = failsafe::restoreBothNow(true);  // their first good points, the other lead first
    util::log("reset: characters back to their first good points: %d", n);
    return n;
}

// UI fiber, then a job: the characters, then (everything) the settings back on the UI fiber.
void characters(bool thenSettings) {
    if (g_busy) return util::toast("%s", i18n::tr("Reset Kerosene is already running").c_str());
    g_busy = true;
    bodyshape::resetAll();  // their own body back, and nothing held any more
    trainingMenu::reset();
    const bool posted = jobs::post(i18n::tr("Resetting your characters").c_str(), [thenSettings] {
        const int n = charactersNow();
        if (n) util::notify(i18n::tr("Reset Kerosene: %s back as they were. Save the game so it sticks").c_str(),
                            i18n::tr(n > 1 ? "Jason and Lucia are" : "your character is").c_str());
        else if (failsafe::havePoint(0) || failsafe::havePoint(1))
            util::notify("%s", i18n::tr("Reset Kerosene: the characters couldn't be put back now (see the message before). Try again as Jason or Lucia").c_str());
        else util::notify("%s", i18n::tr("Reset Kerosene: no restore point kept yet, so the characters weren't changed. Play Jason and Lucia for a few seconds first").c_str());
        if (thenSettings) settingsNow();  // the worker is a script fiber on the same thread: the same calls as the menu's
        g_busy = false;
    });
    if (!posted) {
        g_busy = false;
        util::notify("%s", i18n::tr("Reset Kerosene: busy, try again in a moment").c_str());
    }
}
}  // namespace

int buildMenu() {
    static int id = -1;
    if (id >= 0) return id;
    id = ui::create("Reset Kerosene", "reset_kerosene");
    ui::get(id).remember = false;
    ui::get(id).rebuild = [](ui::Menu& m) {
        m.action("Reset Everything", "Every Kerosene setting back to its default and Jason and Lucia back as they were before "
                 "Kerosene (their first good restore point). Your old settings go to Kerosene\\backup first; saved outfits, "
                 "NPCs, vehicles and places stay. Press twice.", [] {
            if (confirmed(0, "Press Reset Everything again within 5 s: every setting back to its default and your characters back as they were"))
                characters(true);
        });
        m.action("Reset Settings to Defaults", "Every option, Remembered Options, hotkeys, Key Bindings, the menu's look and "
                 "language, the Training Levels locks and Body Shape back to how Kerosene comes. Effects are switched off, your "
                 "old settings are moved to Kerosene\\backup, and Kerosene reloads. Press twice.", [] {
            if (!confirmed(1, "Press Reset Settings to Defaults again within 5 s: your current settings are backed up first")) return;
            if (g_busy) return util::toast("%s", i18n::tr("Reset Kerosene is already running").c_str());
            settingsNow();
        });
        m.action("Reset Characters to Original", "Jason and Lucia back as they were before Kerosene: out of any model or look, "
                 "Stay Undressed, Body Shape and the training locks off, and each put back from their first good restore point "
                 "(Restore Character (Failsafe)). Your settings stay. Press twice.", [] {
            if (confirmed(2, "Press Reset Characters to Original again within 5 s: Jason and Lucia go back to their first good look"))
                characters(false);
        });
        m.info("What Stays", "Saved outfits, Saved NPCs, saved vehicles, places, loadouts, Saved Character Looks, Spawn by Hash's "
               "Recent and the restore points are yours and stay. The game's own progress (cash, training levels, the story) is "
               "never set back. Asked for in issue #101.",
               [] { return g_lastBackup.empty() ? std::string() : g_lastBackup; });
    };
    return id;
}

#if !(defined(_WIN32) && defined(_MSC_VER))
void testArmReset() { g_armed = -1; g_armedAt = 0; g_busy = false; g_lastBackup.clear(); }
#endif
}  // namespace resetkero
