//! Camera RAW -> neutral, display-ready sRGB.
//!
//! `rawler` does the decoding. Nothing outside this file depends on it, so it
//! can be swapped or given a fallback for individual cameras.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer, Rgb32FImage, RgbImage};
use rawler::decoders::RawDecodeParams;
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::imgop::xyz::Illuminant;
use rawler::rawsource::RawSource;
use rayon::prelude::*;
use tune_core::color::{delta_e, fit_widest, from_adobe, luma, srgb_decode, srgb_encode, SRGB_TO_XYZ};

#[derive(Debug, thiserror::Error)]
pub enum RawError {
    #[error("cannot decode: {0}")]
    Decode(String),
    #[error("the RAW decoder crashed on this file: {0}")]
    Crashed(String),
}

/// File endings of supported RAW files, without the dot.
pub fn extensions() -> Vec<&'static str> {
    rawler::decoders::supported_extensions()
        .iter()
        .copied()
        // rawler also lists plain TIFF, which is a normal picture to us.
        .filter(|e| !e.eq_ignore_ascii_case("tif") && !e.eq_ignore_ascii_case("tiff"))
        .collect()
}

pub struct RawPhoto {
    pub camera: String,
    /// Linear light, sRGB primaries, upright, nominally 0..1.
    pub linear: Rgb32FImage,
    /// The JPG the camera stored inside the RAW file, upright, if there is one.
    pub preview: Option<RgbImage>,
}

pub fn is_raw(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str());
    ext.is_some_and(|e| extensions().iter().any(|s| s.eq_ignore_ascii_case(e)))
}

pub fn load(path: &Path) -> Result<RawPhoto, RawError> {
    // rawler has `todo!()`/`panic!()` on some sensor layouts. One odd file must
    // not take down a whole batch.
    catch_unwind(AssertUnwindSafe(|| load_inner(path))).unwrap_or_else(|p| {
        let msg = p
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        Err(RawError::Crashed(msg))
    })
}

fn load_inner(path: &Path) -> Result<RawPhoto, RawError> {
    let err = |e: rawler::RawlerError| RawError::Decode(e.to_string());
    let source = RawSource::new(path).map_err(|e| RawError::Decode(e.to_string()))?;
    let decoder = rawler::get_decoder(&source).map_err(err)?;
    let params = RawDecodeParams::default();
    let mut raw = decoder.raw_image(&source, &params, false).map_err(err)?;

    // Scale white balance so green is 1; otherwise it would change exposure.
    let green = raw.wb_coeffs[1];
    if green.is_finite() && green > 0.0 {
        raw.wb_coeffs.iter_mut().for_each(|c| *c /= green);
    }

    use ProcessingStep::*;
    let mut steps = vec![Rescale, Demosaic, FujiRotate, CropActiveArea, CropDefault];
    let to_srgb = raw
        .color_matrix
        .get(&Illuminant::D65)
        .and_then(|m| camera_to_srgb(m));
    if to_srgb.is_none() {
        // Unusual camera: let rawler pick and adapt another matrix.
        steps.extend([WhiteBalance, Calibrate]);
    }
    let develop = |steps: &[ProcessingStep]| {
        RawDevelop::new_with(steps).develop_intermediate(&raw).map_err(err)
    };
    let mut developed = develop(&steps)?;
    if matches!(developed, Intermediate::FourColor(_)) {
        steps.extend([WhiteBalance, Calibrate]);
        developed = develop(&steps)?;
    } else if let (Intermediate::ThreeColor(pixels), Some(m)) = (&mut developed, to_srgb) {
        let wb = if raw.wb_coeffs[..3].iter().all(|c| c.is_finite() && *c > 0.0) {
            raw.wb_coeffs
        } else {
            [1.0; 4]
        };
        pixels.data.par_iter_mut().for_each(|px| {
            // Green saturates first. Without this limit, red and blue keep
            // rising past it and blown highlights turn pink.
            let c: [f32; 3] = std::array::from_fn(|i| (px[i] * wb[i]).min(1.0));
            *px = std::array::from_fn(|i| {
                // Negative means outside sRGB. Adobe RGB can hold many of these.
                m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2]
            });
        });
    }
    let dim = developed.dim();
    let samples: Vec<f32> = match developed {
        Intermediate::ThreeColor(p) => p.data.into_iter().flatten().collect(),
        Intermediate::Monochrome(p) => p.data.into_iter().flat_map(|v| [v; 3]).collect(),
        Intermediate::FourColor(_) => {
            return Err(RawError::Decode("unexpected four-color output".into()))
        }
    };
    let linear: Rgb32FImage = ImageBuffer::from_raw(dim.w as u32, dim.h as u32, samples)
        .ok_or_else(|| RawError::Decode("image size does not match its data".into()))?;

    // rawler leaves `raw.orientation` at Normal for several formats, CR3
    // included, so the EXIF value comes first.
    let exif = decoder.raw_metadata(&source, &params).map(|m| m.exif).ok();
    let orientation = exif
        .as_ref()
        .and_then(|e| e.orientation)
        .unwrap_or_else(|| raw.orientation.to_u16());
    // "Uncalibrated" is how cameras mark their JPGs as Adobe RGB.
    let adobe_rgb = exif.as_ref().and_then(|e| e.color_space) == Some(0xFFFF);
    let orientation = Orientation::from_exif(orientation as u8)
        .unwrap_or(Orientation::NoTransforms);
    let mut upright = DynamicImage::ImageRgb32F(linear);
    upright.apply_orientation(orientation);
    let linear = upright.into_rgb32f();

    // A missing or broken preview is not a reason to reject the photo.
    let preview = decoder
        .full_image(&source, &params)
        .ok()
        .flatten()
        .or_else(|| decoder.preview_image(&source, &params).ok().flatten())
        .map(|mut p| {
            let landscape = |w: u32, h: u32| w >= h;
            let quarter_turn = landscape(dim.w as u32, dim.h as u32)
                != landscape(linear.width(), linear.height());
            let already_upright = quarter_turn
                && landscape(p.width(), p.height()) == landscape(linear.width(), linear.height());
            if !already_upright {
                p.apply_orientation(orientation);
            }
            let mut p = p.into_rgb8();
            if adobe_rgb {
                adobe_to_srgb(&mut p);
            }
            p
        });

    Ok(RawPhoto {
        camera: format!("{} {}", raw.clean_make, raw.clean_model).trim().to_string(),
        linear,
        preview,
    })
}

