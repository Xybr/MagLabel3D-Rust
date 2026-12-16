# MagLabel 3D (Rust)

A native desktop version of MagLabel 3D, the parametric embedded-magnet label generator, for
Windows, macOS and Linux. It is a port of the Electron app (`Xybr/MagLabel3D`) to Rust, with
the same controls and the same exports, and no browser engine inside.

**Web app:** use it in your browser, no install needed, at
[themitch22.github.io/mitch3d.github.io/maglabel3d](https://themitch22.github.io/mitch3d.github.io/maglabel3d).

## Credits

MagLabel 3D is co-authored by Mitch 3D.

## License

MagLabel 3D is released under the [MIT License](LICENSE).

The bundled label fonts keep their own licences: 15 are under the SIL Open Font License 1.1
and Ubuntu is under the Ubuntu Font Licence 1.0. See [`assets/fonts/`](assets/fonts/README.md).
The Rust libraries built into the app are listed with their licences in
[`THIRD-PARTY-LICENSES.txt`](THIRD-PARTY-LICENSES.txt) (mostly MIT and Apache-2.0), generated
from `Cargo.lock` by [cargo-about](https://github.com/EmbarkStudios/cargo-about). After changing
dependencies, regenerate it with
`cargo about generate --frozen --fail -o THIRD-PARTY-LICENSES.txt about.hbs`; CI fails while it
is out of date.

The app carries all of these texts: click **Licences** next to the version number, or run
`maglabel3d --licenses`. The release packages also include them as files.

## What it does

- Text on a rounded plate, in 16 bundled label fonts or your own `.ttf` / `.otf` / `.woff`.
- Raised text (for filament swaps or multi-colour) or flush inlay text.
- Italic slant, optionally slanting the plate and rim too (parallelogram label).
- Rim, padding, corner radius and plate thickness.
- Magnets: round discs or rectangular blocks; embedded (pause and drop in), press-fit or
  glued from the back; automatic or manual count.
- Accent face layer: a thin top layer in a third colour, hidden on the sides.
- Pause guide for the slicer, for AMS / multi-material printers or manual swaps.
- 3D preview with 3D / Top / Front / Bottom views, perspective or isometric projection,
  x-ray, wireframe, Z-slice and ghost magnets.
- Exports a multi-colour `.3mf` (one coloured part per filament), a combined `.stl`, or
  one `.stl` per part. Every export is checked to be watertight and manifold.

## Layout

| Path | What it is |
|---|---|
| `src/params.rs` | Every setting, its default and the magnet tolerance presets. |
| `src/font.rs` | Font loading (TTF/OTF/WOFF), glyph outlines and kerning, laid out like opentype.js. |
| `src/poly2d.rs` | 2D outlines: rounded rectangles, unions and offsets (Clipper2), triangulation and extrusion. |
| `src/csg.rs` | 3D subtraction (boolmesh, a pure-Rust Manifold-style boolean kernel). |
| `src/geometry.rs` | Builds the label: plate, rim, text, face layer, magnet pockets. |
| `src/export.rs` | `.3mf` and `.stl` writers. |
| `src/guide.rs`, `src/readouts.rs` | The pause guide and the numbers shown in the app. |
| `src/app.rs` | The window: sidebar, viewport and toolbars (egui). |
| `src/render.rs`, `src/shader.wgsl`, `src/camera.rs` | The 3D preview (wgpu). |
| `src/worker.rs` | Rebuilds the model on a background thread while you edit. |
| `assets/` | The 16 label fonts with their licences, and the app icon (`cargo run --release --example make_icons` regenerates the `.ico` / `.icns`). |
| `tests/reference.rs` | Checks the exports against output recorded from the Electron app. |
| `tools/electron-reference/` | The Electron script that records that output. |
| `packaging/` | The macOS `Info.plist` and the Linux `.desktop` file used by CI. |
| `about.toml`, `about.hbs` | cargo-about settings and template for `THIRD-PARTY-LICENSES.txt`. |

Keep this project out of OneDrive / iCloud: `target/` is large and platform-specific.

## Commands

Install Rust from [rustup.rs](https://rustup.rs), then:

```
cargo run --release          # run the app
cargo test --release         # all tests, including the comparison with the Electron app
cargo build --release        # the app is target/release/maglabel3d(.exe)
```

The app also works without a window, for scripts:

```
maglabel3d --export params.json out    # writes out.3mf, out.stl and out.json (read-outs)
```

`params.json` holds any settings to change from the defaults, with the same names the
Electron app uses, for example `{"text": "M3 × 12mm", "fontIndex": 2, "enableFaceLayer": true}`.
The command fails if the model is not watertight.

On Linux, building needs the usual windowing headers:
`sudo apt install libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev`.

## Matching the Electron app

`tests/reference/electron.json` was recorded by driving the real Electron app through 32
configurations (`tests/reference/configs.json`): every font, raised and flush text, italic
and slanted plates, every magnet mount, face layers, rims, multi-line text and manual magnet
counts. `cargo test --release` rebuilds each one and checks that the read-outs match exactly,
the bounding box of every part is within 0.02 mm, volumes are within 0.5 % and surface areas
within 1 %, and the 3MF has the same parts, names and colours. Today the largest differences
are 0.0004 mm, 0.023 % and 0.012 %.

Triangle counts differ slightly (the default label is 4,048 triangles here and 4,056 in the
Electron app), because the two CSG kernels triangulate the same solid differently.

To re-record the reference, from the Electron repo:

```
./node_modules/.bin/electron ../MagLabel3D-Rust/tools/electron-reference/reference.cjs
```

One configuration is skipped: Bebas Neue with the text "AVATAR Wy To 42" fails in the
Electron app with a geometry error (the inner counter of the "4" touches its outer outline).
This version builds it watertight: only when a glyph's outline would leave open edges, it is
shrunk by a few hundredths of a millimetre.

## No GPU

The preview uses wgpu (Direct3D 12, Metal, Vulkan or OpenGL). If no graphics adapter can be
used, for example a blocklisted Linux driver, the app opens with OpenGL and no 3D preview:
everything else still works, including the exports, and the viewport shows why the preview
couldn't start. On Windows the app first retries with Direct3D 12 alone, which falls back to
WARP, Windows' software renderer, when the GPU driver has no Direct3D 12.

In Windows in a Parallels virtual machine (Apple silicon), the preview runs on Parallels'
OpenGL driver. That driver silently drops draws whose shader samples a depth texture at an
explicit mip level, so the preview shader avoids that form.

If the preview looks wrong on some driver, `MAGLABEL_DEBUG=selftest` prints a few pixels of
the preview image, and further switches turn parts of it off (see `src/render.rs`).

The app prints the graphics adapter it uses at startup (run it from a terminal to see it). Under
WSL, Linux has no Vulkan driver for the Windows GPU, so the preview runs on llvmpipe, Mesa's
CPU renderer: it works, just more slowly, and the `MESA` / `TU` / `ZINK` warnings it prints
while looking for a GPU are harmless. `WGPU_BACKEND=gl` or `WGPU_BACKEND=vulkan` picks the
graphics API, and `MAGLABEL_ADAPTER=<part of its name>` the adapter: for example
`MAGLABEL_ADAPTER="Basic Render"` for WARP, or `llvmpipe` on Linux.

## Builds for all three platforms

`.github/workflows/build.yml` tests and builds on GitHub Actions for every push to `main` and
every pull request: a portable Windows `.exe`, macOS `.dmg` files for Apple silicon and Intel,
and a Linux `.deb` and `.tar.gz`. Download them from the run's artifacts. Push a `v*` tag to
get a draft release with all of them attached.

Builds are unsigned: Windows SmartScreen shows "unknown publisher" (More info → Run anyway)
and macOS needs right-click → Open the first time (or
`xattr -cr "/Applications/MagLabel 3D.app"`).
