//! Fit a color transform from one picture's statistics to another's.

use crate::color::{self, fit_widest, oklab, oklab_to_rgb, Mat3, Rgb};
use crate::profile::Profile;
use crate::regions::{skin_map, Grade, Inks, Options, Parts};
use std::sync::{Arc, OnceLock};

/// Largest contrast increase along any color axis. Beyond this, noise and
/// compression artifacts in flat pictures become visible.
const MAX_GAIN: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `Mkl`, then a gentle curve per channel so shadows and highlights also
    /// land where the reference has them.
    Full,
    /// Matches the full color distribution shape (Monge-Kantorovich linear).
    Mkl,
    /// Matches average and spread of lightness and two color axes separately.
    Reinhard,
}

#[derive(Clone, Copy, Debug)]
pub struct Controls {
    /// 0 = unchanged, 1 = full match.
    pub strength: f32,
    /// How much skin-like colors keep their original hue and saturation.
    pub protect_skin: f32,
    /// How much of the original lightness to keep.
    pub keep_brightness: f32,
    /// Match part by part (wall, clothes, skin) with the reference's major
    /// colors instead of its overall color statistics. `protect_skin` then means: keep the photo's own skin.
    pub match_palette: bool,
    /// With `match_palette`: how much everything but the largest part
    /// takes the reference's other colors, 0..1.
    pub accents: f32,
    /// With `match_palette`: treat skin on its own. Off: skin takes a major
    /// color like everything else.
    pub skin_mask: bool,
    /// Last step, in stops: +1 is twice the light. Applies in full at any `strength`.
    pub exposure: f32,
    /// Last step, -1..1.
    pub contrast: f32,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            strength: 1.0,
            protect_skin: 0.5,
            keep_brightness: 0.0,
            match_palette: false,
            accents: 1.0,
            skin_mask: true,
            exposure: 0.0,
            contrast: 0.0,
        }
    }
}

/// A small copy of a picture, and what is in it.
#[derive(Debug)]
pub struct Sample {
    /// Row by row.
    pub pixels: Vec<Rgb>,
    pub width: usize,
    /// Color of the skin, if there are faces.
    pub skin: Option<Rgb>,
    pub faces: Vec<Face>,
    /// 0..1 for each pixel: people, or else the main object. May be empty.
    pub subject: Vec<f32>,
    /// `subject` shows people.
    pub has_person: bool,
    /// Marked by hand, see `with_marks`. Empty without marks.
    marks: Vec<i8>,
    parts: OnceLock<Arc<Parts>>,
    inks: OnceLock<Option<Arc<Inks>>>,
}

impl Sample {
    pub fn new(
        pixels: Vec<Rgb>,
        width: usize,
        skin: Option<Rgb>,
        faces: Vec<Face>,
        subject: Vec<f32>,
        has_person: bool,
    ) -> Self {
        assert!(width > 0 && !pixels.is_empty() && pixels.len().is_multiple_of(width));
        assert!(subject.len() == pixels.len() || subject.is_empty() && !has_person);
        let (marks, parts, inks) = Default::default();
        Self { pixels, width, skin, faces, subject, has_person, marks, parts, inks }
    }

    /// The same picture with skin marked by hand, one mark for each pixel:
    /// 1 is skin, -1 is not, 2 keeps its own color, -2 takes the style's colors,
    /// 0 leaves it to the app.
    pub fn with_marks(&self, marks: &[i8]) -> Self {
        assert_eq!(marks.len(), self.pixels.len());
        let mut new = self.without_marks();
        if marks.iter().all(|m| *m == 0) {
            return new;
        }
        new.marks = marks.to_vec();
        // Measure the color again from everything that now counts as skin.
        let mut skin: Vec<[f32; 3]> = skin_map(&new)
            .iter()
            .zip(&self.pixels)
            .filter(|(m, _)| **m >= 0.5)
            .map(|(_, c)| oklab(*c))
            .collect();
        // Without shadows and shine.
        skin.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let n = skin.len();
        new.skin = typical(skin.drain(n * 35 / 100..(n * 9 / 10).max(n * 35 / 100 + 1).min(n)).collect())
            .map(oklab_to_rgb);
        new
    }

    pub(crate) fn without_marks(&self) -> Self {
        Self::new(
            self.pixels.clone(),
            self.width,
            self.skin,
            self.faces.clone(),
            self.subject.clone(),
            self.has_person,
        )
    }

    pub(crate) fn marks(&self) -> &[i8] {
        &self.marks
    }