impl RawPhoto {
    /// Neutral sRGB-encoded picture: the input for color matching. Strong
    /// colors may lie outside 0..1.
    ///
    /// Brightness and contrast follow the camera's own JPG when there is one.
    /// Cameras differ in how much they brighten RAW data, so no fixed curve
    /// suits all of them. Only lightness is taken from the JPG, not color.
    pub fn neutral(&self) -> Rgb32FImage {
        let curve = match &self.preview {
            Some(preview) => Curve::fit(&lightness(&self.linear), &lightness_rgb8(preview)),
            None => Curve::identity(),
        };
        let mut out = self.linear.clone();
        // Per channel, so bright areas fade to white as they do in a camera JPG.
        out.par_chunks_exact_mut(3).for_each(|px| {
            let c = [px[0], px[1], px[2]].map(|v| curve.at(srgb_encode(v.min(1.0))));
            px.copy_from_slice(&fit_widest(c));
        });
        out
    }
}

/// Monotonic tone curve on sRGB-encoded values.
struct Curve([f32; Curve::N]);

impl Curve {
    const N: usize = 65;

    fn identity() -> Self {
        Self(std::array::from_fn(|i| i as f32 / (Self::N - 1) as f32))
    }

    /// Maps the brightness distribution of `from` onto that of `to`. Both show
    /// the same scene, so matching ranks means matching the same areas.
    fn fit(from: &[f32], to: &[f32]) -> Self {
        if from.is_empty() || to.is_empty() {
            return Self::identity();
        }
        const Q: usize = 200;
        let quantile = |v: &[f32], i: usize| v[(v.len() - 1) * i / Q];
        let mut knots = vec![(0.0f32, 0.0f32)];
        for i in 1..Q {
            let (x, y) = (quantile(from, i), quantile(to, i));
            let last = knots[knots.len() - 1];
            if x > last.0 + 0.004 && x < 0.996 {
                knots.push((x, y.max(last.1)));
            }
        }
        knots.push((1.0, 1.0));

        let mut y = Self::identity().0.map(|x| {
            let i = knots.partition_point(|k| k.0 < x).clamp(1, knots.len() - 1);
            let (a, b) = (knots[i - 1], knots[i]);
            a.1 + (b.1 - a.1) * ((x - a.0) / (b.0 - a.0)).clamp(0.0, 1.0)
        });
        // Averaging neighbors keeps the curve monotonic and prevents banding.
        for _ in 0..3 {
            let p = y;
            for i in 1..Self::N - 1 {
                y[i] = 0.25 * p[i - 1] + 0.5 * p[i] + 0.25 * p[i + 1];
            }
        }
        Self(y)
    }

    fn at(&self, x: f32) -> f32 {
        let p = x.abs().min(1.0) * (Self::N - 1) as f32;
        let i = (p as usize).min(Self::N - 2);
        (self.0[i] + (self.0[i + 1] - self.0[i]) * (p - i as f32)).copysign(x)
    }
}

/// Sorted, encoded brightness of a sample of pixels.
fn lightness(img: &Rgb32FImage) -> Vec<f32> {
    sorted(
        img.pixels()
            .step_by(1 + img.len() / 900_000)
            .map(|p| srgb_encode(luma(p.0).clamp(0.0, 1.0))),
    )
}

