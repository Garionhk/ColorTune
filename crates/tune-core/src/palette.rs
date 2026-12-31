//! The major colors of a picture, and how much of it they cover.

use crate::color::{oklab, oklab_to_rgb, to_space, Rgb, Space};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swatch {
    /// sRGB, 0..1.
    pub color: Rgb,
    /// Part of the picture, 0..1.
    pub share: f32,
}

type Lab = [f32; 3];

/// Lightness counts less than hue: shade differences within one wall should
/// not use up the few colors shown.
pub(crate) fn distance2(a: Lab, b: Lab) -> f32 {
    0.25 * (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

/// The up to five major colors, largest first.
pub fn swatches(pixels: &[Rgb]) -> Vec<Swatch> {
    let labs: Vec<Lab> = pixels.iter().map(|c| oklab(*c)).collect();
    let found = majors(&labs).unwrap_or_default();
    let color = |lab| to_space(oklab_to_rgb(lab), Space::Srgb);
    found.into_iter().map(|(lab, share)| Swatch { color: color(lab), share }).collect()
}

/// How much color differences count: more in pale pictures, where a teal coat
/// in front of a blue-gray wall matters as much as red on white elsewhere.
pub(crate) fn emphasis(labs: &[Lab]) -> f32 {
    let n = labs.len().max(1) as f32;
    let mean = [1, 2].map(|k| labs.iter().map(|c| c[k]).sum::<f32>() / n);
    let spread = labs.iter().map(|c| (c[1] - mean[0]).powi(2) + (c[2] - mean[1]).powi(2));
    let spread = (spread.sum::<f32>() / n).sqrt();
    // Black and white: what little color there is, is noise.
    let real = ((spread - 0.008) / 0.01).clamp(0.0, 1.0);
    1.0 + ((0.06 / spread.max(1e-4)).clamp(1.0, 2.5) - 1.0) * real
}

pub(crate) fn emphasize(c: Lab, k: f32) -> Lab {
    [c[0], c[1] * k, c[2] * k]
}

/// Up to five major colors with their shares, largest first.
pub(crate) fn majors(labs: &[Lab]) -> Option<Vec<(Lab, f32)>> {
    if labs.is_empty() {
        return None;
    }
    let strong = emphasis(labs);
    let few = labs.iter().step_by(1 + labs.len() / 20_000);
    let labs: Vec<Lab> = few.map(|c| emphasize(*c, strong)).collect();
    // Start with more groups than needed, or a small accent would disappear
    // into a large neighbor. Then join the pair that loses least (Ward).
    let mut found: Vec<(Lab, f32)> = k_means_from(&labs, 14, 12, distance2)
        .into_iter()
        .map(|(c, n)| (c, n as f32 / labs.len() as f32))
        .collect();
    while found.len() > 1 {
        let mut best = (f32::INFINITY, 0, 0);
        for i in 0..found.len() {
            for j in 0..i {
                let ((a, n), (b, m)) = (found[i], found[j]);
                let gap = distance2(a, b);
                let loss = if gap < 1e-6 { -1.0 } else { gap * n * m / (n + m) };
                if loss < best.0 {
                    best = (loss, i, j);
                }
            }
        }
        if found.len() <= 5 && best.0 >= 0.0 {
            break;
        }
        let (c, n) = found.remove(best.1);
        let (d, m) = found[best.2];
        found[best.2] = (std::array::from_fn(|k| (c[k] * n + d[k] * m) / (n + m)), n + m);
    }
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    found.iter_mut().for_each(|f| f.0 = emphasize(f.0, 1.0 / strong));
    Some(found)
}

pub(crate) type Distance = fn(Lab, Lab) -> f32;

pub(crate) fn nearest(p: Lab, centers: &[Lab], distance: Distance) -> usize {
    let mut best = (0, f32::INFINITY);
    for (i, c) in centers.iter().enumerate() {
        let d = distance(p, *c);
        if d < best.1 {
            best = (i, d);
        }
    }
    best.0
}

fn average<'a>(points: impl Iterator<Item = &'a Lab>) -> Lab {
    let (mut sum, mut n) = ([0.0f64; 3], 0);
    for p in points {
        (0..3).for_each(|i| sum[i] += p[i] as f64);
        n += 1;
    }
    sum.map(|v| (v / n.max(1) as f64) as f32)
}

/// Up to `count` groups with their sizes. Starts from points far apart, so
/// the same picture always gives the same groups.
pub(crate) fn k_means_from(
    points: &[Lab],
    count: usize,
    rounds: usize,
    distance: Distance,
) -> Vec<(Lab, usize)> {
    let farthest = |from: &[Lab]| {
        let gap = |p: &Lab| distance(*p, from[nearest(*p, from, distance)]);
        points.iter().copied().max_by(|a, b| gap(a).total_cmp(&gap(b))).unwrap_or(from[0])
    };
    let mut centers = vec![farthest(&[average(points.iter())])];
    while centers.len() < count {
        centers.push(farthest(&centers));
    }
    let mut sizes = vec![0; count];
    for _ in 0..rounds {
        let mut groups = vec![Vec::new(); count];
        for p in points {
            groups[nearest(*p, &centers, distance)].push(*p);
        }
        for (i, g) in groups.iter().enumerate() {
            sizes[i] = g.len();
            if !g.is_empty() {
                centers[i] = average(g.iter());
            }
        }
    }
    centers.into_iter().zip(sizes).filter(|c| c.1 > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::delta_e;

    #[test]
    fn finds_60_30_10() {
        let (wall, sofa, lamp) = ([0.80, 0.76, 0.70], [0.15, 0.30, 0.45], [0.85, 0.15, 0.10]);
        let mut px = vec![wall; 6000];
        px.extend(vec![sofa; 3000]);
        px.extend(vec![lamp; 1000]);
        let s = swatches(&px);
        assert_eq!(s.len(), 3);
        for (got, (color, share)) in s.iter().zip([(wall, 0.6), (sofa, 0.3), (lamp, 0.1)]) {
            assert!(delta_e(got.color, color) < 1.0 && (got.share - share).abs() < 0.01, "{s:?}");
        }
    }

    #[test]
    fn plain_and_empty_pictures() {
        let s = swatches(&[[0.4; 3]; 50]);
        assert!((s.iter().map(|s| s.share).sum::<f32>() - 1.0).abs() < 1e-3);
        assert!(swatches(&[]).is_empty());
    }
}