    pub fn height(&self) -> usize {
        self.pixels.len() / self.width
    }

    /// The skin mask, 0..1, at a place (0..1) with the given color.
    pub fn skin_at(&self, color: Rgb, x: f32, y: f32) -> f32 {
        if self.skin.is_none() { 0.0 } else { self.parts().skin_at(color, x, y) }
    }

    /// Hair, which keeps its own color, 0..1.
    pub fn hair_at(&self, color: Rgb, x: f32, y: f32) -> f32 {
        self.parts().hair_at(color, x, y)
    }

    /// What makes the look of this picture, as a style.
    pub fn profile(&self) -> Option<Profile> {
        self.inks().map(|i| i.profile.clone())
    }

    /// Cutting a photo into parts takes a moment and is the same for every
    /// style and slider position.
    pub(crate) fn parts(&self) -> Arc<Parts> {
        self.parts.get_or_init(|| Arc::new(Parts::new(self))).clone()
    }

    pub(crate) fn inks(&self) -> Option<Arc<Inks>> {
        self.inks.get_or_init(|| Inks::new(self).map(Arc::new)).clone()
    }
}

/// The usual one of many colors (Oklab), without the odd ones.
pub fn typical(mut colors: Vec<[f32; 3]>) -> Option<[f32; 3]> {
    let median = |v: &mut Vec<[f32; 3]>| -> [f32; 3] {
        let middle = v.len() / 2;
        std::array::from_fn(|i| {
            v.select_nth_unstable_by(middle, |a, b| a[i].total_cmp(&b[i])).1[i]
        })
    };
    if colors.is_empty() {
        return None;
    }
    let first = median(&mut colors);
    let gap = |c: &[f32; 3]| (c[1] - first[1]).hypot(c[2] - first[2]);
    let mut gaps: Vec<f32> = colors.iter().map(gap).collect();
    let middle = gaps.len() / 2;
    let usual = *gaps.select_nth_unstable_by(middle, f32::total_cmp).1;
    colors.retain(|c| gap(c) <= 1.5 * usual + 0.005);
    Some(median(&mut colors))
}

/// A face in fractions of the picture, from the top left corner.
#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Face {
    /// 1 inside the face, smoothly down to 0 around it.
    pub fn cover(&self, x: f32, y: f32) -> f32 {
        // Boxes leave out the forehead.
        let (cx, cy) = (self.x + 0.5 * self.w, self.y + 0.44 * self.h);
        let d = ((x - cx) / (0.53 * self.w)).hypot((y - cy) / (0.64 * self.h));
        let t = ((1.1 - d) / 0.25).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// 1 along the left and right outline, where hair hangs; 0 elsewhere.
    pub(crate) fn edge(&self, x: f32, y: f32) -> f32 {
        let (u, v) = ((x - self.x) / self.w - 0.5, (y - self.y) / self.h - 0.44);
        let d = (u / 0.53).hypot(v / 0.64);
        ((d - 0.75) / 0.1).clamp(0.0, 1.0) * ((u.abs() - 0.22) / 0.1).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub pixels: &'a [Rgb],
    /// Needed to match part by part.
    pub sample: Option<&'a Sample>,
}

impl<'a> From<&'a Sample> for Source<'a> {
    fn from(s: &'a Sample) -> Self {
        Self { pixels: &s.pixels, sample: Some(s) }
    }
}

impl<'a> From<&'a Vec<Rgb>> for Source<'a> {
    fn from(pixels: &'a Vec<Rgb>) -> Self {
        Self { pixels, sample: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotEnoughColor;

impl std::fmt::Display for NotEnoughColor {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the picture has no usable pixels")
    }
}

impl std::error::Error for NotEnoughColor {}

#[derive(Clone, Debug)]
struct Stats {
    mean: [f32; 3],
    cov: Mat3,
}

impl Stats {
    fn new(pixels: impl Iterator<Item = [f32; 3]>) -> Option<Self> {
        let (mut n, mut sum, mut prod) = (0u64, [0f64; 3], [[0f64; 3]; 3]);
        for p in pixels {
            let p = p.map(f64::from);
            n += 1;
            for i in 0..3 {
                sum[i] += p[i];
                for j in 0..3 {
                    prod[i][j] += p[i] * p[j];
                }
            }
        }
        if n < 2 {
            return None;
        }
        let mean = sum.map(|s| s / n as f64);
        let cov = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                ((prod[i][j] - n as f64 * mean[i] * mean[j]) / (n - 1) as f64) as f32
            })
        });
        Some(Self { mean: mean.map(|m| m as f32), cov })
    }
}

