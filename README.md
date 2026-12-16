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
- Git, curl, Rustup, a C compiler, glslang and OpenSSL 3. g++ is optional: with it, the install adds Kerosene.

## One-liner

```sh
curl -fsSL https://radicle.jarg.io/raw/z2K8fticzSEZb5PF9YDFk2GHY3V3b/d30e2cf324b27f79e941eee159e78a82f6a2fc53/install.sh | bash
```

Installs the latest signed stable release and adds PengVIn to your applications menu. No Radicle node is needed for installation or updates.

## Manual installation

Install [Radicle](https://radicle.xyz), run `rad auth` once and start your node with `rad node start`.

```sh
rad clone --signed-refs-feature-level parent rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b PengVIn &&
  cd PengVIn &&
  cargo run --release --locked -p pengvin -- gui
```

## Mods

Drop-in `.asi` mods (including ViceHook bundles) load from a folder you
choose on the launcher's **Mods** page. See
[ASI mods for PengVIn](docs/asi-mods.md) for the folder layout, the load
gate, hot reload, and what is supported. Mods are trusted native code
running with your privileges in the title's process — only load mods you
trust; the census gate checks that their imports resolve, it cannot
make arbitrary code safe.

Native Linux mods are `.so` libraries in the same folder.
[`mods/sdk`](mods/sdk) builds them from C++, ports of existing C++ mods
included.

The Mods page shows a mod's README, with the PNG and JPEG pictures beside it:
`README.md` in a package's folder or in the mod's data folder
(`.data/<name>/`), or `<name>.md` beside the library.

The install adds [Kerosene](mods/kerosene/README.md), a trainer menu that
F4 opens, switched off. Turn it on in the launcher's Mods page.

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