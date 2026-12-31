# Photo / Video Color Tune: plan

Phase 1 is photos (including camera RAW). Phase 2 is video. Language: Rust.

## 1. Is one reference photo enough?

**Yes, for transferring the overall tone. No, for recovering the exact original grade.**

Tested with 10 stills from `Color Sample`, each used alone, on 4 target images
(3 photos/landscapes and 1 abstract wallpaper). See `docs/feasibility-mkl.jpg`: left column is
the reference, the rest are results. No RAW files and no photos of people were used as targets.

| Test | Result |
|---|---|
| Palette distance to the reference (lower is closer) | 20.1 before. Reinhard 5.8, **MKL 4.5**, my custom tone-curve method 6.3 |
| Error from storing the grade as a 33-point LUT | At most 0.4 dE, about 0.02 for MKL: not visible |
| Recover a known hidden grade, similar scene | MKL is 8-10 dE away from the true result; closer than not grading for all 4 grades |
| Recover a known hidden grade, unrelated scene | MKL is 26-43 dE away; for all 4 grades, worse than not grading |
| Shift of two standard skin colors at full strength | 19-55 dE: large, so skin needs protection |

(Corrected: the first version of this table came from a prototype with a wrong number in its Oklab matrix.)

What this means:

- One photo does not say whether a wall is green because of the grade or because it is painted green.
  The tool copies the *result*, including scene color.
- References with one strong color (orange desert, pink hall) tint everything at full strength.
- Scenes with similar light and content match best.
- Light direction, set design, grain, glow and vignette are not copied.

## 2. Decisions

| Topic | Decision | Why |
|---|---|---|
| Reference | One photo = one look. Never averaged across the folder | References are unrelated |
| Default method | MKL; Reinhard as the alternative | MKL was closest or tied for 9 of 10 references |
| 60-30-10 | Show the palette as a report; do not force proportions | Proportions come from the scene content, not the grade |
| Region masks / per-region histograms (Chinese guide) | Left out | Position masks cannot go in a LUT, and hard regions risk visible seams |
| RAW decoding | `rawler` 0.8, behind our own interface | Pure Rust; its list includes the Canon R5 II (RAW and C-RAW) |
| RAW fallback | LibRaw, only if a camera you need fails | Adds a C++ dependency |
| Color management | Read embedded ICC profiles | All 47 samples carry a monitor profile; ignoring it shifts the color |
| Interface | Command line first, then a small desktop window (`egui`) | Sliders matter, but the color engine must be right first |

RAW notes:

- "Many formats" means CR2/CR3, NEF, ARW, RAF, DNG and others on rawler's list. Support is per camera
  *and* compression mode. Nikon High Efficiency NEF is a known risk to check.
- `rawler` is LGPL-2.1. Fine for personal use; check the obligations before distributing a closed-source app.
- Status: `tune raw-check` opens 4 of 4 Canon R5 Mark II C-RAW files. Average color difference from the camera
  JPG is 2.5-4.3 (CIE76 delta E, measured on small copies), about 3-4 s per photo. No other camera has been tested.
- Known gaps: no lens correction yet (darker corners than the camera JPG); skin slightly more yellow than the
  camera JPG in the one portrait tested.
- Brightness and contrast follow the JPG embedded in the RAW file. Files without one get no tone curve and look dark.

## 3. Phase 1 pipeline

1. **Load**: JPG/PNG/TIFF with ICC and orientation, or RAW.
2. **Develop RAW** to a neutral image: black level, white balance, demosaic, camera matrix, base tone curve.
   The match needs a normal-looking picture, not flat sensor data.
3. **Analyze** target and reference: average small blocks, keep blown and black areas, optional crop to skip text or borders.
4. **Fit** the MKL transform. `--method full` adds a per-channel curve that also matches shadows and highlights.
5. **Control**: strength, keep original brightness, protect skin, protect neutrals, saturation limit.
6. **Apply** in floating point and handle out-of-range colors softly instead of hard clipping.
7. **Export**: 16-bit TIFF, JPG, preview sheet, `.cube` LUT (33 or 65), and a saved look file.

Original photos are never overwritten. The `.cube` assumes a normal sRGB/Rec.709 picture as input;
it will not be correct directly on RAW or log footage. A saved LUT is fitted to one target photo;
reusing it on very different photos needs a re-fit, so the look file keeps the reference statistics.

## 4. Structure

```
crates/
  tune-core/   color spaces, statistics, MKL/Reinhard, controls, LUT  (no file access)
  tune-io/     JPG/PNG/TIFF, ICC, RAW decode and develop, .cube
  tune-cli/    command line
  tune-app/    desktop window (last milestone)
```

