//! Builds a small Bayer DNG from known colors and checks they come back.
//! This covers black/white level, white balance, color matrix, CFA order and
//! orientation without needing a camera file in the repository.

use std::path::{Path, PathBuf};
use tune_io::raw;

const W: usize = 256;
const H: usize = 192;
const BLACK: f32 = 512.0;
const WHITE: f32 = 15000.0;
const NEUTRAL: [f32; 3] = [0.5, 1.0, 0.625];

// Linear sRGB patches, left to right / top to bottom.
const PATCHES: [[f32; 3]; 4] = [
    [0.18, 0.18, 0.18],
    [0.50, 0.20, 0.10],
    [0.10, 0.35, 0.15],
    [0.10, 0.15, 0.45],
];

fn patch(x: usize, y: usize) -> [f32; 3] {
    PATCHES[(y >= H / 2) as usize * 2 + (x >= W / 2) as usize]
}

fn write_dng(path: &Path, orientation: u16) {
    write_dng_with(path, orientation, patch);
}

fn write_dng_with(path: &Path, orientation: u16, patch: impl Fn(usize, usize) -> [f32; 3]) {
    let mut pixels = Vec::with_capacity(W * H * 2);
    for y in 0..H {
        for x in 0..W {
            let ch = [[0, 1], [1, 2]][y % 2][x % 2]; // RGGB
            let v = BLACK + patch(x, y)[ch] * NEUTRAL[ch] * (WHITE - BLACK);
            pixels.extend((v.round() as u16).to_le_bytes());
        }
    }
    let short = |v: &[u16]| (3u16, v.len(), v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>());
    let long = |v: u32| (4u16, 1, v.to_le_bytes().to_vec());
    let ascii = |s: &str| (2u16, s.len() + 1, [s.as_bytes(), &[0]].concat());
    let bytes = |v: &[u8]| (1u16, v.len(), v.to_vec());
    let ratio = |ty: u16, v: &[f32]| {
        let data = v
            .iter()
            .flat_map(|x| [(x * 1e6).round() as i32, 1_000_000])
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<u8>>();
        (ty, v.len(), data)
    };
    // XYZ (D65) -> linear sRGB: a "camera" whose native color is sRGB.
    let matrix = [
        3.2404542, -1.5371385, -0.4985314, -0.969266, 1.8760108, 0.041556, 0.0556434, -0.2040259, 1.0572252,
    ];
    let data_start = 8u32;
    let mut tags = vec![
        (254u16, long(0)),
        (256, long(W as u32)),
        (257, long(H as u32)),
        (258, short(&[16])),
        (259, short(&[1])),
        (262, short(&[32803])),
        (271, ascii("Synthetic")),
        (272, ascii("TestCam")),
        (273, long(data_start)),
        (274, short(&[orientation])),
        (277, short(&[1])),
        (278, long(H as u32)),
        (279, long(pixels.len() as u32)),
        (33421, short(&[2, 2])),
        (33422, bytes(&[0, 1, 1, 2])),
        (50706, bytes(&[1, 4, 0, 0])),
        (50708, ascii("Synthetic TestCam")),
        (50714, short(&[BLACK as u16])),
        (50717, short(&[WHITE as u16])),
        (50721, ratio(10, &matrix)),
        (50728, ratio(5, &NEUTRAL)),
        (50778, short(&[21])), // D65
    ];
    tags.sort_by_key(|t| t.0);

    let ifd = data_start + pixels.len() as u32;
    let mut extra_at = ifd + 2 + 12 * tags.len() as u32 + 4;
    let mut dir = (tags.len() as u16).to_le_bytes().to_vec();
    let mut extra = Vec::new();
    for (id, (ty, count, mut data)) in tags {
        dir.extend(id.to_le_bytes());
        dir.extend(ty.to_le_bytes());
        dir.extend((count as u32).to_le_bytes());
        if data.len() <= 4 {
            data.resize(4, 0);
            dir.extend(data);
        } else {
            dir.extend(extra_at.to_le_bytes());
            data.resize(data.len().next_multiple_of(2), 0);
            extra_at += data.len() as u32;
            extra.extend(data);
        }
    }
    dir.extend([0; 4]);
    let header = [b"II".as_slice(), &42u16.to_le_bytes(), &ifd.to_le_bytes()].concat();
    std::fs::write(path, [header, pixels, dir, extra].concat()).unwrap();
}

fn temp(name: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(name)
}

fn assert_patch(img: &image::Rgb32FImage, x: u32, y: u32, want: [f32; 3]) {
    let got = img.get_pixel(x, y).0;
    for c in 0..3 {
        assert!((got[c] - want[c]).abs() < 0.005, "at {x},{y}: got {got:?}, want {want:?}");
    }
}

#[test]
fn known_colors_survive_development() {
    let path = temp("upright.dng");
    write_dng(&path, 1);
    assert!(raw::is_raw(&path));
    let photo = raw::load(&path).unwrap();
    assert_eq!(photo.linear.dimensions(), (W as u32, H as u32));
    assert_patch(&photo.linear, 64, 48, PATCHES[0]);
    assert_patch(&photo.linear, 192, 48, PATCHES[1]);
    assert_patch(&photo.linear, 64, 144, PATCHES[2]);
    assert_patch(&photo.linear, 192, 144, PATCHES[3]);
}

#[test]
fn blown_highlights_stay_white() {
    let path = temp("blown.dng");
    // Every sensor channel at its maximum, as in an overexposed sky.
    write_dng_with(&path, 1, |_, _| [1.0 / NEUTRAL[0], 1.0, 1.0 / NEUTRAL[2]]);
    let photo = raw::load(&path).unwrap();
    assert_patch(&photo.linear, 100, 100, [1.0; 3]);
}

#[test]
fn portrait_orientation_is_applied() {
    let path = temp("rotated.dng");
    write_dng(&path, 6); // rotate 90 degrees clockwise to view
    let photo = raw::load(&path).unwrap();
    assert_eq!(photo.linear.dimensions(), (H as u32, W as u32));
    assert_patch(&photo.linear, 144, 64, PATCHES[0]); // top-left moves to top-right
    assert_patch(&photo.linear, 48, 64, PATCHES[2]);
}

#[test]
fn broken_file_is_an_error_not_a_crash() {
    let path = temp("broken.cr3");
    std::fs::write(&path, b"this is not a raw file").unwrap();
    assert!(raw::load(&path).is_err());
}
