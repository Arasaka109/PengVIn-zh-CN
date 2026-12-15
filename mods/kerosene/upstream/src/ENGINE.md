# Kerosene's layers

```
features (bodyguards.cpp, ...)      what the menu does: plain C++, Kerosene's own words and types
   |  core.h + engine.h only
engine.h                            the interface: everything a feature needs from the game
   |
engine_vicehook.cpp                 the adapter: engine calls -> ViceHook natives (the only hook code)
   |  reads
builds/  (build_data.h, bNNN.h)     numbers that belong to one game build, picked at runtime
```

Files still on the old path include `kerosene.h` (core.h + ViceHook + `game::`) and call natives directly.
They keep working; move each one over when you next work on it. `python tools/check_layers.py` shows where
things stand.

## The rule

A feature on the engine includes **only** `"core.h"` and `"engine.h"`. Then it *cannot* call a native or use a
ViceHook type: the compiler stops it (`'PED' has not been declared`). That's what keeps features working when the
hook or the game build changes.

- No `Entity`, `Ped`, `Vector3`, `Hash` in a feature: use `engine::Handle` and `engine::Vec3`.
- No native ids or build numbers in a feature: they go in `builds/`.
- Ask for what you want in game terms (`engine::ped::fight(p, target)`), not for a native.

## Move a feature onto the engine

1. Swap `#include "kerosene.h"` for `#include "core.h"` + `#include "engine.h"`.
2. Compile. Every error is a hook call: find or add the engine function that does that job.
3. A new engine function goes in `engine.h` (declaration, in game terms) and `engine_vicehook.cpp` (the
   natives it takes, copied from the feature so the behaviour doesn't change).
4. If the feature's public API in `kerosene.h` uses hook types, move it to the "features on the engine" part of
   `core.h` with engine types, and add a one-line overload in `kerosene.h` for hook-side callers
   (see `bodyguards::isBodyguard`).
5. `python tools/check_layers.py --strict`, then build and test in game.

## A new game build

1. Copy the newest `builds/bNNN.h` to `builds/b<new stamp>.h` and rename its function.
2. Fix the numbers that changed. Combat ids: run `tools/re/combat/combat_flags.py` on the new executable.
3. Add one line to `builds::all()` in `builds/builds.h`.

An unknown build still runs on the newest table, logs `engine: game build N has no table`, and `bg state` says
so. A setting a table leaves at -1 is skipped, never guessed.

## A new hook (for example, when the official game's tools replace ViceHook)

1. Write `engine_<hook>.cpp` with every function in `engine.h`, on the new hook's API.
2. Build with it instead of `engine_vicehook.cpp`. Features on the engine don't change.
3. Add the new hook's own ids to the build tables (the `vicehook` part of `BuildData` is ViceHook's; give the new
   hook its own part).
4. The UI layer (`ui.cpp` drawing, input) and the worker fiber (`jobs`) are the other hook touch points: they're
   already in one place each.
