# ASI mods for PengVIn

PengVIn loads Windows `.asi` plugins (PE32+ DLLs) in-process through the
same native loader it uses for the title's own DLLs, and hosts VISE-API
plugins (`vise_plugin_init`, ABI 1.1/1.2) with tick dispatch on the title's
script thread and native invocation by hash. This guide is the contract:
how to enable it, how to drop a mod in, what the census gate accepts, how
hot reload behaves, and what the existing mod scene looks like against
this host.

## Quickstart — drop in a mod

1. **Point PengVIn at an ASI root.** In the launcher (**Settings → ASI
   mods folder**, under the *Diagnostic settings* toggle together with the
   other `dev.*` keys) or in `~/.config/PengVIn/config.toml`:

   ```toml
   [dev]
   asi = "/path/to/asi-root"
   ```

2. **Lay out the root** (create the folders by hand except where noted):

   ```
   <asi.root>/
   ├── plugins/          drop-in folder: *.dll cores and *.asi plugins, flat
   ├── scripts/          *.luau for vise-luau.asi (created if missing)
   └── .shadow/          created by PengVIn: shadow copies mods actually load
                         from, under their real file names. Do not edit.
   ```

   PengVIn scans only `plugins/` (or the root itself when there is no
   `plugins/` folder) and creates `scripts/`, passing its absolute path to
   `vise_luau_watch_directory`. Other folders (for example a VFS mod's
   `mods/stream/`, or a `disabled/` folder you move mods into to take them
   out of the scan) are yours to create; the host does not read them.

3. **Census any candidate before first launch:**

   ```sh
   pengvin census <file.asi>
   ```

   The `TOTAL` row's `missing` column must be 0. The same check runs as a
   gate at load time (see *The census gate*).

4. **Launch the title normally** (not a benchmark flight — plugin ticks
   ride the script hook, which benchmark/downtown flights do not arm).
   Expected log lines:

   ```
   asi: 1 mod(s) in /path/to/asi-root (plugins: /path/to/asi-root/plugins)
   bound          godmode.asi: <hle> hle/title, <win32> win32, 0 missing
   asi plugin      asi-godmode 1.0.0 by PengVIn example (/path/to/asi-root/plugins/godmode.asi)
   ```

   A plain ASI with no VISE entry logs
   `asi             <path> attached (no VISE plugin entry)` instead of
   the `asi plugin` line.

5. **Bundle rule (cores + plugins ship as matched pairs).** Drop a core
   and its plugins from the *same* release together, side by side in
   `plugins/`. If a plugin imports a function the core next to it does
   not export, census refuses the plugin with a `missing imports` line
   naming the function — that is the bundle telling you the versions do
   not match, not a host crash.

6. **Reload by touching the file**, not from inside the title: replace the
   `.asi` in place or `touch` it; the watcher reloads on the script
   thread. Do not use a guest's built-in reload key (e.g. ViceHook's
   Insert reload): guest `FreeLibrary` is a no-op in this host, so the
   reloaded script will not re-initialise until restart. See *Hot reload
   contract*.

## Folder layout and scan rules

Scan rules (`crates/pengvin-loader/src/mods/pe.rs`, `scan`):

- Only regular files directly in `plugins/` — no recursion, symlinks
  skipped, extensions matched case-insensitively. A leading `_` in the
  file name disables a file without moving it.
- **All `.dll` cores load before all `.asi` plugins**, each group in
  file-name order, so a core such as `ViceHook.dll` is mapped under its
  real name before the plugins that import it.
- If `plugins/` does not exist, the root itself is scanned as the plugins
  folder.
- Each loaded file is shadow-copied to `<asi.root>/.shadow/` under its
  real file name and loaded from there — this is what lets a core keep
  the name its plugins import by, and lets reload replace the file on
  disk without disturbing the mapped generation. A same-stem sibling
  beside a mod (a folder like `Kerosene/` next to `Kerosene.asi`, or
  `godmode.ini` next to `godmode.asi`) is linked beside the shadow copy,
  so mods that derive paths from their module path keep working.
- `scripts/` is created by the host when a `vise_luau_watch_directory`
  export is found, and its absolute path is passed to that export; the
  host scans no other subfolders. `mods/stream/` or `disabled/` (if you use
  them) are yours to create and are not read by PengVIn.

## The census gate

