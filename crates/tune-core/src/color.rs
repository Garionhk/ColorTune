//! sRGB, CIELAB and Oklab conversions. `Rgb` is sRGB-encoded unless noted.

pub type Rgb = [f32; 3];
pub type Mat3 = [[f32; 3]; 3];

pub const SRGB_TO_XYZ: Mat3 = [
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
];

pub fn mul(m: &Mat3, v: [f32; 3]) -> [f32; 3] {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}

// Both work on negative values too (mirrored): that is how colors outside the
// sRGB range, such as strong greens from a RAW file, travel through the app.

pub fn srgb_encode(v: f32) -> f32 {
    let a = v.abs();
    let e = if a <= 0.0031308 { a * 12.92 } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 };
    e.copysign(v)
}

pub fn srgb_decode(v: f32) -> f32 {
    let a = v.abs();
    let d = if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    d.copysign(v)
}

/// Color range of a saved file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Srgb,
    AdobeRgb,
}

pub const ADOBE_GAMMA: f32 = 2.19921875;
const ADOBE_FROM_SRGB: Mat3 =
    [[0.715126, 0.284874, 0.0], [0.0, 1.0, 0.0], [0.0, 0.041162, 0.958838]];
const SRGB_FROM_ADOBE: Mat3 =
    [[1.398355, -0.398355, 0.0], [0.0, 1.0, 0.0], [0.0, -0.042929, 1.042929]];

/// Encoded Adobe RGB to encoded sRGB, which may then lie outside 0..1.
pub fn from_adobe(c: Rgb) -> Rgb {
    let linear = c.map(|v| v.abs().powf(ADOBE_GAMMA).copysign(v));
    mul(&SRGB_FROM_ADOBE, linear).map(srgb_encode)
}

fn to_adobe(c: Rgb) -> Rgb {
    mul(&ADOBE_FROM_SRGB, c.map(srgb_decode)).map(|v| v.abs().powf(1.0 / ADOBE_GAMMA).copysign(v))
}

/// Encoded values for a file in `space`, always 0..1.
pub fn to_space(c: Rgb, space: Space) -> Rgb {
    let there = |c| if space == Space::AdobeRgb { to_adobe(c) } else { c };
    let out = there(c);
    if out.iter().all(|v| (0.0..=1.0).contains(v)) {
        return out;
    }
    // What is left after this is rounding.
    fit_gamut(there(oklab_into(oklab(c), space)))
}

/// From Oklab into the given range. Too strong colors get weaker but keep
/// their hue and lightness, so orange does not drift to yellow.
pub fn oklab_into(lab: [f32; 3], space: Space) -> Rgb {
    let lab = [lab[0].clamp(0.0, 1.0), lab[1], lab[2]];
    let inside = |t: f32| {
        let c = oklab_to_rgb([lab[0], lab[1] * t, lab[2] * t]);
        let there = if space == Space::AdobeRgb { to_adobe(c) } else { c };
        there.iter().all(|v| (-1e-3..=1.001).contains(v)).then_some(c)
    };
    if let Some(c) = inside(1.0) {
        return c;
    }
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..8 {
        let mid = (low + high) / 2.0;
        if inside(mid).is_some() { low = mid } else { high = mid }
    }
    oklab_to_rgb([lab[0], lab[1] * low, lab[2] * low])
}

/// Pull a color into the widest range the app can save. Colors already inside
/// are returned exactly as they are.
pub fn fit_widest(c: Rgb) -> Rgb {
    // A little room, so that rounding does not count as outside.
    let valid = |c: Rgb, room: f32| c.iter().all(|v| (-room..=1.0 + room).contains(v));
    if valid(c, 0.0) {
        return c;
    }
    let a = to_adobe(c);
    if valid(a, 1e-3) { c } else { from_adobe(fit_gamut(a)) }
}

/// Weighted brightness of any RGB triple, linear or encoded.
pub fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