Phase 2 reuses `tune-core` unchanged.

## 5. Milestones

| # | Build | Done when |
|---|---|---|
| M1 | RAW check | Your own RAW files open and look close to the camera JPG |
| M2 | Image loading and `.cube` | An identity LUT changes nothing; channel order confirmed in ffmpeg |
| M3 | Matching engine | Rust results agree with `docs/feasibility_test.py` on the same inputs |
| M4 | Controls | Portraits look natural to you with skin protection on |
| M5 | Full command line and batch | One command grades a folder of RAW files |
| M6 | Desktop window | Pick a reference, drag sliders, see the result live, export |

Status: M1 done for the Canon R5 Mark II. M2 and M3 done: `tune match` grades RAW, JPG, PNG and TIFF, reads color
profiles and writes `.cube`. The Rust MKL result agrees with an independent NumPy/SciPy calculation to within 0.01 of
255 for in-range colors, and ffmpeg reads the LUT correctly (average error under 0.1 of 255, up to 15 on isolated
pixels). M4 is started: strength, skin protection and keep-brightness work; neutral protection, saturation limit
and reference crop do not exist yet. M5: folders work; the saved look file does not exist yet.

M6: done. `build-mac.sh` makes `Color Tune.app`: choose a photo, click a style, adjust, compare before and after,
zoom up to 400% (sharp, from the full-size photo), and save. Colors follow the EasyAI scheme.
- Matching (the "60-30-10" switch, on by default): the photo is cut into parts (background, clothes, hair, skin, sky,
  building) with the Mac's own offline person and object finder plus color. The style is reduced to 5 major colors, each
  with its own shadow-to-highlight range. The largest part takes the style's main color; the others take the remaining
  colors by brightness, size and place. Light parts stay lighter than dark ones, and a scene cannot turn from day to
  night. Hair keeps its color. Switched off, the app copies the overall mood (MKL) as before.
- Each style is described by four profiles (`tune profile <photo>` prints them; the hold view shows them):
  skin; palette without skin, where main, second and accent are found per style by amount and difference, not fixed
  shares; light (shadows, middle, highlights); and separation (skin minus surroundings). Pale styles count small color
  differences more, so teal in front of blue-gray is its own color. Skin moves a little to stand apart from the graded
  surroundings as in the style, within natural skin colors. Small colorful things (a red car) mostly keep their color.
- Skin mask: only what is in it takes the style's skin color. Can be switched off (skin then takes a style color like any
  other part). The Show mask button lays it over the result in blue.
- Hair is never graded, also where the skin mask was wiped off it. Only the light of the old background on its edges is taken out.
- Edit skin mask: brushes Add skin and Remove on the photo or the style photo; Keep color (like hair) and Style color for
  clothes that were sorted wrongly. With undo. The skin color is measured again. Kept until the app is closed, not saved.
- In the mask editor two fingers move the picture; Shift with two fingers up or down zooms. Pinching does nothing there.
- Hair is what hangs down from the top of the head, so shoulders beside the chin are clothes even in the same gray.
- Exposure (-2 to +2 stops) and contrast: last step, so they act in full at any strength.
- Second and accent colors: a slider for how strongly the other parts follow the style.
- Comparing: press and hold on the photo, hold the space bar, or hold "Hold to see the style" to see the style in place
  of the photo, with the 5 major colors of both.
- LUTs know colors but not places, so they are less exact than a saved photo.
- Known limits: shadows on clothes can take another part's color as a thin edge; photos with one even gray have few
  parts to color.
- Skin: measured from faces (the Mac's own face finder, offline) in the photo and the style. Skin takes the style's
  skin color; brightness moves only a little. No face in the style: skin keeps its own color. Finding
  faces, people and objects is Mac-only, so a Windows version needs another one.
- Saving: JPG (8-bit), PNG and TIFF (8 or 16-bit), DNG (16-bit, finished picture, not sensor data), each in sRGB or
  Adobe RGB. Colors outside sRGB are kept from RAW to file. LUTs are sRGB only.
- Not done: grading several photos at once in the window, undo, Chinese interface, a Windows build (untested).

## 6. Phase 2 (later)

Sample frames, fit one LUT per shot so color does not flicker, convert log footage first
(C-Log2/C-Log3), render with ffmpeg and keep the audio.

## 7. Needed from you

- 3-5 RAW files from each camera you use, with the matching camera JPG if you have it. Include some portraits.
