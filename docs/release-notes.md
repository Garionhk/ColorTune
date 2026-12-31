Give your photo the colors of a photo you love. This is the first release.

- Opens JPG, PNG, TIFF and camera RAW files
- Matches background, clothes and skin to the main colors of one style photo
- Skin mask you can see and correct by hand; hair keeps its natural color
- Before/after view, exposure and contrast
- Saves JPG, PNG, TIFF, DNG and `.cube` LUTs

## Which file do I need?

| System | File |
|---|---|
| macOS | `ColorTune-macOS.zip` |
| Windows | `ColorTune-Windows-x64.zip` |
| Linux | `ColorTune-Linux-x64.tar.gz` |

The programs are not signed with a paid developer certificate, so your computer warns you the first time:

- **macOS 14 or newer** (Intel and Apple chips): unzip, try to open Color Tune once, then go to System Settings,
  Privacy & Security, and click **Open Anyway**.
- **Windows** (64-bit): unzip and open `Color Tune.exe`. If a blue window appears, click **More info**, then
  **Run anyway**.
- **Linux** (64-bit Intel/AMD): unpack and run `./color-tune` in the new folder.

## Good to know

- On Windows and Linux, faces and people are not found automatically. Mark skin with **Edit skin mask**.
- The Windows and Linux versions pass the automatic tests, but nobody has tried them by hand yet. Please report problems
  under Issues.
- RAW files have only been tested with the Canon R5 Mark II.

RAW decoding uses [rawler](https://crates.io/crates/rawler) (LGPL-2.1). The full source code is in this repository.
