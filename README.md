# Color Tune

Give your photo the colors of a photo you love.

![Color Tune: a blue lake on the left takes the warm colors of a sunset style on the right](docs/screenshot.png)

<sub>The pictures in this screenshot are drawn demo landscapes.</sub>

Color Tune is a desktop app, written in Rust, that matches the colors of your photo to **one** reference photo: a film
still, or the work of a photographer you admire. It is made for beginner photographers, so there are no curves or color
wheels to learn. Pick a photo, click a style, save.

Everything runs on your own computer, and your original photo is never changed.

## What it does

- **Opens** JPG, PNG, TIFF and camera RAW files.
- **Matches part by part.** The photo is divided into background, clothes, hair and skin. The largest part takes the
  style's main color, and the others take its second and accent colors (the 60-30-10 idea). You can switch this off to
  copy the overall mood instead.
- **Treats skin on its own.** Skin takes the skin color of the style photo, and hair keeps its natural color. You can
  see the skin mask on the result and correct it with a brush.
- **Compares** before and after with a divider, and shows the style photo in place with its five major colors.
- **Adjusts** strength, skin, brightness, exposure, contrast and accent colors.
- **Saves** JPG, PNG, TIFF or DNG, in sRGB or Adobe RGB, with 8 or 16 bits (JPG is always 8, DNG always 16).
- **Exports a `.cube` LUT** for DaVinci Resolve, Premiere or Final Cut.

## Download

Get the newest version from the [Releases page](https://github.com/Garionhk/ColorTune/releases).
The programs are not signed with a paid developer certificate, so your computer warns you the first time:

- **macOS 14 or newer** (Intel and Apple chips): unzip, try to open Color Tune once, then go to System Settings,
  Privacy & Security, and click **Open Anyway**.
- **Windows** (64-bit): unzip and open `Color Tune.exe`. If a blue window appears, click **More info**, then
  **Run anyway**.
- **Linux** (64-bit Intel/AMD): unpack and run `./color-tune` in the new folder.

## Supported systems

| System | Status |
|---|---|
| macOS | Developed and tested here |
| Windows, Linux | Built and tested automatically on GitHub, not yet tried by hand. Faces and people are not found automatically: paint skin with **Edit skin mask** |

RAW files are read with [rawler](https://crates.io/crates/rawler), which supports many cameras. Only Canon R5 Mark II
files have been tested so far.

## Build it

You need a recent stable [Rust](https://rustup.rs) and, on a Mac, Apple's command line tools (`xcode-select --install`).

```bash
git clone https://github.com/Garionhk/ColorTune.git
cd ColorTune
./build-mac.sh
```

This makes `Color Tune.app` in the same folder. To run it without making an app:

```bash
cargo run --release -p tune-app
```

## Use it

1. Drop your photo on the window.
2. Click **Add style photo** or **Open style folder**, then click a style. No style photos are included.
3. Adjust if you like, then click **Save photo**.

Good to know:

- Hold the mouse button or the space bar on the photo to see the style.
- **Show mask** shows in blue what counts as skin. **Edit skin mask** lets you paint it.
- In the mask editor, two fingers move the picture. Hold Shift and slide two fingers up or down to zoom.

## Command line

The `tune` tool grades single photos or whole folders:

```bash
cargo run --release -p tune-cli -- match photo.CR3 --reference style.jpg --out graded --lut
```

Print the palette, light and skin color of a style photo:

```bash
cargo run --release -p tune-cli -- profile style.jpg
```

Add `--help` after `match` to see every option.

## Limits

- One photo shows a result, not how it was made. Scenes with similar light and content match best.
- Light direction, grain, glow and vignettes are not copied.
- A LUT knows colors but not places, so it is less exact than the saved photo. It expects normal sRGB / Rec.709
  pictures, not RAW or log footage.
- Painted masks are kept only until you close the app.
- No lens correction for RAW files yet.

## Code

| Folder | Contents |
|---|---|
| `crates/tune-core` | Color math, matching, masks and LUTs, without file access |
| `crates/tune-io` | Reading and saving files, RAW, finding faces and people |
| `crates/tune-app` | The desktop window ([egui](https://github.com/emilk/egui)) |
| `crates/tune-cli` | The command line tool |

Run the tests with `cargo test --workspace`. Design notes are in [PLAN.md](PLAN.md). Video grading is planned next.

## License

Apache License 2.0, see [LICENSE](LICENSE). RAW decoding uses `rawler`, which is licensed under LGPL-2.1.
