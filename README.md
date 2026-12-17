<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/splash.svg">
    <img src="assets/logo-light.svg" alt="PengVIn" width="460">
  </picture>
</p>

<h1 align="center">PengVIn</h1>

<p align="center">
  The penguin supremacy
</p>

## Note

This project is NOT fully complete and is in early alpha. Bugs and problems are to be expected. Windows is not and will not be supported. Nvidia support might come later.

## Requirements

- Linux with an AVX2-capable CPU.
- AMD, RDNA 2, 3 or 4. Currently mostly optimized for RDNA4.
- Git, Rustup, a C compiler and glslang. g++ is optional: with it, the install adds Kerosene. Spotify Radio also needs pkg-config and the D-Bus, PipeWire, libcurl and OpenSSL development packages.
- [Radicle](https://radicle.xyz) with a local identity (`rad auth`) and a running node (`rad node start`).

## Install

```sh
rad clone --scope followed --timeout 90s --signed-refs-feature-level parent rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b PengVIn &&
  ./PengVIn/install.sh
```

## Mods

Native Linux mods (`.so`) load from the folder chosen on the launcher's **Mods**
page (`title.mods`), with per-mod hotkeys and live settings in **Pause → Settings → PengVIn → Mods**.
See [Native Linux mods for PengVIn](mods/mods.md) for the folder layout, package manifest,
and Rust / C SDK. Mods are trusted native code running with your privileges in the title's
process — only load mods you trust.

Native Linux mods are `.so` libraries in the same folder.
[`mods/sdk`](mods/sdk) builds them from C++, ports of existing C++ mods
included.

The Mods page shows a mod's README, with the PNG and JPEG pictures beside it:
`README.md` in a package's folder or in the mod's data folder
(`.pengvin/data/<name>/`), or `<name>.md` beside the library.

The install adds [Kerosene](mods/kerosene/README.md), a trainer menu that
F4 opens, switched off. Turn it on in the launcher's Mods page.

Enable **Spotify Radio** on the Mods page to build it and play Spotify desktop
through the title's radio. It starts disabled; updates keep your choice and reuse
unchanged builds. The launcher installs `spotify-radio.so` with its package manifest
in the selected mods folder and shows missing build dependencies there.
Fedora needs `gcc-c++ pkgconf-pkg-config dbus-devel pipewire-devel libcurl-devel openssl-devel`;
Debian/Ubuntu needs `g++ pkg-config libdbus-1-dev libpipewire-0.3-dev libcurl4-openssl-dev libssl-dev`;
Arch needs `gcc pkgconf dbus libpipewire curl openssl`.
To build it locally, run `cargo build --release -p spotify-radio`; the launcher
renames Cargo's `libspotify_radio.so` to `spotify-radio.so` when installing it.
Backend checks: `cmake -S mods/spotify-radio/tests/backend -B /tmp/spotify-radio-tests`,
then build that directory and run CTest.

## Credits

- 2SHY
- AnitaNothahit
- Arisechikun
- Boobaloo
- Cadyx
- cbd
- cerealfordinner
- Communist Austin Ayers
- d@wgson
- Dazd
- deadkid14
- eryk (larp)
- Exo
- FLOPPY
- Florens
- Fufunatorious
- goldfishdev
- Hellbound
- HeroOfOlympus
- Hufflez
- igotinfected
- Kroete
- ligmaballs
- lobomfz
- LOCKhart
- luke was here :)
- Noranumi
- owlw
- P@bc
- post
- Rollins
- sandhu-s
- Semog
- SenNerd
- Smimo
- tav5c
- umceko
- v.v
- VC12
- volcie
- zocram

## Extra credits

my beautiful wife