# Skin Studio

An osu! followpoint animation studio with a live gameplay preview, alongside an in-progress skin editor. Right now the followpoint animator is the main, most complete part of the tool; the broader skin editor (image filters, restoration, artifact scanner, `skin.ini`, and element creator) is functional and actively growing toward a full osu! skin suite.

## What it does

- **Followpoint animator**: effect presets, drawn shapes or your own PNG, timing, keyframe motion and color, outline, shadow, and debanding. Export as `followpoint-N.png` (`@2x` and `1x`), import an existing set, and browse your save history.
- **Motion editor and animation preview**: docked under the viewport with a curve editor and keyframes view for every property, with multi-select, box select, snapping, axis lock, an easing picker, a scrubbable playhead synced to the pixel-snapped (`50%` to `800%`) animation card, copy/paste, undo/redo, and zoom/pan.
- **Live gameplay preview**: a custom renderer ported from osu!lazer's source, running Argon Pro or any skin (including skins stored inside osu!lazer, with 2014 osu! Legacy fallbacks read from your local osu!lazer install when elements are unskinned). Plays random maps from your osu!lazer library, stable's `Songs` folder, or any `.osu`/`.osz`/`.olz`, with beatmap backgrounds (dim and GPU blur), HUD and judgement previews, stereo-panned hitsounds, 4K screenshots, numeric map filtering, and live Difficulty / Mods controls (CS, AR, HR, Hidden).
- **Skin editor**: open a skin folder, `.osk`, osu!lazer skin, or standalone PNG. Apply a non-destructive 32-bit float filter stack with per-filter toggles, undo/redo, carry-over edits, filter presets, batch apply, full-skin `@2x`/`1x` scaling, and live in-game preview of unsaved image and `skin.ini` edits.
  - **Geometry & color**: ringing-free resize (smooth, crisp, or pixels; shrinking always area-averages), flip, rotate, crop, trim, expand border, color adjustments, tint, opacity, invert, blur, and halo-free sharpen.
  - **Restoration filters**: deband with four methods (Relax, Curve, Rebuild, and Smooth) that rebuild the gradient the bands were rounded from while keeping real edges sharp, followed by optional grain in the style of vs-jetpack's Grainer (Gaussian, Poisson, or blue noise, with grain size and luma scaling); `dehalo_alpha` and `fine_dehalo`; NL-means and bilateral denoise; and edge-directed anti-aliasing.
  - **Inspection & saving**: before/after compare, comparison with the first original, a `Boost` view that brings out faint alpha and banding, a frame navigator for animations, 8-bit PNG output dithered for how osu! draws the picture, automatic backups of originals with restore, and `.osk` packing.
- **Sounds editor**: inspect and edit every WAV, OGG, and MP3 in the open skin with an anti-aliased stereo waveform viewer, interactive 6-band parametric EQ, varispeed and length-preserving pitch shifting, dynamics and tail shaping, layer mixing, exact sample-accurate trimming/cutting, batch leading-silence trim, undo/redo, and 16-bit WAV export with backups.
- **Skin mixer**: bring individual elements, fonts, colors, or hitsounds from another skin into the open skin, or assemble a new skin from parts.
- **Skin scanner**: scans every picture for banding, haloing, flat-region noise, and downscale ringing, and checks the skin as a whole: the `skin.ini` version, `@2x` and `1x` pairs, file sizes, animation frames, and which standard elements are missing.
- **Element creator**: builds standard osu! gameplay pieces from layers (shapes, text, and pictures) in 32-bit float, with 28 templates covering hit circles, slider ends, approach circles, cursors, combo numbers, judgements, spinner parts, and more. Preview in game shows the piece in the live preview before you save it.
- **`skin.ini` editor**: edit metadata, combo colors, font prefixes, and behavior flags while preserving existing formatting and untouched sections (such as `[Mania]`).

## Planned

The skin editor is still incomplete and being built out alongside the followpoint animator. Planned next:

- Expanding the element creator to the remaining pieces (mod icons, score digits, and animated sequences)
- More testing on real Linux desktops (the Linux build has mostly been tested under WSL so far)

## Download

Windows and Linux builds are on the [releases page](../../releases).

## Checking the renderer against osu!lazer

The preview is Skin Studio's own renderer, written from osu!lazer's source so that it looks and moves like the game. To check it,
`dev/lazer-reference` is a small program built on the osu!lazer packages that plays a map with lazer's own renderer, and
`dev/compare.py` renders the same map, skin and times with both and puts the frames side by side (Windows only, development only;
it is not part of the release). `dotnet publish dev/lazer-reference -c Release` builds it.

## Build

    cargo build --release -p studio

The executable ends up in `target/release/`. For day-to-day use there is one more folder: `dist/` (not in git) holds the latest build as `skin-studio.exe` with its icon. `dev/host/` (not in git) is the built osu!lazer reference host that `dev/compare.py` uses.

On Linux you also need development packages for ALSA, fontconfig, xkbcommon, wayland/X11 and Vulkan or GL. On Debian/Ubuntu:

    sudo apt install build-essential pkg-config libasound2-dev libfontconfig1-dev libxkbcommon-dev libxkbcommon-x11-dev \
      libwayland-dev libx11-dev libxcb1-dev libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev libvulkan-dev

## License

MIT, see `LICENSE`. Parts are ported from osu!lazer (also MIT), see `NOTICE.md`. Not affiliated with or endorsed by ppy.
