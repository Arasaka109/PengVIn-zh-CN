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

Windows is not and will not be supported. Nvidia support will come later.


## Requirements

- Linux with an AVX2-capable CPU.
- AMD, RDNA 2, 3 or 4. Currently mostly optimized for RDNA4.
- Git, [Rustup](https://rustup.rs), a C compiler and glslang.
- Radicle.

## Install

PengVIn's releases are signed by its maintainer and shared over [Radicle](https://radicle.dev). The installer and the launcher's updates fetch them from there, so you need Radicle even with a Git clone.

Install Radicle:

```sh
curl -sSfL https://radicle.dev/install | sh
```

In a new terminal, create your Radicle identity and start its node:

```sh
rad auth
rad node start
```

Then install PengVIn. It builds from source, which takes a while, then opens; from then on it is in your application menu.

```sh
PATH="$HOME/.radicle/bin:$PATH" rad node connect --timeout 4s z6MkoD4tKh4U8QKLQi5c91QMrAPJNVKsXEmfXEWHnZN5YenP@hkm0b4ywrts.sn.mynetname.net:8776 || :
PATH="$HOME/.radicle/bin:$PATH" rad clone --seed z6MkoD4tKh4U8QKLQi5c91QMrAPJNVKsXEmfXEWHnZN5YenP --scope followed --timeout 90s --signed-refs-feature-level parent rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b PengVIn &&
  ./PengVIn/install.sh
```

## DLSSNR-AMD

PengVIn can run DLSSNR-AMD neural rendering on an AMD RDNA 4 GPU with RADV. It runs on the SDR scene after upscaling, before the title's separate UI and the PengVIn overlay are blended. Use SDR output and leave frame generation off. The first activation builds the network in the background.

Install it with your own `nvngx_dlssnr.dll` (310.9.16 or 310.8.0), or a ZIP containing that DLL. Setup builds the native Vulkan adapter, verifies the release files, and extracts the model weights without loading the DLL. It needs a C++ compiler, Vulkan headers and loader development files, and Python 3.

```sh
pengvin setup --dlssnr-model /path/to/nvngx_dlssnr.dll
pengvin run --set display.neural_rendering=true
```

The 310.9.16 DLL supplies the faster `CC_SMALL_FP8` model. PengVIn uses `CC_SILVER_AARDWOLD` when only the 310.8.0 model is installed. See the [DLSSNR-AMD release](https://gitlab.com/mochizuki0323/DLSSNR-AMD/-/releases/v0.1.1-alpha-hotfix) for model and driver details.

## Credits

- 2SHY
- AnitaNothahit
- Arisechikun
- Boobaloo
- Cadyx
- cbd
- cerealfordinner
- Class
- ClosetPie
- Communist Austin Ayers
- d@wgson
- Dazd
- deadkid14
- Dot
- ę
- eryk (larp)
- Exo
- FLOPPY
- Florens
- Freaknd
- Fufunatorious
- goldfishdev
- Hellbound
- HeroOfOlympus
- Hufflez
- igotinfected
- Keldix
- Kroete
- ligmaballs
- lobomfz
- LOCKhart
- luke was here :)
- Noranumi
- owlw
- P@bc
- post
- Raptorbk45
- Rollins
- sandhu-s
- Semog
- SenNerd
- Smimo
- tav5c
- umceko
- v.v
- Valak
- VC12
- volcie
- zocram

## Extra credits

my beautiful wife