fn lightness_rgb8(img: &RgbImage) -> Vec<f32> {
    sorted(
        img.pixels()
            .step_by(1 + img.len() / 900_000)
            .map(|p| srgb_encode(luma(p.0.map(|v| srgb_decode(v as f32 / 255.0))))),
    )
}

fn sorted(v: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut v: Vec<f32> = v.collect();
    v.sort_unstable_by(f32::total_cmp);
    v
}

/// Average visible color difference (CIE76 delta E) between two pictures of
/// the same scene. Compared small, so sharpness and lens correction, which
/// shift edges slightly, do not dominate. `None` if the shapes differ.
pub fn color_difference(a: &RgbImage, b: &RgbImage) -> Option<f32> {
    let ratio = |i: &RgbImage| i.width() as f32 / i.height() as f32;
    if (ratio(a) / ratio(b) - 1.0).abs() > 0.02 {
        return None;
    }
    let (w, h) = if a.width() > a.height() { (150, 100) } else { (100, 150) };
    let small = |i: &RgbImage| image::imageops::thumbnail(i, w, h);
    let (a, b) = (small(a), small(b));
    let sum: f32 = a
        .pixels()
        .zip(b.pixels())
        .map(|(p, q)| delta_e(p.0.map(|v| v as f32 / 255.0), q.0.map(|v| v as f32 / 255.0)))
        .sum();
    Some(sum / (w * h) as f32)
}

/// Inverse of (XYZ->camera x sRGB->XYZ), scaled so camera white is sRGB white.
fn camera_to_srgb(xyz_to_cam: &[f32]) -> Option<[[f32; 3]; 3]> {
    if xyz_to_cam.len() != 9 {
        return None;
    }
    let m: [[f32; 3]; 3] = std::array::from_fn(|i| {
        let row: [f32; 3] = std::array::from_fn(|j| {
            (0..3).map(|k| xyz_to_cam[i * 3 + k] * SRGB_TO_XYZ[k][j]).sum()
        });
        let sum: f32 = row.iter().sum();
        row.map(|v| v / sum)
    });
    // Cofactors, with indices wrapping around, give the adjugate directly.
    let cof = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f32 = (0..3).map(|c| m[0][c] * cof(0, c)).sum();
    if !det.is_finite() || det.abs() < 1e-6 {
        return None;
    }
    Some(std::array::from_fn(|i| std::array::from_fn(|j| cof(j, i) / det)))
}

fn adobe_to_srgb(img: &mut RgbImage) {
    img.par_chunks_exact_mut(3).for_each(|px| {
        let c = from_adobe([px[0], px[1], px[2]].map(|v| v as f32 / 255.0));
        px.copy_from_slice(&c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn fitted_curve_recovers_a_known_curve() {
        let known = |x: f32| x * x * (3.0 - 2.0 * x);
        let from: Vec<f32> = (0..10_000).map(|i| i as f32 / 9_999.0).collect();
        let to: Vec<f32> = from.iter().map(|&x| known(x)).collect();
        let curve = Curve::fit(&from, &to);
        for i in 0..=100 {
            let x = i as f32 / 100.0;
            assert!((curve.at(x) - known(x)).abs() < 0.01, "x={x}");
        }
        assert!(curve.0.windows(2).all(|w| w[1] >= w[0]));
    }

    #[test]
    fn neutral_matches_preview_brightness() {
        // A ramp, recorded much darker than the camera's JPG shows it.
        let photo = RawPhoto {
            camera: String::new(),
            linear: ImageBuffer::from_fn(256, 8, |x, _| Rgb([srgb_decode(x as f32 / 255.0) * 0.3; 3])),
            preview: Some(ImageBuffer::from_fn(256, 8, |x, _| Rgb([x as u8; 3]))),
        };
        let out = crate::picture::to_rgb8(&photo.neutral(), tune_core::color::Space::Srgb);
        for x in [40, 118, 200] {
            assert!(out.get_pixel(x, 4).0[0].abs_diff(x as u8) <= 4, "{x} {:?}", out.get_pixel(x, 4));
        }
    }

    #[test]
    fn adobe_rgb_conversion() {
        let mut img = RgbImage::from_pixel(1, 1, Rgb([128; 3]));
        adobe_to_srgb(&mut img);
        assert!(img.get_pixel(0, 0).0.iter().all(|v| v.abs_diff(128) <= 1));
        // Adobe RGB (200,100,50) is a stronger red in sRGB.
        let mut img = RgbImage::from_pixel(1, 1, Rgb([200, 100, 50]));
        adobe_to_srgb(&mut img);
        assert!(img.get_pixel(0, 0).0[0] > 220);
    }

    #[test]
    fn difference_is_zero_for_identical_and_none_for_rotated() {
        let a = RgbImage::from_pixel(300, 200, Rgb([90, 120, 200]));
        assert_eq!(color_difference(&a, &a), Some(0.0));
        assert_eq!(color_difference(&a, &image::imageops::rotate90(&a)), None);
    }
}
