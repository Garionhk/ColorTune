//! 3D lookup tables in the `.cube` format used by Resolve, Premiere and FCP.

use crate::color::{to_space, Rgb, Space};
use std::fmt::Write;

pub struct Lut {
    size: usize,
    /// Red changes fastest, then green, then blue: the `.cube` order.
    points: Vec<Rgb>,
}

impl Lut {
    pub fn new(size: usize, f: impl Fn(Rgb) -> Rgb) -> Self {
        assert!(size >= 2);
        let v = |i: usize| i as f32 / (size - 1) as f32;
        let points = (0..size * size * size)
            .map(|i| to_space(f([v(i % size), v(i / size % size), v(i / size / size)]), Space::Srgb))
            .collect();
        Self { size, points }
    }

    pub fn to_cube(&self, title: &str) -> String {
        let title: String = title.chars().filter(|c| *c != '"' && !c.is_control()).collect();
        let mut s = format!(
            "TITLE \"{title}\"\nLUT_3D_SIZE {}\nDOMAIN_MIN 0.0 0.0 0.0\nDOMAIN_MAX 1.0 1.0 1.0\n",
            self.size
        );
        for [r, g, b] in &self.points {
            writeln!(s, "{r:.6} {g:.6} {b:.6}").unwrap();
        }
        s
    }

    /// Trilinear lookup.
    pub fn apply(&self, c: Rgb) -> Rgb {
        let n = self.size;
        let pos = c.map(|v| v.clamp(0.0, 1.0) * (n - 1) as f32);
        let low = pos.map(|p| (p as usize).min(n - 2));
        let mut out = [0.0; 3];
        for corner in 0..8 {
            let (mut weight, mut index, mut stride) = (1.0, 0, 1);
            for axis in 0..3 {
                let up = corner >> axis & 1;
                let t = pos[axis] - low[axis] as f32;
                weight *= if up == 1 { t } else { 1.0 - t };
                index += (low[axis] + up) * stride;
                stride *= n;
            }
            for (o, p) in out.iter_mut().zip(self.points[index]) {
                *o += weight * p;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_changes_nothing() {
        let lut = Lut::new(33, |c| c);
        for c in [[0.0; 3], [1.0; 3], [0.13, 0.57, 0.91]] {
            let o = lut.apply(c);
            assert!((0..3).all(|i| (o[i] - c[i]).abs() < 1e-5));
        }
    }

    #[test]
    fn cube_lists_red_first() {
        let text = Lut::new(2, |c| c).to_cube("a\"b");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "TITLE \"ab\"");
        assert_eq!(lines[5], "1.000000 0.000000 0.000000");
        assert_eq!(lines[6], "0.000000 1.000000 0.000000");
        assert_eq!(lines.len(), 4 + 8);
    }
}
