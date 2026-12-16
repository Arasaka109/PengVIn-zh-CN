# HUD image formats

These images capture the production CPU HUD renderer with identical file and memory image draws. Red squares are successfully decoded 2x2 red fixtures; dark squares are the background left when loading fails. The GIF fixture has a red first frame and a blue second frame; the static image API displays the first frame.

- **Before:** the `main` decoder features (`png`, `jpeg`). BMP already works because `pengvin-win32` enables it through Cargo feature unification; GIF and WebP do not load.
- **After:** the HUD renderer explicitly enables `png`, `jpeg`, `bmp`, `gif`, and `webp`. All five formats load through both paths.

Captured with a temporary harness calling `Images` and `render_list` in `hud::overlay`, using independently encoded fixtures. These are renderer captures, not screenshots from a live title run.

![Before](before.png)

![After](after.png)
