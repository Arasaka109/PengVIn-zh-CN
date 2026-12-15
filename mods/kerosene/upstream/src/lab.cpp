// Kerosene - developer lab: a command file for testing features in a running game without a menu.
//
// Write commands to mods\Kerosene\lab.run (one per line); they run in order on the worker fiber each time
// the file changes. Results go to ViceHook.log, prefixed "lab:". Nothing here runs unless that file exists.
//
// Developer builds only (0.12.0): `build.bat lab` (or build_lab.cmd) defines KEROSENE_LAB and builds it in; a plain
// build.bat and release.bat leave it out. A plugin that takes commands from a file, captures the screen (GetDC,
// StretchBlt, PrintWindow) and presses keys (SendInput) is what antivirus engines flag as remote-control malware, and
// every player's game checked for lab.run every 3 s. release.bat refuses a Kerosene.asi that still imports SendInput,
// PrintWindow or StretchBlt. Without KEROSENE_LAB, lab::tick only says once that a lab.run it finds is ignored.
//
//   shot NAME            save the game window as Kerosene\lab\NAME.bmp (960 px wide)
//   key VK MS            hold a key (hex or decimal virtual-key code) for MS milliseconds
//   wait MS              wait
//   state                log the player ped, its model, position, camera position, visibility
//   vpresets [T] / vpreset HASH [T] / vitems [T]   vehicle presets (vehpresets.cpp): the presets of the car's kit, apply
//                        one (a police preset makes a police car), its kit and parts. T: myveh (driving) or $veh (vcreate)
//   vcreate myveh        a vehicle of the model you're in
//   tpg X Y [Z]          the menu's teleport landing (teleport.cpp): the ground under X Y, or with Z that exact spot
//   loc ID|NAME          a Locations teleport, as from the menu (L1848, or the place's exact name)
//   tpcheck [CAT|ID] [FIRST] [COUNT]  teleport to every place of a category (part of its name: nature, shops; all), stand
//                        1.5 s at each and log "tpcheck:" lines (landed / water / no ground / sank, ms) and a summary.
//                        tpcheck nature checks the 140 Nature & Landmarks places (~5 min)
//   create MODEL         create a ped 3 m in front (name or 0x key); logs its reference as $ped
//   vcreate MODEL        create a vehicle 6 m in front (name or 0x key, default cheetah2), kept as $veh. Targets also take myveh
//   vplace [MODEL]       Vehicle Spawner placement, nothing made: the model's size (GET_MODEL_DIMENSIONS), the nearest road node
//                        (GET_CLOSEST_VEHICLE_NODE_WITH_HEADING), and the clear spot a spawn would take now
//   become MODEL         the menu's model changer (game::setPlayerModel)
//   restore              the menu's restore (game::restoreOriginal)
//   setmodel MODEL [b]   SET_PLAYER_MODEL with the full 64-bit key, then watch the player's model
//   switch A:B [b3 b4 b5]  the change-player-ped native on an entity reference (or $ped)
//   wallet [bank|stash] [add|set N]   log the story wallet (item 7C407083) as the inventory natives and the game's cash getter report it
//                        (the Player > Cash row); with add / set, change it through wallet.cpp first and log it again
//   wallet bank pay N | wallet bank topup N   BuckMe paid in through the game's own transaction (0.12.0, #53), as Add / Set BuckMe
//   (The memory-scan commands walletfind/walletfind2/walletset/walletset2 and statscan froze or crashed the game and are
//   gone; their code is kept in research\cash\lab_memscan_archive.cpp.txt.)
//   money [N]            cash research: log GET_PED_MONEY for you and your base ped; with N, SET_PED_MONEY then read back
//   tree ITEM [SLOT] [OUT]  write the whole inventory tree to lab\OUT (default tree.txt), so two snapshots can be diffed
//   carry [on|off]       weapon carry limits (carry.cpp): log long guns / handguns / the third kind; on raises them to 50, off writes 2 / 2 / 1 back (research only: raising them adds no places to carry)
//   wfit HASH MODE       give a weapon with an explicit landing mode: 0 keep (no swap), 1 swap (the game's pickup way, drops
//                        the replaced one), 2 store, 3 swap removing the replaced one (what the menu uses)
//   loadout              log every weapon on your body with its loadout kind and the game's carry class
//   mped [strip]         the ped you control: its MetaPed component categories by name (metaped.cpp); strip does what
//                        Wardrobe > Take Off Everything does and logs what came off, what came back and the body layers
//   looks [$ped]         Character Looks (looks.cpp): how many looks your model (or $ped's) has, and each look's id
//   wearlook N [$ped]    look N of your model (or $ped's) on you (or $ped) through looks::wear, then the look read back
//   vmod [add|remove ITEM]  vehicle parts research (research\paint\NOTES.md): does your car have a mod component, what is in each slot
//                        (read through the game's own functions and through the native); add / remove calls the fit / remove natives
//   fow HASH [R] [STEP]  Reveal Map research (N/A, research\map\NOTES.md): SET_MINIMAP_FOW_REVEAL_COORDINATE over a square
//                        of half-size R m (default 300) around you, STEP m apart (default 25), on fog map HASH (0x..., decimal
//                        or a name). 0, world, leonida and MAP_WORLD cleared nothing.
//   fowreset HASH        RESET_MINIMAP_FOW on HASH (fogs that map again, including what you explored)
//   Minimap blips research (research\map\BLIPS.md): can a plugin put the radar's peds and vehicles on the game's own minimap?
//   blip TARGET [STYLE] [P2] [P3]  BLIP_ADD_FOR_ENTITY on TARGET: ped / veh (the nearest), me, $ped or A:B; or BLIP_ADD_FOR_COORDS
//                        for here / ahead (25 m in front). STYLE is the blip hash (0x..., decimal or a name, joaat); P2 / P3 are the
//                        entity native's next two cells (unknown, 0 by default). Logs the id and where the game says the blip is.
//   blipset sprite HASH [1] | scale F | scale2d F | mod HASH | unmod HASH | style HASH   change the last blip, then log it again
//   blipset attach TARGET [STYLE] [P3] [P4]   _BLIP_SET_ATTACHED_ENTITY (0x62918CED7CBC0752): pin the last blip to ped / veh / me /
//                        $ped / A:B. The game's scripts pass (blip, entity, 0x48C76438, 0, 1), the defaults here (openrage's NativeDB)
//   blipmove here|ahead|X Y Z   SET_BLIP_COORDS on the last blip, then log it again
//   blipfollow ped|veh|$ped|A:B SECONDS [STYLE]   a coords blip moved onto the entity every frame for SECONDS (default 10): the fallback
//                        if BLIP_ADD_FOR_ENTITY won't make blips for a plugin. Logs the drift at the end; the blip stays (blipclear)
//   blipgrid styles [ICON]   every blip style in two rows ahead of you (left to right, logged), each with ICON (default
//                        blip_car): one screenshot shows what each style looks like
//   blipgrid custom ICON STYLE[:PRIO] ...   a blip per style (0x... works), with SET_BLIP_PRIORITY PRIO when given
//   blipgrid colours STYLE ICON C1 C2 ...   one blip per C with _BLIP_OVERRIDE_COLOUR(blip, 1, C) (0xB8122E322D15FD34);
//                        C is a colour name from the game's main_colortable (color_blue ...), 0x... or a number
//   blipset colour N | nocolour | flash 0/1   the colour override / _BLIP_OVERRIDE_FLASHING on the last blip
//   mmdump               Game Minimap Blips: every known police ped (found, killed, in a vehicle, fighting, its blip) and the counts
//   blipcheck            log every lab blip: does it exist, and how far is it from its entity (does it follow?)
//   blipclear [clear]    REMOVE_BLIP every lab blip, by pointer as in GTA V and RDR2 (or _CLEAR_BLIP by id with "clear")
//   bg spawn N | bg state | bg dismiss | bg enemy [N] [armed] | bg jump M   bodyguards (see the bg branch below)
//   bg trace [on|off]        log each guard's fight every 2 s (bg fight: our target, the game's target, firing, in that fight)
#include "kerosene.h"

