// Kerosene - one Kerosene per game.
//
// Issues #8 and #9 (larp, 0.8.1 and 0.9.0): one click spawned two cars inside each other, and the whole start-up
// ran twice. ViceHook.log showed two full copies of Kerosene's state at work: the start-up lines twice in one
// frame, two spawns interleaving (each logging the TLS slot search, which a single copy does once), the same
// notification twice. One script fiber of one copy can't do that. Two copies of Kerosene's code in the game can:
// a second .asi built from Kerosene (renamed or repackaged), ViceHook loaded twice (each loads the plugins), or a
// copy left behind by a hot reload.
//
// So every copy of Kerosene from 0.9.1 on takes part in an election held in a block of shared memory named after
// the game's process: the first copy whose UI fiber runs owns the game and runs; any other copy waits and runs
// nothing (no settings read, no menu, no hotkeys, no features). The owner bumps a counter every frame; a waiting
// copy that sees the counter stand still for kOwnerLostFrames of its own frames takes over (the owner's fibers are
// gone: its plugin was unloaded or its scripts stopped). The owner gives the game back when its DLL unloads.
//
// Copies older than 0.9.1 (and forks of them) don't know about the election, so the owner looks for them: any
// other plugin in the mods folder whose image carries Kerosene's own strings. Their scripts are stopped through
// ViceHook (scriptUnregister) and the user is told which file it was, so they can remove it.
#include "kerosene.h"

#ifdef _WIN32
#include <tlhelp32.h>
#endif

#include <atomic>

// Marks this build as one that takes part in the election, so the owner never stops a copy that already waits.
// Kept in the image as a string (looked for by other copies, see foreignCopy).
extern "C" const char kKeroseneInstanceMarker[] = "Kerosene-SingleInstance/1";

extern HMODULE g_module;  // main.cpp

namespace instance {
namespace {
constexpr int kOwnerLostFrames = 45;  // ~0.75 s of this copy's frames with no owner heartbeat

struct Shared {
    volatile int64_t owner;      // module base of the copy that runs, 0: none
    volatile int64_t beat;       // bumped by the owner every frame
    volatile int64_t claims;     // how many times the game changed hands (diagnostics)
    wchar_t ownerPath[MAX_PATH];  // the owner's .asi, for the log of a waiting copy
};

Shared* g_shared = nullptr;
#ifdef _WIN32
HANDLE g_mapping = nullptr;
#else
Shared g_local{};  // the simulator: one process, one plugin image
#endif
int64_t g_self = 0;
bool g_owner = false;
int64_t g_lastBeat = -1;
int g_still = 0;
std::wstring g_selfPath;

std::wstring modulePath(HMODULE m) {
    wchar_t buf[MAX_PATH] = {};
    DWORD n = GetModuleFileNameW(m, buf, MAX_PATH);  // ViceHook answers with the mods folder path for its copies
    return std::wstring(buf, n < MAX_PATH ? n : 0);
}
std::string fileName(const std::wstring& path) {
    size_t s = path.find_last_of(L"\\/");
    return util::toUtf8(s == std::wstring::npos ? path : path.substr(s + 1));
}

bool attach() {
    if (g_shared) return true;
#ifdef _WIN32
    wchar_t name[64];
    swprintf(name, 64, L"Local\\Kerosene.Instance.%lu", GetCurrentProcessId());
    g_mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, sizeof(Shared), name);
    if (!g_mapping) return false;
    g_shared = static_cast<Shared*>(MapViewOfFile(g_mapping, FILE_MAP_ALL_ACCESS, 0, 0, sizeof(Shared)));
    if (!g_shared) {
        CloseHandle(g_mapping);
        g_mapping = nullptr;
        return false;
    }
#else
    g_shared = &g_local;
#endif
    return true;
}

int64_t cas(volatile int64_t* p, int64_t to, int64_t from) {
#ifdef _WIN32
    return InterlockedCompareExchange64(p, to, from);
#else
    return __sync_val_compare_and_swap(p, from, to);
#endif
}
void bump(volatile int64_t* p) {
#ifdef _WIN32
    InterlockedIncrement64(p);
#else
    __sync_fetch_and_add(p, 1);
#endif
}

bool claim(int64_t from) {
    if (cas(&g_shared->owner, g_self, from) != from) return false;
    bump(&g_shared->beat);
    bump(&g_shared->claims);
    const size_t n = std::min(g_selfPath.size(), size_t(MAX_PATH - 1));
    std::copy(g_selfPath.begin(), g_selfPath.begin() + n, g_shared->ownerPath);
    g_shared->ownerPath[n] = 0;
    g_owner = true;
    return true;
}

// ---- copies that don't take part (before 0.9.1, forks) ----------------------------------------------------
#ifdef _WIN32
bool contains(const uint8_t* lo, size_t n, const char* s) {
    const size_t k = strlen(s);
    if (n < k) return false;
    const uint8_t* end = lo + n - k;
    for (const uint8_t* p = lo; p <= end; ++p) {
        p = static_cast<const uint8_t*>(memchr(p, s[0], size_t(end - p) + 1));
        if (!p) return false;
        if (memcmp(p, s, k) == 0) return true;
    }
    return false;
}

// Does this module carry Kerosene's code? Only its initialised data sections are read (what a compiler puts
// strings in), each only if Windows says it's readable. 0: no, 1: an older copy or a fork, 2: a copy that waits.
int kind(uint8_t* base) {
    PV_TRY {
        auto dos = reinterpret_cast<IMAGE_DOS_HEADER*>(base);
        if (dos->e_magic != IMAGE_DOS_SIGNATURE) return 0;
        auto nt = reinterpret_cast<IMAGE_NT_HEADERS*>(base + dos->e_lfanew);
        if (nt->Signature != IMAGE_NT_SIGNATURE) return 0;
        auto sec = IMAGE_FIRST_SECTION(nt);
        bool prefix = false, spawner = false, marker = false;
        for (int i = 0; i < nt->FileHeader.NumberOfSections; ++i) {
            const DWORD c = sec[i].Characteristics;
            if (!(c & IMAGE_SCN_CNT_INITIALIZED_DATA) || (c & IMAGE_SCN_MEM_EXECUTE) || !(c & IMAGE_SCN_MEM_READ)) continue;
            const uint8_t* lo = base + sec[i].VirtualAddress;
            const size_t n = std::min<size_t>(sec[i].Misc.VirtualSize, 64u << 20);
            MEMORY_BASIC_INFORMATION mi;
            if (!n || !VirtualQuery(lo, &mi, sizeof(mi)) || mi.State != MEM_COMMIT) continue;
            prefix = prefix || contains(lo, n, "[Kerosene] ");
            spawner = spawner || contains(lo, n, "Despawn Previous");
            marker = marker || contains(lo, n, kKeroseneInstanceMarker);
        }
        if (!prefix || !spawner) return 0;
        return marker ? 2 : 1;
    } PV_EXCEPT (EXCEPTION_EXECUTE_HANDLER) {
        return 0;
    }
}

struct Seen { uint64_t base; std::wstring path; };  // a module ViceHook may unload, and another may load at its base
std::vector<Seen> g_seen;
bool g_warnedHooks = false;

std::wstring folderOf(const std::wstring& p) {
    size_t s = p.find_last_of(L"\\/");
    return s == std::wstring::npos ? L"" : p.substr(0, s + 1);
}
#endif

// On the owner (see heartbeat for when): plugins in the mods folder not looked at yet.
std::vector<HMODULE> seenMods;
void scan(){
    pv_enumerate([](HMODULE m,const char* path){
        if(m==g_module) return;
        for(auto& entry:seenMods) if(entry==m)return;
        seenMods.push_back(m);
        addons::found(m,util::toWide(path));
    });
}
double g_nextScan = 0, g_scanStart = 0;
}  // namespace

