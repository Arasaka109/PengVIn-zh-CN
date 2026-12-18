# Kerosene

PengVIn builds [Kerosene](https://github.com/ACDevkit/Kerosene) 0.12.0-alpha
(ACDevkit, MIT), a trainer and sandbox menu that F4 opens, as a native mod
(`pengvin_mod_v2`, ABI 2.5) and installs it switched off.

- **Build.** The launcher's Mods page lists Kerosene in the default mods folder
  until it is there. Switching it on builds `mods/kerosene` from PengVIn's
  source, which needs GCC's C++ compiler (`$CXX`, or `c++`), and switches it on.
  `install.sh` does not build it. If it does not build, the page says why and
  where the build log is.
- **Install.** The build copies the library to `<data home>/PengVIn/mods/Kerosene.so`
  (`~/.local/share/PengVIn/mods/` unless `XDG_DATA_HOME` is set) and Kerosene's
  data, with the README the launcher shows, to `mods/.pengvin/data/Kerosene/`,
  the folder the host gives the mod.
- **Updates.** `pengvin install --source <checkout>` (what `install.sh` runs)
  builds Kerosene again when it is switched on (`Kerosene.so`) and its source
  changed, and otherwise reuses the build it kept. If `Kerosene.so` or
  `Kerosene.so.disabled` is already there, that
  file is replaced, so the switch survives. Only the files in `upstream/data/`
  and `data/` are written; the ones it writes itself (`settings.ini`, `state.ini`,
  `bookmarks.txt`, `training.ini`, `bodyshape.ini`, `outfits.ini`, `backup/`,
  `addons/` and the rest) are never touched. Each file goes to a temporary name
  and is renamed into place. A Kerosene failure is reported and never fails the
  rest of the install.
- **Turning it on.** While `title.mods` is unset, the launcher's Mods page lists
  the default mods folder. Switching Kerosene on there renames it to
  `Kerosene.so` and sets `title.mods` to that folder. Until then nothing loads,
  and the title runs as without mods: no script hook, no changed GLIBC tunables.
- **Settings.** With Kerosene chosen, the Mods page sets its language and the
  key and pad pair that open its menu, in `.pengvin/data/Kerosene/settings.ini`. It
  offers what Kerosene's own picker takes, and only while the title is closed,
  since Kerosene rewrites the file when it saves. An edit rewrites only that
  setting's lines and keeps every other byte. Kerosene reads the file at start.

## The port

`mods/kerosene/` holds:

| Path | What it is |
|---|---|
| `upstream/` | Kerosene's `src/`, `include/`, `sdk/` (ViceHook's SDK headers), `data/`, `LICENSE` and `release/THIRD-PARTY.txt` from the `v0.12.0-alpha` tag |
| `data/` | what the install adds to Kerosene's data: `README.md`, which tells players on the Mods page what Kerosene is |
| `compat/` | C++ stand-ins for the Win32 calls Kerosene makes (`compat/include/windows.h`) and the `PV_TRY` fault guard: a SIGSEGV/SIGBUS handler in front of PengVIn's that takes only read faults of an armed guard in known code |
| `src/` | Rust: ViceHook's plug-in API (scripts as session fibers, natives, keyboard and pad, drawing) and the `pv_*` calls of the old PengVIn Mods runtime, over the session |
| `port/kerosene.cpp` | the `.pengvin.mod` metadata, the start `pengvin_mod_v2` calls, and ViceHook's spawn calls over Kerosene's own spawn code |
| `build.rs` | compiles the C++ with GCC and fixed flags (`-O2 -g1 -fno-gnu-unique -maccumulate-outgoing-args`) and links it whole into the library only |

The library exports `pengvin_mod_v2` alone and needs only libc, libm,
libgcc_s and libstdc++. It refuses a session older than 2.5 or a title build
other than 1.0.2.1. Its data folder is `<title.mods>/.pengvin/data/Kerosene/`.

Compared with Kerosene on Windows: fibers have 1 MiB stacks; drawing is capped
at 4096 commands per frame and 1024 bytes per text; the mouse and window size
work only in PengVIn's native mouse mode; the update check always reports that
it could not check. Add-ons, hiding the menu from screen capture and ViceHook's
hook keys (console, reload) are missing. PengVIn cannot reload a native mod:
changes take effect at the next start.

**Script fibers move between threads.** PengVIn's host may resume a mod's
script fiber on another OS thread. The shim's "this thread runs a script" flag
is a thread-local read and written only in two `#[inline(never)]` functions
(`src/host.rs`); inlined, optimised code keeps the first thread's address across
the move and every later wait returns at once. The crate is built with
`opt-level = 2` in the dev profile too, so `tests/load.rs` checks this on the
library CI builds, resuming Kerosene's jobs fiber on a second thread.

## Linux changes to Kerosene's sources

`include/`, `sdk/` and `LICENSE` are the tag's, and so is `data/` but for the
line of each locale that names the menu's pad buttons. 28 files of `src/`
differ from it; the rest are the tag's:

- **Structured exceptions** (`__try`/`__except`) become `PV_TRY`/`PV_EXCEPT`,
  and code under `_WIN32 && _MSC_VER` builds under `PENGVIN_NATIVE`: `addons`,
  `bodyshape`, `carry`, `firstperson`, `heat`, `instance`, `looks`, `metaped`,
  `relationship`, `siren`, `vehmods`, `vehpresets`, `wallet`, `kerosene.h`. In
  `relationship.cpp` the two `__finally` blocks run only when the guarded block
  ends without a fault.
- **Calls into the title** take `__fastcall` (Win64) pointer types: `bodyshape`,
  `spawn`.
- **Code stubs** are never writable and executable at once. `bodyshape` installs
  its hooks only while the mod loads, before the title's threads run, instead of
  suspending threads, and reads the pose job's frame from the stack instead of
  unwinding; `firstperson` takes its stub from `pv_near_code`.
- **Input**: `pads.cpp` drops Kerosene's own HID and XInput readers (PengVIn
  already reads the controllers) and keeps keys and buttons from the title
  through `pv_capture_key` and `blockGameInput`; `spooner.cpp` takes the mouse
  through `pv_capture_mouse`.
- **The host**: `main.cpp` adds the attach and detach the port calls; `spawn.cpp`
  takes the script program from `pv_script_program`; `instance.cpp` lists
  modules through `pv_enumerate` (empty: no add-ons); `training_data.cpp` reads
  and writes in-process under `PV_TRY` instead of `Read/WriteProcessMemory`;
  `i18n.cpp` upper-cases through `pv_uppercase`; `updates.cpp` asks
  `pv_check_update`; `util.cpp` writes settings from one worker thread that is
  drained at unload; `reset.cpp` moves files without `MOVEFILE_COPY_ALLOWED`.
- **The menu**: `core.h` and `ui.cpp` add a PengVIn layer with its default keys
  (F4 menu, End for Spooner Mode, RB + d-pad up), reserve PengVIn's F1, F2,
  F3 and F11 and Villain Wear's F5 and RB + d-pad left, and work out the active
  hotkeys once per change instead of per call; `settings.cpp` names those pad
  buttons; `ui.cpp` and `visuals.cpp` describe Hide From Capture as it works
  under Wayland.
- **A fix**: `peds.cpp` no longer reads through a pointer into a destroyed
  temporary string when it parses saved looks.