#if !defined(_WIN32) || !defined(KEROSENE_LAB)
// Release builds, plain build.bat builds and the simulator: no lab. One look for a lab.run left from a developer build,
// on the first tick only, so whoever wrote it knows why nothing runs (the simulator has no files to look at).
namespace lab {
void tick(double) {
#ifdef _WIN32
    static bool looked = false;
    if (looked) return;
    looked = true;
    if (util::fileExists(util::dataDir() + L"lab.run"))
        util::log("lab: the command file is ignored: this build has no lab (build it with build.bat lab)");
#endif
}
}  // namespace lab
#else
namespace lab {
namespace {
FILETIME g_stamp{};
double g_nextCheck = 0;
Ped g_lastPed;
Vehicle g_lastVeh;  // vcreate
alignas(16) uint64_t g_last[8] = {};  // the last inventory GUID found

uint64_t g_bufs[4][64];
uint64_t g_lastResult = 0;  // first result cell of the last `native` call, usable as $r in the next one

uint64_t parseU64(const std::string& s) {
    if (s.empty()) return 0;
    return strtoull(s.c_str(), nullptr, (s.size() > 2 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) ? 16 : 10);
}
uint64_t modelArg(const std::string& s) {
    if (s.size() > 2 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) return parseU64(s);
    return util::modelKey(s);
}
Entity entityArg(const std::string& s) {
    if (s == "$ped") return g_lastPed;
    if (s == "$veh") return g_lastVeh;
    if (s == "myveh") return game::vehicle();
    if (s == "me") return game::me();
    auto c = s.find(':');
    if (c == std::string::npos) return Entity{};
    Entity e;
    e.a = strtoull(s.substr(0, c).c_str(), nullptr, 16);
    e.b = strtoull(s.substr(c + 1).c_str(), nullptr, 16);
    return e;
}

// ---- minimap blips research ----
struct LabBlip { int id = 0; Entity e; bool coords = false; Vector3 at; };
std::vector<LabBlip> g_blips;  // every blip the lab made, so blipclear can take them all away
constexpr size_t kMaxLabBlips = 64;

uint32_t hashArg(const std::string& n) {  // 0x..., decimal, or a name (joaat); empty is 0
    if (n.empty()) return 0;
    const bool num = n.find_first_not_of("0123456789") == std::string::npos;
    const bool hex = n.size() > 2 && n[0] == '0' && (n[1] == 'x' || n[1] == 'X');
    return num || hex ? uint32_t(parseU64(n)) : util::joaat(n.c_str());
}
Entity nearestOf(const std::vector<Entity>& v) {
    const Vector3 me = game::coords(game::me());
    Entity best;
    float bestD = 1e9f;
    for (const Entity& e : v) {
        if (!game::exists(e)) continue;
        const float d = game::dist(game::coords(e), me);
        if (d < bestD) { bestD = d; best = e; }
    }
    return best;
}
void logBlip(const char* tag, const LabBlip& b) {
    const BOOL there = HUD::DOES_BLIP_EXIST(b.id);
    const Vector3 bc = HUD::GET_BLIP_COORDS(b.id);
    const bool alive = b.coords || game::exists(b.e);
    const Vector3 ec = b.coords ? b.at : (alive ? game::coords(b.e) : Vector3{});
    util::log("lab: %s blip %d exists %d at (%.1f, %.1f, %.1f); %s (%.1f, %.1f, %.1f), %.1f m apart (2D)", tag, b.id, there ? 1 : 0,
              bc.x, bc.y, bc.z, b.coords ? "coords" : (alive ? "entity" : "entity gone"), ec.x, ec.y, ec.z,
              std::sqrt((bc.x - ec.x) * (bc.x - ec.x) + (bc.y - ec.y) * (bc.y - ec.y)));
}

HWND g_wnd = nullptr;
BOOL CALLBACK findWnd(HWND h, LPARAM) {
    DWORD pid = 0;
    GetWindowThreadProcessId(h, &pid);
    if (pid != GetCurrentProcessId() || !IsWindowVisible(h) || GetWindow(h, GW_OWNER)) return TRUE;
    RECT r;
    GetClientRect(h, &r);
    if (r.right - r.left < 640) return TRUE;
    g_wnd = h;
    return FALSE;
}

bool saveBmp(const std::wstring& path, HDC dc, HBITMAP bmp, int w, int h) {
    BITMAPINFOHEADER bi{};
    bi.biSize = sizeof(bi);
    bi.biWidth = w;
    bi.biHeight = h;  // bottom-up
    bi.biPlanes = 1;
    bi.biBitCount = 24;
    bi.biCompression = BI_RGB;
    const int stride = ((w * 3 + 3) & ~3);
    std::vector<uint8_t> px(size_t(stride) * h);
    if (!GetDIBits(dc, bmp, 0, h, px.data(), reinterpret_cast<BITMAPINFO*>(&bi), DIB_RGB_COLORS)) return false;
    BITMAPFILEHEADER fh{};
    fh.bfType = 0x4D42;
    fh.bfOffBits = sizeof(fh) + sizeof(bi);
    fh.bfSize = DWORD(fh.bfOffBits + px.size());
    FILE* f = _wfopen(path.c_str(), L"wb");
    if (!f) return false;
    fwrite(&fh, sizeof(fh), 1, f);
    fwrite(&bi, sizeof(bi), 1, f);
    fwrite(px.data(), 1, px.size(), f);
    fclose(f);
    return true;
}

void shot(const std::string& name) {
    g_wnd = nullptr;
    EnumWindows(findWnd, 0);
    if (!g_wnd) return util::log("lab: no game window");
    RECT rc;
    GetClientRect(g_wnd, &rc);
    POINT tl{0, 0};
    ClientToScreen(g_wnd, &tl);
    const int sw = rc.right, sh = rc.bottom, dw = 960, dh = std::max(1, sh * 960 / std::max(1, sw));
    HDC screen = GetDC(nullptr);
    HDC mem = CreateCompatibleDC(screen);
    HBITMAP bmp = CreateCompatibleBitmap(screen, dw, dh);
    HGDIOBJ old = SelectObject(mem, bmp);
    SetStretchBltMode(mem, HALFTONE);
    if (GetForegroundWindow() == g_wnd) {
        StretchBlt(mem, 0, 0, dw, dh, screen, tl.x, tl.y, sw, sh, SRCCOPY | CAPTUREBLT);
    } else {
        // Covered by another window: ask DWM for the game's own surface instead of the screen.
        HDC full = CreateCompatibleDC(screen);
        HBITMAP fb = CreateCompatibleBitmap(screen, sw, sh);
        HGDIOBJ fo = SelectObject(full, fb);
        PrintWindow(g_wnd, full, PW_CLIENTONLY | 0x2 /* PW_RENDERFULLCONTENT */);
        StretchBlt(mem, 0, 0, dw, dh, full, 0, 0, sw, sh, SRCCOPY);
        SelectObject(full, fo);
        DeleteObject(fb);
        DeleteDC(full);
    }
    SelectObject(mem, old);
    CreateDirectoryW((util::dataDir() + L"lab").c_str(), nullptr);
    std::wstring path = util::dataDir() + L"lab\\" + util::toWide(name) + L".bmp";
    bool ok = saveBmp(path, mem, bmp, dw, dh);
    DeleteObject(bmp);
    DeleteDC(mem);
    ReleaseDC(nullptr, screen);
    util::log("lab: shot %s %s (%dx%d, foreground %s)", name.c_str(), ok ? "saved" : "FAILED", sw, sh,
              GetForegroundWindow() == g_wnd ? "yes" : "no");
}

bool gameForeground() {
    g_wnd = nullptr;
    EnumWindows(findWnd, 0);
    return g_wnd && GetForegroundWindow() == g_wnd;
}

void sendKey(int vk, bool up) {
    INPUT in{};
    in.type = INPUT_KEYBOARD;
    in.ki.wScan = WORD(MapVirtualKeyW(vk, MAPVK_VK_TO_VSC));
    in.ki.dwFlags = KEYEVENTF_SCANCODE | (up ? KEYEVENTF_KEYUP : 0);
    SendInput(1, &in, sizeof(INPUT));
}

void key(int vk, int ms) {
    if (!gameForeground()) return util::log("lab: key skipped (the game isn't the foreground window)");
    INPUT in[1]{};
    in[0].type = INPUT_KEYBOARD;
    in[0].ki.wScan = WORD(MapVirtualKeyW(vk, MAPVK_VK_TO_VSC));
    in[0].ki.dwFlags = KEYEVENTF_SCANCODE;
    SendInput(1, in, sizeof(INPUT));
    const double end = util::now() + ms / 1000.0;
    while (util::now() < end) WAIT(0);
    in[0].ki.dwFlags = KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP;
    SendInput(1, in, sizeof(INPUT));
}

void logState(const char* tag) {
    Ped p = game::me();
    Vector3 c = game::coords(p);
    Vector3 cam = CAM::GET_GAMEPLAY_CAM_COORD();
    util::log("lab: %s player %llX:%llX model %016llX heading %.2f at (%.2f, %.2f, %.2f) cam (%.2f, %.2f, %.2f) visible %d alive %d "
              "speed %.2f",
              tag, (unsigned long long)p.a, (unsigned long long)p.b, (unsigned long long)game::modelOf(p), game::heading(p), c.x, c.y, c.z,
              cam.x, cam.y, cam.z, ENTITY::IS_ENTITY_VISIBLE(p) ? 1 : 0, ENTITY::IS_ENTITY_DEAD(p) ? 0 : 1,
              ENTITY::GET_ENTITY_SPEED(p));
}


void run(const std::vector<std::string>& lines) {
    for (const std::string& raw : lines) {
        std::string line = util::trim(raw);
        if (line.empty() || line[0] == '#') continue;
        std::vector<std::string> t;
        for (const std::string& s : util::split(line, ' '))
            if (!s.empty()) t.push_back(s);
        const std::string cmd = util::lower(t[0]);
        auto arg = [&](size_t i) { return i < t.size() ? t[i] : std::string(); };
        util::log("lab: > %s", line.c_str());
        if (cmd == "shot") shot(arg(1).empty() ? "shot" : arg(1));
        else if (cmd == "key") key(int(parseU64(arg(1))), std::max(1, int(parseU64(arg(2)))));
        else if (cmd == "wait") {
            const double end = util::now() + parseU64(arg(1)) / 1000.0;
            while (util::now() < end) WAIT(0);
        } else if (cmd == "state") logState(arg(1).empty() ? "state" : arg(1).c_str());
        else if (cmd == "vcreate") {  // vcreate MODEL: a vehicle 6 m ahead, kept as $veh (name or 0x key)
            const uint64_t key = arg(1) == "myveh" ? game::modelOf(game::vehicle()) : modelArg(arg(1).empty() ? "cheetah2" : arg(1));
            const bool loaded = game::loadModel(key, 5000);
            Vehicle v;
            const bool ok = game::createVehicle(key, game::offset(game::me(), 0.f, 8.f, 0.5f), game::heading(game::me()), &v);
            game::releaseModel(key);
            if (ok) g_lastVeh = v;
            util::log("lab: vcreate %016llX loaded %d -> %s %llX:%llX", (unsigned long long)key, loaded ? 1 : 0, ok ? "ok" : "FAILED",
                      (unsigned long long)v.a, (unsigned long long)v.b);
        }
        else if (cmd == "weather") weather::applyName(arg(1));  // weather NAME: a weather type (id or menu label)
        else if (cmd == "wstate") weather::logState(arg(1).empty() ? "state" : arg(1).c_str());
        else if (cmd == "wnormal") weather::backToNormal();
        else if (cmd == "wdump") weather::dumpTypes();
        else if (cmd == "wlevel") weather::snowLevelLab(float(atof(arg(1).c_str())));  // wlevel X: only the snow level
        else if (cmd == "date") {  // date DAY MONTH YEAR (month as the game counts it); logs the date before and after
            util::log("lab: date was %d/%d/%d", CLOCK::GET_CLOCK_DAY_OF_MONTH(), CLOCK::GET_CLOCK_MONTH(), CLOCK::GET_CLOCK_YEAR());
            CLOCK::SET_CLOCK_DATE(int(parseU64(arg(1))), int(parseU64(arg(2))), int(parseU64(arg(3))));
            util::log("lab: date now %d/%d/%d", CLOCK::GET_CLOCK_DAY_OF_MONTH(), CLOCK::GET_CLOCK_MONTH(), CLOCK::GET_CLOCK_YEAR());
        }
        else if (cmd == "tcmod") {  // tcmod NAME [SECONDS]: a timecycle modifier by name (SET_TRANSITION_TIMECYCLE_MODIFIER takes its hash)
            const float t = arg(2).empty() ? 1.0f : float(atof(arg(2).c_str()));
            vh::invoke<void>(0x0B7E27F3006D85F6ull, util::joaat(util::lower(arg(1)).c_str()), t);
            util::log("lab: timecycle modifier %s (0x%08X) over %.1f s, index now %d", arg(1).c_str(), util::joaat(util::lower(arg(1)).c_str()), t,
                      GRAPHICS::GET_TIMECYCLE_MODIFIER_INDEX());
        }
        else if (cmd == "tcclear") { GRAPHICS::CLEAR_TIMECYCLE_MODIFIER(); util::log("lab: timecycle modifier cleared"); }
        else if (cmd == "wrain") { MISC::SET_RAIN(float(atof(arg(1).c_str()))); util::log("lab: rain %s", arg(1).c_str()); }  // wrain LEVEL: -1 = the weather's
        else if (cmd == "wsnow") weather::snowLab(float(atof(arg(1).c_str())));  // wsnow LEVEL: 0..1, -0.01 = the weather's
        else if (cmd == "pspawn") peds::spawnNamed(arg(1));  // Ped Spawner: model name or 0x key
        else if (cmd == "vplace") util::log("lab: %s", vehicles::placementProbe(arg(1)).c_str());
        else if (cmd == "create") {
            uint64_t k = modelArg(arg(1));
            game::loadModel(k, 6000);
            Ped p;
            Ped m = game::me();
            bool ok = game::createPed(k, game::offset(m, 0, 3, 0), game::heading(m), &p);
            if (ok) g_lastPed = p;
            util::log("lab: create %016llX %s %llX:%llX", (unsigned long long)k, ok ? "ok" : "FAILED",
                      (unsigned long long)p.a, (unsigned long long)p.b);
        } else if (cmd == "become") {
            bool ok = game::setPlayerModel(modelArg(arg(1)));
            util::log("lab: become %s", ok ? "ok" : "FAILED");
        } else if (cmd == "restore") {
            util::log("lab: restore %s", game::restoreOriginal() ? "ok" : "FAILED");
        } else if (cmd == "setmodel") {
            uint64_t k = modelArg(arg(1));
            bool ld = game::loadModel(k, 6000);
            vh::invoke<void>(0x895CEAF912BFC7FFull, game::player(), k, arg(2) == "1" ? TRUE : FALSE);
            util::log("lab: setmodel %016llX (loaded %d) queued", (unsigned long long)k, ld ? 1 : 0);
            for (int i = 0; i < 40; ++i) {
                if (game::modelOf(game::me()) == k) {
                    util::log("lab: setmodel took effect after %d frames", i);
                    break;
                }
                WAIT(0);
            }
            logState("after setmodel");
        } else if (cmd == "switch") {
            Entity e = entityArg(arg(1));
            BOOL b3 = arg(2).empty() ? TRUE : BOOL(parseU64(arg(2)));
            BOOL b4 = BOOL(parseU64(arg(3))), b5 = BOOL(parseU64(arg(4)));
            uint64_t r = vh::invoke<uint64_t>(0x0AB768C90340657Cull, game::player(), e, b3, b4, b5);
            util::log("lab: switch to %llX:%llX -> %llu", (unsigned long long)e.a, (unsigned long long)e.b,
                      (unsigned long long)(r & 0xFF));
        } else if (cmd == "item" || cmd == "jitem") {
            std::string why;
            Ped target = game::me();
            if (cmd == "jitem") target = PERSCHAR::_GET_PERSCHAR_PED_INDEX(PERSCHAR::VI_GET_PERSISTENT_CHARACTER(0x072B3FF4u));
            bool ok = vspawn::giveItem(target, uint32_t(parseU64(arg(1))), arg(2).empty() ? 1 : int(parseU64(arg(2))), &why);
            util::log("lab: item %s %s", ok ? "ok" : "FAILED", why.c_str());
        } else if (cmd == "jgive") {
            // jgive ITEM SLOT: give Jason an item with the target slot in the block's +0x20
            std::string why;
            Ped target = PERSCHAR::_GET_PERSCHAR_PED_INDEX(PERSCHAR::VI_GET_PERSISTENT_CHARACTER(0x072B3FF4u));
            bool ok = vspawn::giveItemRaw(target, uint32_t(parseU64(arg(1))), 1ull | (0xFFFFFFFFull << 32),
                                          (0xE4DF46D5ull << 32) | uint32_t(parseU64(arg(2))), 1, &why);
            util::log("lab: jgive %s %s", ok ? "ok" : "FAILED", why.c_str());
        } else if (cmd == "impact") {
            weapons::testImpact(int(parseU64(arg(1))));
            util::log("lab: impact %s done", arg(1).c_str());
        } else if (cmd == "wgive") {
            util::log("lab: wgive -> %s", vspawn::giveItem(game::me(), uint32_t(parseU64(arg(1))), 1, nullptr) ? "ok" : "FAILED");
        } else if (cmd == "wfit") {
            // wfit HASH MODE: give a weapon landing 0 keep (equip if there's room) / 1 swap (the pickup way) / 2 store
            util::log("lab: wfit %s %s -> %s", arg(1).c_str(), arg(2).c_str(),
                      weapons::giveWithFit(uint32_t(parseU64(arg(1))), int(parseU64(arg(2)))).c_str());
        } else if (cmd == "loadout") {
            util::log("lab: %s", weapons::loadoutState().c_str());
        } else if (cmd == "carry") {
            util::log("lab: %s", weapons::carryState(arg(1)).c_str());
        } else if (cmd == "inv") {
            util::log("lab: inventory %s", weapons::inventory(arg(1).empty() ? game::me() : entityArg(arg(1))).c_str());
        } else if (cmd == "coll") {
            uint32_t c = arg(1)[0] == '0' ? uint32_t(parseU64(arg(1))) : util::joaat(arg(1).c_str());
            uint32_t r = arg(2).empty() ? util::joaat("loadout") : (arg(2)[0] == '0' ? uint32_t(parseU64(arg(2))) : util::joaat(arg(2).c_str()));
            WEAPON::_GIVE_WEAPON_COLLECTION_TO_PED(game::me(), c, r);
            util::log("lab: collection %08X reason %08X given", c, r);
        } else if (cmd == "fg") {
            const double end = util::now() + std::max<uint64_t>(1, parseU64(arg(1))) ;
            while (!gameForeground() && util::now() < end) WAIT(100);
            util::log("lab: fg %s", gameForeground() ? "yes" : "timed out");
        } else if (cmd == "scen" || cmd == "nscen") {
            Ped p = cmd == "nscen" ? g_lastPed : game::me();
            uint32_t h = arg(1)[0] == '0' ? uint32_t(parseU64(arg(1))) : util::joaat(arg(1).c_str());
            int t = arg(2).empty() ? 0 : int(strtol(arg(2).c_str(), nullptr, 10));
            TASK::TASK_START_SCENARIO_IN_PLACE_HASH(p, h, t, TRUE, 0, -1.0f, FALSE);
            for (int i = 0; i < 30; ++i) WAIT(50);
            util::log("lab: scen %08X using %d active %d task %d", h, PED::IS_PED_USING_ANY_SCENARIO(p, FALSE) ? 1 : 0,
                      TASK::IS_PED_ACTIVE_IN_SCENARIO(p, FALSE) ? 1 : 0, TASK::PED_HAS_USE_SCENARIO_TASK(p) ? 1 : 0);
        } else if (cmd == "owned") {
            // owned FILE: lines "ITEM CAT SLOT" (hex); logs every item the story character's inventory holds
            Ped p = game::basePed();
            int inv = vh::invoke<int>(0x5C09919CEC2DCB5Dull, p);
            int n = 0, k = 0;
            std::string acc;
            for (const std::string& l : util::readLines(util::dataDir() + L"lab\\" + util::toWide(arg(1)))) {
                std::vector<std::string> f = util::split(util::trim(l), ' ');
                if (f.empty() || f[0].empty()) continue;
                uint32_t it = uint32_t(strtoul(f[0].c_str(), nullptr, 16));
                int c = vh::invoke<int>(0x0368842118780FA2ull, inv, it, FALSE);
                if (c > 0) {
                    acc += util::fmt("%s:%s:%s:%d ", f[0].c_str(), f.size() > 1 ? f[1].c_str() : "", f.size() > 2 ? f[2].c_str() : "", c);
                    if (++n % 8 == 0) { util::log("lab: owned %s", acc.c_str()); acc.clear(); }
                }
                if (++k % 500 == 0) WAIT(0);
            }
            if (!acc.empty()) util::log("lab: owned %s", acc.c_str());
            util::log("lab: owned inv %d: %d of %d items", inv, n, k);
        } else if (cmd == "tree") {
            // tree ITEM [SLOT] [OUT]: find ITEM (in SLOT) anywhere, climb to the root, then write the whole inventory tree to lab\OUT (default tree.txt)
            Ped p = game::basePed();
            int inv = vh::invoke<int>(0x5C09919CEC2DCB5Dull, p);
            alignas(16) uint64_t zero[8] = {}, g[8] = {}, d[16] = {};
            if (!vh::invoke<BOOL>(0xE7A37576779202C1ull, inv, zero, uint32_t(parseU64(arg(1))), uint32_t(parseU64(arg(2).empty() ? "0" : arg(2))), g)) {
                util::log("lab: tree: item not found");
                continue;
            }
            for (int up = 0; up < 16; ++up) {
                memset(d, 0, sizeof(d));
                if (!vh::invoke<BOOL>(0x3B546F7668FF1710ull, inv, g, d, FALSE)) break;
                uint32_t par[4];
                memcpy(par, reinterpret_cast<uint8_t*>(d) + 0x14, 16);
                if (!(par[0] | par[1] | par[2] | par[3])) break;
                memset(g, 0, sizeof(g));
                memcpy(g, par, 16);
            }
            FILE* f = _wfopen((util::dataDir() + L"lab\\" + util::toWide(arg(3).empty() ? "tree.txt" : arg(3))).c_str(), L"w");
            int nodes = 0;
            std::function<void(const uint64_t*, int)> walk = [&](const uint64_t* guid, int depth) {
                alignas(16) uint64_t dd[16] = {};
                if (!vh::invoke<BOOL>(0x3B546F7668FF1710ull, inv, guid, dd, FALSE)) return;
                const uint8_t* b = reinterpret_cast<const uint8_t*>(dd);
                uint32_t item, slot, kids;
                memcpy(&item, b + 0x10, 4);
                memcpy(&slot, b + 0x24, 4);
                memcpy(&kids, b + 0x38, 4);
                if (f) fprintf(f, "%*s%08X slot %08X kids %u flags %02X %02X q %016llX guid %016llX%016llX\n", depth * 2, "", item, slot, kids, b[0x28], b[0x3c],
                                (unsigned long long)dd[6], (unsigned long long)guid[0], (unsigned long long)guid[1]);
                ++nodes;
                if (depth > 12) return;
                for (uint32_t i = 0; i < kids && i < 4096; ++i) {
                    alignas(16) uint64_t cd[16] = {};
                    if (!vh::invoke<BOOL>(0xD4C7C4BB3265B7A0ull, inv, guid, int(i), cd)) continue;
                    alignas(16) uint64_t cg[8] = {};
                    memcpy(cg, cd, 16);
                    walk(cg, depth + 1);
                }
                if (nodes % 64 == 0) WAIT(0);
            };
            walk(g, 0);
            if (f) fclose(f);
            util::log("lab: tree: %d nodes written", nodes);
        } else if (cmd == "wear") {
            // wear ITEM [0|1] [CHARSLOT] [REASON]: (un)equip a wardrobe item of the story character
            Ped p = game::basePed();
            int inv = vh::invoke<int>(0x5C09919CEC2DCB5Dull, p);
            uint32_t cslot = arg(3).empty() ? 0xD07C7F8Du : uint32_t(parseU64(arg(3)));
            alignas(16) uint64_t zero[8] = {}, chr[8] = {}, wr[8] = {}, it[8] = {};
            BOOL a = arg(3) == "root" ? TRUE : vh::invoke<BOOL>(0xE7A37576779202C1ull, inv, zero, 0x4F31C2D3u, cslot, chr);
            BOOL b = a && vh::invoke<BOOL>(0xE7A37576779202C1ull, inv, chr, 0x350BCC77u, 0x3DABBFA7u, wr);
            uint32_t item = uint32_t(parseU64(arg(1)));
            BOOL c = FALSE;
            if (b) {
                alignas(16) uint64_t wd[16] = {};
                vh::invoke<BOOL>(0x3B546F7668FF1710ull, inv, wr, wd, FALSE);
                uint32_t kids;
                memcpy(&kids, reinterpret_cast<uint8_t*>(wd) + 0x38, 4);
                for (uint32_t i = 0; i < kids && i < 4096 && !c; ++i) {
                    alignas(16) uint64_t cd[16] = {};
                    if (!vh::invoke<BOOL>(0xD4C7C4BB3265B7A0ull, inv, wr, int(i), cd)) continue;
                    uint32_t id;
                    memcpy(&id, reinterpret_cast<uint8_t*>(cd) + 0x10, 4);
                    if (id == item) { memcpy(it, cd, 16); c = TRUE; }
                }
            }
            int r = -999;
            if (c) r = vh::invoke<int>(0x7AD89F2F8CBCEE1Dull, inv, it, arg(2) == "0" ? FALSE : TRUE, uint32_t(parseU64(arg(4))));
            util::log("lab: wear %08X char %d wardrobe %d item %d -> %d", item, a ? 1 : 0, b ? 1 : 0, c ? 1 : 0, r);
        } else if (cmd == "wardrobe" || cmd == "put") {
            // wardrobe: log what the story character owns/wears.  put ITEM [0|1] [MALE] [REASON]: (un)equip an owned item
            wardrobe::Contents c;
            std::string why;
            if (!wardrobe::load(game::basePed(), &c, &why, cmd == "put" ? int(parseU64(arg(3).empty() ? "1" : arg(3))) : (arg(1).empty() ? 1 : int(parseU64(arg(1)))))) { util::log("lab: wardrobe: %s", why.c_str()); continue; }
            if (cmd == "wardrobe") {
                std::string acc;
                for (auto& o : c.items) if (o.worn) acc += util::fmt("%08X@%08X ", o.item, o.slot);
                util::log("lab: wardrobe char %08X male %d items %zu worn: %s", c.characterSlot, c.male, c.items.size(), acc.c_str());
            } else {
                uint32_t item = uint32_t(parseU64(arg(1)));
                bool done = false;
                for (auto& o : c.items)
                    if (o.item == item) {
                        int r = wardrobe::equip(c.inv, o.guid, arg(2) != "0", uint32_t(parseU64(arg(4).empty() ? "0" : arg(4))));
                        util::log("lab: put %08X slot %08X was %d -> %d", item, o.slot, o.worn ? 1 : 0, r);
                        done = true;
                        break;
                    }
                if (!done) util::log("lab: put %08X: not owned", item);
            }
        } else if (cmd == "rec") {
            // rec ITEM: raw inventory record of an item in Jason's wardrobe
            wardrobe::Contents c;
            std::string why;
            if (!wardrobe::load(game::basePed(), &c, &why, 1)) { util::log("lab: rec: %s", why.c_str()); continue; }
            for (auto& o : c.items) {
                if (o.item != uint32_t(parseU64(arg(1)))) continue;
                alignas(16) uint64_t d[16] = {};
                vh::invoke<BOOL>(0x3B546F7668FF1710ull, c.inv, o.guid, d, FALSE);
                for (int i = 0; i < 16; i += 4)
                    util::log("lab: rec +%02X %016llX %016llX %016llX %016llX", i * 8, (unsigned long long)d[i], (unsigned long long)d[i + 1],
                              (unsigned long long)d[i + 2], (unsigned long long)d[i + 3]);
            }
        } else if (cmd == "idef") {
            // idef ITEM: the item database definition's (item, variant) pairs, via the engine's lookup at rva 0x3E479A0
            using Lookup = const uint8_t* (*)(uint32_t, uint32_t);
            const auto base = reinterpret_cast<uintptr_t>(getGameBase());
            const uint8_t* d = reinterpret_cast<Lookup>(base + 0x3E479A0)(0, uint32_t(parseU64(arg(1))));
            if (!d) { util::log("lab: idef: none"); continue; }
            uint32_t n;
            memcpy(&n, d + 0x3c, 4);
            const uint32_t* e = *reinterpret_cast<const uint32_t* const*>(d + 0x40);
            std::string acc;
            for (uint32_t i = 0; i < n && i < 64; ++i) acc += util::fmt("%08X:%08X ", e[i * 2], e[i * 2 + 1]);
            util::log("lab: idef %u: %s", n, acc.c_str());
        } else if (cmd == "pmap") {
            // pmap CHAR: the persistent character record's key -> value map (record table at rva 0x78ABA10, 0x948-byte records)
            const auto base = reinterpret_cast<uintptr_t>(getGameBase());
            const uint8_t* tab = *reinterpret_cast<const uint8_t* const*>(base + 0x78ABA10);
            const uint16_t n = *reinterpret_cast<const uint16_t*>(base + 0x78ABA18);
            const uint32_t want = uint32_t(parseU64(arg(1)));
            for (uint16_t i = 0; tab && i < n; ++i) {
                const uint8_t* r = tab + size_t(i) * 0x948;
                if (*reinterpret_cast<const uint32_t*>(r) != want) continue;
                const uint32_t* e = *reinterpret_cast<const uint32_t* const*>(r + 0x10);
                const uint16_t cnt = *reinterpret_cast<const uint16_t*>(r + 0x18);
                std::string acc;
                for (uint16_t j = 0; e && j < cnt; ++j) {
                    acc += util::fmt("%08X=%08X,%08X,%08X ", e[j * 4], e[j * 4 + 1], e[j * 4 + 2], e[j * 4 + 3]);
                    if (j % 6 == 5) { util::log("lab: pmap %s", acc.c_str()); acc.clear(); }
                }
                util::log("lab: pmap %s (%u entries)", acc.c_str(), cnt);
            }
        } else if (cmd == "pool") {
            // pool FROM TO: entries of the item-set pool at rva 0x78A34D0 (count +4, 0x80-byte entries from +8; list at +0x48, generation at +0x78)
            const auto base = reinterpret_cast<uintptr_t>(getGameBase());
            const uint32_t cap = *reinterpret_cast<const uint32_t*>(base + 0x78A34D4);
            for (uint32_t i = uint32_t(parseU64(arg(1))); i <= uint32_t(parseU64(arg(2))) && i < cap; ++i) {
                const uint8_t* e = reinterpret_cast<const uint8_t*>(base + 0x78A34D8 + size_t(i) * 0x80);
                const uint32_t cnt = *reinterpret_cast<const uint32_t*>(e + 0x4C);
                const uint32_t* l = *reinterpret_cast<const uint32_t* const*>(e + 0x50);
                std::string acc;
                for (uint32_t j = 0; l && j < cnt && j < 12; ++j) acc += util::fmt("%08X:%08X ", l[j * 2], l[j * 2 + 1]);
                util::log("lab: pool %02X gen %u head %08X %08X n %u: %s", i, *reinterpret_cast<const uint16_t*>(e + 0x78),
                          *reinterpret_cast<const uint32_t*>(e), *reinterpret_cast<const uint32_t*>(e + 4), cnt, acc.c_str());
            }
        } else if (cmd == "pset") {
            // pset IDX POS ITEM: overwrite one item of an item-set pool entry's list in place
            const auto base = reinterpret_cast<uintptr_t>(getGameBase());
            uint8_t* e = reinterpret_cast<uint8_t*>(base + 0x78A34D8 + size_t(parseU64(arg(1))) * 0x80);
            const uint32_t cnt = *reinterpret_cast<const uint32_t*>(e + 0x4C), pos = uint32_t(parseU64(arg(2)));
            uint32_t* l = *reinterpret_cast<uint32_t**>(e + 0x50);
            if (l && pos < cnt) l[pos * 2] = uint32_t(parseU64(arg(3)));
            util::log("lab: pset %s[%u] = %s (n %u)", arg(1).c_str(), pos, arg(3).c_str(), cnt);
        } else if (cmd == "wlist") {
            // wlist [1|0]: every item in Jason's (1) or Lucia's (0) wardrobe, worn ones marked *
            wardrobe::Contents c;
            std::string why;
            if (!wardrobe::load(game::basePed(), &c, &why, arg(1).empty() ? -1 : int(parseU64(arg(1))))) { util::log("lab: wlist: %s", why.c_str()); continue; }
            std::string acc;
            int n = 0;
            for (auto& o : c.items) {
                acc += util::fmt("%s%08X@%08X ", o.worn ? "*" : "", o.item, o.slot);
                if (++n % 10 == 0) { util::log("lab: wlist %s", acc.c_str()); acc.clear(); }
            }
            if (!acc.empty()) util::log("lab: wlist %s", acc.c_str());
            util::log("lab: wlist char %08X male %d: %zu items", c.characterSlot, c.male, c.items.size());
        } else if (cmd == "mped") {
            // mped [strip | items]: the MetaPed component categories of the ped you control, by name (issue #13), and with strip
            // what Take Off Everything does, with its result
            std::vector<uint32_t> cats;
            std::string why;
            if (!metaped::read(game::me(), &cats, &why)) { util::log("lab: mped: %s", why.c_str()); continue; }
            util::log("lab: mped %zu components: %s", cats.size(), metaped::list(cats).c_str());
            if (arg(1) == "items") {
                // mped items: every piece with its item, category and the key Kerosene reads from the game's record of it
                // (0.10.0, issue #1: checks the record layout behind Put Clothes Back and outfits on any ped)
                std::vector<metaped::Worn> w;
                if (!metaped::worn(game::me(), &w, &why)) { util::log("lab: mped items: %s", why.c_str()); continue; }
                int keyed = 0;
                for (const metaped::Worn& x : w) {
                    keyed += x.keyAt >= 0;
                    util::log("lab: mped item %08X %-18s def %llX key %s%016llX %08X (record +%d)", x.item, metaped::name(x.cat).c_str(),
                              (unsigned long long)x.def, x.keyAt >= 0 ? "" : "NONE ", (unsigned long long)x.key.lo, x.key.hi, x.keyAt);
                }
                util::log("lab: mped items: %zu pieces, %d with a key from the game's record", w.size(), keyed);
            }
            if (arg(1) == "strip") {
                const metaped::StripResult r = metaped::strip(game::me(), arg(2) == "body");  // mped strip body: as for a story character
                util::log("lab: mped strip: %s, body %d kept %d, asked [%s], off [%s], back [%s], left on [%s] %s", r.ok ? "ran" : "failed",
                          r.base ? 1 : 0, r.baseKept ? 1 : 0, metaped::list(r.requested).c_str(), metaped::list(r.removed).c_str(),
                          metaped::list(r.returned).c_str(), metaped::list(r.leftOn).c_str(), r.why.c_str());
                if (metaped::read(game::me(), &cats, &why)) util::log("lab: mped now %zu components: %s", cats.size(), metaped::list(cats).c_str());
            }
        } else if (cmd == "looks" || cmd == "wearlook") {
            // looks [$ped] / wearlook N [$ped]: Character Looks (looks.cpp, pull request #26) on you or the last ped created here
            const bool onPed = (cmd == "looks" ? arg(1) : arg(2)) == "$ped";
            const Ped who = onPed ? g_lastPed : game::me();
            std::vector<uint32_t> ids;
            std::string why;
            if (!looks::list(who, &ids, &why)) { util::log("lab: %s: %s", cmd.c_str(), why.c_str()); continue; }
            std::string list;
            for (size_t i = 0; i < ids.size(); ++i) list += util::fmt("%s%zu:%08X", i ? " " : "", i, ids[i]);
            util::log("lab: looks of %s: %zu [%s]", peds::nameOf(game::modelOf(who)).c_str(), ids.size(), list.c_str());
            if (cmd == "wearlook") {
                std::vector<uint32_t> before, after;
                metaped::read(who, &before, nullptr);
                const double t0 = util::now();
                why.clear();
                const looks::Result r = looks::wear(who, int(parseU64(arg(1))), &why);
                WAIT(1500);
                metaped::read(who, &after, nullptr);
                util::log("lab: wearlook %s: %s%s%s after %.2f s; look %zu -> %zu components: %s", arg(1).c_str(), looks::text(r), why.empty() ? "" : ": ",
                          why.c_str(), util::now() - t0, before.size(), after.size(), metaped::list(after).c_str());
            }
        } else if (cmd == "vmod") {
            // vmod [add ITEM | remove ITEM]: does your vehicle have a mod component, what sits in each slot (read through
            // the game's own functions AND through the native), and with add / remove: the fit / remove natives called the way VISE
            // calls them (vehicle = 2 cells, item, false), then the slots again. Sit in the car first.
            const Entity v = Entity(game::vehicle());
            vmods::Info in;
            const bool ok = vmods::inspect(v, &in);
            util::log("lab: vmod vehicle %llX:%llX image %s entity %llX CVehicle %llX ecs %08X modComp %llX modCompC1E %llX", (unsigned long long)v.a,
                      (unsigned long long)v.b, ok ? "ok" : "NOT 1.0.2.1", (unsigned long long)in.entity, (unsigned long long)in.vehicle, in.ecs,
                      (unsigned long long)in.comp, (unsigned long long)in.compC1E);
            struct SlotName { const char* name; uint32_t hash; };
            static const SlotName kSlots[] = {{"BOOST", 0xCF237743u}, {"TRACKER", 0x8C570222u}, {"PAINT1", 0xFDB508CBu}, {"PAINT2", 0x96853611u},
                                              {"PAINT3", 0x5A3D8325u}, {"PAINT_SEC", 0x32A87BF6u}};
            auto report = [&](const char* tag) {
                for (const SlotName& sn : kSlots) {
                    uint32_t raw = 0;
                    const bool rawOk = vmods::slot(in, sn.hash, &raw);
                    nativeInit(0x5F92584040AFFA8Bull);
                    nativePush64(v.a);
                    nativePush64(v.b);
                    nativePush64(sn.hash);
                    uint64_t* r = nativeCall();
                    util::log("lab: vmod %s %-9s %08X: game fn %s %08X | native %016llX %016llX", tag, sn.name, sn.hash, rawOk ? "ok" : "--", raw,
                              (unsigned long long)r[0], (unsigned long long)r[1]);
                }
            };
            report("slots");
            if (arg(1) == "add" || arg(1) == "remove") {
                const uint32_t item = uint32_t(parseU64(arg(2)));
                const bool add = arg(1) == "add";
                nativeInit(add ? 0xF8D9720AB9633C40ull : 0xBAF45734DD937C4Eull);
                nativePush64(v.a);
                nativePush64(v.b);
                nativePush64(item);
                if (add) nativePush64(0);
                uint64_t* r = nativeCall();
                util::log("lab: vmod %s %08X -> %016llX %016llX", arg(1).c_str(), item, (unsigned long long)r[0], (unsigned long long)r[1]);
                WAIT(500);
                report("after");
            }
        } else if (cmd == "native") {
            // native 0xID args...: raw native call. me = player ped, veh = your vehicle (2 cells each), $r = the last result, &N = zeroed 256-byte buffer N, -N / 0xN / N = one cell
            nativeInit(parseU64(arg(1)));
            std::string desc;
            for (int i = 2; !arg(i).empty(); ++i) {
                const std::string a = arg(i);
                if (a == "me" || a == "veh" || a == "$veh") {  // veh: the vehicle you're in, $veh: the last vcreate (two cells, like me)
                    Entity p = a == "me" ? Entity(game::me()) : a == "$veh" ? Entity(g_lastVeh) : Entity(game::vehicle());
                    nativePush64(p.a);
                    nativePush64(p.b);
                } else if (a == "$r") {  // the previous native's first result cell
                    nativePush64(g_lastResult);
                } else if (a[0] == '&' || a[0] == '@') {  // &N zeroed, @N as filled by bset
                    int n = (a[1] - '0') & 3;
                    if (a[0] == '&') memset(g_bufs[n], 0, sizeof g_bufs[n]);
                    nativePush64(reinterpret_cast<uint64_t>(g_bufs[n]));
                } else if (a[0] == '-') {
                    nativePush64(uint64_t(int64_t(-int64_t(parseU64(a.substr(1))))) & 0xFFFFFFFFull);
                } else {
                    nativePush64(parseU64(a));
                }
                desc += a + " ";
            }
            uint64_t* r = nativeCall();
            g_lastResult = r[0];
            util::log("lab: native %s %s-> %016llX %016llX", arg(1).c_str(), desc.c_str(), (unsigned long long)r[0], (unsigned long long)r[1]);
            for (int n = 0; n < 4; ++n)
                if (g_bufs[n][0] || g_bufs[n][1] || g_bufs[n][2])
                    util::log("lab: native buf%d %016llX %016llX %016llX %016llX %016llX %016llX", n, (unsigned long long)g_bufs[n][0], (unsigned long long)g_bufs[n][1],
                              (unsigned long long)g_bufs[n][2], (unsigned long long)g_bufs[n][3], (unsigned long long)g_bufs[n][4], (unsigned long long)g_bufs[n][5]);
        } else if (cmd == "area") {  // area R [FLAGS]: the game's CLEAR_AREA alone, logs how much of what was there went
            const float r = arg(1).empty() ? 50.f : float(parseU64(arg(1)));
            world::labArea(std::max(5.f, std::min(300.f, r)), arg(2).empty() ? 0x0B5C0583u : uint32_t(parseU64(arg(2))));
        } else if (cmd == "fow" || cmd == "fowreset") {
            const std::string n = arg(1);
            const bool num = !n.empty() && n.find_first_not_of("0123456789") == std::string::npos;
            const uint32_t h = (n.size() > 2 && n[0] == '0' && (n[1] == 'x' || n[1] == 'X')) || num ? uint32_t(parseU64(n)) : util::joaat(n.c_str());
            if (cmd == "fowreset") {
                MAP::RESET_MINIMAP_FOW(h);
                util::log("lab: fowreset %08X (%s)", h, n.c_str());
                continue;
            }
            const float r = arg(2).empty() ? 300.f : float(atof(arg(2).c_str()));
            const float step = std::max(5.f, arg(3).empty() ? 25.f : float(atof(arg(3).c_str())));
            const Vector3 c = game::coords(game::me());
            int sent = 0;
            for (float y = c.y - r; y <= c.y + r; y += step)
                for (float x = c.x - r; x <= c.x + r; x += step) {
                    HUD::SET_MINIMAP_FOW_REVEAL_COORDINATE(game::vec(x, y, 0.f), h);
                    if (++sent % 250 == 0) WAIT(0);
                }
            MAP::_SET_MINIMAP_FOW_SHOULD_UPDATE(TRUE, h);
            util::log("lab: fow %08X (%s): %d reveals over a %.0f m square; open the pause map to look", h, n.c_str(), sent, 2 * r);
        } else if (cmd == "blip") {
            const std::string what = util::lower(arg(1));
            const uint32_t style = hashArg(arg(2));
            if (g_blips.size() >= kMaxLabBlips) { util::log("lab: blip: %zu lab blips already, run blipclear first", g_blips.size()); continue; }
            LabBlip b;
            if (what == "here" || what == "ahead") {
                b.coords = true;
                b.at = what == "here" ? game::coords(game::me()) : game::offset(game::me(), 0.f, 25.f, 0.f);
                b.id = MAP::BLIP_ADD_FOR_COORDS(style, b.at);
            } else {
                if (what == "ped") b.e = nearestOf(game::pedsNear(game::me(), 16));
                else if (what == "veh") b.e = nearestOf(game::vehiclesNear(game::me(), 16));
                else b.e = entityArg(arg(1));
                if (!b.e.valid() || !game::exists(b.e)) { util::log("lab: blip: no %s found", what.empty() ? "target" : what.c_str()); continue; }
                const int had = HUD::GET_BLIP_FROM_ENTITY(b.e, style);
                b.id = MAP::BLIP_ADD_FOR_ENTITY(style, b.e, hashArg(arg(3)), int(parseU64(arg(4))), game::vec(0.f, 0.f, 0.f), FALSE);
                util::log("lab: blip: %s %llX:%llX model %016llX, %.1f m away, GET_BLIP_FROM_ENTITY before: %d", what.c_str(),
                          (unsigned long long)b.e.a, (unsigned long long)b.e.b, (unsigned long long)game::modelOf(b.e),
                          game::dist(game::coords(b.e), game::coords(game::me())), had);
            }
            util::log("lab: blip %s style %08X (%s) -> id %d", what.c_str(), style, arg(2).empty() ? "0" : arg(2).c_str(), b.id);
            if (b.id == 0 || b.id == -1) { util::log("lab: blip: the game made no blip (id %d)", b.id); continue; }
            g_blips.push_back(b);
            logBlip("new", b);
            if (!b.coords) util::log("lab: blip: GET_BLIP_FROM_ENTITY after: %d", HUD::GET_BLIP_FROM_ENTITY(b.e, style));
        } else if (cmd == "blipset") {
            if (g_blips.empty()) { util::log("lab: blipset: no lab blip, run blip first"); continue; }
            LabBlip& b = g_blips.back();
            const std::string k = util::lower(arg(1));
            const uint32_t h = hashArg(arg(2));
            if (k == "attach") {
                const std::string what = util::lower(arg(2));
                Entity e;
                if (what == "ped") e = nearestOf(game::pedsNear(game::me(), 16));
                else if (what == "veh") e = nearestOf(game::vehiclesNear(game::me(), 16));
                else e = entityArg(arg(2));
                if (!e.valid() || !game::exists(e)) { util::log("lab: blipset attach: no %s found", what.empty() ? "target" : what.c_str()); continue; }
                const uint32_t style = arg(3).empty() ? 0x48C76438u : hashArg(arg(3));
                const int p3 = arg(4).empty() ? 0 : int(parseU64(arg(4)));
                const BOOL p4 = arg(5).empty() ? TRUE : (arg(5) != "0");
                const int got = _UNNAMED::_0x62918CED7CBC0752(b.id, e, int(style), p3, p4);
                util::log("lab: blipset %d attach %s %llX:%llX style %08X p3 %d p4 %d -> %d", b.id, what.c_str(), (unsigned long long)e.a,
                          (unsigned long long)e.b, style, p3, p4 ? 1 : 0, got);
                if (got != 0 && got != -1) b.id = got;  // it may hand back a new handle
                b.e = e;
                b.coords = false;
            } else if (k == "colour" || k == "nocolour") {
                const int n = int(parseU64(arg(2)));
                util::log("lab: blipset %d %s %d -> %d", b.id, k.c_str(), n,
                          MAP::_0xB8122E322D15FD34(b.id, k == "colour" ? TRUE : FALSE, n) ? 1 : 0);
            } else if (k == "flash") {
                const BOOL on = arg(2) != "0";
                util::log("lab: blipset %d flash %d -> %d", b.id, on ? 1 : 0, MAP::_0x432C7F795B63E048(b.id, on, on) ? 1 : 0);
            } else if (k == "scale2d") {
                const float f = float(atof(arg(2).c_str()));
                util::log("lab: blipset %d scale2d %.2f -> %d", b.id, f, _UNNAMED::_0xD46FFD61197283D9(b.id, f, f) ? 1 : 0);
            } else if (k == "sprite") {
                HUD::SET_BLIP_SPRITE(b.id, h, arg(3) == "1" ? TRUE : FALSE);
                util::log("lab: blipset %d sprite %08X (%s)", b.id, h, arg(2).c_str());
            } else if (k == "scale") {
                const float f = float(atof(arg(2).c_str()));
                util::log("lab: blipset %d scale %.2f -> %d", b.id, f, HUD::SET_BLIP_SCALE(b.id, f) ? 1 : 0);
            } else if (k == "mod" || k == "unmod") {
                const BOOL ok = k == "mod" ? MAP::BLIP_ADD_MODIFIER(b.id, h) : MAP::BLIP_REMOVE_MODIFIER(b.id, h);
                util::log("lab: blipset %d %s %08X (%s) -> %d", b.id, k.c_str(), h, arg(2).c_str(), ok ? 1 : 0);
            } else if (k == "style") {
                util::log("lab: blipset %d style %08X (%s) -> %d", b.id, h, arg(2).c_str(), MAP::_BLIP_SET_STYLE(b.id, h) ? 1 : 0);
            } else {
                util::log("lab: blipset: sprite HASH [1] | scale F | scale2d F | mod HASH | unmod HASH | style HASH | attach TARGET [STYLE] [P3] [P4]");
                continue;
            }
            logBlip("set", b);
        } else if (cmd == "blipmove") {
            if (g_blips.empty()) { util::log("lab: blipmove: no lab blip, run blip first"); continue; }
            LabBlip& b = g_blips.back();
            const std::string w = util::lower(arg(1));
            Vector3 to = w == "ahead" ? game::offset(game::me(), 0.f, 25.f, 0.f) : game::coords(game::me());
            if (w != "here" && w != "ahead" && !arg(3).empty())
                to = game::vec(float(atof(arg(1).c_str())), float(atof(arg(2).c_str())), float(atof(arg(3).c_str())));
            const BOOL ok = HUD::SET_BLIP_COORDS(b.id, to);
            if (b.coords) b.at = to;
            util::log("lab: blipmove %d to (%.1f, %.1f, %.1f) -> %d", b.id, to.x, to.y, to.z, ok ? 1 : 0);
            logBlip("moved", b);
        } else if (cmd == "blipfollow") {
            const std::string what = util::lower(arg(1));
            Entity e;
            if (what == "ped") e = nearestOf(game::pedsNear(game::me(), 16));
            else if (what == "veh") e = nearestOf(game::vehiclesNear(game::me(), 16));
            else e = entityArg(arg(1));
            if (!e.valid() || !game::exists(e)) { util::log("lab: blipfollow: no %s found", what.empty() ? "target" : what.c_str()); continue; }
            if (g_blips.size() >= kMaxLabBlips) { util::log("lab: blipfollow: %zu lab blips already, run blipclear first", g_blips.size()); continue; }
            const double secs = arg(2).empty() ? 10.0 : std::max(1.0, std::min(120.0, atof(arg(2).c_str())));
            LabBlip b;
            b.e = e;  // logBlip compares with the entity
            b.id = MAP::BLIP_ADD_FOR_COORDS(hashArg(arg(3)), game::coords(e));
            util::log("lab: blipfollow %s %llX:%llX -> id %d, following for %.0f s", what.c_str(), (unsigned long long)e.a,
                      (unsigned long long)e.b, b.id, secs);
            if (b.id == 0 || b.id == -1) continue;
            g_blips.push_back(b);
            const Vector3 start = game::coords(e);
            int frames = 0, fails = 0;
            const double end = util::now() + secs;
            while (util::now() < end && game::exists(e) && HUD::DOES_BLIP_EXIST(b.id)) {
                if (!HUD::SET_BLIP_COORDS(b.id, game::coords(e))) ++fails;
                ++frames;
                WAIT(0);
            }
            const Vector3 now = game::exists(e) ? game::coords(e) : start;
            util::log("lab: blipfollow %d: %d frames, %d SET_BLIP_COORDS returned 0, entity moved %.1f m%s", b.id, frames, fails,
                      game::dist(start, now), game::exists(e) ? "" : " (then despawned)");
            logBlip("followed", b);
        } else if (cmd == "blipgrid") {
            // Two rows, 25 m and 45 m ahead, 10 m apart, left to right as the minimap shows them (it turns with you).
            static const char* const kStyles[] = {
                "blip_style_enemy", "blip_style_friendly", "blip_style_neutral", "blip_style_companion", "blip_style_cop",
                "blip_style_objective", "blip_style_objective_minor", "blip_style_mission", "blip_style_pickup_object",
                "blip_style_personal_vehicle", "blip_style_temporary_vehicle", "blip_style_cop_persistent",
                "blip_style_race_finish", "blip_style_loot_objective", "blip_style_pickup_weapon", "blip_style_safehouse",
                "blip_style_heat_vehicle", "blip_style_parking_spot"};
            const bool colours = util::lower(arg(1)) == "colours", custom = util::lower(arg(1)) == "custom";
            std::vector<int> prio;  // custom: STYLE[:PRIORITY] each
            std::vector<std::pair<uint32_t, int>> items;  // style, colour value (-1: none)
            std::vector<std::string> what;
            uint32_t icon;
            if (custom) {  // blipgrid custom ICON STYLE[:PRIO] ...: a style per blip, with SET_BLIP_PRIORITY when given
                icon = hashArg(arg(2).empty() ? "blip_npc" : arg(2));
                for (size_t i = 3; !arg(i).empty(); ++i) {
                    const std::string a = arg(i);
                    const size_t c = a.find(':');
                    items.push_back({hashArg(a.substr(0, c)), -1});
                    prio.push_back(c == std::string::npos ? -1 : atoi(a.substr(c + 1).c_str()));
                    what.push_back(a);
                }
            } else if (colours) {
                const uint32_t style = hashArg(arg(2).empty() ? "blip_style_neutral" : arg(2));
                icon = hashArg(arg(3).empty() ? "blip_car" : arg(3));
                for (size_t i = 4; !arg(i).empty(); ++i) { items.push_back({style, int(hashArg(arg(i)))}); what.push_back(arg(i)); }  // color_blue, 0x..., or a number
            } else {
                icon = hashArg(arg(2).empty() ? "blip_car" : arg(2));
                for (const char* st : kStyles) { items.push_back({util::joaat(st), -1}); what.push_back(st); }
            }
            const int perRow = 9;
            for (size_t i = 0; i < items.size() && g_blips.size() < kMaxLabBlips; ++i) {
                const int row = int(i) / perRow, col = int(i) % perRow;
                const int inRow = std::min(perRow, int(items.size()) - row * perRow);
                const float x = (float(col) - float(inRow - 1) * 0.5f) * 10.f, y = 25.f + 20.f * float(row);
                LabBlip b;
                b.coords = true;
                b.at = game::offset(game::me(), x, y, 0.f);
                b.id = MAP::BLIP_ADD_FOR_COORDS(items[i].first, b.at);
                if (!b.id) { util::log("lab: blipgrid %s: no blip", what[i].c_str()); continue; }
                HUD::SET_BLIP_SPRITE(b.id, icon, FALSE);
                if (i < prio.size() && prio[i] >= 0) TASK::_0x028F05B3DB4CB0FA(b.id, prio[i]);
                int ok = -1;
                if (items[i].second >= 0) ok = MAP::_0xB8122E322D15FD34(b.id, TRUE, items[i].second) ? 1 : 0;
                g_blips.push_back(b);
                util::log("lab: blipgrid row %d, %d from the left: %s%s -> id %d", row + 1, col + 1, what[i].c_str(),
                          ok < 0 ? "" : ok ? " (colour set)" : " (colour refused)", b.id);
            }
        } else if (cmd == "mmdump") {
            visuals::dumpMinimap();
        } else if (cmd == "blipcheck") {
            if (g_blips.empty()) util::log("lab: blipcheck: no lab blips");
            for (const LabBlip& b : g_blips) logBlip("check", b);
        } else if (cmd == "blipclear") {
            // REMOVE_BLIP takes the blip by pointer in GTA V and RDR2 (it zeroes it), so it gets the address of a cell holding the
            // id: given a bare id, a native that wants a pointer would read a small number as an address and crash the game.
            const bool byId = util::lower(arg(1)) == "clear";
            for (const LabBlip& b : g_blips) {
                alignas(16) uint64_t cell[2] = {uint64_t(uint32_t(b.id)), 0};
                BOOL ok = TRUE;
                if (byId) ok = MAP::_CLEAR_BLIP(b.id);
                else HUD::REMOVE_BLIP(Any(reinterpret_cast<uintptr_t>(cell)));
                util::log("lab: blipclear %d via %s -> %d, cell now %lld, exists %d", b.id, byId ? "_CLEAR_BLIP" : "REMOVE_BLIP(&id)", ok ? 1 : 0,
                          (long long)int32_t(uint32_t(cell[0])), HUD::DOES_BLIP_EXIST(b.id) ? 1 : 0);
            }
            util::log("lab: blipclear: %zu lab blips handled", g_blips.size());
            g_blips.clear();
        } else if (cmd == "money") {
            // money [SET]: log the ped-cash natives for you and your base ped; with SET, write it to both and read it back.
            // (Cash research: the story wallet is an inventory item, see `wallet` and research\cash\NOTES.md.)
            Ped me = game::me();
            Ped base = game::basePed();
            util::log("lab: money before: me %d base %d", int(PED::GET_PED_MONEY(me)), int(PED::GET_PED_MONEY(base)));
            if (!arg(1).empty()) {
                const int v = int(parseU64(arg(1)));
                PED::SET_PED_MONEY(me, v);
                if (base.a != me.a || base.b != me.b) PED::SET_PED_MONEY(base, v);
                WAIT(0);
                util::log("lab: money after SET %d: me %d base %d", v, int(PED::GET_PED_MONEY(me)), int(PED::GET_PED_MONEY(base)));
            }
        } else if (cmd == "fp") {
            // fp [on|off|catch]: First Person state, the camera component's view-mode fields and flags (firstperson.cpp)
            firstperson::lab(arg(1));
        } else if (cmd == "wallet") {
            // wallet: log the story wallet as the inventory natives report it (item 7C407083), to compare with your on-screen cash
            // wallet add N | wallet set N: change it through the game's own inventory code (wallet.cpp), then log both reads
            uint64_t g[2] = {};
            uint32_t q = 0;
            if (player::walletRecord(g, &q)) util::log("lab: wallet guid %016llX%016llX quantity %u", (unsigned long long)g[0], (unsigned long long)g[1], q);
            else util::log("lab: wallet: not found in this character's inventory");
            int64_t cash = -1;
            const wallet::Result rr = wallet::read(&cash);
            util::log("lab: wallet game getter: %s, cash %lld", wallet::text(rr), (long long)cash);
            int64_t all[4] = {};
            if (wallet::balances(all) == wallet::Result::Ok)
                util::log("lab: wallet game balances: cash %lld, bank %lld, stash %lld, total %lld", (long long)all[0], (long long)all[1], (long long)all[2], (long long)all[3]);
            for (wallet::Bucket b : {wallet::Bucket::Bank, wallet::Bucket::Stash}) {
                int64_t q1 = 0;
                int n1 = 0;
                const wallet::Result rb = wallet::readBucket(b, &q1, &n1);
                util::log("lab: wallet %s: %s, %d stack(s), first stack %lld", b == wallet::Bucket::Bank ? "bank (BuckMe = first stack)" : "stash", wallet::text(rb), n1, (long long)q1);
            }
            // wallet [bank|stash] add|set N: bank / stash change the game's other two money containers (BuckMe is the first Bank stack)
            int ai = 1;
            wallet::Bucket bk = wallet::Bucket::Wallet;
            if (arg(1) == "bank" || arg(1) == "stash") {
                bk = arg(1) == "bank" ? wallet::Bucket::Bank : wallet::Bucket::Stash;
                ai = 2;
            }
            if (arg(ai) == "add" || arg(ai) == "set") {
                int64_t b = 0, a = 0;
                const int64_t n = int64_t(parseU64(arg(ai + 1)));
                const wallet::Result r = arg(ai) == "add" ? wallet::add(n, &b, &a, bk) : wallet::set(n, &b, &a, bk);
                WAIT(0);
                util::log("lab: wallet %s %s %lld: %s, %lld -> %lld", ai == 2 ? arg(1).c_str() : "wallet", arg(ai).c_str(), (long long)n, wallet::text(r), (long long)b, (long long)a);
                if (player::walletRecord(g, &q)) util::log("lab: wallet after, as the inventory natives report it: %u", q);
            }
            // wallet bank pay N / wallet bank topup N (0.12.0, #53): BuckMe through the game's own transaction, as Add / Set BuckMe
            if (arg(1) == "bank" && (arg(2) == "pay" || arg(2) == "topup")) {
                int64_t b = 0, a = 0;
                const int64_t n = int64_t(parseU64(arg(3)));
                const wallet::Result r = arg(2) == "pay" ? wallet::creditBank(n, &b, &a) : wallet::topUpBank(n, &b, &a);
                util::log("lab: wallet bank %s %lld: %s, bank %lld -> %lld", arg(2).c_str(), (long long)n, wallet::text(r), (long long)b, (long long)a);
            }
        } else if (cmd == "bset") {
            // bset N clear | bset N OFF VAL...: write 32-bit values into scratch buffer N from byte offset OFF
            int n = int(parseU64(arg(1))) & 3;
            if (arg(2) == "clear") memset(g_bufs[n], 0, sizeof g_bufs[n]);
            else {
                size_t off = size_t(parseU64(arg(2)));
                for (int i = 3; !arg(i).empty() && off + 4 <= sizeof g_bufs[n]; ++i, off += 4) {
                    uint32_t v = uint32_t(parseU64(arg(i)));
                    memcpy(reinterpret_cast<uint8_t*>(g_bufs[n]) + off, &v, 4);
                }
            }
        } else if (cmd == "rebuild") {
            util::log("lab: rebuild %s", game::rebuildStoryCharacter(uint32_t(parseU64(arg(1)))) ? "ok" : "FAILED");
        } else if (cmd == "pout") {
            // pout CHAR [OUTFIT]: log (and set) a story character's outfit override
            const uint32_t ch = uint32_t(parseU64(arg(1)));
            if (!arg(2).empty()) vh::invoke<void>(0x12E2F421D207632Dull, ch, uint32_t(parseU64(arg(2))));
            util::log("lab: pout %08X = %08X", ch, uint32_t(vh::invoke<int>(0x8213FCAC2369AA2Bull, ch)));
        } else if (cmd == "story") {
            // story HASH [here]: log the story character's ped; "here" puts it 2 m in front of you, "back" returns it
            static Vector3 saved{};
            uint32_t h = uint32_t(parseU64(arg(1)));
            Entity pc = PERSCHAR::VI_GET_PERSISTENT_CHARACTER(h);
            Ped sp = PERSCHAR::_GET_PERSCHAR_PED_INDEX(pc);
            Vector3 c = game::coords(sp);
            util::log("lab: story %08X ped %llX:%llX exists %d at %.1f %.1f %.1f visible %d", h, (unsigned long long)sp.a, (unsigned long long)sp.b,
                      game::exists(sp) ? 1 : 0, c.x, c.y, c.z, ENTITY::IS_ENTITY_VISIBLE(sp) ? 1 : 0);
            if (arg(2) == "spawn") {
                Ped np = PERSCHAR::_FORCE_SPAWN_PERSCHAR(pc);
                for (int i = 0; i < 40 && !game::exists(np); ++i) { WAIT(50); np = PERSCHAR::_GET_PERSCHAR_PED_INDEX(pc); }
                sp = np;
                saved = game::coords(sp);
                Vector3 t = game::offset(game::me(), 0.8f, 2.2f, 0);
                ENTITY::SET_ENTITY_COORDS_NO_OFFSET(sp, t, FALSE, FALSE, FALSE, -1.0f);
                ENTITY::SET_ENTITY_HEADING(sp, game::heading(game::me()) + 180.0f);
                ENTITY::SET_ENTITY_VISIBLE(sp, TRUE);
                ENTITY::FREEZE_ENTITY_POSITION(sp, TRUE);
                util::log("lab: story spawned %llX:%llX exists %d visible %d", (unsigned long long)sp.a, (unsigned long long)sp.b, game::exists(sp) ? 1 : 0,
                          ENTITY::IS_ENTITY_VISIBLE(sp) ? 1 : 0);
            } else if (arg(2) == "despawn") {
                ENTITY::FREEZE_ENTITY_POSITION(sp, FALSE);
                ENTITY::SET_ENTITY_COORDS_NO_OFFSET(sp, saved, FALSE, FALSE, FALSE, -1.0f);
                ENTITY::SET_ENTITY_VISIBLE(sp, FALSE);
            } else if (arg(2) == "here" && game::exists(sp)) {
                saved = c;
                Vector3 t = game::offset(game::me(), 0, 2.5f, 0);
                ENTITY::SET_ENTITY_COORDS_NO_OFFSET(sp, t, FALSE, FALSE, FALSE, -1.0f);
                ENTITY::SET_ENTITY_VISIBLE(sp, TRUE);
            } else if (arg(2) == "back" && game::exists(sp)) {
                ENTITY::SET_ENTITY_COORDS_NO_OFFSET(sp, saved, FALSE, FALSE, FALSE, -1.0f);
            }
        } else if (cmd == "jraw" || cmd == "mraw") {
            // jraw ITEM C3 C4 C5: VI_GIVE_ITEM_TO_PED_ASYNC to Jason's ped (mraw: to you) with raw block cells
            std::string why;
            Ped target = cmd == "mraw" ? game::me() : PERSCHAR::_GET_PERSCHAR_PED_INDEX(PERSCHAR::VI_GET_PERSISTENT_CHARACTER(0x072B3FF4u));
            bool ok = vspawn::giveItemRaw(target, uint32_t(parseU64(arg(1))), parseU64(arg(2)), parseU64(arg(3)), parseU64(arg(4)), &why);
            int inv = vh::invoke<int>(0x5C09919CEC2DCB5Dull, target);
            for (int i = 0; i < 20; ++i) WAIT(0);
            util::log("lab: %s %s %s count now %d", cmd.c_str(), ok ? "ok" : "FAILED", why.c_str(),
                      vh::invoke<int>(0x0368842118780FA2ull, inv, uint32_t(parseU64(arg(1))), FALSE));
        } else if (cmd == "dress") {
            wardrobe::testWear(uint32_t(parseU64(arg(1))));
            util::log("lab: dress %s queued", arg(1).c_str());
        } else if (cmd == "guidscan") {
            // guidscan ITEM FILE [last]: try every slot in lab\FILE for ITEM under the root (or the last GUID)
            Ped p = game::basePed();
            int inv = vh::invoke<int>(0x5C09919CEC2DCB5Dull, p);
            alignas(16) uint64_t parent[8] = {}, out[8] = {};
            if (arg(3) == "last") memcpy(parent, g_last, sizeof(parent));
            uint32_t item = uint32_t(parseU64(arg(1)));
            int k = 0, hits = 0;
            for (const std::string& l : util::readLines(util::dataDir() + L"lab\\" + util::toWide(arg(2)))) {
                uint32_t slot = uint32_t(strtoul(util::trim(l).c_str(), nullptr, 16));
                memset(out, 0, sizeof(out));
                if (vh::invoke<BOOL>(0xE7A37576779202C1ull, inv, parent, item, slot, out)) {
                    util::log("lab: guidscan %08X in slot %08X -> %016llX %016llX", item, slot, (unsigned long long)out[0], (unsigned long long)out[1]);
                    if (!hits++) memcpy(g_last, out, sizeof(g_last));
                }
                if (++k % 1000 == 0) WAIT(0);
            }
            util::log("lab: guidscan %08X: %d hits of %d", item, hits, k);
        } else if (cmd == "guid") {
            // guid ITEM SLOT [from]   find an item's GUID under the last GUID found (or none), log it
            uint64_t* last = g_last;
            Ped p = game::basePed();
            int inv = vh::invoke<int>(0x5C09919CEC2DCB5Dull, p);
            alignas(16) uint64_t parent[8] = {}, out[8] = {};
            if (arg(3) == "last") memcpy(parent, last, sizeof(parent));
            uint32_t item = uint32_t(parseU64(arg(1))), slot = uint32_t(parseU64(arg(2)));
            BOOL ok = vh::invoke<BOOL>(0xE7A37576779202C1ull, inv, parent, item, slot, out);
            util::log("lab: guid %08X in %08X -> %d  %016llX %016llX %016llX %016llX", item, slot, ok ? 1 : 0, (unsigned long long)out[0],
                      (unsigned long long)out[1], (unsigned long long)out[2], (unsigned long long)out[3]);
            if (ok) memcpy(last, out, sizeof(g_last));
            if (arg(4) == "kids") {
                for (const std::string& s : util::split(arg(5), ',')) {
                    uint32_t sl = uint32_t(strtoul(s.c_str(), nullptr, 16));
                    int c = vh::invoke<int>(0x60C53ABAFCC11B47ull, inv, last, sl);
                    alignas(16) uint64_t eq[8] = {}, data[32] = {};
                    BOOL e = vh::invoke<BOOL>(0x4DA0A53541FEDA8Eull, inv, last, sl, 0, eq);
                    BOOL g = e ? vh::invoke<BOOL>(0x3B546F7668FF1710ull, inv, eq, data, FALSE) : FALSE;
                    util::log("lab:   slot %08X kids %d equipped %d %016llX %016llX item? %d %016llX %016llX %016llX %016llX", sl, c, e ? 1 : 0,
                              (unsigned long long)eq[0], (unsigned long long)eq[1], g ? 1 : 0, (unsigned long long)data[0],
                              (unsigned long long)data[1], (unsigned long long)data[2], (unsigned long long)data[3]);
                }
            }
        } else if (cmd == "visible") {
            Entity e = entityArg(arg(1));
            ENTITY::SET_ENTITY_VISIBLE(e, arg(2) != "0");
            util::log("lab: visible -> %d", ENTITY::IS_ENTITY_VISIBLE(e) ? 1 : 0);
        } else if (cmd == "run") {
            // run MS SPRINT MODE VAL [TYPE]: hold W (and Shift) on the player, applying MODE each frame
            // (none | moverate | force | nudge), and measure how far the player gets.
            if (arg(5) != "npc" && arg(6) != "npc") {
                const double until = util::now() + 120.0;  // wait for the player to be in the game window
                while ((!gameForeground() || ui::isOpen()) && util::now() < until) WAIT(250);
            }
            const bool keys = gameForeground() && !ui::isOpen();
            const double ms = double(parseU64(arg(1)));
            const bool sprint = arg(2) == "1";
            const std::string mode = arg(3);
            const float val = float(atof(arg(4).c_str()));
            Ped e = arg(5) == "npc" || arg(6) == "npc" ? Ped(g_lastPed) : game::me();
            const bool useKeys = keys && e == game::me();
            const std::string held = (arg(6).empty() || arg(6) == "npc") ? std::string("W") : util::upper(arg(6));
            if (useKeys) {
                for (char c : held) sendKey(c, false);
                if (sprint) sendKey(VK_SHIFT, false);
            } else {
                Vector3 to = game::offset(e, 0, 200.f, 0);
                TASK::TASK_GO_STRAIGHT_TO_COORD(e, to.x, to.y, to.z, sprint ? 3.0f : 2.0f, Any(20000), 0, Any(0), 0.5f, 0.f, 0);
            }
            double tw = util::now();
            while (util::now() - tw < 0.8) WAIT(0);  // get going first
            Vector3 p0 = game::coords(e);
            const double t0 = util::now();
            double prevT = t0;
            int n = 0;
            while (util::now() - t0 < ms / 1000.0) {
                const double tnow = util::now();
                const float dts = float(std::min(0.1, std::max(0.0, tnow - prevT)));
                if (mode == "moverate") PED::SET_PED_MOVE_RATE_OVERRIDE(e, val);
                else if (mode == "speed") player::runBoost(e, val, dts);
                else if (mode == "force" && !ENTITY::IS_ENTITY_IN_AIR(e) && ENTITY::GET_ENTITY_SPEED(e) < 12.f)
                    ENTITY::APPLY_FORCE_TO_ENTITY(e, arg(5).empty() ? 4 : int(parseU64(arg(5))), game::vec(0, val, 0), game::vec(0, 0, 0), 0, TRUE, TRUE, TRUE, FALSE, TRUE);
                else if (mode == "nudge") {
                    Vector3 v = vh::invoke<Vector3>(0x95BE623A0D24F67Eull, e, FALSE);
                    Vector3 p = game::coords(e);
                    p.x += v.x * dts * (val - 1.f);
                    p.y += v.y * dts * (val - 1.f);
                    ENTITY::SET_ENTITY_COORDS_NO_OFFSET(e, p, TRUE, TRUE, FALSE, -1.0f);
                }
                if (n % 8 == 0) {
                    Vector3 v = vh::invoke<Vector3>(0x95BE623A0D24F67Eull, e, FALSE);
                    util::log("lab:   t=%.2f hs=%.2f walk=%d run=%d sprint=%d foot=%d air=%d mbr=%.2f", tnow - t0,
                              std::sqrt(v.x * v.x + v.y * v.y), TASK::IS_PED_WALKING(e) ? 1 : 0, TASK::IS_PED_RUNNING(e) ? 1 : 0,
                              TASK::IS_PED_SPRINTING(e) ? 1 : 0, PED::IS_PED_ON_FOOT(e) ? 1 : 0, ENTITY::IS_ENTITY_IN_AIR(e) ? 1 : 0,
                              TASK::GET_PED_DESIRED_MOVE_BLEND_RATIO(e));
                }
                ++n;
                prevT = util::now();
                WAIT(0);
            }
            Vector3 p1 = game::coords(e);
            const double dt = std::max(0.001, util::now() - t0);
            if (useKeys) {
                for (char c : held) sendKey(c, true);
                if (sprint) sendKey(VK_SHIFT, true);
            } else {
                TASK::CLEAR_PED_TASKS(e, FALSE, FALSE);
            }
            util::log("lab: run(%s) sprint=%d %s %.2f: %.2f m in %.2f s = %.2f m/s (%d frames, ragdoll %d)", useKeys ? "keys" : "task", sprint ? 1 : 0,
                      mode.c_str(), val, game::dist(p0, p1), dt, game::dist(p0, p1) / dt, n, PED::IS_PED_RAGDOLL(e) ? 1 : 0);
        } else if (cmd == "undo") {  // Undo Last Teleport, as the menu does it
            const Vector3 p = game::coords(game::mover());
            util::log("lab: undo from %.1f %.1f %.1f", p.x, p.y, p.z);
            bookmarks::undo();
        } else if (cmd == "where") {
            const Vector3 p = game::coords(game::mover());
            util::log("lab: at %.1f %.1f %.1f heading %.1f", p.x, p.y, p.z, game::heading(game::mover()));
        } else if (cmd == "bg") {
            // bg spawn N | bg state | bg dismiss | bg enemy (an unarmed ped 12 m ahead attacks you) | bg jump M (you move M m ahead)
            const std::string sub = arg(1);
            if (sub == "spawn") bodyguards::spawnSquad(std::max(1, int(parseU64(arg(2)))));
            else if (sub == "state") bodyguards::logState();
            else if (sub == "dismiss") bodyguards::dismissAll();
            else if (sub == "trace") bodyguards::labTrace(arg(2) != "off");  // bg trace [on|off]
            else if (sub == "enemy") {
                // bg enemy [N] [armed]: N attackers in an arc 12-30 m ahead; "armed" gives them the Gunslinger set
                const int n = std::max(1, std::min(8, int(parseU64(arg(2)))));
                const bool armed = arg(3) == "armed";
                const uint64_t k = util::modelKey("a_m_y_aa_touristglam_casual_heavy_mid_00");
                game::loadModel(k, 6000);
                Ped m = game::me();
                for (int i = 0; i < n; ++i) {
                    Ped p;
                    const float x = (float(i) - float(n - 1) / 2.f) * 4.f, y = n == 1 ? 12.f : 25.f;
                    if (!game::createPed(k, game::offset(m, x, y, 0), game::heading(m) + 3.14159f, &p)) continue;
                    g_lastPed = p;
                    ENTITY::SET_ENTITY_AS_MISSION_ENTITY(p, TRUE, TRUE);
                    if (armed) game::giveWeaponSet(p, 1);
                    TASK::TASK_COMBAT_PED(p, m, 0, 0, 0, 0);
                    util::log("lab: enemy %llX:%llX attacking", (unsigned long long)p.a, (unsigned long long)p.b);
                }
                game::releaseModel(k);
            } else if (sub == "jump") {
                Entity e = game::mover();
                game::teleport(e, game::offset(e, 0, float(atof(arg(2).c_str())), 0.5f));
            }
        } else if (cmd == "tp") {
            // tp X Y Z [HEADING_RAD]: move the player
            Ped e = game::me();
            bookmarks::rememberSpot();
            game::teleport(e, game::vec(float(atof(arg(1).c_str())), float(atof(arg(2).c_str())), float(atof(arg(3).c_str()))));
            if (!arg(4).empty()) ENTITY::SET_ENTITY_HEADING(e, float(atof(arg(4).c_str())));  // radians
        } else if (cmd == "vpresets" || cmd == "vpreset" || cmd == "vitems" || cmd == "vkeep") {
            // vpresets [T]: the presets of the car's kit; vpreset HASH [T]: apply one; vitems [T]: its kit and parts.
            // T: myveh (default when driving) or $veh (the last vcreate)
            const bool one = cmd == "vpreset" || cmd == "vkeep";
            Entity t = entityArg(arg(one ? 2 : 1).empty() ? std::string(game::vehicle().valid() ? "myveh" : "$veh") : arg(one ? 2 : 1));
            if (!game::exists(t)) { util::log("lab: %s: no vehicle (sit in one, or vcreate first)", cmd.c_str()); continue; }
            std::string list;
            if (cmd == "vitems") {
                for (uint32_t it : vpresets::items(t)) list += util::fmt(" %08X", it);
                util::log("lab: vitems %016llX kit %08X:%s", (unsigned long long)game::modelOf(t), vpresets::kitOf(t), list.empty() ? " (none read)" : list.c_str());
            } else if (!one) {
                for (uint32_t h : vpresets::possible(t)) list += util::fmt(" %08X", h);
                util::log("lab: vpresets %016llX kit %08X:%s", (unsigned long long)game::modelOf(t), vpresets::kitOf(t), list.empty() ? " (none)" : list.c_str());
            } else if (cmd == "vkeep") {  // vkeep HASH [T]: the preset, keeping the parts it would take off (the body)
                const uint32_t h = uint32_t(parseU64(arg(1)));
                util::log("lab: vkeep %08X -> %s, kit now %08X", h, vpresets::applyKeepingBody(t, h) ? "applied" : "nothing to apply", vpresets::kitOf(t));
            } else {
                const uint32_t h = uint32_t(parseU64(arg(1)));
                util::log("lab: vpreset %08X -> %s, kit now %08X", h, vpresets::apply(t, h) ? "applied" : "nothing to apply", vpresets::kitOf(t));
            }
        } else if (cmd == "tpg") {
            // tpg X Y [Z]: the menu's landing (teleport.cpp): the ground under X Y, or with Z that exact spot
            teleport::Request r;
            r.to = game::vec(float(atof(arg(1).c_str())), float(atof(arg(2).c_str())), float(atof(arg(3).c_str())));
            r.mode = arg(3).empty() ? teleport::Mode::Ground : teleport::Mode::Exact;
            r.label = "lab tpg";
            const teleport::Result res = teleport::land(r);
            util::log("lab: tpg %s, ground %.1f, put at %.1f%s, %d ms", res.ok ? "landed" : "NO GROUND", res.ground, res.z,
                      res.water ? " (water)" : "", res.ms);
        } else if (cmd == "loc") {
            // loc ID|NAME: a Locations teleport (L1848, or the exact name with spaces)
            std::string q = line.substr(line.find(' ') == std::string::npos ? line.size() : line.find(' ') + 1);
            if (!locations::teleportTo(q)) util::log("lab: loc: no place \"%s\" (or a teleport is running)", q.c_str());
        } else if (cmd == "tpcheck") {
            // tpcheck [CATEGORY|ID] [FIRST] [COUNT]: every place of a category ("nature", "" = "all"), one by one
            const std::string c = arg(1) == "all" ? std::string() : arg(1);
            util::log("lab: %s", locations::check(c, int(parseU64(arg(2))), arg(3).empty() ? 100000 : int(parseU64(arg(3)))).c_str());
        } else if (cmd == "goto") {
            // goto E DIST SPEED: run straight ahead
            Entity e = entityArg(arg(1));
            Vector3 to = game::offset(e, 0, float(atof(arg(2).c_str())), 0);
            TASK::TASK_GO_TO_COORD_ANY_MEANS(e, to, float(atof(arg(3).c_str())), Entity{}, FALSE, 0, -1.0f);
        } else if (cmd == "wander") {
            TASK::TASK_WANDER_STANDARD(entityArg(arg(1)), 10.f, 10);
        } else if (cmd == "measure" || cmd == "boost" || cmd == "nudge" || cmd == "force" || cmd == "moverate") {
            // measure E MS | boost E MULT MS | force E F MS | moverate E RATE MS: average speed over the time
            Entity e = entityArg(arg(1));
            const bool hasVal = cmd != "measure";
            const float val = hasVal ? float(atof(arg(2).c_str())) : 0.f;
            const double ms = double(parseU64(arg(hasVal ? 3 : 2)));
            Vector3 p0 = game::coords(e);
            const double t0 = util::now();
            double sum = 0;
            int n = 0;
            double prevT = t0;
            while (util::now() - t0 < ms / 1000.0) {
                if (cmd == "boost") {
                    Vector3 v = vh::invoke<Vector3>(0x95BE623A0D24F67Eull, e, FALSE);
                    float hs = std::sqrt(v.x * v.x + v.y * v.y);
                    if (hs > 0.5f && !ENTITY::IS_ENTITY_IN_AIR(e)) ENTITY::SET_ENTITY_VELOCITY(e, game::vec(v.x * val, v.y * val, v.z));
                } else if (cmd == "nudge") {
                    const double tnow = util::now();
                    const float dts = float(std::min(0.1, std::max(0.0, tnow - prevT)));
                    Vector3 v = vh::invoke<Vector3>(0x95BE623A0D24F67Eull, e, FALSE);
                    float hs = std::sqrt(v.x * v.x + v.y * v.y);
                    if (hs > 0.5f && !ENTITY::IS_ENTITY_IN_AIR(e)) {
                        Vector3 p = game::coords(e);
                        p.x += v.x * dts * (val - 1.f);
                        p.y += v.y * dts * (val - 1.f);
                        ENTITY::SET_ENTITY_COORDS_NO_OFFSET(e, p, BOOL(parseU64(arg(4))), BOOL(parseU64(arg(5))), BOOL(parseU64(arg(6))), -1.0f);
                    }
                } else if (cmd == "force") {
                    ENTITY::APPLY_FORCE_TO_ENTITY(e, arg(4).empty() ? 1 : int(parseU64(arg(4))), game::vec(0, val, 0), game::vec(0, 0, 0), 0, TRUE, TRUE, TRUE, FALSE, TRUE);
                } else if (cmd == "moverate") {
                    PED::SET_PED_MOVE_RATE_OVERRIDE(e, val);
                }
                sum += ENTITY::GET_ENTITY_SPEED(e);
                ++n;
                prevT = util::now();
                WAIT(0);
            }
            Vector3 p1 = game::coords(e);
            const double dt = std::max(0.001, util::now() - t0);
            util::log("lab: ragdoll %d", PED::IS_PED_RAGDOLL(e) ? 1 : 0);
            util::log("lab: %s %.2f: avg speed %.2f m/s over %d frames, moved %.2f m in %.2f s (%.2f m/s)", cmd.c_str(), val,
                      n ? sum / n : 0.0, n, game::dist(p0, p1), dt, game::dist(p0, p1) / dt);
        } else {
            util::log("lab: unknown command %s", cmd.c_str());
        }
    }
    util::log("lab: done");
}
}  // namespace

void tick(double now) {
    if (now < g_nextCheck) return;
    g_nextCheck = now + 3.0;  // 0.11.1: a file look every 3 s, not twice a second (a disk call on the game's frame, for everyone)
    static bool init = false;
    WIN32_FILE_ATTRIBUTE_DATA fa;
    std::wstring path = util::dataDir() + L"lab.run";
    const bool there = GetFileAttributesExW(path.c_str(), GetFileExInfoStandard, &fa) != 0;
    const bool first = !init;
    init = true;
    if (!there) return;
    if (CompareFileTime(&fa.ftLastWriteTime, &g_stamp) == 0) return;
    g_stamp = fa.ftLastWriteTime;
    if (first) return;  // don't replay an old file on load
    std::vector<std::string> lines = util::readLines(path);
    static std::vector<std::string> last;
    if (lines == last) return;  // the same file seen twice (its time changed again while it was written)
    last = lines;
    jobs::post("Lab", [lines] { run(lines); });
}
}  // namespace lab
#endif  // _WIN32 && KEROSENE_LAB