Every import of a candidate file must resolve — against already-mapped
modules (including cores loaded moments earlier), the HLE slice, and the
win32 slice — **before anything is mapped**. The check runs from the
parsed import table alone: a refused file is never mapped, protected,
registered, or given a `DllMain`, and the rest of the folder still loads.
The log line is:

```
asi: /path/to/plugins/<file>: refused: <file>: missing imports (DLL!func, …); refusing to load
```

Two consequences worth knowing:

- **New imports in an updated mod fail loudly and whole**, never as a
  silent partial load (see *Update resilience*).
- **Passing census says nothing about runtime behaviour.** A mod that
  faults in `DllMain` or in a tick can still take the process down —
  mods are trusted in-process code, same class as the title itself.
  Only drop in mods you trust, and disable by folder/prefix instead of
  deleting.

## Two kinds of ASI mod

### 1. Plain ASI (load-and-go)

Any Win64 DLL named `*.asi` whose `DllMain` does its own work (thread
spawn, pattern scans, detours) and whose imports pass the census gate.
Initial load runs TLS callbacks and `DllMain(PROCESS_ATTACH)` **on the
entry thread, before the title starts**; hot reloads run on the title's
script thread. There is no host callback surface — the mod is on its
own. The minimal shape is `godmode.c`'s `DllMain`
(`examples/asi-godmode/godmode.c`): do no native work there beyond
spawning your own thread or registering with a host you brought along.
Note most classic ASIs also expect a host framework such as ScriptHookV,
which PengVIn is not — a plain ASI that imports `scripthookv.dll` fails
census (see *Compatibility*). ViceHook bundles are the exception that
works: the core is an ordinary `.dll` core in `plugins/`, and its
plugins register through its exports (see *ViceHook support*).

### 2. VISE-API plugin (the supported path for new mods)

Export `vise_plugin_init(const vise_host_api_v1*, vise_plugin_info_v1*)`
and optionally `vise_plugin_shutdown`. The host passes a size-tagged
vtable (`sdk/include/vise.h` from letilav0/VISE, MIT — a vendored copy is
at `examples/asi-godmode/vise.h`, with the Rust mirror in
`crates/pengvin-loader/src/mods/vise_win64.rs`; exact function-pointer shapes are in
those two files). ABI 1.2, plugins compiled against 1.1 also accepted.

| Host service | PengVIn |
|---|---|
| `log` | ✓ → run log, `asi:` prefix |
| `register_tick` / `unregister_tick` | ✓ called on the title's script thread, once per frame, with real dt clamped to [0.001, 0.25] (a pause does not become a multi-second first dt, mirroring the reference core) |
| `invoke_native(hash, ctx)` | ✓ if called from a tick (script thread); on any other thread, or during init/shutdown, returns `VISE_ERR_UNAVAILABLE`. Resolution: only a handler located by the live install-time scan (unique `mov rcx, id` in a `.pdata` function of handler shape) is called. When the shipped catalog knows the hash, its RVA must match the scan or the call is refused; a scan miss is refused even if the catalog lists the hash; a scan-only hit outside the catalog is accepted on the scan alone |
| `resolve_native_name` | ✓ against the shipped 1.0.2.1 catalog (6,829 natives — a different number from any live "bound" count a guest may log), case-insensitive on the full `NS::NAME` |
| `query_capability` | `script_tick`=1, `natives`=1, `target_image`=1; unknown names return `VISE_OK` with 0 (not an error). There is no capability *name* for `is_menu_open`, though the function itself works |
| `target_image` | ✓ base, image size, COFF timestamp, build string `1.0.2.1` (output struct must be at least 40 bytes) |
| `is_menu_open` | ✓ whether PengVIn's own F11 menu is currently shown (not a mod's menu) |
| `register_ui` / `unregister_ui` | ✓ renders through the host HUD overlay (`crates/pengvin-gpu/src/hud/overlay.rs`) and VISE UI widgets (`crates/pengvin-loader/src/mods/vise/ui.rs`) |
| `invoke_interface` | validates call arguments and script-thread context; returns `VISE_ERR_NOT_FOUND` (no interface slots bound) |

Native-call context is `vise_native_ctx_v1`: `size` must be exactly 304,
`arg_count` ≤ 32 u64 slots (entity handles and Vec3 span 2 slots),
`flags` 0. On success `returns[0..4]` are filled and `return_count` is 4
(mirroring the reference core). Unknown or unverifiable hashes return
`VISE_ERR_NOT_FOUND`.