bool waitForTurn() {
    g_self = int64_t(reinterpret_cast<uintptr_t>(g_module ? g_module : reinterpret_cast<HMODULE>(&g_shared)));
    g_selfPath = modulePath(g_module);
    if (!attach()) {
#ifdef _WIN32
        util::log("instance: no shared memory (Windows error %lu): running without the one-copy check", (unsigned long)GetLastError());
#endif
        return true;
    }
    bool told = false;
    for (;;) {
        const int64_t cur = g_shared->owner;
        if (cur == g_self || (cur == 0 && claim(0))) break;
        if (cur != 0) {
            const int64_t beat = g_shared->beat;
            if (beat != g_lastBeat) { g_lastBeat = beat; g_still = 0; }
            else if (++g_still >= kOwnerLostFrames && claim(cur)) {
                util::log("instance: the Kerosene that ran this game stopped; this copy (%s) takes over", fileName(g_selfPath).c_str());
                break;
            }
            if (!told) {
                told = true;
                util::log("instance: another Kerosene (%s) already runs this game; this copy (%s) waits and does nothing",
                          fileName(g_shared->ownerPath).c_str(), fileName(g_selfPath).c_str());
            }
        }
        WAIT(0);
    }
    g_owner = true;
    g_nextScan = 0;
    return true;
}

bool heartbeat(double now) {
    if (!g_shared) return true;
    if (g_shared->owner != g_self) {  // taken over (this copy's fibers stalled): stop acting at once
        if (g_owner) util::log("instance: another copy took over this game; this copy (%s) stops", fileName(g_selfPath).c_str());
        g_owner = false;
        return false;
    }
    bump(&g_shared->beat);
    // Plugins load when ViceHook starts (and on a hot reload, which restarts this copy too): look at once, again
    // after 5 s and 30 s for a late loader, then rarely. A module snapshot costs about a millisecond.
    if (now >= g_nextScan) {
        if (g_scanStart == 0) g_scanStart = now;
        const double age = now - g_scanStart;
        g_nextScan = now + (age < 5.0 ? 5.0 : age < 30.0 ? 25.0 : 120.0);
        scan();
    }
    return true;
}

bool owner() { return !g_shared || g_owner; }

// Any thread (pads.cpp's reader): the shared block's owner is another copy (after a hot reload, the new one).
bool otherCopyOwns() {
    if (!g_shared || !g_self) return false;
    const int64_t o = g_shared->owner;
    return o != 0 && o != g_self;
}

void rescan() {
    if (owner()) scan();
}

void release() {
    if (!g_shared) return;
    if (g_owner) cas(&g_shared->owner, 0, g_self);
    g_owner = false;
#ifdef _WIN32
    UnmapViewOfFile(g_shared);
    if (g_mapping) CloseHandle(g_mapping);
    g_mapping = nullptr;
#endif
    g_shared = nullptr;
}

std::string status() {
    if (!g_shared) return i18n::tr("no check");
    return util::fmt("%s (game changed hands %lld time%s)", i18n::tr(g_owner ? "this copy runs the game" : "waiting").c_str(),
                     (long long)g_shared->claims, i18n::plural(g_shared->claims));
}

}  // namespace instance
