# asi-godmode example

The smallest useful ASI mod for PengVIn: a VISE-API plugin that keeps the
local player invincible. It proves the whole pipeline — folder scan,
census gate, in-process PE load, `DllMain`, `vise_plugin_init`, host tick
dispatch on the script thread, and `invoke_native` by hash.

## Build

```sh
./build.sh        # needs x86_64-w64-mingw32-gcc; writes godmode.asi
```

## Install

1. Create the ASI root layout (see `docs/asi-mods.md`):

   ```
   <asi-root>/plugins/godmode.asi
   <asi-root>/scripts/            (for .luau mods; may stay empty)
   ```

2. Set it in the launcher (**Settings → ASI mods folder**) or in
   `~/.config/PengVIn/config.toml`:

   ```toml
   [dev]
   asi = "/path/to/asi-root"
   ```

3. Launch the title normally (not a benchmark/flight). In the run log you
   should see `asi plugin asi-godmode 1.0.0 by PengVIn example`, and in
   game the player takes no damage.

## Toggle

Put `godmode.ini` beside `godmode.asi` with `enabled=0` (see
`godmode.ini.example`). The mod re-reads it every 30 ticks and logs
`asi-godmode: god mode OFF/ON`. A missing ini means god mode on.

## Source layout

- `godmode.c` — the whole mod (one file, kernel32 only): registers a tick,
  resolves the player ped (`PLAYER::GET_PLAYER_PED`, fallback
  `PLAYER::PLAYER_PED_ID`), calls `ENTITY::SET_ENTITY_INVINCIBLE`.
- `vise.h` — vendored VISE public C ABI header (MIT, letilav0/VISE),
  ABI 1.2. This is the only header a plugin needs.

Native hashes are build 1.0.2.1 values from the catalog PengVIn ships in
`crates/pengvin-loader/src/asi_natives.rs` (source: VISE
`profiles/natives.1.0.2.1.json`, MIT).