/// A fitted look: any color in, graded color out.
#[derive(Clone, Debug)]
pub struct Look {
    method: Method,
    matrix: Mat3,
    from: [f32; 3],
    to: [f32; 3],
    curves: Option<[Curve; 3]>,
    grade: Option<Grade>,
    controls: Controls,
}

impl Look {
    pub fn fit<'a>(
        photo: impl Into<Source<'a>>,
        reference: impl Into<Source<'a>>,
        method: Method,
        controls: Controls,
    ) -> Result<Self, NotEnoughColor> {
        let (photo_source, reference_source) = (photo.into(), reference.into());
        let (photo, reference) = (photo_source.pixels, reference_source.pixels);
        let space = |c: Rgb| match method {
            Method::Full | Method::Mkl => c,
            Method::Reinhard => oklab(c),
        };
        // Every pixel counts. Skipping blown or black ones would drop whole
        // skies and shadows, and the rest would be pushed the wrong way.
        let stats = |px: &[Rgb]| Stats::new(px.iter().map(|c| space(*c))).ok_or(NotEnoughColor);
        let (s, r) = (stats(photo)?, stats(reference)?);
        let matrix = match method {
            Method::Full | Method::Mkl => {
                let root = sym_map(&s.cov, |e| e.max(1e-9).sqrt());
                let inv = sym_map(&s.cov, |e| 1.0 / e.max(1e-9).sqrt());
                let mid = sym_map(&mm(&mm(&root, &r.cov), &root), |e| e.max(0.0).sqrt());
                sym_map(&mm(&mm(&inv, &mid), &inv), |e| e.clamp(0.0, MAX_GAIN))
            }
            Method::Reinhard => std::array::from_fn(|i| {
                std::array::from_fn(|j| {
                    if i != j {
                        return 0.0;
                    }
                    (r.cov[i][i].max(0.0) / s.cov[i][i].max(1e-9)).sqrt().min(MAX_GAIN)
                })
            }),
        };
        let grade = match (photo_source.sample, reference_source.sample) {
            (Some(p), Some(r)) if controls.match_palette => {
                let options = Options {
                    keep_skin: controls.protect_skin,
                    contrast: method == Method::Full,
                    accents: controls.accents,
                    skin_mask: controls.skin_mask,
                };
                Grade::fit(p, r, options)
            }
            _ => None,
        };
        let mut look =
            Self { method, matrix, from: s.mean, to: r.mean, curves: None, grade, controls };
        if method == Method::Full {
            let moved: Vec<Rgb> = photo.iter().map(|c| look.shift(*c)).collect();
            look.curves = Some(std::array::from_fn(|i| {
                let channel = |px: &[Rgb]| {
                    let mut v: Vec<f32> = px.iter().map(|c| c[i]).collect();
                    v.sort_unstable_by(f32::total_cmp);
                    v
                };
                Curve::fit(&channel(&moved), &channel(reference))
            }));
        }
        Ok(look)
    }

    fn shift(&self, v: [f32; 3]) -> [f32; 3] {
        let m = color::mul(&self.matrix, std::array::from_fn(|i| v[i] - self.from[i]));
        std::array::from_fn(|i| m[i] + self.to[i])
    }

    /// The match itself, before any of the controls.
    fn matched(&self, input: Rgb) -> Rgb {
        let shifted = match &self.curves {
            Some(curves) => {
                let v = self.shift(input);
                std::array::from_fn(|i| curves[i].at(v[i]))
            }
            None => self.shift(input),
        };
        fit_widest(match self.method {
            Method::Full | Method::Mkl => shifted,
            Method::Reinhard => oklab_to_rgb(self.shift(oklab(input))),
        })
    }

    /// May return values outside 0..1: colors that only Adobe RGB can hold.
    /// Use `color::to_space` for display and files.
    pub fn apply(&self, input: Rgb) -> Rgb {
        self.change(input, None)
    }

    /// The same for a pixel of the photo at a known place (0..1), so that skin
    /// and clothes of the same color can be told apart.
    pub fn apply_at(&self, input: Rgb, x: f32, y: f32) -> Rgb {
        self.change(input, Some([x, y]))
    }

    fn change(&self, input: Rgb, place: Option<[f32; 2]>) -> Rgb {
        let c = &self.controls;
        let original = oklab(input);
        let (mut out, skin) = match &self.grade {
            Some(g) => (color::oklab_into(g.apply(input, place), color::Space::AdobeRgb), 0.0),
            None => (self.matched(input), c.protect_skin * skin_weight(original)),
        };
        if skin > 0.0 || c.keep_brightness > 0.0 {
            let mut o = oklab(out);
            o[0] += (original[0] - o[0]) * c.keep_brightness;
            o[1] += (original[1] - o[1]) * skin;
            o[2] += (original[2] - o[2]) * skin;
            out = fit_widest(oklab_to_rgb(o));
        }
        let mixed = std::array::from_fn(|i| input[i] + (out[i] - input[i]) * c.strength);
        if c.exposure == 0.0 && c.contrast == 0.0 {
            return mixed;
        }
        color::oklab_into(light(oklab(mixed), c.exposure, c.contrast), color::Space::AdobeRgb)
    }
}