Init semantics: if `vise_plugin_init` returns an error — or the ABI
metadata it writes back is incompatible (major ≠ 1, minor > 2, wrong
struct size) or its name/version/author views are invalid — the mod's
tick registrations are truncated and its base de-registered, and the
log says which. The image stays mapped and its `DllMain` side effects
persist (it is unloaded on the next reload or at exit). Do native work
from ticks, not init: `invoke_native` during init returns
`VISE_ERR_UNAVAILABLE` because no script thread owns the call yet.

After all plugins init, PengVIn wires the Luau runtime: if a loaded image
exports `vise_luau_watch_directory`, it is called with the absolute
`<asi.root>/scripts` path. Without that call no `.luau` script runs —
this is the one piece of glue between "plugin loaded" and "scripts work".

### Worked example

`examples/asi-godmode/` — a complete single-file C plugin
(`godmode.asi`): registers a tick, resolves the player ped, calls
`ENTITY::SET_ENTITY_INVINCIBLE` every 30 ticks, toggles via `godmode.ini`
next to the `.asi`. Build with MinGW-w64 gcc (`./build.sh`), census must
show 0 missing. Copy its structure for your own mods. Note the example
ships no prebuilt binary (the built `.asi` is git-ignored): you must
build it, and its `build.sh` self-check needs a built `pengvin` binary
for the `census` subcommand to print anything.

## Building a mod

- **MinGW-w64** (easiest on Linux): `x86_64-w64-mingw32-gcc -O2 -shared
  -o mymod.asi mymod.c` with `vise.h` beside the source (Debian/Ubuntu:
  `gcc-mingw-w64-x86-64`; the build script honours `$CC`). Keep imports
  to kernel32 for the widest gate pass; check with `pengvin census`.
  The example's five `api-ms-win-crt-*` imports resolve through the host
  slice and pass — "kernel32 only" is the advice, CRT imports are fine.
- **MSVC** (Windows): same source, `cl /LD` with `vise.h` (needs the
  Windows SDK for `windows.h`, x64 native-tools prompt). No VISE import
  library exists or is needed: the host table arrives by pointer, and
  `VISE_PLUGIN_ENTRY` is the only export macro a plugin needs.
- **Rust**: `cdylib` crate exporting `vise_plugin_init`; target
  `x86_64-pc-windows-gnu` against MinGW or `-msvc` against MSVC. Keep
  the crate's import surface to kernel32/CRT (the gate counts them).
- Hashes/RVAs: use PengVIn's catalog
  (`crates/pengvin-loader/src/asi_natives.rs`, generated from VISE's
  `profiles/natives.1.0.2.1.json`, MIT) or `pengvin census`/the VISE
  NativeDB portal. The host verifies every hash it resolves against this
  title build at runtime.

## Hot reload contract

VISE plugins reload on the fly. A watcher thread polls `plugins/`
every 500 ms; a changed or new file is queued only after its
`(mtime, len)` stamp stays unchanged across two consecutive polls (a
removal likewise after two absent polls), so a copy still in progress is
not loaded. The queued reload runs on the title's script thread between
ticks, in this order:

1. `vise_plugin_shutdown` (if exported) with the host table.
2. TLS detach callbacks, then `DllMain(DLL_PROCESS_DETACH)`, while the
   image is still mapped — so a plugin can unregister itself from any
   host it registered with (e.g. a ViceHook core's script list) before
   its pages go away.
3. Tick registrations and the initialized mark are dropped (including
   any made during detach), loader registrations are forgotten
   (PEB/module lists, SEH tables, module paths), and the reservation is
   released.
4. The new file is shadow-copied, census-gated, loaded, and
   `vise_plugin_init` runs again (Luau watch rebinds too).

Hot reload is limited to plugins that exported
`vise_plugin_shutdown` and initialized successfully — the ones that
can stop their own threads in teardown. A plain `.asi` or a `.dll`
**core** that changes on disk stays mapped (its threads would fault
in unmapped code otherwise) and the log asks for a restart:
`asi: <path> changed on disk; restart the title to reload it`.
New files still hot-load (nothing to unload), including plain ASIs.
Restarting the title is how cores and plain ASIs update.

Log lines look like:

```
asi: reloading /path/to/plugins/godmode.asi
asi: unloaded /path/to/plugins/godmode.asi (memory released)
asi plugin      asi-godmode 1.0.0 by PengVIn example (/path/to/plugins/godmode.asi)
```

Rules and obligations:

- Rebuild in place (`copy` your new `.asi` over the old one, or just
  `touch` it to force a reload of the same bytes). Renaming to a
  `_`-prefixed name, moving the file out of the scanned folder (for
  example into `disabled/`), or deleting it
  unloads a hot-reloadable VISE plugin (plain ASIs/cores need the
  restart the log asks for).
- Implement `vise_plugin_shutdown` if your mod holds state — it is also
  what makes the mod hot-reloadable at all — and **stop every thread
  you spawned there or in detach** — after unload your code is
  unmapped and a surviving thread faults. Shutdown and detach run on
  the script thread, outside your ticks, with `in_tick` cleared (native
  calls from shutdown/detach return `VISE_ERR_UNAVAILABLE`; treat both
  as teardown-only).
- `GetModuleFileName` during `DllMain` returns the **shadow** path; the
  real path is registered after load and takes precedence afterwards.
  Config lookup that must win in `DllMain` needs a same-stem sibling
  (linked beside the shadow, see *Folder layout*) or a per-tick re-read
  (the godmode example does the latter).
- Do not rely on a guest's own reload key (e.g. ViceHook's Insert):
  guest `FreeLibrary` is a no-op in this host (registered images must
  stay mapped), so the guest's script dies until restart while the host
  watcher unload above works correctly. Reload by replacing/touching
  the file.