pub fn lab(rgb: Rgb) -> [f32; 3] {
    let c = rgb.map(srgb_decode);
    let f = SRGB_TO_XYZ.map(|r| {
        let t = (r[0] * c[0] + r[1] * c[1] + r[2] * c[2]) / r.iter().sum::<f32>();
        if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 }
    });
    [116.0 * f[1] - 16.0, 500.0 * (f[0] - f[1]), 200.0 * (f[1] - f[2])]
}

/// CIE76 color difference.
pub fn delta_e(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (lab(a), lab(b));
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

pub fn oklab(rgb: Rgb) -> [f32; 3] {
    let lms = mul(
        &[
            [0.4122214708, 0.5363325363, 0.0514459929],
            [0.2119034982, 0.6806995451, 0.1073969566],
            [0.0883024619, 0.2817188376, 0.6299787005],
        ],
        rgb.map(srgb_decode),
    )
    .map(f32::cbrt);
    mul(
        &[
            [0.2104542553, 0.7936177850, -0.0040720468],
            [1.9779984951, -2.4285922050, 0.4505937099],
            [0.0259040371, 0.7827717662, -0.8086757660],
        ],
        lms,
    )
}

/// May return values outside 0..1 for colors sRGB cannot show.
pub fn oklab_to_rgb(lab: [f32; 3]) -> Rgb {
    let lms = mul(
        &[
            [1.0, 0.3963377774, 0.2158037573],
            [1.0, -0.1055613458, -0.0638541728],
            [1.0, -0.0894841775, -1.2914855480],
        ],
        lab,
    )
    .map(|v| v * v * v);
    mul(
        &[
            [4.0767416621, -3.3077115913, 0.2309699292],
            [-1.2684380046, 2.6097574011, -0.3413193965],
            [-0.0041960863, -0.7034186147, 1.7076147010],
        ],
        lms,
    )
    .map(srgb_encode)
}

/// Bring a color into 0..1 by reducing saturation, not by clipping channels
/// one at a time, which would change its hue.
pub fn fit_gamut(c: Rgb) -> Rgb {
    let y = luma(c).clamp(0.0, 1.0);
    let mut keep = 1.0f32;
    for v in c {
        if v > 1.0 {
            keep = keep.min((1.0 - y) / (v - y));
        } else if v < 0.0 {
            keep = keep.min(y / (y - v));
        }
    }
    c.map(|v| (y + (v - y) * keep).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_round_trip() {
        for c in [[0.0; 3], [1.0; 3], [0.8, 0.2, 0.1], [0.1, 0.4, 0.9]] {
            let back = oklab_to_rgb(oklab(c));
            assert!((0..3).all(|i| (back[i] - c[i]).abs() < 2e-3), "{c:?} {back:?}");
        }
    }

    #[test]
    fn adobe_holds_colors_srgb_cannot() {
        let green = from_adobe([0.0, 1.0, 0.0]);
        assert!(green[0] < -0.5, "{green:?}");
        assert_eq!(fit_widest(green), green);
        let wide = to_space(green, Space::AdobeRgb);
        assert!(wide[0] < 0.01 && wide[1] > 0.99 && wide[2] < 0.01, "{wide:?}");
        let narrow = to_space(green, Space::Srgb);
        assert!(narrow.iter().all(|v| (0.0..=1.0).contains(v)));
        // Grays are the same in both.
        assert!(to_space([0.5; 3], Space::AdobeRgb).iter().all(|v| (v - 0.5).abs() < 0.01));
    }

    #[test]
    fn gamut_fit_keeps_valid_colors_and_bounds_others() {
        assert!(delta_e(fit_gamut([0.2, 0.5, 0.9]), [0.2, 0.5, 0.9]) < 1e-2);
        for c in [[1.4, 0.5, -0.2], [1.5; 3], [-0.3; 3]] {
            assert!(fit_gamut(c).iter().all(|v| (0.0..=1.0).contains(v)));
        }
    }
}
