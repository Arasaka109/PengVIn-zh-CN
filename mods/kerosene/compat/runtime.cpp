// SPDX-License-Identifier: GPL-3.0-or-later
// vhshim, C++ half: the PV_TRY fault guard, scriptWait, task tokens, and the trampolines
// that keep C++ exceptions out of PengVIn's (Rust) frames.
//
// PV_TRY (windows.h) arms a PvGuard: a sigsetjmp point the guarded block jumps back to when
// it faults. The old runtime's host offered it every fault first. PengVIn's merged host has
// one signal router and no such hook, so the shim puts a SIGSEGV/SIGBUS handler in front of
// it and takes a fault only when all of these hold; everything else goes to PengVIn as if
// the shim were not there:
//   - this thread has an armed guard;
//   - the fault comes from the CPU (si_code > 0), at an instruction in the plugin itself, in
//     libc, libstdc++, libm, libgcc_s, or in the title image (code the guarded block called);
//   - it is not a write fault PengVIn's write watch may own (SIGSEGV/SEGV_ACCERR or
//     SIGBUS/BUS_ADRERR with the write bit set).
// Natives and Win64 calls through PengVIn set the guard aside (host::unguarded): PengVIn
// recovers its own calls.
#include <windows.h>
#include <main.h>
#include <vhshim.h>

#include <csignal>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <cerrno>
#include <cxxabi.h>
#include <dlfcn.h>
#include <exception>
#include <link.h>
#include <ucontext.h>

char vhshim_vicehook_module = 0;

namespace {
thread_local PvGuard *volatile g_scope __attribute__((tls_model("initial-exec"))) = nullptr;

struct Code {
    uintptr_t lo, hi;
};
constexpr int kMaxCode = 32;
Code g_code[kMaxCode];
int g_codeCount = 0;
uintptr_t g_titleLo = 0, g_titleHi = 0;
struct sigaction g_previous[2];  // SIGSEGV, SIGBUS
bool g_installed = false;

void *g_module = nullptr;
int (*g_load)(void *) = nullptr;
void (*g_unload)(void *) = nullptr;
VhshimPort g_port{};

[[noreturn]] __attribute__((force_align_arg_pointer, noinline)) void resumeGuard() {
    siglongjmp(g_scope->state, 1);
}

bool inCode(uintptr_t pc) {
    if (pc >= g_titleLo && pc < g_titleHi)
        return true;
    for (int i = 0; i < g_codeCount; ++i)
        if (pc >= g_code[i].lo && pc < g_code[i].hi)
            return true;
    return false;
}

bool takes(int sig, const siginfo_t *info, const ucontext_t *uc) {
    if (info->si_code <= 0)
        return false;
    const bool write = uc->uc_mcontext.gregs[REG_ERR] & 2;
    if (write && ((sig == SIGSEGV && info->si_code == SEGV_ACCERR) || (sig == SIGBUS && info->si_code == BUS_ADRERR)))
        return false;
    return inCode(uintptr_t(uc->uc_mcontext.gregs[REG_RIP]));
}

void chain(int sig, siginfo_t *info, void *uc) {
    const struct sigaction &prev = g_previous[sig == SIGBUS];
    if (prev.sa_flags & SA_SIGINFO) {
        if (reinterpret_cast<void *>(prev.sa_sigaction) != reinterpret_cast<void *>(SIG_DFL) &&
            reinterpret_cast<void *>(prev.sa_sigaction) != reinterpret_cast<void *>(SIG_IGN)) {
            prev.sa_sigaction(sig, info, uc);
            return;
        }
    } else if (prev.sa_handler != SIG_DFL && prev.sa_handler != SIG_IGN) {
        prev.sa_handler(sig);
        return;
    }
    // Nothing before us: the default action, which a fault meets again on return.
    struct sigaction dfl {};
    dfl.sa_handler = SIG_DFL;
    sigaction(sig, &dfl, nullptr);
    if (!info || info->si_code <= 0)
        raise(sig);
}

void onFault(int sig, siginfo_t *info, void *ucv) {
    const int saved = errno;
    auto *uc = static_cast<ucontext_t *>(ucv);
    PvGuard *g = g_scope;
    if (g && g->armed && info && uc && takes(sig, info, uc)) {
        g->armed = false;
        uc->uc_mcontext.gregs[REG_RIP] = greg_t(reinterpret_cast<uintptr_t>(&resumeGuard));
        errno = saved;
        return;
    }
    chain(sig, info, ucv);
    errno = saved;
}

int collect(struct dl_phdr_info *info, size_t, void *self) {
    const char *name = info->dlpi_name ? info->dlpi_name : "";
    bool mine = false;
    for (int i = 0; i < info->dlpi_phnum; ++i) {
        const auto &ph = info->dlpi_phdr[i];
        const uintptr_t lo = info->dlpi_addr + ph.p_vaddr;
        if (ph.p_type == PT_LOAD && uintptr_t(self) >= lo && uintptr_t(self) < lo + ph.p_memsz)
            mine = true;
    }
    const bool runtime = strstr(name, "/libc.so") || strstr(name, "/libstdc++.so") || strstr(name, "/libm.so") ||
                         strstr(name, "/libgcc_s.so");
    if (!mine && !runtime)
        return 0;
    for (int i = 0; i < info->dlpi_phnum && g_codeCount < kMaxCode; ++i) {
        const auto &ph = info->dlpi_phdr[i];
        if (ph.p_type == PT_LOAD && (ph.p_flags & PF_X)) {
            const uintptr_t lo = info->dlpi_addr + ph.p_vaddr;
            g_code[g_codeCount++] = {lo, lo + ph.p_memsz};
        }
    }
    return 0;
}

// Once, before the plugin loads: its attach already runs guarded code. The library stays
// mapped from here on (PengVIn closes a mod that refuses to load), so the handler never
// points into unmapped code.
void installGuard() {
    if (g_installed)
        return;
    Dl_info self{};
    if (!dladdr(reinterpret_cast<void *>(&installGuard), &self) || !self.dli_fname ||
        !dlopen(self.dli_fname, RTLD_NOW | RTLD_NOLOAD | RTLD_NODELETE)) {
        logLine("fault guard: the library could not be pinned; PV_TRY faults are fatal");
        return;
    }
    size_t size = 0;
    vhshim_image(&g_titleLo, &size);
    g_titleHi = g_titleLo + size;
    dl_iterate_phdr(collect, reinterpret_cast<void *>(&installGuard));
    const int signals[2] = {SIGSEGV, SIGBUS};
    for (int i = 0; i < 2; ++i) {
        struct sigaction prev {};
        if (sigaction(signals[i], nullptr, &prev))
            continue;
        g_previous[i] = prev;
        struct sigaction act {};
        act.sa_sigaction = onFault;
        // As PengVIn's router: on the alternate stack, and a fault inside a handler comes back.
        act.sa_flags = SA_SIGINFO | SA_ONSTACK | SA_NODEFER | (prev.sa_flags & SA_RESTART);
        act.sa_mask = prev.sa_mask;
        if (sigaction(signals[i], &act, nullptr))
            logLine("fault guard: the signal handler could not be installed; PV_TRY faults are fatal");
    }
    g_installed = true;
}

// The plugin refused to load: PengVIn's router is first again, unless a handler came after ours.
void removeGuard() {
    if (!g_installed)
        return;
    const int signals[2] = {SIGSEGV, SIGBUS};
    for (int i = 0; i < 2; ++i) {
        struct sigaction now {};
        if (!sigaction(signals[i], nullptr, &now) && (now.sa_flags & SA_SIGINFO) && now.sa_sigaction == onFault)
            sigaction(signals[i], &g_previous[i], nullptr);
    }
    g_installed = false;
}

void logf(const char *format, ...) __attribute__((format(printf, 1, 2)));
void logf(const char *format, ...) {
    char line[512];
    va_list args;
    va_start(args, format);
    vsnprintf(line, sizeof line, format, args);
    va_end(args);
    logLine(line);
}

void runScript(VhshimScript main) {
    try {
        main();
    } catch (abi::__forced_unwind &) {
        throw;
    } catch (const std::exception &e) {
        logf("a script stopped on an exception: %s", e.what());
    } catch (...) {
        logLine("a script stopped on an exception");
    }
}

void callKeyboard(VhshimKeyboard handler, uint32_t key, uint16_t repeats, uint8_t scan, int extended, int alt,
                  int wasDown, int isUp) {
    try {
        handler(key, repeats, scan, extended, alt, wasDown, isUp);
    } catch (abi::__forced_unwind &) {
        throw;
    } catch (const std::exception &e) {
        logf("a keyboard handler threw: %s", e.what());
    } catch (...) {
        logLine("a keyboard handler threw");
    }
}

void *swapGuard(void *guard) {
    PvGuard *old = g_scope;
    g_scope = static_cast<PvGuard *>(guard);
    return old;
}

int loadPlugin(void *module) {
    installGuard();
    int loaded = 0;
    try {
        loaded = g_load(module);
    } catch (const std::exception &e) {
        logf("the plugin's attach threw: %s", e.what());
    } catch (...) {
        logLine("the plugin's attach threw");
    }
    if (!loaded)
        removeGuard();
    return loaded;
}

void unloadPlugin(void *module) {
    try {
        g_unload(module);
    } catch (const std::exception &e) {
        logf("the plugin's detach threw: %s", e.what());
    } catch (...) {
        logLine("the plugin's detach threw");
    }
}
}  // namespace