/// Exposure in stops, then contrast (-1..1). Colors keep their hue.
fn light(c: [f32; 3], exposure: f32, contrast: f32) -> [f32; 3] {
    // Twice the light is the same factor on all three values of Oklab.
    let k = (exposure / 3.0).exp2();
    let exposed = c[0].clamp(0.0, 1.0) * k;
    // Brighter: highlights come closer together instead of turning flat white.
    const FROM: f32 = 0.6;
    let mut l = exposed;
    if k > 1.0 && l > FROM {
        let room = (k - FROM) / (1.0 - FROM);
        let x = (l - FROM) / (k - FROM);
        l = FROM + (1.0 - FROM) * room * x / (1.0 + (room - 1.0) * x);
    }
    // Around the middle, where faces and walls lie; black and white stay.
    const MIDDLE: f32 = 0.55;
    if contrast > 0.0 {
        let g = 1.0 + contrast;
        l = if l < MIDDLE {
            MIDDLE * (l / MIDDLE).powf(g)
        } else {
            1.0 - (1.0 - MIDDLE) * ((1.0 - l).max(0.0) / (1.0 - MIDDLE)).powf(g)
        };
    } else {
        l = MIDDLE + (l - MIDDLE) * (1.0 + 0.6 * contrast);
    }
    let color = k * (l / exposed.max(1e-3)).clamp(0.4, 1.25);
    [l, c[1] * color, c[2] * color]
}

/// Smooth increasing curve over the range of values it was fitted on.
#[derive(Clone, Debug)]
struct Curve {
    low: f32,
    step: f32,
    y: [f32; Curve::N],
}

impl Curve {
    const N: usize = 33;
    /// Slope limits: no crushed detail, no boosted noise.
    const SLOPE: (f32, f32) = (0.35, 2.0);

    /// Both inputs sorted.
    fn fit(from: &[f32], to: &[f32]) -> Self {
        let quantile = |v: &[f32], q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
        // Ignore the outermost pixels; a few specks should not set the range.
        let (low, high) = (quantile(from, 0.002), quantile(from, 0.998));
        let step = ((high - low) / (Self::N - 1) as f32).max(1e-4);
        let mut y: [f32; Self::N] = std::array::from_fn(|i| {
            let x = low + step * i as f32;
            // Middle rank, so a block of equal values maps to its center.
            let below = from.partition_point(|v| *v < x);
            let upto = from.partition_point(|v| *v <= x);
            quantile(to, ((below + upto) as f32 / 2.0 / from.len() as f32).clamp(0.002, 0.998))
        });
        for _ in 0..4 {
            let p = y;
            for i in 1..Self::N - 1 {
                y[i] = 0.25 * p[i - 1] + 0.5 * p[i] + 0.25 * p[i + 1];
            }
        }
        // Limit the slope, then shift so that the curve is right on average.
        let goal = y;
        for i in 1..Self::N {
            let d = (goal[i] - goal[i - 1]).clamp(Self::SLOPE.0 * step, Self::SLOPE.1 * step);
            y[i] = y[i - 1] + d;
        }
        let mut curve = Self { low, step, y };
        let target = Self { low, step, y: goal };
        let every = 1 + from.len() / 5000;
        let picks = || from.iter().step_by(every);
        let off = picks().map(|v| target.at(*v) - curve.at(*v)).sum::<f32>() / picks().count() as f32;
        curve.y.iter_mut().for_each(|v| *v += off);
        curve
    }

    fn at(&self, x: f32) -> f32 {
        let p = (x - self.low) / self.step;
        let last = (Self::N - 1) as f32;
        if p <= 0.0 {
            return self.y[0] + p * self.step;
        }
        if p >= last {
            return self.y[Self::N - 1] + (p - last) * self.step;
        }
        let i = (p as usize).min(Self::N - 2);
        self.y[i] + (self.y[i + 1] - self.y[i]) * (p - i as f32)
    }
}