- `.luau` scripts reload independently through vise-luau's own directory
  watch; replacing `vise-luau.asi` itself rebinds the watch.

## ViceHook support

PengVIn loads the ViceHook core as a **`.dll` core** and its plugins as
`.asi` files behind it, under the same census gate as every other mod.
The core is a ScriptHookV-style host in its own right (fibers, native
table, keyboard handlers, Direct2D overlay); PengVIn provides the Win32
surface it imports (kernel32 incl. fibers/toolhelp/module enumeration,
user32 virtual windows/messages/clipboard, gdi32 DIB surfaces + text,
dwmapi) and a minimal Direct2D DC render target with DirectWrite text
(`crates/pengvin-win32/src/d2d1.rs`, `dwrite.rs`) whose presentation
composites through the layered-window path.

Live-verified against the title build this host targets (Dec 2026):

- The core loads, its native table binds (6,820 natives — the core's own
  count against the title, distinct from PengVIn's 6,829-entry catalog;
  VISE's docs likewise report ~6,805 live-discovered handlers against
  its 6,829-entry catalog, so three counting methods coexist and none
  of the three numbers is "the" count), and its tick fires on the
  script thread's player-ped path.
- The backtick console opens; the F4 menu (bundled `ViceMenu.asi`) draws.
  Text rasterizes with the embedded Inter SemiBold and JetBrains Mono faces
  (`dwrite.rs`): monospace families select JetBrains Mono, others select
  Inter SemiBold, and CJK falls back to .notdef.
- `giveWeapon` and `spawnVehicle` work. Plugin `readable()` gates over
  TLS blocks pass because loader TLS allocations are registered
  reservations (`crates/pengvin-loader/src/teb_peb.rs`).
- **Pairing matters:** `ViceMenu.asi` needs a core build exporting
  `flowRun`, `addStoryCash` and `giveWeapon`. A mismatched bundle fails
  census loudly (see *Update resilience*).

Known limitations:

