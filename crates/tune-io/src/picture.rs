//! Load any supported picture as upright, sRGB-encoded float, and save results.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::{
    DynamicImage, ImageBuffer, ImageDecoder, ImageEncoder, ImageReader, Rgb, Rgb32FImage, RgbImage,
};
use lcms2::{
    CIExyY, CIExyYTRIPLE, Intent, Locale, PixelFormat, Profile, Tag, TagSignature, ToneCurve,
    Transform, MLU,
};
use rayon::prelude::*;
use tune_core::color::{self, from_adobe, srgb_decode, to_space, Space, ADOBE_GAMMA};
use tune_core::matching::{Look, Sample};

use crate::raw::{self, RawError};
use crate::tiff;

#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    #[error(transparent)]
    Raw(#[from] RawError),
    #[error("cannot read picture: {0}")]
    Image(#[from] image::ImageError),
    #[error("cannot open file: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot use the color profile: {0}")]
    Profile(#[from] lcms2::Error),
}

pub fn is_picture(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "tif" | "tiff") || raw::is_raw(path)
}

pub fn load(path: &Path) -> Result<Rgb32FImage, PictureError> {
    if raw::is_raw(path) {
        return Ok(raw::load(path)?.neutral());
    }
    let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let profile = decoder.icc_profile()?;
    let orientation = decoder.orientation()?;
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    let is_gray = !img.color().has_color();
    let mut img = img.into_rgb32f();
    // A gray profile does not describe the RGB data we now hold.
    if let (Some(icc), false) = (profile, is_gray) {
        to_srgb(&mut img, &icc)?;
    }
    Ok(img)
}

/// Goes through Adobe RGB, the widest range the app can save, so that colors
/// sRGB cannot hold survive (as values outside 0..1).
fn to_srgb(img: &mut Rgb32FImage, icc: &[u8]) -> Result<(), lcms2::Error> {
    let t: Transform<[f32; 3], [f32; 3]> = Transform::new(
        &Profile::new_icc(icc)?,
        PixelFormat::RGB_FLT,
        &profile(Space::AdobeRgb)?,
        PixelFormat::RGB_FLT,
        Intent::RelativeColorimetric,
    )?;
    let (pixels, _) = img.as_chunks_mut::<3>();
    t.transform_in_place(pixels);
    pixels.par_iter_mut().for_each(|c| {
        *c = from_adobe(c.map(|v| v.clamp(0.0, 1.0)));
        // Rounding in the conversion must not push white or black outside.
        for v in c {
            if (-0.002..0.0).contains(v) || (1.0..1.002).contains(v) {
                *v = v.clamp(0.0, 1.0);
            }
        }
    });
    Ok(())
}

fn profile(space: Space) -> Result<Profile, lcms2::Error> {
    if space == Space::Srgb {
        return Ok(Profile::new_srgb());
    }
    let p = |x, y| CIExyY { x, y, Y: 1.0 };
    let primaries = CIExyYTRIPLE { Red: p(0.64, 0.33), Green: p(0.21, 0.71), Blue: p(0.15, 0.06) };
    let gamma = ToneCurve::new(ADOBE_GAMMA as f64);
    let mut profile = Profile::new_rgb(&p(0.3127, 0.3290), &primaries, &[&gamma, &gamma, &gamma])?;
    let mut name = MLU::new(1);
    name.set_text("Adobe RGB (1998) compatible", Locale::new("en_US"));
    profile.write_tag(TagSignature::ProfileDescriptionTag, Tag::MLU(&name));
    Ok(profile)
}

/// Smaller copy, at most `max` pixels on the long side, made by averaging
/// blocks. (`imageops::thumbnail` is wrong for float pictures: it rounds as if
/// the values were whole numbers.)
pub fn shrink(img: &Rgb32FImage, max: u32) -> Rgb32FImage {
    let (w, h) = img.dimensions();
    let block = w.max(h).div_ceil(max.max(1)).max(1);
    let (cols, rows) = ((w / block).max(1), (h / block).max(1));
    let mut out = Rgb32FImage::new(cols, rows);
    out.par_chunks_exact_mut(3).enumerate().for_each(|(i, px)| {
        let (x0, y0) = (i as u32 % cols * block, i as u32 / cols * block);
        let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
        for y in y0..(y0 + block).min(h) {
            for x in x0..(x0 + block).min(w) {
                let p = img.get_pixel(x, y).0;
                (0..3).for_each(|c| sum[c] += p[c]);
                n += 1.0;
            }
        }
        (0..3).for_each(|c| px[c] = sum[c] / n);
    });
    out
}

/// Enough pixels for color statistics, with less noise than the original.
pub fn sample(img: &Rgb32FImage) -> Vec<color::Rgb> {
    shrink(img, 640).pixels().map(|p| p.0).collect()
}

/// Colors, faces and people. Slower than `sample`.
pub fn analyze(img: &Rgb32FImage) -> Sample {
    let small = shrink(img, 640);
    let found = crate::people::look_for(img, small.dimensions());
    let width = small.width() as usize;
    let pixels = small.pixels().map(|p| p.0).collect();
    Sample::new(pixels, width, found.skin, found.faces, found.subject, found.has_person)
}

pub fn apply(img: &mut Rgb32FImage, look: &Look) {
    apply_part(img, look, [0.0, 0.0, 1.0, 1.0]);
}

/// `part`: left, top, width and height of `img` as fractions of the photo the
/// look was made for.
pub fn apply_part(img: &mut Rgb32FImage, look: &Look, part: [f32; 4]) {
    let (w, h) = img.dimensions();
    img.par_chunks_exact_mut(w as usize * 3).enumerate().for_each(|(row, line)| {
        let y = part[1] + part[3] * (row as f32 + 0.5) / h as f32;
        for (col, px) in line.chunks_exact_mut(3).enumerate() {
            let x = part[0] + part[2] * (col as f32 + 0.5) / w as f32;
            px.copy_from_slice(&look.apply_at([px[0], px[1], px[2]], x, y));
        }
    });
}

pub fn to_rgb8(img: &Rgb32FImage, space: Space) -> RgbImage {
    quantize(img, space, |v| (v * 255.0).round() as u8)
}

fn quantize<T>(img: &Rgb32FImage, space: Space, f: impl Fn(f32) -> T + Sync) -> ImageBuffer<Rgb<T>, Vec<T>>
where
    T: image::Primitive + Send + Sync,
    Rgb<T>: image::Pixel<Subpixel = T>,
{
    let mut out = ImageBuffer::new(img.width(), img.height());
    out.par_chunks_exact_mut(3).zip(img.par_chunks_exact(3)).for_each(|(o, p)| {
        o.copy_from_slice(&to_space([p[0], p[1], p[2]], space).map(&f));
    });
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Format {
    Jpg,
    Png,
    Tiff,
    Dng,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Jpg, Self::Png, Self::Tiff, Self::Dng];

    pub fn name(self) -> &'static str {
        match self {
            Self::Jpg => "JPG",
            Self::Png => "PNG",
            Self::Tiff => "TIFF",
            Self::Dng => "DNG",
        }
    }

    pub fn from_ending(ending: &str) -> Option<Self> {
        let ending = ending.to_ascii_lowercase();
        Self::ALL.into_iter().find(|f| f.endings().contains(&ending.as_str()))
    }

    /// Accepted file endings, the usual one first.
    pub fn endings(self) -> &'static [&'static str] {
        match self {
            Self::Jpg => &["jpg", "jpeg"],
            Self::Png => &["png"],
            Self::Tiff => &["tif", "tiff"],
            Self::Dng => &["dng"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SaveOptions {
    pub format: Format,
    pub adobe_rgb: bool,
    pub sixteen_bit: bool,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self { format: Format::Jpg, adobe_rgb: false, sixteen_bit: false }
    }
}

impl SaveOptions {
    /// JPG is always 8-bit and DNG always 16-bit, whatever was asked for.
    pub fn is_sixteen_bit(&self) -> bool {
        match self.format {
            Format::Jpg => false,
            Format::Dng => true,
            Format::Png | Format::Tiff => self.sixteen_bit,
        }
    }
}

pub fn save(img: &Rgb32FImage, path: &Path, options: SaveOptions) -> Result<(), PictureError> {
    let space = if options.adobe_rgb { Space::AdobeRgb } else { Space::Srgb };
    let mut file = BufWriter::new(File::create(path)?);
    // Without a tag, programs would show Adobe RGB files with dull colors.
    let icc = profile(space)?.icc()?;
    let to16 = |v: f32| (v * 65535.0).round() as u16;
    match options.format {
        Format::Jpg => {
            let mut encoder = JpegEncoder::new_with_quality(&mut file, 95);
            encoder.set_icc_profile(icc).map_err(image::ImageError::Unsupported)?;
            encoder.encode_image(&to_rgb8(img, space))?;
        }
        Format::Png => {
            let mut encoder = PngEncoder::new(&mut file);
            encoder.set_icc_profile(icc).map_err(image::ImageError::Unsupported)?;
            if options.is_sixteen_bit() {
                quantize(img, space, to16).write_with_encoder(encoder)?;
            } else {
                to_rgb8(img, space).write_with_encoder(encoder)?;
            }
        }
        Format::Tiff if options.is_sixteen_bit() => {
            tiff::write_tiff(&mut file, img.dimensions(), &quantize(img, space, to16), &icc)?;
        }
        Format::Tiff => tiff::write_tiff(&mut file, img.dimensions(), &to_rgb8(img, space), &icc)?,
        Format::Dng => {
            let linear = quantize(img, space, |v| {
                to16(match space {
                    Space::Srgb => srgb_decode(v),
                    Space::AdobeRgb => v.powf(ADOBE_GAMMA),
                })
            });
            tiff::write_dng(&mut file, img.dimensions(), &linear, space)?;
        }
    }
    Ok(file.flush()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_keeps_colors() {
        let s = sample(&Rgb32FImage::from_pixel(2000, 1300, Rgb([0.1, 0.4, 0.8])));
        assert!(s.len() > 100_000 && s.len() <= 640 * 640);
        for c in s {
            assert!((c[0] - 0.1).abs() < 1e-4 && (c[2] - 0.8).abs() < 1e-4, "{c:?}");
        }
    }

    #[test]
    fn embedded_profile_is_used() {
        let dir = std::env::temp_dir().join(format!("tune-icc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A linear-light profile with sRGB primaries: 0.5 must load as 0.735.
        let white = lcms2::CIExyY { x: 0.3127, y: 0.3290, Y: 1.0 };
        let p = |x, y| lcms2::CIExyY { x, y, Y: 1.0 };
        let primaries = lcms2::CIExyYTRIPLE { Red: p(0.64, 0.33), Green: p(0.30, 0.60), Blue: p(0.15, 0.06) };
        let linear = lcms2::ToneCurve::new(1.0);
        let icc = Profile::new_rgb(&white, &primaries, &[&linear, &linear, &linear]).unwrap().icc().unwrap();
        let path = dir.join("linear.png");
        let mut enc = image::codecs::png::PngEncoder::new(File::create(&path).unwrap());
        enc.set_icc_profile(icc).unwrap();
        image::RgbImage::from_pixel(4, 4, Rgb([128; 3])).write_with_encoder(enc).unwrap();
        let v = load(&path).unwrap().get_pixel(1, 1).0;
        assert!(v.iter().all(|v| (v - 0.735).abs() < 0.01), "{v:?}");

        let jpg = dir.join("plain.jpg");
        save(&Rgb32FImage::from_pixel(16, 16, Rgb([0.2, 0.5, 0.8])), &jpg, SaveOptions::default()).unwrap();
        let v = load(&jpg).unwrap().get_pixel(8, 8).0;
        assert!((v[0] - 0.2).abs() < 0.02 && (v[2] - 0.8).abs() < 0.02, "{v:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every format, color range and depth must come back with the same color.
    #[test]
    fn all_save_options_round_trip() {
        let dir = std::env::temp_dir().join(format!("tune-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let green = from_adobe([0.2, 0.85, 0.25]);
        assert!(green[0] < 0.0, "must lie outside sRGB");
        let plain = [0.2, 0.5, 0.8];
        // Odd width and more rows than one strip.
        let img = Rgb32FImage::from_fn(97, 150, |x, _| Rgb(if x < 48 { plain } else { green }));
        for format in Format::ALL {
            for adobe_rgb in [false, true] {
                for sixteen_bit in [false, true] {
                    let o = SaveOptions { format, adobe_rgb, sixteen_bit };
                    let path = dir.join(format!("{adobe_rgb}{sixteen_bit}.{}", format.endings()[0]));
                    save(&img, &path, o).unwrap();
                    let back = load(&path).unwrap_or_else(|e| panic!("{o:?}: {e}"));
                    assert_eq!(back.dimensions(), (97, 150), "{o:?}");
                    let near = |x, want: color::Rgb, tol: f32| {
                        let got = back.get_pixel(x, 140).0;
                        assert!((0..3).all(|i| (got[i] - want[i]).abs() < tol), "{o:?} {got:?} {want:?}");
                    };
                    near(20, plain, if o.is_sixteen_bit() { 0.003 } else { 0.012 });
                    let want = if adobe_rgb { green } else { to_space(green, Space::Srgb) };
                    near(80, want, 0.03);
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
