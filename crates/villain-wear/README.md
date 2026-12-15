# Villain Wear

In-game wardrobe, character, and outfit studio for PengVIn (`crates/villain-wear`).

## Enabling in PengVIn

Villain Wear is **enabled by default** (skipped automatically on benchmark route runs). Toggle it on or off on the launcher's **Mods** page, or in `config.toml`:

```toml
[title]
villain_wear = true # set false to disable
```

## Zero-Setup Defaults

Villain Wear is **self-contained** — no external files are required to use it:

- **Data folder & config:** PengVIn automatically creates `<saves>/villain-wear/` (or `title.villain_wear_dir` if overridden) and seeds `villain-wear-render.txt` from [`release-render.txt`](release-render.txt) on first launch (existing files are never overwritten). `frame_work` is intentionally off (legacy `vicky-swap.ini` path only).
- **Native script host:** Uses PengVIn's built-in 1.0.2.1 native table automatically (an optional `<data-folder>/profiles/natives.1.0.2.1.json` overrides it if present).
- **Catalogs & metadata:** Core wardrobe, model, people, story-cast, fur, tattoo-zone, animation, and pack-owner TSVs are embedded and used automatically. Placing any matching `.tsv` file in `<data-folder>/` overrides the built-in copy.

## Controls & Frame Generation

- **Open / close studio:** `F5` or `RB + D-pad Left` (configurable via `menu_key` in `vicky-swap.ini`; `F3` remains PengVIn's perf HUD).
- **Frame generation:** Supported on FSR FG, Apex NR, XeFG, and DLSS-G (SDR and HDR10). The studio plane is composited after frame interpolation on both real and generated frames.

## Attribution & License

Licensed under GPL-3.0-or-later. See [`NOTICE.md`](NOTICE.md) and [`NOTICE-Z-ROX.md`](NOTICE-Z-ROX.md) for third-party credits.