PvGuard::PvGuard() noexcept : previous(g_scope) {
    g_scope = this;
}

PvGuard::~PvGuard() noexcept {
    armed = false;
    g_scope = previous;
}

// The fiber may resume on another OS thread: its guard (none, unless a guarded block waits)
// goes with it.
void scriptWait(DWORD ms) {
    PvGuard *guard = g_scope;
    g_scope = nullptr;
    vhshim_wait(ms);
    g_scope = guard;
}

// An async task and the entity commands after it must use the script program PengVIn runs
// natives on. A program can change while the fiber waits: retry on a new frame. A program
// pointer is used only in the frame that gave it.
uint32_t pv_task_token(uint64_t type, uint32_t (*probe)(uint64_t, uint64_t)) {
    if (!probe || !vhshim_in_script())
        return 0;
    const uint64_t start = GetTickCount64();
    uint32_t token = 0;
    do {
        const uint64_t program = pv_script_program();
        if (program && (token = probe(program, type)))
            break;
        scriptWait(0);
    } while (!vhshim_stopping() && GetTickCount64() - start < 4500);
    logf("task %016llx: token %u (%llu ms)", (unsigned long long)type, token,
         (unsigned long long)(GetTickCount64() - start));
    return token;
}

void *vhshim_plugin_module() {
    return g_module;
}

bool vhshim_start(const void *session, void *listeners, uint32_t build, void *module, int (*load)(void *),
                  void (*unload)(void *)) {
    if (!load || !unload)
        return false;
    g_module = module;
    g_load = load;
    g_unload = unload;
    g_port = VhshimPort{sizeof(VhshimPort), build, module, loadPlugin, unloadPlugin, runScript, callKeyboard,
                        swapGuard};
    return vhshim_attach(session, listeners, &g_port);
}