- **`GetAsyncKeyState` cannot be guest-hooked**, so `blockGameInput`
  style input blocking inside an external `ViceHook.dll` core is inert
  (the built-in ViceHook host exports support key blocking directly, and
  the host's own `GetAsyncKeyState` works).
- **Proxy-style dynamic loads are refused.** A mod that `LoadLibrary`s
  system copies of `dxgi.dll`/`d3d12.dll`/`version.dll` to learn hook
  layouts gets "not found": there is no guest DXGI surface to learn
  from (the title presents through the host's `d3d12_xs` shim, never
  through a guest-callable `Present`). Census covers static imports
  only, so such a mod can pass the gate and still be inert — check the
  run log for its own diagnostics.
- **Walk `PEB.Ldr` and you see nothing.** The guest PEB's loader list is
  not built; module enumeration goes through the APIs
  (`EnumProcessModules`, Toolhelp32, `GetModuleFileNameEx*`), which
  answer from the loader registries.
- **Do not use the guest's Insert reload.** Guest `FreeLibrary` returns
  success without unloading (the host must keep registered images
  mapped), so the menu script dies until restart. Reload by touching or
  replacing the `.asi` file; the watcher unload path runs the plugin's
  shutdown, TLS detach callbacks and `DllMain(DLL_PROCESS_DETACH)`, drops
  its tick registrations and SEH tables, and releases its reservation
  before mapping the new file.

### Update resilience

Mod updates are expected; the host's contract for them is:

- **New imports in an updated file → loud refusal, never partial load.**
  The census gate resolves every import against already-mapped modules
  plus the HLE/win32 slices *before mapping*. A file with any missing
  import is refused whole and logged
  (`asi: <path>: refused: <file>: missing imports (…); refusing to load`);
  the rest of the folder still loads. If the refused file is a core,
  plugins importing it will be refused too, by name, in the same run —
  update or roll back the bundle as a unit.
- **New exports in a core keep existing plugins working.** Plugins
  resolve imports by name against the mapped core at load, so a core
  that only adds exports is transparent to older plugins. The converse
  is the pairing rule above: a plugin updated to call a new core export
  needs the matching core beside it, or census refuses the plugin.
- **Pin your expectations to a bundle, not a folder.** Record the core
  and plugin versions you tested together; "latest core + older plugins"
  is exactly the combination the gate exists to reject audibly instead
  of half-loading.
- **The title build is pinned.** The native catalog and script hook
  target one title build (1.0.2.1); a title update is a host change,
  not a mod update, and is out of scope for this policy. (Independent
  cross-check: VISE's published 1.0.2.1 profile lists the same COFF
  timestamp, `0x6AF783D4`, and image size, 184,995,840 bytes.)
- **Deliberately not done:** other loaders on this title ecosystem
  (FREAKY-LARP under Wine) fall back to loading a failed host core's
  plugins themselves. PengVIn refuses them by name instead — a
  half-working bundle is worse than a loud refusal.

## Compatibility with the existing scene

Verdicts against this host. *Live* = exercised in a running title on
this host; *Census* = gate result only, not yet run end-to-end. All
stamped Dec 2026 against this guide's commit; re-census anything you
rely on after host changes.

| Mod | Kind | Verdict |
|---|---|---|
| ViceHook core (`ViceHook.dll`) | ScriptHookV-style core (fibers, native table, own `.asi` loader, Direct2D overlay) | **Works (live).** Census clean (0 missing): kernel32 (incl. fibers, toolhelp, module enumeration by psapi and K32 names), user32 (virtual windows, messages, clipboard, async keys), gdi32 (DIB surfaces + text), dwmapi, and a minimal Direct2D DC render target + DirectWrite text whose layered presentation composites through the frame composer. Its log lands beside the module it loaded from. See *ViceHook support* for limitations. |
| ViceMenu.asi (bundled with ViceHook) | ViceHook plugin (menu UI) | **Works (live)** with the matching core build (see pairing rule): F4 menu draws through the same overlay path. |
| Kerosene + ViceHook plugins (TURF, …) | ViceHook plugin ABI (`scriptRegister`, fibers, keyboard handlers, overlay drawing) | **Loads and registers (live)** behind the core (cores load first under real names, so `vicehook.dll` imports resolve; combined census 0 missing). Menu rendering rides the same Direct2D path. Key/toggle behavior follows the plugin's own config. |
| `vise-luau.asi` (VISE) | VISE plugin, kernel32-only (0 missing) | **Works (census + earlier live).** Init needs `script_tick` + `register_tick` only; scripts run once PengVIn binds `vise_luau_watch_directory` (it does). Luau UI/gameui bridges stay unbound (scripts degrade to logic-only, `vise.ui.*` handlers stored but never dispatched). Keyboard polling inside the Luau runtime lazily loads user32 and goes inert without it. |
| VISE `.luau` examples (46) | Luau scripts | **Work without UI** for tick/native-driven ones (`vise_trainer`, inspectors, world directors). `game_ui_*`/`ui_kit_*` (need VISE core's GameUI bridge) load and idle. |
| `vise-vfs.asi` (VISE) | kernel32-only (0 missing) | **Plausibly works (census only).** Standby-logs "no mods" until `<asi.root>/mods/` has overrides; its title hooks are pattern/RVA based against this same build. |
| `hello.asi` (VISE example) | VISE plugin | **Works** (log + tick heartbeat; no binary in the 0.4.0 bundle's plugins/). |
| `vise-menu.asi` (VISE) | Own D3D11/DX12 overlay | **Blocked at the gate:** d3d11/d3d12/dxgi imports missing. Needs a D3D11 device we don't have (its overlay window/input side is covered by the user32 slice). |
| `vise-mnk.asi` (VISE) | Input bridge | **Blocked at the gate:** SDL3/XInput bridge targets absent. Also redundant — PengVIn has native pad/mouse handling. |
| `vise_core.dll` + `xinput1_4.dll` (VISE host) | The VISE host itself | **Do not put these in `plugins/`:** PengVIn *is* the host; loading both double-hooks the script thread. With cores-first scanning, a verbatim VISE bundle *will* load the host core unless you remove it — remove `vise_core.dll` (keep the plugins) before dropping the bundle in. |
| MenyooSP `.asi` (itsjustcurtis) | another title + ScriptHookV | **Blocked definitively:** imports `scripthookv.dll` (13 funcs), wrong title, 44 missing imports. |
| Menyoo DX12 plugins (chaos pack) | Menyoo host plugins | **Blocked (host missing):** census-clean, but every call needs the proprietary Menyoo core's callback table (35 callbacks at ABI v6). The core itself is likewise blocked: its `iat-hook` mode must probe a real System32 DXGI/D3D12 and hook a guest `Present` that does not exist in this host (see *Proxy-style dynamic loads* above). |
| ScriptHookVI mods | ScriptHook-VI ABI (`shvi_plugin_init`) | **Built-in host (`mods/shvi.rs`).** Native `.so` and PE `.asi` plugins implementing `shvi_plugin_init` attach directly without an external core; census-clean plugins run through the unified script-thread host. |

## Troubleshooting

- `asi: <file>: refused: … missing imports …` — run `pengvin census
  <file>`; the gate is doing its job. Rebuild the mod against
  kernel32-only, or update/roll back the core+plugin bundle as a unit
  (see *Update resilience*).
- `asi: <path>: not found after shadow copy` — the file vanished between
  scan and load, or the plugins folder moved. Check `dev.asi` points at
  the root containing `plugins/` (or the root itself, which is scanned
  when no `plugins/` subdir exists).
- `asi: script hook not armed (downtown/flight route, or install
  refused); mods in … not loaded` — expected on benchmark/downtown
  flights; launch the title normally. No plugin ticks arrive there.
- Plugin attached but nothing happens — a plain ASI with no
  `vise_plugin_init` only gets its `DllMain` run. VISE plugins must
  return `VISE_OK` from init (check `asi plugin …` against the
  `plugin init returned` warning) and do native work from ticks, not
  init. Also confirm the log's `bound … 0 missing` line for your file.
- Luau scripts don't run — confirm the log line `asi: luau directory
  watch active: '…/scripts'` (and its failure form); scripts must be
  regular direct `*.luau` children of `scripts/` (subfolders are for
  `lib/` modules and data).
- God-mode test mod silent — check `godmode.ini` beside the `.asi`
  (`enabled=1`), and that the tick log line `asi-godmode: god mode ON`
  appears once the player ped exists.

## Catalog maintenance

`crates/pengvin-loader/src/asi_natives.rs` is generated from VISE's
`profiles/natives.1.0.2.1.json` at commit
`f0e28445c64387e5fc266a31fc62cb4092ddb3ea` (MIT, letilav0/VISE; see
`THIRD-PARTY.md`). The source file is pinned by SHA-256
`3b6db1b775748ce3fd73008fefb1fd9264aeb4512bc00c2547292ecc4c1f18df`;
`scripts/gen-asi-natives.py` verifies it and refuses to generate on a
mismatch. Regenerate:

```sh
curl -fsSL -o /tmp/natives.1.0.2.1.json \
  https://raw.githubusercontent.com/letilav0/VISE/f0e28445c64387e5fc266a31fc62cb4092ddb3ea/profiles/natives.1.0.2.1.json
python3 scripts/gen-asi-natives.py /tmp/natives.1.0.2.1.json
git diff --exit-code crates/pengvin-loader/src/asi_natives.rs
```

`invoke_native` only calls handlers located in the live title image by the
install-time scan (a unique `mov rcx, id` in a `.pdata` function of handler
shape). When the catalog also knows the hash, its RVA is a cross-check on
the scan hit and a disagreement is refused; a scan miss is refused rather
than falling back to a catalog RVA, so a stale catalog entry can only make
a native unavailable, never point the host at an unverified function. A
scan hit for a hash absent from the catalog is still accepted on the scan
alone.
