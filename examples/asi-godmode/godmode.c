/*
 * asi-godmode: the smallest useful ASI mod for PengVIn.
 *
 * A VISE-API plugin (vise_plugin_init + host tick + invoke_native) that
 * keeps the local player invincible. It is the worked example for
 * docs/asi-mods.md: drop the built godmode.asi into <asi-root>/plugins/,
 * point title.mods at <asi-root>, launch. Toggle with godmode.ini next to
 * the .asi (`enabled=0` turns god mode off; missing file means on).
 *
 * Build (MinGW-w64, from this folder):
 *   x86_64-w64-mingw32-gcc -O2 -Wall -shared -o godmode.asi godmode.c
 *
 * vise.h is vendored from letilav0/VISE (MIT, SDK ABI 1.2).
 */
#include "vise.h"

#include <windows.h>
#include <stdio.h>
#include <string.h>

/* Native hashes for build 1.0.2.1 (see profiles/natives.1.0.2.1.json). */
#define HASH_GET_PLAYER_PED         0x2DFE46C8D8A0DAA1ULL
#define HASH_PLAYER_PED_ID          0x6471F11FF69D8A77ULL
#define HASH_SET_ENTITY_INVINCIBLE  0x3BD903475A3C78C9ULL

static const vise_host_api_v1 *g_host;
static vise_handle_t g_tick;
static HINSTANCE g_self;
static unsigned g_frames;
static int g_applied; /* -1 unknown, 0 off applied, 1 on applied */

static void blog(const char *message)
{
    if (g_host && g_host->log) {
        vise_str_view_t view = { message, strlen(message) };
        g_host->log(g_host->ctx, VISE_LOG_INFO, view);
    }
}

/* One native call through the host. Slots are raw 64-bit cells: entity
 * handles span two slots (lo, hi), scalars one. */
static vise_status_t call_native(uint64_t hash, uint32_t argc, const uint64_t *args,
                                 uint64_t *returns)
{
    vise_native_ctx_v1 ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.size = (uint32_t)sizeof(ctx);
    ctx.arg_count = argc;
    memcpy(ctx.args, args, argc * sizeof(uint64_t));
    vise_status_t status = g_host->invoke_native(g_host->ctx, hash, &ctx);
    if (status == VISE_OK && returns) {
        memcpy(returns, ctx.returns, sizeof(ctx.returns));
    }
    return status;
}

/* The local player's ped handle (lo, hi), or 0 when unavailable. */
static int player_ped(uint64_t *lo, uint64_t *hi)
{
    uint64_t args[1] = { 0 }; /* player index 0 */
    uint64_t returns[4] = { 0, 0, 0, 0 };
    if (call_native(HASH_GET_PLAYER_PED, 1, args, returns) != VISE_OK) {
        return 0;
    }
    if (returns[0] == 0 && returns[1] == 0 &&
        call_native(HASH_PLAYER_PED_ID, 1, args, returns) != VISE_OK) {
        return 0;
    }
    *lo = returns[0];
    *hi = returns[1];
    return *lo != 0 || *hi != 0;
}

static vise_status_t set_invincible(uint64_t lo, uint64_t hi, int on)
{
    uint64_t args[3] = { lo, hi, on ? 1u : 0u };
    return call_native(HASH_SET_ENTITY_INVINCIBLE, 3, args, NULL);
}

/* `enabled=` in godmode.ini beside this .asi; missing file means on. */
static int ini_enabled(void)
{
    char path[MAX_PATH];
    DWORD len = GetModuleFileNameA((HMODULE)g_self, path, MAX_PATH);
    if (len == 0 || len >= MAX_PATH) {
        return 1;
    }
    char *slash = strrchr(path, '\\');
    if (!slash) {
        slash = strrchr(path, '/');
    }
    if (!slash) {
        return 1;
    }
    strcpy(slash + 1, "godmode.ini");

    HANDLE file = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, NULL,
                              OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) {
        return 1;
    }
    char text[512];
    DWORD got = 0;
    ReadFile(file, text, sizeof(text) - 1, &got, NULL);
    CloseHandle(file);
    text[got] = '\0';
    const char *at = strstr(text, "enabled=");
    if (!at) {
        return 1;
    }
    at += strlen("enabled=");
    while (*at == ' ' || *at == '\t') {
        ++at;
    }
    return at[0] != '0';
}

static void VISE_CALL on_tick(void *user, double dt_seconds)
{
    (void)user;
    (void)dt_seconds;
    if ((++g_frames % 30u) != 0u) {
        return;
    }
    int want = ini_enabled();
    uint64_t lo = 0, hi = 0;
    if (!player_ped(&lo, &hi)) {
        g_applied = -1;
        return;
    }
    if (want) {
        vise_status_t status = set_invincible(lo, hi, 1);
        if (status != VISE_OK) {
            static vise_status_t last_fail = VISE_OK;
            if (status != last_fail) {
                char buf[128];
                snprintf(buf, sizeof(buf),
                         "asi-godmode: SET_ENTITY_INVINCIBLE -> status %d (ped %llx:%llx)",
                         (int)status,
                         (unsigned long long)lo, (unsigned long long)hi);
                blog(buf);
                last_fail = status;
            }
            return;
        }
        if (g_applied != 1) {
            char buf[128];
            snprintf(buf, sizeof(buf), "asi-godmode: god mode ON (ped %llx:%llx)",
                     (unsigned long long)lo, (unsigned long long)hi);
            g_applied = 1;
            blog(buf);
        }
    } else if (g_applied == 1) {
        set_invincible(lo, hi, 0);
        g_applied = 0;
        blog("asi-godmode: god mode OFF");
    }
}

VISE_PLUGIN_ENTRY(const vise_host_api_v1 *host, vise_plugin_info_v1 *info)
{
    if (!vise_host_compatible(host)) {
        return VISE_ERR_ABI_MISMATCH;
    }
    if (!host->register_tick || !host->invoke_native) {
        return VISE_ERR_NOT_SUPPORTED;
    }
    if (info) {
        info->size = (uint32_t)sizeof(*info);
        info->abi_major = VISE_ABI_MAJOR;
        info->abi_minor = VISE_ABI_MINOR;
        info->name = (vise_str_view_t){ "asi-godmode", strlen("asi-godmode") };
        info->version = (vise_str_view_t){ "1.0.0", strlen("1.0.0") };
        info->author = (vise_str_view_t){ "PengVIn example", strlen("PengVIn example") };
    }
    g_host = host;
    g_applied = -1;
    vise_status_t status = host->register_tick(host->ctx, on_tick, NULL, &g_tick);
    if (status == VISE_OK) {
        blog("asi-godmode: loaded (godmode.ini enabled= toggles, missing file means on)");
    }
    return status;
}

VISE_PLUGIN_SHUTDOWN(const vise_host_api_v1 *host)
{
    (void)host;
    if (g_host && g_host->unregister_tick) {
        g_host->unregister_tick(g_host->ctx, g_tick);
    }
    g_host = NULL;
}

BOOL WINAPI DllMain(HINSTANCE self, DWORD reason, LPVOID reserved)
{
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        g_self = self;
        DisableThreadLibraryCalls(self);
    }
    return TRUE;
}