/// 0..1: how much an Oklab color resembles human skin. Skin of all depths
/// shares a narrow hue range; lightness and saturation limits are wide. Wood,
/// sand and beige walls fall in the same range and are protected too.
fn skin_weight(lab: [f32; 3]) -> f32 {
    let chroma = lab[1].hypot(lab[2]);
    if chroma < 1e-4 {
        return 0.0;
    }
    let hue = lab[2].atan2(lab[1]).to_degrees();
    let step = |x: f32, a: f32, b: f32| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    step(hue, 15.0, 35.0)
        * step(hue, 90.0, 70.0)
        * step(chroma, 0.015, 0.04)
        * step(chroma, 0.19, 0.14)
        * step(lab[0], 0.2, 0.35)
}

fn mm(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// Apply `f` to the eigenvalues of a symmetric matrix (Jacobi rotations).
fn sym_map(m: &Mat3, f: impl Fn(f32) -> f32) -> Mat3 {
    let mut a = m.map(|r| r.map(f64::from));
    let mut v = [[1.0f64, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..12 {
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            let off = (a[p][q] + a[q][p]) / 2.0;
            if off.abs() < 1e-18 {
                continue;
            }
            let (s, c) = (0.5 * (2.0 * off).atan2(a[q][q] - a[p][p])).sin_cos();
            for k in 0..3 {
                let (x, y) = (a[k][p], a[k][q]);
                (a[k][p], a[k][q]) = (c * x - s * y, s * x + c * y);
                let (x, y) = (v[k][p], v[k][q]);
                (v[k][p], v[k][q]) = (c * x - s * y, s * x + c * y);
            }
            for k in 0..3 {
                let (x, y) = (a[p][k], a[q][k]);
                (a[p][k], a[q][k]) = (c * x - s * y, s * x + c * y);
            }
        }
    }
    let e: [f64; 3] = std::array::from_fn(|i| f(a[i][i] as f32) as f64);
    std::array::from_fn(|i| {
        std::array::from_fn(|j| (0..3).map(|k| v[i][k] * e[k] * v[j][k]).sum::<f64>() as f32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::delta_e;

    #[test]
    fn exposure_and_contrast_are_gentle() {
        let gray = |l: f32, e: f32, c: f32| light([l, 0.0, 0.0], e, c)[0];
        // One stop up doubles the light.
        let twice = color::srgb_decode(oklab_to_rgb(light(oklab([0.3; 3]), 1.0, 0.0))[0]);
        assert!((twice / color::srgb_decode(0.3) - 2.0).abs() < 0.02);
        for (e, c) in [(2.0, 1.0), (2.0, -1.0), (-2.0, 1.0), (-2.0, -1.0), (0.5, 0.2), (0.0, 1.0)] {
            let mut last = -1.0;
            for i in 0..=100 {
                let l = gray(i as f32 / 100.0, e, c);
                assert!(l >= last && (0.0..=1.0001).contains(&l), "{e} {c} {i}: {l}");
                last = l;
            }
        }
        assert!((gray(1.0, 1.0, 0.5) - 1.0).abs() < 1e-3, "white stays white");
        assert!(gray(0.8, 0.0, 0.5) > 0.8 && gray(0.3, 0.0, 0.5) < 0.3);
        assert!(gray(0.8, 0.0, -0.5) < 0.8 && gray(0.3, 0.0, -0.5) > 0.3);
    }

    const PLAIN: Controls =
        Controls {
            strength: 1.0,
            protect_skin: 0.0,
            keep_brightness: 0.0,
            match_palette: false,
            accents: 1.0,
            skin_mask: true,
            exposure: 0.0,
            contrast: 0.0,
        };

    fn scene() -> Vec<Rgb> {
        // Varied, correlated colors well inside 0..1.
        (0..4000)
            .map(|i| {
                let t = i as f32;
                let (a, b, c) = ((t * 0.37).sin(), (t * 0.91).sin(), (t * 1.73).sin());
                [0.5 + 0.15 * a + 0.04 * b, 0.45 + 0.12 * a + 0.05 * c, 0.5 + 0.08 * a - 0.07 * b]
            })
            .collect()
    }

    #[test]
    fn same_picture_is_unchanged() {
        let s = scene();
        for method in [Method::Full, Method::Mkl, Method::Reinhard] {
            let look = Look::fit(&s, &s, method, PLAIN).unwrap();
            assert!(s.iter().all(|c| delta_e(look.apply(*c), *c) < 0.2), "{method:?}");
        }
    }

    #[test]
    fn result_has_the_reference_statistics() {
        let s = scene();
        let r: Vec<Rgb> =
            s.iter().map(|c| [c[0] * 0.5 + 0.3, c[1] * 0.7 + 0.1, c[2] * 0.4 + 0.1 * c[0]]).collect();
        let look = Look::fit(&s, &r, Method::Mkl, PLAIN).unwrap();
        let got = Stats::new(s.iter().map(|c| look.apply(*c))).unwrap();
        let want = Stats::new(r.into_iter()).unwrap();
        for i in 0..3 {
            assert!((got.mean[i] - want.mean[i]).abs() < 1e-3);
            for j in 0..3 {
                assert!((got.cov[i][j] - want.cov[i][j]).abs() < 2e-4);
            }
        }
    }

    #[test]
    fn curve_is_increasing_and_follows_the_target() {
        let from: Vec<f32> = (0..5000).map(|i| i as f32 / 4999.0).collect();
        let to: Vec<f32> = from.iter().map(|x| 0.1 + 0.7 * x.powf(1.3)).collect();
        let c = Curve::fit(&from, &to);
        for i in 5..95 {
            let x = i as f32 / 100.0;
            assert!((c.at(x) - (0.1 + 0.7 * x.powf(1.3))).abs() < 0.02, "{x}");
        }
        let hard: Vec<f32> = from.iter().map(|x| if *x < 0.5 { 0.1 } else { 0.9 }).collect();
        let c = Curve::fit(&from, &hard);
        assert!((-50..150).all(|i| c.at((i + 1) as f32 / 100.0) > c.at(i as f32 / 100.0)));
    }

    /// A large blown sky must follow the reference, not be left out.
    #[test]
    fn bright_sky_takes_the_tone_of_a_dark_reference() {
        let mut photo = scene();
        photo.extend(vec![[0.99f32; 3]; 4000]);
        let dark: Vec<Rgb> = scene().iter().map(|c| c.map(|v| v * 0.6)).collect();
        let look = Look::fit(&photo, &dark, Method::Full, PLAIN).unwrap();
        assert!(color::luma(look.apply([0.99; 3])) < 0.5);
    }

    #[test]
    fn zero_strength_changes_nothing() {
        let s = scene();
        let blue = vec![[0.1, 0.2, 0.7]; 100];
        let look = Look::fit(&s, &blue, Method::Mkl, Controls { strength: 0.0, ..PLAIN }).unwrap();
        assert!(s.iter().all(|c| look.apply(*c) == *c));
    }

    #[test]
    fn skin_protection_reduces_skin_shift_only() {
        let s = scene();
        let blue: Vec<Rgb> = s.iter().map(|c| [c[0] * 0.3, c[1] * 0.5, c[2] * 0.8 + 0.2]).collect();
        let open = Look::fit(&s, &blue, Method::Mkl, PLAIN).unwrap();
        let safe =
            Look::fit(&s, &blue, Method::Mkl, Controls { protect_skin: 1.0, ..PLAIN }).unwrap();
        // ColorChecker light and dark skin.
        for skin in [[0.761, 0.588, 0.510], [0.451, 0.322, 0.267]] {
            assert!(skin_weight(oklab(skin)) > 0.9);
            assert!(delta_e(safe.apply(skin), skin) < 0.7 * delta_e(open.apply(skin), skin));
        }
        for other in [[0.2, 0.4, 0.8], [0.3, 0.6, 0.3], [0.5; 3]] {
            assert!(delta_e(safe.apply(other), open.apply(other)) < 0.01);
        }
    }

    #[test]
    fn extreme_input_stays_valid() {
        let flat = vec![[0.5; 3]; 100];
        let s = scene();
        for (a, b) in [(&flat, &s), (&s, &flat), (&flat, &flat)] {
            for method in [Method::Full, Method::Mkl, Method::Reinhard] {
                let look = Look::fit(a, b, method, Controls::default()).unwrap();
                for c in [[0.0; 3], [1.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]] {
                    let out = color::to_space(look.apply(c), color::Space::Srgb);
                    assert!(out.iter().all(|v| (0.0..=1.0).contains(v)));
                }
            }
        }
        assert!(Look::fit(&Vec::new(), &s, Method::Mkl, PLAIN).is_err());
    }
}
