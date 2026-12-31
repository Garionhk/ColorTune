//! Matches a photo to a style part by part.
//!
//! The photo is cut into parts (wall, sky, jacket, hair, skin), the style into
//! its five major colors, each with its own way from shadow to highlight.
//! Every way of giving colors to parts is tried, and the one whose amounts,
//! brightness and places fit the style best is used.

use std::sync::Arc;

use rayon::prelude::*;

use crate::color::{oklab, Rgb};
use crate::matching::{Face, Sample};
use crate::palette::{distance2, emphasis, emphasize, k_means_from, majors, nearest};
use crate::profile::{srgb, Profile, Role, RoleColor, Separation};

type Ab = [f32; 2];
type Lab = [f32; 3];

const FLOOR: f32 = 0.1;
/// Steps of every curve over lightness.
const N: usize = 65;
/// Steps per axis of the color-only map used for LUTs.
const GRID: usize = 17;
const SKIN: u8 = 254;
const HEAD: u8 = 253;
const KEPT: u8 = 252;
/// Marks made by hand, next to 1 for skin, -1 for no skin and 0 for automatic.
/// These keep their own color, or take the style's.
const KEEP_MARK: i8 = 2;
const OTHER_MARK: i8 = -2;

fn size(a: Ab) -> f32 {
    a[0].hypot(a[1])
}

fn ab(c: Lab) -> Ab {
    [c[1], c[2]]
}

fn cosine(a: Ab, b: Ab) -> f32 {
    (a[0] * b[0] + a[1] * b[1]) / (size(a) * size(b) + 1e-6)
}

fn mix(a: Ab, x: f32, b: Ab, y: f32) -> Ab {
    [a[0] * x + b[0] * y, a[1] * x + b[1] * y]
}

/// Nearly gray, or of the same hue.
fn cosine_or_gray(a: Lab, b: Lab) -> bool {
    size(paint(a)).min(size(paint(b))) < 0.04 || cosine(ab(a), ab(b)) > 0.8
}

fn rotate(a: Ab, turn: Ab) -> Ab {
    [a[0] * turn[0] - a[1] * turn[1], a[0] * turn[1] + a[1] * turn[0]]
}

/// Color divided by lightness. One wall under uneven light has many colors but
/// a single paint.
fn paint(c: Lab) -> Ab {
    let k = 1.0 / (c[0].max(0.0) + FLOOR);
    [c[1] * k, c[2] * k]
}

fn feature(c: Lab) -> Lab {
    let p = paint(c);
    [0.35 * c[0], p[0], p[1]]
}

fn gap2(a: Lab, b: Lab) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

/// Which share of the sorted values lies below gives the value.
fn quantile(sorted: &[f32], q: f32) -> f32 {
    sorted[((sorted.len() - 1) as f32 * q).round() as usize]
}

fn sorted_lightness(labs: impl Iterator<Item = Lab>) -> Vec<f32> {
    let mut l: Vec<f32> = labs.map(|c| c[0]).collect();
    l.sort_unstable_by(f32::total_cmp);
    l
}

fn place(x: f32, n: usize) -> (usize, f32) {
    let p = x.clamp(0.0, 1.0) * (n - 1) as f32;
    let i = (p as usize).min(n - 2);
    (i, p - i as f32)
}

fn at(y: &[f32; N], x: f32) -> f32 {
    let (i, t) = place(x, N);
    y[i] + (y[i + 1] - y[i]) * t
}

fn at2(y: &[Ab; N], x: f32) -> Ab {
    let (i, t) = place(x, N);
    mix(y[i], 1.0 - t, y[i + 1], t)
}

/// Gently approaches black and white instead of hitting them.
fn soft(v: f32) -> f32 {
    const K: f32 = 0.03;
    if v < K {
        K * ((v - K) / K).exp()
    } else if v > 1.0 - K {
        1.0 - K * ((1.0 - K - v) / K).exp()
    } else {
        v
    }
}

/// Averages along rows, then columns. Outside the picture nothing counts.
fn blur(v: &[f32], w: usize, r: usize) -> Vec<f32> {
    let h = v.len() / w;
    let line = |get: &dyn Fn(usize) -> f32, n: usize, put: &mut dyn FnMut(usize, f32)| {
        let (mut sum, mut count) = (0.0f64, 0usize);
        for i in 0..r.min(n) {
            sum += get(i) as f64;
            count += 1;
        }
        for i in 0..n {
            if i + r < n {
                sum += get(i + r) as f64;
                count += 1;
            }
            if i > r {
                sum -= get(i - r - 1) as f64;
                count -= 1;
            }
            put(i, (sum / count as f64) as f32);
        }
    };
    let mut rows = vec![0.0; v.len()];
    for y in 0..h {
        line(&|x| v[y * w + x], w, &mut |x, s| rows[y * w + x] = s);
    }
    let mut out = vec![0.0; v.len()];
    for x in 0..w {
        line(&|y| rows[y * w + x], h, &mut |y, s| out[y * w + x] = s);
    }
    out
}

/// Evens out noise and texture but keeps edges.
fn smooth(labs: &[Lab], w: usize) -> Vec<Lab> {
    let h = labs.len() / w;
    (0..labs.len())
        .into_par_iter()
        .map(|i| {
            let (x, y, c) = (i % w, i / w, labs[i]);
            let (mut sum, mut total) = ([0.0; 3], 0.0);
            for v in y.saturating_sub(2)..(y + 3).min(h) {
                for u in x.saturating_sub(2)..(x + 3).min(w) {
                    let o = labs[v * w + u];
                    let far = (x.abs_diff(u).pow(2) + y.abs_diff(v).pow(2)) as f32;
                    let k = (-gap2(o, c) / (2.0 * 0.08 * 0.08) - far / 18.0).exp();
                    (0..3).for_each(|j| sum[j] += k * o[j]);
                    total += k;
                }
            }
            sum.map(|s| s / total)
        })
        .collect()
}

/// 0..1: where skin is. Color decides, strictly away from the faces, because
/// cream clothes and wood have the color of skin too.
pub(crate) fn skin_map(sample: &Sample) -> Vec<f32> {
    let labs: Vec<Lab> = sample.pixels.par_iter().map(|c| oklab(*c)).collect();
    let mut map = found_skin(sample, &labs);
    for (v, mark) in map.iter_mut().zip(sample.marks()) {
        match mark {
            1 => *v = 1.0,
            0 => {}
            _ => *v = 0.0,
        }
    }
    map
}

fn found_skin(sample: &Sample, labs: &[Lab]) -> Vec<f32> {
    // Marked by hand only: nothing else tells where to look.
    let Some(skin) = sample.skin.map(oklab).filter(|_| !sample.faces.is_empty() || sample.marks().is_empty())
    else {
        return vec![0.0; labs.len()];
    };
    let (w, h) = (sample.width, sample.height());
    let own = paint(skin);
    (0..labs.len())
        .into_par_iter()
        .map(|i| {
            let person = if sample.has_person { sample.subject[i] } else { 1.0 };
            let (x, y) = ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
            let (x, y) = (x / w as f32, y / h as f32);
            let near = |f: &Face| {
                let (u, v) = ((x - f.x) / f.w, (y - f.y) / f.h);
                let ear = (-0.15..1.15).contains(&u) && (0.25..0.8).contains(&v);
                (0.05..0.95).contains(&u) && (0.5..1.45).contains(&v) || ear && labs[i][0] > skin[0] - 0.22
            };
            let c = labs[i];
            let p = paint(c);
            let gap = (p[0] - own[0]).hypot(p[1] - own[1]);
            let darker = 0.2 * (c[0] - skin[0]).min(0.0);
            let color = if sample.faces.iter().any(near) {
                (-0.5 * (gap.hypot(darker) / 0.035).powi(2)).exp()
            } else {
                let lighter = 0.28 * (c[0] - skin[0]).max(0.0);
                (-0.5 * (gap.hypot(darker).hypot(lighter) / 0.014).powi(2)).exp()
            };
            // Eyes, lips and beard count as skin, but not hair along the cheeks.
            let dark = ((skin[0] - c[0] - 0.2) / 0.12).clamp(0.0, 1.0);
            let face = sample.faces.iter().map(|f| f.cover(x, y) * (1.0 - dark * f.edge(x, y)));
            color.max(face.fold(0.0, f32::max)) * person
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
struct Part {
    /// Part of the photo, 0..1.
    share: f32,
    middle: Lab,
    /// 1: on the person or main object.
    subject: f32,
    /// Outline compared with area: high for thin lines and speckles.
    rough: f32,
    /// Keeps its own color.
    hair: bool,
    /// Because someone marked it so.
    kept: bool,
}

/// A photo cut into parts. Does not depend on the style.
#[derive(Debug)]
pub(crate) struct Parts {
    w: usize,
    h: usize,
    has_person: bool,
    labs: Vec<Lab>,
    label: Vec<u8>,
    parts: Vec<Part>,
    /// Parts, plus one for skin if there is any.
    layers: usize,
    /// For each pixel and layer: how much of the layer is here, as a linear
    /// function of the full-size pixel's color. Follows edges that this small
    /// copy cannot show.
    cover: Vec<[f32; 4]>,
    /// The same by color alone, for LUTs.
    by_color: Vec<f32>,
}

impl Parts {
    pub fn new(sample: &Sample) -> Self {
        let (w, h) = (sample.width, sample.height());
        let labs: Vec<Lab> = sample.pixels.par_iter().map(|c| oklab(*c)).collect();
        let soft = smooth(&labs, w);
        let skin = skin_map(sample);
        let (label, parts) = cut(sample, &soft, &skin);
        let layers = parts.len() + usize::from(sample.skin.is_some());
        let masks: Vec<Vec<f32>> = (0..layers)
            .map(|k| {
                let id = if k < parts.len() { k as u8 } else { SKIN };
                label.iter().map(|l| f32::from(*l == id)).collect()
            })
            .collect();
        let mut cover = follow_edges(&sample.pixels, w, &masks);
        let near: Vec<Vec<f32>> = masks.iter().map(|m| blur(m, w, 3)).collect();
        let mark = |i: usize| sample.marks().get(i).copied().unwrap_or(0);
        let is_hair = |k: usize| parts.get(k).is_some_and(|p| p.hair);
        for i in 0..label.len() {
            let own = if label[i] == SKIN { layers - 1 } else { label[i] as usize };
            let cover = &mut cover[i * layers..][..layers];
            // Colors like those of the skin must not pull its layer out of the
            // mask, and nothing of it remains where it was wiped off.
            for k in 0..layers {
                let gone = match k < parts.len() {
                    _ if k == own => 0.0,
                    false if mark(i) < 0 => 1.0,
                    false => 1.0 - (4.0 * near[k][i]).min(1.0),
                    true if mark(i) == OTHER_MARK && is_hair(k) => 1.0,
                    true => 0.0,
                };
                for c in 0..4 {
                    let part = gone * cover[k][c];
                    cover[k][c] -= part;
                    cover[own][c] += part;
                }
            }
            // Away from its edges, hair is hair whatever its color.
            if is_hair(own) || mark(i) == OTHER_MARK {
                let inside = ((near[own][i] - 0.6) / 0.35).clamp(0.0, 1.0);
                for (k, c) in cover.iter_mut().enumerate() {
                    c.iter_mut().for_each(|v| *v *= 1.0 - inside);
                    c[3] += if k == own { inside } else { 0.0 };
                }
            }
        }
        // What was added by hand counts in full, with a slightly soft edge.
        if sample.marks().iter().any(|m| *m > 0) {
            let marked: Vec<f32> = sample.marks().iter().map(|m| f32::from(*m > 0)).collect();
            let near = blur(&marked, w, 1);
            let soft: Vec<Vec<f32>> = masks.iter().map(|m| blur(m, w, 1)).collect();
            for (i, near) in near.iter().enumerate().filter(|(i, _)| marked[*i] > 0.0) {
                for (k, m) in soft.iter().enumerate() {
                    let c = &mut cover[i * layers + k];
                    c.iter_mut().for_each(|v| *v *= 1.0 - near);
                    c[3] += near * m[i];
                }
            }
        }
        let by_color = color_grid(&sample.pixels, &label, layers);
        Self { w, h, has_person: sample.has_person, labs, label, parts, layers, cover, by_color }
    }


    /// How far brightness may move. A wall behind a person can go from dark to
    /// white; a whole scene cannot go from night to day.
    fn most_change(&self) -> f32 {
        if self.has_person { 0.6 } else { 0.3 }
    }

    /// Weights of all layers at a place (0..1) in the photo.
    fn weights_at(&self, c: Rgb, x: f32, y: f32, out: &mut [f32]) {
        let axis = |v: f32, n: usize| {
            let p = (v * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
            let i = (p as usize).min(n.saturating_sub(2));
            (i, (i + 1).min(n - 1), p - i as f32)
        };
        let ((x0, x1, tx), (y0, y1, ty)) = (axis(x, self.w), axis(y, self.h));
        let c = c.map(|v| v.clamp(0.0, 1.0));
        out.fill(0.0);
        for (px, py, t) in [
            (x0, y0, (1.0 - tx) * (1.0 - ty)),
            (x1, y0, tx * (1.0 - ty)),
            (x0, y1, (1.0 - tx) * ty),
            (x1, y1, tx * ty),
        ] {
            let start = (py * self.w + px) * self.layers;
            for (o, k) in out.iter_mut().zip(&self.cover[start..start + self.layers]) {
                *o += t * (k[0] * c[0] + k[1] * c[1] + k[2] * c[2] + k[3]);
            }
        }
        normalize(out);
    }

    /// Only for photos with skin: its layer is the last one.
    pub fn skin_at(&self, c: Rgb, x: f32, y: f32) -> f32 {
        let mut room = [0.0; 12];
        let weights = &mut room[..self.layers];
        self.weights_at(c, x, y, weights);
        weights[self.layers - 1]
    }

    pub fn hair_at(&self, c: Rgb, x: f32, y: f32) -> f32 {
        let mut room = [0.0; 12];
        let weights = &mut room[..self.layers];
        self.weights_at(c, x, y, weights);
        weights.iter().zip(&self.parts).filter(|(_, p)| p.hair).map(|(w, _)| w).sum()
    }

    fn weights_of(&self, c: Rgb, out: &mut [f32]) {
        let p = c.map(|v| place(v, GRID));
        out.fill(0.0);
        for corner in 0..8 {
            let (mut t, mut i) = (1.0, 0);
            for (axis, (cell, part)) in p.iter().enumerate() {
                let up = corner >> axis & 1;
                t *= if up == 1 { *part } else { 1.0 - part };
                i = i * GRID + cell + up;
            }
            for (o, v) in out.iter_mut().zip(&self.by_color[i * self.layers..]) {
                *o += t * v;
            }
        }
        normalize(out);
    }
}

fn normalize(w: &mut [f32]) {
    w.iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0));
    let sum: f32 = w.iter().sum();
    if sum < 1e-4 {
        w[0] = 1.0;
    } else {
        w.iter_mut().for_each(|v| *v /= sum);
    }
}

/// How two groups of pixels touch.
#[derive(Clone, Copy, Default)]
struct Border {
    count: f32,
    step: f32,
}

/// Pixels that belong to the head but are not skin: hair, glasses, beard.
/// Shoulders can reach above the chin and have the color of the hair, so next
/// to the face only what hangs down from the top of the head counts.
fn find_head(sample: &Sample, labs: &[Lab], skin: &[f32]) -> Vec<bool> {
    let (w, h) = (sample.width, sample.height());
    let mut all = vec![false; labs.len()];
    if !sample.has_person {
        return all;
    }
    let mut one = vec![false; labs.len()];
    for f in &sample.faces {
        one.fill(false);
        for i in 0..labs.len() {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            let (u, v) = ((x - f.x) / f.w, (y - f.y) / f.h);
            let inside = (-0.6..1.6).contains(&u) && (-0.8..0.95).contains(&v);
            if !inside || sample.subject[i] <= 0.5 || skin[i] >= 0.5 {
                continue;
            }
            let hangs = || {
                let above = i.wrapping_sub(w);
                let left = if i % w > 0 { above.wrapping_sub(1) } else { above };
                let right = if i % w + 1 < w { above.wrapping_add(1) } else { above };
                [above, left, right]
                    .into_iter()
                    .any(|j| j < i && one[j] && distance2(labs[i], labs[j]).sqrt() < 0.15)
            };
            // Glasses and beard. The corners below may already be shoulders.
            let on_face = ((u - 0.5) / 0.48).hypot((v - 0.45) / 0.5) < 1.0;
            one[i] = v < 0.45 || on_face || hangs();
        }
        all.iter_mut().zip(&one).for_each(|(a, o)| *a |= o);
    }
    all
}

fn cut(sample: &Sample, labs: &[Lab], skin: &[f32]) -> (Vec<u8>, Vec<Part>) {
    const STEP: usize = 3;
    let (w, h) = (sample.width, sample.height());
    let total = labs.len() as f32;
    let on_subject = |i: usize| sample.subject.get(i).is_some_and(|m| *m > 0.5);
    let by_hand = |i: usize| sample.marks().get(i).copied().unwrap_or(0);
    // Without skin there, the rest is up to the app.
    let mark = |i: usize| if by_hand(i) == -1 { 0 } else { by_hand(i) };
    let head = find_head(sample, labs, skin);
    // 0 and 1: background and subject.
    let kind: Vec<u8> = (0..labs.len())
        .map(|i| match on_subject(i) {
            _ if skin[i] >= 0.5 => SKIN,
            _ if mark(i) == KEEP_MARK => KEPT,
            true if head[i] && mark(i) == 0 => HEAD,
            on => u8::from(on),
        })
        .collect();

    let mut centers: Vec<Lab> = Vec::new();
    let mut side: Vec<u8> = Vec::new();
    let mut range = [(0, 0); 2];
    for s in 0..2u8 {
        let all: Vec<Lab> =
            labs.iter().zip(&kind).filter(|(_, k)| **k == s).map(|(c, _)| feature(*c)).collect();
        range[s as usize] = (centers.len(), centers.len());
        if all.is_empty() {
            continue;
        }
        let few: Vec<Lab> = all.iter().copied().step_by(1 + all.len() / 8000).collect();
        let count = if (all.len() as f32) < 0.004 * total { 1 } else { 7 };
        for (c, _) in k_means_from(&few, count, 15, gap2) {
            centers.push(c);
            side.push(s);
        }
        range[s as usize].1 = centers.len();
    }
    let mut label: Vec<u8> = labs
        .par_iter()
        .zip(&kind)
        .map(|(c, k)| match *k {
            SKIN | HEAD | KEPT => *k,
            s => {
                let (from, to) = range[s as usize];
                (from + nearest(feature(*c), &centers[from..to], gap2)) as u8
            }
        })
        .collect();

    let n = centers.len();
    let mut sum = vec![[0.0f64; 3]; n];
    let mut count = vec![0.0f32; n];
    let mut border = vec![vec![Border::default(); n]; n];
    for (i, l) in label.iter().enumerate() {
        let a = *l as usize;
        if a >= n {
            continue;
        }
        let f = feature(labs[i]);
        (0..3).for_each(|k| sum[a][k] += f[k] as f64);
        count[a] += 1.0;
        let right = (i % w + STEP < w).then_some(i + STEP);
        let below = (i / w + STEP < h).then_some(i + STEP * w);
        for j in right.into_iter().chain(below) {
            let b = label[j] as usize;
            if b < n && b != a {
                let step = gap2(labs[i], labs[j]).sqrt().min(0.15);
                for (p, q) in [(a, b), (b, a)] {
                    border[p][q].count += 1.0;
                    border[p][q].step += step;
                }
            }
        }
    }

    // Join what belongs together until only clearly different parts remain.
    let mut alive: Vec<usize> = (0..n).filter(|i| count[*i] > 0.0).collect();
    let mut into: Vec<usize> = (0..n).collect();
    let middle = |sum: &[[f64; 3]], count: &[f32], i: usize| sum[i].map(|v| v as f32 / count[i]);
    while alive.len() > 1 {
        let mut best = (f32::INFINITY, 0, 0);
        for (x, &i) in alive.iter().enumerate() {
            for &j in &alive[..x] {
                let same_side = side[i] == side[j];
                // The outline of a person is certain; that of things is not.
                if !same_side && sample.has_person {
                    continue;
                }
                let (a, b) = (middle(&sum, &count, i), middle(&sum, &count, j));
                let mut score = gap2(a, b).sqrt() + if same_side { 0.0 } else { 0.01 };
                let e = border[i][j];
                let touch = e.count / (2 * STEP * w.min(h)) as f32;
                let step = e.step / e.count.max(1.0);
                let (p, q) = (ab(a), ab(b));
                let (tint, weak) = ((p[0] - q[0]).hypot(p[1] - q[1]), size(p).min(size(q)));
                let alike = tint < 0.05
                    || (tint < 0.16 && weak < 0.08)
                    || (cosine(p, q) > 0.9 && weak > 0.03);
                // No visible edge between them: one surface in uneven light.
                if same_side && touch > 0.12 && step < 0.065 && alike {
                    score = score.min(0.5 * step);
                }
                // The lit and the shaded side of one thing.
                if same_side && touch > 0.12 && tint < 0.03 {
                    score = score.min(0.25 / 0.35 * (a[0] - b[0]).abs());
                }
                if count[i].min(count[j]) < 0.015 * total {
                    score -= 0.1;
                }
                if score < best.0 {
                    best = (score, i, j);
                }
            }
        }
        if best.0 == f32::INFINITY || (best.0 > 0.05 && alive.len() <= 6) {
            break;
        }
        let (_, keep, gone) = best;
        for k in 0..3 {
            sum[keep][k] += sum[gone][k];
        }
        count[keep] += count[gone];
        for k in 0..n {
            let b = border[gone][k];
            for (p, q) in [(keep, k), (k, keep)] {
                border[p][q].count += b.count;
                border[p][q].step += b.step;
            }
        }
        border[keep][keep] = Border::default();
        into.iter_mut().filter(|v| **v == gone).for_each(|v| *v = keep);
        alive.retain(|v| *v != gone);
    }
    alive.sort_by(|a, b| count[*b].total_cmp(&count[*a]));

    let head = label.iter().filter(|l| **l == HEAD).count() as f32;
    let mut number = [0u8; 256];
    number[SKIN as usize] = SKIN;
    number[KEPT as usize] = KEPT;
    for i in 0..n {
        number[i] = alive.iter().position(|a| *a == into[i]).unwrap_or(0) as u8;
    }
    number[HEAD as usize] = if head > 0.0 { alive.len() as u8 } else { 0 };
    label.par_iter_mut().for_each(|l| *l = number[*l as usize]);
    if head > 0.0 {
        let id = alive.len() as u8;
        let hair = median(labs, &label, id);
        let near = |i: usize| {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            sample.faces.iter().any(|f| {
                let (u, v) = ((x - f.x) / f.w, (y - f.y) / f.h);
                (-0.6..1.6).contains(&u) && (-0.8..1.7).contains(&v)
            })
        };
        let like_hair = |px: &[usize]| {
            let middle: Lab = std::array::from_fn(|c| {
                px.iter().map(|i| labs[*i][c]).sum::<f32>() / px.len() as f32
            });
            distance2(middle, hair).sqrt() < 0.12
        };
        let on_person = |l: u8| side.get(alive.get(l as usize).map_or(usize::MAX, |i| *i)) == Some(&1);
        let before = label.clone();
        join_to_head(&mut label, w, w.min(h) / 130, id, on_person, near, like_hair);
        // A navy shirt is as dark as brown hair and can be in one patch with
        // it, but has another tint.
        let tint = |i: usize| size(mix(ab(labs[i]), 1.0, ab(hair), -1.0));
        for (i, l) in label.iter_mut().enumerate() {
            if mark(i) == OTHER_MARK || tint(i) > 0.05 {
                *l = before[i];
            }
        }
        // Light strands and the neck can end up with light clothes: what fits
        // badly there, but well to the head, stays natural.
        let middles: Vec<Lab> = (0..alive.len()).map(|k| median(labs, &label, k as u8)).collect();
        let own_skin = sample.skin.map(oklab);
        let neck = |i: usize| {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            // Collars can be cream, but not as colorful as skin.
            skin[i] > 0.1
                && own_skin.is_some_and(|s| size(paint(labs[i])) > 0.6 * size(paint(s)))
                && sample.faces.iter().any(|f| {
                    let (u, v) = ((x - f.x) / f.w, (y - f.y) / f.h);
                    (0.2..0.8).contains(&u) && (0.8..1.45).contains(&v)
                })
        };
        for (i, l) in label.iter_mut().enumerate() {
            if *l >= id || !on_person(*l) || mark(i) != 0 {
                continue;
            }
            let own = distance2(labs[i], middles[*l as usize]).sqrt();
            let strand = near(i)
                && own > 0.15
                && tint(i) < 0.05
                && distance2(labs[i], hair).sqrt() < 0.7 * own;
            if neck(i) && by_hand(i) == 0 {
                *l = SKIN;
            } else if strand || neck(i) {
                *l = id;
            }
        }
        // Dark hair next to a dark shirt of another tint: from the head on,
        // everything closer to the hair's tint is hair.
        let apart = |a: Lab, b: Lab| size(mix(ab(a), 1.0, ab(b), -1.0));
        let long = |i: usize| {
            let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
            sample.faces.iter().any(|f| {
                let (u, v) = ((x - f.x) / f.w, (y - f.y) / f.h);
                (-0.6..1.6).contains(&u) && (0.45..2.6).contains(&v)
            })
        };
        let mut next: Vec<usize> = (0..label.len()).filter(|i| label[*i] == id).collect();
        while let Some(i) = next.pop() {
            let (x, y) = (i % w, i / w);
            for v in y.saturating_sub(1)..(y + 2).min(h) {
                for u in x.saturating_sub(1)..(x + 2).min(w) {
                    let j = v * w + u;
                    let l = label[j];
                    if l >= id || !on_person(l) || mark(j) != 0 || !long(j) {
                        continue;
                    }
                    let own = middles[l as usize];
                    if apart(own, hair) > 0.04
                        && tint(j) < 0.7 * apart(labs[j], own)
                        && (labs[j][0] - hair[0]).abs() < 0.25
                    {
                        label[j] = id;
                        next.push(j);
                    }
                }
            }
        }
    }
    let pixels_of = |id: u8| pixels_of_label(&label, id);

    let skin_color = sample.skin.map(oklab);
    let mut parts: Vec<Part> = alive
        .iter()
        .enumerate()
        .map(|(id, &i)| {
            let middle = median(labs, &label, id as u8);
            let edge: f32 =
                alive.iter().filter(|j| **j != i).map(|j| border[i][*j].count).sum::<f32>();
            let hair = skin_color.is_some_and(|s| {
                side[i] == 1
                    && middle[0] < s[0] - 0.15
                    && size(ab(middle)) > 0.012
                    && cosine(ab(middle), ab(s)) > 0.8
            });
            Part {
                share: pixels_of(id as u8) / total,
                middle,
                subject: side[i] as f32,
                rough: edge / (2 * STEP) as f32 / count[i],
                hair: hair && id > 0,
                kept: false,
            }
        })
        .collect();
    if head > 0.0 || parts.is_empty() {
        let id = parts.len() as u8;
        let middle = if head > 0.0 { median(labs, &label, id) } else { [0.5, 0.0, 0.0] };
        let share = pixels_of(id) / total;
        parts.push(Part { share, middle, subject: 1.0, rough: 0.0, hair: true, kept: false });
    }
    if head > 0.0 {
        tidy_hair(sample, labs, &mut label, &parts);
    }
    if label.contains(&KEPT) {
        let (share, middle) = (pixels_of_label(&label, KEPT) / total, median(labs, &label, KEPT));
        let id = parts.len() as u8;
        label.iter_mut().filter(|l| **l == KEPT).for_each(|l| *l = id);
        parts.push(Part { share, middle, subject: 1.0, rough: 0.0, hair: true, kept: true });
    }
    recolor_removed(sample, labs, &mut label, &parts);
    (label, parts)
}

fn pixels_of_label(label: &[u8], id: u8) -> f32 {
    label.iter().filter(|l| **l == id).count() as f32
}

/// All pixels less than `reach` steps from each other for which `same` holds.
fn connected(start: usize, w: usize, reach: usize, seen: &mut [bool], same: impl Fn(usize) -> bool) -> Vec<usize> {
    let h = seen.len() / w;
    seen[start] = true;
    let (mut area, mut next) = (vec![start], 0);
    while next < area.len() {
        let (x, y) = (area[next] % w, area[next] / w);
        next += 1;
        for v in y.saturating_sub(reach)..(y + reach + 1).min(h) {
            for u in x.saturating_sub(reach)..(x + reach + 1).min(w) {
                let j = v * w + u;
                if !seen[j] && same(j) {
                    seen[j] = true;
                    area.push(j);
                }
            }
        }
    }
    area
}

/// The last part is the hair on the head. Light strands within it are hair
/// too, though they look like skin or a light jacket; dark folds far from it
/// are not, though they look like hair.
fn tidy_hair(sample: &Sample, labs: &[Lab], label: &mut [u8], parts: &[Part]) {
    let w = sample.width;
    let head = (parts.len() - 1) as u8;
    let middle = parts[head as usize].middle;
    let mark = |i: usize| sample.marks().get(i).copied().unwrap_or(0);
    let is_hair = |l: u8| parts.get(l as usize).is_some_and(|p| p.hair);
    let around = |area: &[usize], before: &[u8]| {
        let mut count = [0usize; 256];
        for i in area {
            let (x, y) = (i % w, i / w);
            let sides = [
                (x > 0).then(|| i - 1),
                (x + 1 < w).then_some(i + 1),
                (y > 0).then(|| i - w),
                (i + w < before.len()).then_some(i + w),
            ];
            sides.into_iter().flatten().for_each(|j| count[before[j] as usize] += 1);
        }
        count
    };
    let before = label.to_vec();
    let mut seen = vec![false; label.len()];
    for start in 0..label.len() {
        if seen[start] || !is_hair(before[start]) {
            continue;
        }
        let area = connected(start, w, 3, &mut seen, |j| is_hair(before[j]));
        if area.iter().any(|i| before[*i] == head) {
            continue;
        }
        let count = around(&area, &before);
        let clothes = (0..parts.len()).filter(|k| !parts[*k].hair && parts[*k].subject > 0.5);
        if let Some(k) = clothes.max_by_key(|k| count[*k]).filter(|k| count[*k] > 0) {
            area.iter().for_each(|i| label[*i] = k as u8);
        }
    }
    let before = label.to_vec();
    seen.fill(false);
    for start in 0..label.len() {
        let own = before[start];
        if seen[start] || own == KEPT || is_hair(own) {
            continue;
        }
        let area = connected(start, w, 1, &mut seen, |j| before[j] == own);
        if area.len() as f32 > 0.02 * label.len() as f32 || area.iter().any(|i| mark(*i) == 1 || mark(*i) == OTHER_MARK) {
            continue;
        }
        let count = around(&area, &before);
        let all: usize = count.iter().sum::<usize>() - count[own as usize];
        let hair: usize = (0..parts.len()).filter(|k| parts[*k].hair).map(|k| count[k]).sum();
        let c = average(&area.iter().map(|i| labs[*i]).collect::<Vec<_>>());
        let tint = size(mix(ab(c), 1.0, ab(middle), -1.0));
        if hair as f32 > 0.7 * all as f32 && tint < 0.06 && (c[0] - middle[0]).abs() < 0.35 {
            area.iter().for_each(|i| label[*i] = head);
        }
    }
}

/// Hair that was marked to take the style's colors becomes clothes. All of one area joins the
/// same part: strand by strand it would get patches of several colors.
fn recolor_removed(sample: &Sample, labs: &[Lab], label: &mut [u8], parts: &[Part]) {
    let marks = sample.marks();
    if !marks.contains(&OTHER_MARK) {
        return;
    }
    let w = sample.width;
    let bare = sample.without_marks();
    let (auto, auto_parts) = cut(&bare, labs, &skin_map(&bare));
    let is_hair = |parts: &[Part], l: u8| parts.get(l as usize).is_some_and(|p| p.hair);
    let todo: Vec<bool> = (0..label.len())
        .map(|i| {
            marks[i] == OTHER_MARK && (is_hair(&auto_parts, auto[i]) || is_hair(parts, label[i]))
        })
        .collect();
    let sides = |i: usize| {
        let (x, y) = (i % w, i / w);
        [
            (x > 0).then(|| i - 1),
            (x + 1 < w).then_some(i + 1),
            (y > 0).then(|| i - w),
            (i + w < labs.len()).then_some(i + w),
        ]
        .into_iter()
        .flatten()
    };
    // Everything that hangs together with `start` and is `alike`.
    let area_from = |start: usize, seen: &mut [bool], alike: &dyn Fn(usize) -> bool| {
        seen[start] = true;
        let (mut area, mut next) = (vec![start], 0);
        while next < area.len() {
            for j in sides(area[next]) {
                if !seen[j] && alike(j) {
                    seen[j] = true;
                    area.push(j);
                }
            }
            next += 1;
        }
        area
    };
    let usual = |area: &[usize]| -> Lab {
        std::array::from_fn(|k| {
            let mut v: Vec<f32> = area.iter().map(|i| labs[*i][k]).collect();
            let m = v.len() / 2;
            *v.select_nth_unstable_by(m, f32::total_cmp).1
        })
    };
    let mut seen = vec![false; label.len()];
    let mut areas = Vec::new();
    for start in 0..label.len() {
        if todo[start] && !seen[start] {
            areas.push(area_from(start, &mut seen, &|j| todo[j]));
        }
    }
    areas.sort_by_key(|a| std::cmp::Reverse(a.len()));
    for mut area in areas {
        let middle = usual(&area);
        let on = area.iter().filter(|i| sample.subject.get(**i).is_some_and(|m| *m > 0.5)).count();
        let on = f32::from(2 * on > area.len());
        let far = |p: &Part| gap2(middle, p.middle).sqrt() + 0.2 * (p.subject - on).abs();
        let best = (0..parts.len())
            .filter(|k| !parts[*k].hair)
            .min_by(|a, b| far(&parts[*a]).total_cmp(&far(&parts[*b])));
        let Some(best) = best else { continue };
        // Light strands went to light clothes. Enclosed by what was wiped and
        // of about the same tint, they are still hair.
        for n in 0..area.len() {
            for j in sides(area[n]) {
                if seen[j] || marks[j] != OTHER_MARK {
                    continue;
                }
                let before = &*label;
                let strand = area_from(j, &mut seen, &|k| before[k] == before[j] && !todo[k]);
                let c = usual(&strand);
                let tint = size(mix(ab(c), 1.0, ab(middle), -1.0));
                let alike = tint < 0.06 && (c[0] - middle[0]).abs() < 0.35;
                if alike && strand.iter().all(|k| marks[*k] == OTHER_MARK) {
                    area.extend(strand);
                }
            }
        }
        area.iter().for_each(|i| label[*i] = best as u8);
        // Tips and single hairs that went to the clothes or wall behind them.
        while let Some(i) = area.pop() {
            for j in sides(i) {
                let l = label[j] as usize;
                if marks[j] != OTHER_MARK || l == best || l >= parts.len() || parts[l].hair {
                    continue;
                }
                let own = distance2(labs[j], parts[l].middle).sqrt();
                let tint = size(mix(ab(labs[j]), 1.0, ab(middle), -1.0));
                if own > 0.1 && tint < 0.06 && distance2(labs[j], middle).sqrt() < 0.7 * own {
                    label[j] = best as u8;
                    area.push(j);
                }
            }
        }
    }
}

/// Hair and shadows below the chin belong to the head, not to the dark shirt
/// next to them: gives the head every patch that touches it, looks like hair
/// and stays close to the face. A whole shirt reaches further down. Links
/// thinner than about twice `thin` do not count: strands of hair hang down
/// into the shirt.
fn join_to_head(
    label: &mut [u8],
    w: usize,
    thin: usize,
    head: u8,
    on_person: impl Fn(u8) -> bool,
    near: impl Fn(usize) -> bool,
    like_hair: impl Fn(&[usize]) -> bool,
) {
    let h = label.len() / w;
    let around = |i: usize, reach: usize| {
        let (x, y) = (i % w, i / w);
        (y.saturating_sub(reach)..(y + reach + 1).min(h)).flat_map(move |v| {
            (x.saturating_sub(reach)..(x + reach + 1).min(w)).map(move |u| v * w + u)
        })
    };
    let before = label.to_vec();
    let label_in = &before;
    let thick: Vec<bool> = (0..label.len())
        .into_par_iter()
        .map(|i| around(i, thin).all(|j| label_in[j] == label_in[i]))
        .collect();
    let mut seen = vec![false; label.len()];
    let mut patches = Vec::new();
    for start in 0..label.len() {
        let own = label_in[start];
        if seen[start] || !thick[start] || own == 0 || !on_person(own) {
            continue;
        }
        seen[start] = true;
        let (mut patch, mut next, mut touches) = (vec![start], 0, false);
        while next < patch.len() {
            let i = patch[next];
            next += 1;
            for j in around(i, 1) {
                if label_in[j] == own && thick[j] && !seen[j] {
                    seen[j] = true;
                    patch.push(j);
                }
            }
            touches = touches
                || around(i, thin + 1).any(|j| label_in[j] == head || label_in[j] == SKIN);
        }
        let close = patch.iter().filter(|i| near(**i)).count();
        if touches && close as f32 > 0.8 * patch.len() as f32 && like_hair(&patch) {
            patches.push((own, patch));
        }
    }
    for (own, patch) in patches {
        for j in patch.iter().flat_map(|i| around(*i, thin + 1)) {
            if label_in[j] == own {
                label[j] = head;
            }
        }
    }
}

fn median(labs: &[Lab], label: &[u8], id: u8) -> Lab {
    let own: Vec<Lab> = labs.iter().zip(label).filter(|(_, l)| **l == id).map(|(c, _)| *c).collect();
    if own.is_empty() {
        return [0.5, 0.0, 0.0];
    }
    std::array::from_fn(|k| {
        let mut v: Vec<f32> = own.iter().map(|c| c[k]).collect();
        let m = v.len() / 2;
        *v.select_nth_unstable_by(m, f32::total_cmp).1
    })
}

/// Guided filter (He et al.): each mask becomes a local linear function of the
/// picture's color, so that it follows the picture's own edges.
fn follow_edges(pixels: &[Rgb], w: usize, masks: &[Vec<f32>]) -> Vec<[f32; 4]> {
    const EPS: f32 = 4e-4;
    let n = pixels.len();
    let r = (w.min(n / w) / 60).max(3);
    let guide: Vec<Rgb> = pixels.iter().map(|c| c.map(|v| v.clamp(0.0, 1.0))).collect();
    let product = |f: &(dyn Fn(usize) -> f32 + Sync)| {
        blur(&(0..n).map(f).collect::<Vec<f32>>(), w, r)
    };
    let mean: Vec<Vec<f32>> = (0..3).into_par_iter().map(|c| product(&|i| guide[i][c])).collect();
    const PAIRS: [(usize, usize); 6] = [(0, 0), (0, 1), (0, 2), (1, 1), (1, 2), (2, 2)];
    let cov: Vec<Vec<f32>> = PAIRS
        .into_par_iter()
        .map(|(a, b)| {
            let mut v = product(&|i| guide[i][a] * guide[i][b]);
            for i in 0..n {
                v[i] -= mean[a][i] * mean[b][i];
                if a == b {
                    v[i] += EPS;
                }
            }
            v
        })
        .collect();
    let layers: Vec<[Vec<f32>; 4]> = masks
        .par_iter()
        .map(|mask| {
            let m = blur(mask, w, r);
            let cross: [Vec<f32>; 3] = std::array::from_fn(|c| product(&|i| guide[i][c] * mask[i]));
            let mut k: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; n]);
            for i in 0..n {
                let d: [f32; 3] = std::array::from_fn(|c| cross[c][i] - mean[c][i] * m[i]);
                let a = solve(std::array::from_fn(|p| cov[p][i]), d);
                (0..3).for_each(|c| k[c][i] = a[c]);
                k[3][i] = m[i] - (0..3).map(|c| a[c] * mean[c][i]).sum::<f32>();
            }
            k.map(|v| blur(&v, w, r))
        })
        .collect();
    let mut out = Vec::with_capacity(n * layers.len());
    for i in 0..n {
        out.extend(layers.iter().map(|l| std::array::from_fn(|c| l[c][i])));
    }
    out
}

/// Solves a symmetric 3x3 system given as [xx, xy, xz, yy, yz, zz].
fn solve(m: [f32; 6], d: [f32; 3]) -> [f32; 3] {
    let [a, b, c, e, f, g] = m.map(f64::from);
    let d = d.map(f64::from);
    let (p, q, r) = (e * g - f * f, c * f - b * g, b * f - c * e);
    let det = a * p + b * q + c * r;
    let (s, t, u) = (a * g - c * c, b * c - a * f, a * e - b * b);
    [
        ((p * d[0] + q * d[1] + r * d[2]) / det) as f32,
        ((q * d[0] + s * d[1] + t * d[2]) / det) as f32,
        ((r * d[0] + t * d[1] + u * d[2]) / det) as f32,
    ]
}

/// Which layer each color mostly belongs to, spread to colors the photo lacks.
fn color_grid(pixels: &[Rgb], label: &[u8], layers: usize) -> Vec<f32> {
    let cells = GRID * GRID * GRID;
    let mut grid = vec![0.0f32; cells * layers];
    for (c, l) in pixels.iter().zip(label) {
        let layer = if *l == SKIN { layers - 1 } else { *l as usize };
        let i = c.iter().fold(0, |i, v| {
            i * GRID + (v.clamp(0.0, 1.0) * (GRID - 1) as f32).round() as usize
        });
        grid[i * layers + layer] += 1.0;
    }
    let enough = pixels.len() as f32 * 2e-5 + 1.0;
    for g in grid.chunks_exact_mut(layers) {
        let sum = g.iter().sum::<f32>().max(enough);
        g.iter_mut().for_each(|v| *v /= sum);
    }
    let own = grid.clone();
    for _ in 0..3 * GRID {
        let before = grid.clone();
        grid.par_chunks_exact_mut(layers).enumerate().for_each(|(i, g)| {
            let known: f32 = own[i * layers..][..layers].iter().sum();
            let (r, gr, b) = (i / GRID / GRID, i / GRID % GRID, i % GRID);
            let mut sum = vec![0.0; layers];
            for (v, step) in [(r, GRID * GRID), (gr, GRID), (b, 1)] {
                for j in [(v > 0).then(|| i - step), (v + 1 < GRID).then(|| i + step)] {
                    let Some(j) = j else { continue };
                    sum.iter_mut().zip(&before[j * layers..]).for_each(|(s, o)| *s += o);
                }
            }
            let all = sum.iter().sum::<f32>().max(1e-9);
            // A little of the neighbors everywhere avoids hard steps.
            let keep = 0.7 * known;
            let scale = known.max(1e-6);
            for k in 0..layers {
                g[k] = keep * own[i * layers + k] / scale + (1.0 - keep) * sum[k] / all;
            }
        });
    }
    grid
}

/// One color of the style, from its shadows to its highlights.
#[derive(Clone, Debug)]
struct Ink {
    color: Lab,
    share: f32,
    /// Sorted lightness of its pixels.
    light: Vec<f32>,
    ramp: [Ab; N],
    /// How much of it lies on people or the main object, and on skin.
    subject: f32,
    skin: f32,
}

/// All shades of one hue together.
#[derive(Clone, Debug)]
struct Family {
    ink: Ink,
    /// For each of the major colors: whether it belongs here.
    has: Vec<bool>,
}

/// What a style gives. Does not depend on the photo.
#[derive(Debug)]
pub(crate) struct Inks {
    inks: Vec<Ink>,
    /// Largest first: the style's main color.
    families: Vec<Family>,
    /// Darkest and lightest 5%.
    span: (f32, f32),
    vivid: f32,
    has_subject: bool,
    /// See `emphasis`.
    strong: f32,
    pub profile: Profile,
}

impl Inks {
    pub fn new(sample: &Sample) -> Option<Self> {
        let all: Vec<Lab> = sample.pixels.iter().map(|c| oklab(*c)).collect();
        // The palette is the world around the people; skin has its own profile.
        let skin = skin_map(sample);
        let around: Vec<Lab> =
            all.iter().zip(&skin).filter(|(_, s)| **s < 0.5).map(|(c, _)| *c).collect();
        let use_skin = (around.len() as f32) < 0.25 * all.len() as f32;
        let around = if use_skin { all.clone() } else { around };
        let found = majors(&around)?;
        let strong = emphasis(&around);
        let colors: Vec<Lab> = found.iter().map(|f| f.0).collect();
        let bold: Vec<Lab> = colors.iter().map(|c| emphasize(*c, strong)).collect();
        let mut group = vec![Vec::new(); found.len()];
        let mut on = vec![[0.0f32; 2]; found.len()];
        let step = 1 + all.len() / 40_000;
        for (i, c) in all.iter().enumerate().step_by(step) {
            if skin[i] >= 0.5 && !use_skin {
                continue;
            }
            let k = nearest(emphasize(*c, strong), &bold, distance2);
            group[k].push(*c);
            on[k][0] += sample.subject.get(i).copied().unwrap_or(0.0);
            on[k][1] += skin[i];
        }

        // Shades of one hue, and neighboring grays, are one main color.
        let mut family: Vec<usize> = (0..found.len()).collect();
        for i in 0..found.len() {
            for j in 0..i {
                let (a, b) = (colors[i], colors[j]);
                let (p, q) = (size(paint(a)), size(paint(b)));
                let apart = (a[0] - b[0]).abs();
                let gray = 0.08 / strong;
                let hue = p.min(q) > gray && cosine(ab(a), ab(b)) > 0.92 && apart < 0.45;
                if hue || (p.max(q) <= gray && apart < 0.2 && cosine_or_gray(a, b)) {
                    let (from, to) = (family[i], family[j]);
                    family.iter_mut().filter(|f| **f == from).for_each(|f| *f = to);
                }
            }
        }
        let ink = |color: Lab, share: f32, px: &[Lab], on: [f32; 2]| {
            let n = px.len().max(1) as f32;
            let light = if px.is_empty() { vec![color[0]] } else { sorted_lightness(px.iter().copied()) };
            Ink { color, share, light, ramp: ramp(px, color), subject: on[0] / n, skin: on[1] / n }
        };
        let inks: Vec<Ink> =
            (0..found.len()).map(|k| ink(found[k].0, found[k].1, &group[k], on[k])).collect();
        let mut families: Vec<Family> = (0..found.len())
            .filter(|f| family.contains(f))
            .map(|f| {
                let has: Vec<bool> = family.iter().map(|g| *g == f).collect();
                let members = || inks.iter().enumerate().filter(|(k, _)| has[*k]);
                let share: f32 = members().map(|(_, i)| i.share).sum();
                let mut color = [0.0; 3];
                let mut px = Vec::new();
                for (k, i) in members() {
                    (0..3).for_each(|c| color[c] += i.color[c] * i.share / share);
                    px.extend_from_slice(&group[k]);
                }
                Family { ink: ink(color, share, &px, [0.0; 2]), has }
            })
            .collect();
        families.sort_by(|a, b| b.ink.share.total_cmp(&a.ink.share));

        let light = sorted_lightness(all.iter().copied().step_by(step));
        let chroma = all.iter().map(|c| size(ab(*c))).sum::<f32>() / all.len() as f32;
        let subject = sample.subject.iter().sum::<f32>() / all.len() as f32;
        let middle = average(&around);
        let profile = Profile {
            palette: roles(&families, strong),
            skin: sample.skin,
            light: [0.1, 0.5, 0.9].map(|q| quantile(&light, q)),
            separation: sample.skin.map(|s| Separation::between(oklab(s), middle)),
        };
        Some(Self {
            strong,
            profile,
            inks,
            families,
            span: (quantile(&light, 0.05), quantile(&light, 0.95)),
            // A black-and-white style takes the color out of everything.
            vivid: (chroma / 0.02).min(1.0),
            has_subject: subject > 0.02,
        })
    }
}

fn average(labs: &[Lab]) -> Lab {
    let n = labs.len().max(1) as f32;
    std::array::from_fn(|k| labs.iter().map(|c| c[k]).sum::<f32>() / n)
}

/// Main: the largest color. Second: large and different. Accent: the one that
/// stands out most from both for its size.
fn roles(families: &[Family], strong: f32) -> Vec<RoleColor> {
    let mut left: Vec<&Family> = families.iter().collect();
    let mut found: Vec<&Family> = vec![left.remove(0)];
    for power in [1.0, 0.35] {
        let stands_out = |f: &Family| {
            let gap = |o: &&Family| {
                distance2(emphasize(f.ink.color, strong), emphasize(o.ink.color, strong)).sqrt()
            };
            // Different enough is enough: the amount decides from there on.
            found.iter().map(gap).fold(0.12, f32::min) * f.ink.share.powf(power)
        };
        let best = (0..left.len()).max_by(|a, b| stands_out(left[*a]).total_cmp(&stands_out(left[*b])));
        let Some(best) = best else { break };
        found.push(left.remove(best));
    }
    [Role::Main, Role::Second, Role::Accent]
        .into_iter()
        .zip(found)
        .map(|(role, f)| RoleColor { role, color: srgb(f.ink.color), share: f.ink.share })
        .collect()
}

/// Average color at each lightness. Where there are few pixels, the color
/// `middle`, weaker toward black and white.
fn ramp(px: &[Lab], middle: Lab) -> [Ab; N] {
    const WIDTH: f32 = 0.08;
    let mut sum = [[0.0f32; 3]; N];
    for c in px {
        let i = (c[0].clamp(0.0, 1.0) * (N - 1) as f32).round() as usize;
        sum[i][0] += 1.0;
        sum[i][1] += c[1];
        sum[i][2] += c[2];
    }
    let level = middle[0].clamp(0.15, 0.85);
    let few = 0.04 * px.len() as f32 + 1.0;
    std::array::from_fn(|i| {
        let l = i as f32 / (N - 1) as f32;
        let f = if l < level {
            (l + FLOOR) / (level + FLOOR)
        } else {
            ((1.0 - l) / (1.0 - level)).sqrt()
        };
        let mut total = few;
        let mut color = [middle[1] * f * few, middle[2] * f * few];
        for (j, s) in sum.iter().enumerate() {
            let w = (-0.5 * ((i as f32 - j as f32) / (N - 1) as f32 / WIDTH).powi(2)).exp();
            total += w * s[0];
            color = mix(color, 1.0, [s[1], s[2]], w);
        }
        // Black and white have no color.
        let fade = (l / 0.08).min((1.0 - l) / 0.05).clamp(0.0, 1.0);
        color.map(|v| v / total * fade)
    })
}

/// Gives one set of lightness values the range and middle of another, without
/// crushing or exaggerating detail.
fn tone(from: &[f32], to: &[f32], amount: f32, most: f32) -> [f32; N] {
    const Q: usize = 33;
    let q = |i: usize| 0.01 + 0.98 * i as f32 / (Q - 1) as f32;
    let a: [f32; Q] = std::array::from_fn(|i| quantile(from, q(i)) + 1e-4 * i as f32);
    let middle = quantile(from, 0.5);
    let move_by = (quantile(to, 0.5) - middle) * amount;
    let too_far = move_by - move_by.clamp(-most, most);
    let goal: [f32; Q] =
        std::array::from_fn(|i| a[i] + (quantile(to, q(i)) - a[i]) * amount - too_far);
    let x = |i: usize| i as f32 / (N - 1) as f32;
    let wanted = |v: f32| {
        let k = a.partition_point(|p| *p < v).clamp(1, Q - 1);
        goal[k - 1] + (goal[k] - goal[k - 1]) * ((v - a[k - 1]) / (a[k] - a[k - 1])).clamp(0.0, 1.0)
    };
    let mut slope: [f32; N - 1] = std::array::from_fn(|i| {
        if x(i + 1) > a[0] && x(i) < a[Q - 1] {
            ((wanted(x(i + 1)) - wanted(x(i))) * (N - 1) as f32).clamp(0.5, 1.8)
        } else {
            1.0
        }
    });
    for _ in 0..6 {
        let p = slope;
        for i in 0..N - 1 {
            slope[i] = 0.25 * p[i.saturating_sub(1)] + 0.5 * p[i] + 0.25 * p[(i + 1).min(N - 2)];
        }
    }
    let mut y = [0.0; N];
    for i in 1..N {
        y[i] = y[i - 1] + slope[i - 1] / (N - 1) as f32;
    }
    let off = middle + move_by - too_far - at(&y, middle);
    y.map(|v| soft(v + off))
}

#[derive(Clone, Debug)]
enum Layer {
    /// Takes a color of the style.
    Ink {
        tone: [f32; N],
        ramp: [Ab; N],
        own: [Ab; N],
        /// How much differences from the part's usual color remain.
        keep: f32,
        /// 1: the style's color, 0: the own one, only tinted.
        amount: f32,
        main: Ab,
        vivid: f32,
    },
    /// As in the photo, without the light of the old background on it.
    Hair { own: Ab, glow: Ab, vivid: f32 },
    Skin { own: Lab, lighter: f32, turn: Ab, calm: Ab },
}

impl Layer {
    fn apply(&self, c: Lab) -> Lab {
        match self {
            Self::Ink { tone, ramp, own, keep, amount, main, vivid } => {
                let l = at(tone, c[0]);
                let rest = mix(ab(c), 1.0, at2(own, c[0]), -1.0);
                let calm = mix(ab(c), 0.75 * vivid, *main, 0.2 * vivid);
                let color = mix(mix(at2(ramp, l), *amount, calm, 1.0 - amount), 1.0, rest, *keep);
                [l, color[0], color[1]]
            }
            Self::Hair { own, glow, vivid } => {
                let much = size(*glow);
                let mut color = ab(c);
                if much > 0.05 {
                    let way = glow.map(|v| v / much);
                    let from = mix(color, 1.0, *own, -1.0);
                    let over = from[0] * way[0] + from[1] * way[1] - 0.1 * much;
                    color = mix(color, 1.0, way, -over.max(0.0));
                }
                [c[0], color[0] * vivid, color[1] * vivid]
            }
            Self::Skin { own, lighter, turn, calm } => {
                let near = (-0.5 * ((c[0] - own[0]) / 0.25).powi(2)).exp();
                let l = soft(c[0] + lighter * near);
                let (p, o) = (paint(c), paint(*own));
                let color = mix(rotate(o, *turn), 1.0, rotate(mix(p, 1.0, o, -1.0), *calm), 1.0);
                [l, color[0] * (l + FLOOR), color[1] * (l + FLOOR)]
            }
        }
    }
}

pub(crate) struct Options {
    /// 0: skin like the style's, 1: the photo's own.
    pub keep_skin: f32,
    /// Follow the style's shadows and highlights all the way.
    pub contrast: bool,
    /// How much the rest takes the style's other colors.
    pub accents: f32,
    /// Treat skin on its own, not like clothes and walls.
    pub skin_mask: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Grade {
    parts: Arc<Parts>,
    layers: Vec<Layer>,
}

impl Grade {
    pub fn fit(photo: &Sample, style: &Sample, options: Options) -> Option<Self> {
        let inks = style.inks()?;
        let parts = photo.parts();
        let amount = if options.contrast { 1.0 } else { 0.85 };
        let family = choose_main(&parts, &inks);
        let (main, vivid) = (ab(family.ink.color), inks.vivid);
        let picks = pair(&parts, &inks, family);
        let pixels_of = |id: u8, middle: Lab| {
            let own: Vec<Lab> =
                parts.labs.iter().zip(&parts.label).filter(|(_, l)| **l == id).map(|(c, _)| *c).collect();
            let light =
                if own.is_empty() { vec![middle[0]] } else { sorted_lightness(own.iter().copied()) };
            (own, light)
        };
        let colored = |ink: &Ink, middle: Lab, own: &[Lab], light: &[f32], much: f32| {
            let change = size(ab(ink.color)) / size(ab(middle)).max(0.03);
            Layer::Ink {
                tone: tone(light, &ink.light, amount, parts.most_change()),
                ramp: ink.ramp,
                own: ramp(own, middle),
                keep: 0.35 * vivid * (change + 0.3).min(1.0),
                amount: much,
                main,
                vivid,
            }
        };
        let mut layers = Vec::with_capacity(parts.layers);
        for (id, (part, pick)) in parts.parts.iter().zip(picks).enumerate() {
            let (own, light) = pixels_of(id as u8, part.middle);
            let Some(ink) = pick else {
                let own = ab(part.middle);
                let glow = if part.kept || !parts.has_person { [0.0; 2] } else { mix(ab(parts.parts[0].middle), 1.0, own, -1.0) };
                layers.push(Layer::Hair { own, glow, vivid });
                continue;
            };
            // A small colorful thing (a red car, an awning) stays what it is.
            let much = match () {
                _ if id == 0 => 1.0,
                _ if part.share < 0.03 && size(paint(part.middle)) > 0.12 => 0.4 * options.accents,
                _ => options.accents,
            };
            layers.push(colored(ink, part.middle, &own, &light, much));
        }
        if let (Some(skin), false) = (photo.skin.map(oklab), options.skin_mask) {
            // Like any other part: the major color of about the same lightness.
            let (own, light) = pixels_of(SKIN, skin);
            let gap = |i: &&Ink| (i.color[0] - skin[0]).abs();
            let ink = inks.inks.iter().min_by(|a, b| gap(a).total_cmp(&gap(b)))?;
            layers.push(colored(ink, skin, &own, &light, options.accents));
        } else if let Some(own) = photo.skin.map(oklab) {
            let mut target = skin_target(own, style.skin.map(oklab), options.keep_skin);
            if let Some(wanted) = inks.profile.separation {
                let step = 1 + parts.labs.len() / 20_000;
                let around: Vec<Lab> = (0..parts.labs.len())
                    .step_by(step)
                    .filter(|i| parts.label[*i] != SKIN)
                    .filter_map(|i| Some(layers.get(parts.label[i] as usize)?.apply(parts.labs[i])))
                    .collect();
                target = set_apart(target, own, average(&around), wanted, 1.0 - options.keep_skin);
            }
            let (o, t) = (paint(own), paint(target));
            // Turn and scale the color. Differences within the skin turn with
            // it but never grow, or cheeks would look blotchy.
            let k = 1.0 / (o[0] * o[0] + o[1] * o[1]).max(1e-5);
            let turn = [(t[0] * o[0] + t[1] * o[1]) * k, (t[1] * o[0] - t[0] * o[1]) * k];
            let limit = (2.5 / size(turn).max(1e-6)).min(1.0);
            let turn = turn.map(|v| v * limit);
            let calm = (1.0 / size(turn).max(1e-6)).min(1.0);
            layers.push(Layer::Skin {
                own,
                lighter: target[0] - own[0],
                turn,
                calm: turn.map(|v| v * calm),
            });
        }
        Some(Self { parts, layers })
    }

    /// `place`: where in the photo, 0..1. Without it, color alone decides
    /// which part it belongs to.
    pub fn apply(&self, input: Rgb, place: Option<[f32; 2]>) -> Lab {
        let mut room = [0.0; 12];
        let weights = &mut room[..self.layers.len()];
        match place {
            Some([x, y]) => self.parts.weights_at(input, x, y, weights),
            None => self.parts.weights_of(input, weights),
        }
        let c = oklab(input);
        let (mut sum, mut total) = ([0.0; 3], 0.0);
        for (w, layer) in weights.iter().zip(&self.layers) {
            if *w > 0.004 {
                let o = layer.apply(c);
                (0..3).for_each(|i| sum[i] += w * o[i]);
                total += w;
            }
        }
        sum.map(|v| v / total)
    }
}

/// The style's main color, or a nearly as large one if the main color would
/// turn a scene's light upside down.
fn choose_main<'a>(parts: &Parts, inks: &'a Inks) -> &'a Family {
    let first = &inks.families[0];
    let off = |f: &Family| (f.ink.color[0] - parts.parts[0].middle[0]).abs();
    if parts.has_person || off(first) < 0.4 {
        return first;
    }
    let large = inks.families.iter().filter(|f| f.ink.share > 0.6 * first.ink.share);
    large.min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(first)
}

/// The style color for each part; `None` for hair, which keeps its own.
fn pair<'a>(parts: &Parts, inks: &'a Inks, family: &'a Family) -> Vec<Option<&'a Ink>> {
    let light = sorted_lightness(parts.labs.iter().copied().step_by(1 + parts.labs.len() / 20_000));
    let rank = |l: f32, span: (f32, f32)| (l - span.0) / (span.1 - span.0 + 1e-3);
    let span = (quantile(&light, 0.05), quantile(&light, 0.95));
    let first = parts.parts[0];
    let free: Vec<Part> = parts.parts[1..].iter().copied().filter(|p| !p.hair).collect();
    let n = inks.inks.len();
    let main = ab(family.ink.color);
    let left = (1.0 - first.share / family.ink.share).max(0.0);
    let goal: Vec<f32> =
        inks.inks.iter().zip(&family.has).map(|(i, has)| i.share * if *has { left } else { 1.0 }).collect();
    let costs: Vec<Vec<f32>> = free
        .iter()
        .map(|p| {
            inks.inks
                .iter()
                .map(|i| {
                    let light = rank(p.middle[0], span) - rank(i.color[0], inks.span);
                    let side = if inks.has_subject { (p.subject - i.subject).abs() } else { 0.0 };
                    let away = size(mix(ab(i.color), 1.0, main, -1.0));
                    // Thin lines in a strong other color look like a mistake.
                    let rough = ((p.rough - 0.12) * 6.0).clamp(0.0, 1.0);
                    p.share.sqrt()
                        * (2.5 * light * light + 4.0 * rough * away + 0.25 * side + 0.2 * i.skin)
                })
                .collect()
        })
        .collect();
    let mut best = (f32::INFINITY, 0);
    for code in 0..n.pow(free.len() as u32) {
        let (mut share, mut cost, mut rest) = ([0.0f32; 8], 0.0, code);
        let mut done = [(0.0f32, 0.0f32, 0.0f32); 8];
        done[0] = (first.share, first.middle[0], family.ink.color[0]);
        for (k, (p, c)) in free.iter().zip(&costs).enumerate() {
            let ink = rest % n;
            share[ink] += p.share;
            cost += c[ink];
            rest /= n;
            // Light must stay lighter than dark, or the photo looks like a
            // negative.
            let (own, new) = (p.middle[0], inks.inks[ink].color[0]);
            for (size, l, m) in &done[..=k] {
                let apart = own - l;
                let wrong = ((l - own).signum() * (new - m)).max(0.0);
                cost += 4.0 * (p.share * size).sqrt() * wrong * (apart.abs() / 0.15).min(1.0);
            }
            done[k + 1] = (p.share, own, new);
        }
        for (k, i) in inks.inks.iter().enumerate() {
            cost += 0.9 * (share[k] - goal[k]).abs();
            if share[k] == 0.0 && !family.has[k] {
                let away = size(mix(ab(i.color), 1.0, main, -1.0)).max(size(ab(i.color)));
                cost += 1.8 * inks.strong * away * i.share.sqrt();
            }
        }
        if cost < best.0 {
            best = (cost, code);
        }
    }
    let mut rest = best.1;
    let mut picks = vec![Some(&family.ink)];
    for p in &parts.parts[1..] {
        picks.push((!p.hair).then(|| {
            let ink = &inks.inks[rest % n];
            rest /= n;
            ink
        }));
    }
    picks
}

/// The style's skin color on this person: their own light and shade, with only
/// a small move in brightness.
fn skin_target(own: Lab, style: Option<Lab>, keep: f32) -> Lab {
    let Some(style) = style else { return own };
    let l = style[0].clamp(own[0] - 0.1, own[0] + 0.05);
    // Brighter skin shows less color.
    let chroma = size(ab(style)) * ((1.0 - l) / (1.0 - style[0]).max(0.05)).clamp(0.75, 1.1);
    let mut hue = style[2].atan2(style[1]);
    if chroma > 0.015 {
        // Colored light can push a small face out of the range of skin.
        hue = hue.clamp(32f32.to_radians(), 75f32.to_radians());
    }
    let new = [l, chroma * hue.cos(), chroma * hue.sin()];
    std::array::from_fn(|i| new[i] + (own[i] - new[i]) * keep)
}

/// Moves skin so that it stands apart from the graded surroundings about as
/// much as in the style. Natural skin comes first, so the move is small.
fn set_apart(skin: Lab, own: Lab, around: Lab, wanted: Separation, amount: f32) -> Lab {
    let goal = mix(ab(around), 1.0, wanted.color, 1.0);
    let way = mix(goal, 1.0, ab(skin), -1.0);
    let part = 0.5 * amount * (0.05 / size(way).max(1e-6)).min(1.0);
    let color = mix(ab(skin), 1.0, way, part);
    // Only the strength and warmth of real skin.
    let chroma = size(color).clamp(0.7 * size(ab(skin)), 1.3 * size(ab(skin)));
    let hue = color[1].atan2(color[0]).to_degrees();
    let before = skin[2].atan2(skin[1]).to_degrees();
    let hue = hue.clamp(before.min(32.0), before.max(75.0)).to_radians();
    let up = around[0] + wanted.lightness - skin[0];
    let l = skin[0] + (0.3 * amount * up).clamp(-0.04, 0.04);
    let l = l.clamp((own[0] - 0.1).min(skin[0]), (own[0] + 0.05).max(skin[0]));
    [l, chroma * hue.cos(), chroma * hue.sin()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{oklab_to_rgb, to_space, Space};
    use crate::matching::{Controls, Look, Method};

    const FACE: Rgb = [0.85, 0.68, 0.58];
    const JACKET: Rgb = [0.9, 0.88, 0.85];
    const HAIR: Rgb = [0.35, 0.22, 0.12];
    const W: usize = 240;
    const H: usize = 300;

    /// Unevenly lit blue wall, and a person: face, brown hair, white jacket.
    fn portrait() -> Sample {
        let mut pixels = Vec::new();
        let mut subject = Vec::new();
        for y in 0..H {
            for x in 0..W {
                let (u, v) = (x as f32 / W as f32 - 0.5, y as f32 / H as f32);
                let face = (u / 0.12).hypot((v - 0.4) / 0.14) < 1.0;
                let hair = (u / 0.18).hypot((v - 0.4) / 0.22) < 1.0;
                let jacket = v > 0.6 && u.abs() < 0.35;
                let light = 0.9 + 0.1 * (1.0 - u.abs());
                let glow = 1.0 - 0.8 * u.hypot(v - 0.5);
                pixels.push(match () {
                    _ if face => FACE.map(|c| c * light),
                    _ if hair => HAIR.map(|c| c * light),
                    _ if jacket => JACKET.map(|c| c * light),
                    _ => [0.08 * glow, 0.40 * glow, 0.75 * glow],
                });
                subject.push(f32::from(face || hair || jacket));
            }
        }
        let faces = vec![Face { x: 0.38, y: 0.3, w: 0.24, h: 0.24 }];
        Sample::new(pixels, W, Some(FACE), faces, subject, true)
    }

    /// Bands of colors with their shares.
    fn style(bands: &[(Rgb, f32)], skin: Option<Rgb>) -> Sample {
        let pixels = (0..H * W).map(|i| {
            let (x, v) = ((i % W) as f32 / W as f32, (i / W) as f32 / H as f32);
            let mut up = 0.0;
            let band = bands.iter().find(|b| {
                up += b.1;
                v < up
            });
            band.unwrap_or(&bands[bands.len() - 1]).0.map(|c| c * (0.85 + 0.2 * x))
        });
        Sample::new(pixels.collect(), W, skin, Vec::new(), Vec::new(), false)
    }

    const GREEN: Rgb = [0.2, 0.55, 0.3];
    const YELLOW: Rgb = [0.9, 0.7, 0.35];

    fn pool() -> Sample {
        style(&[(GREEN, 0.6), (YELLOW, 0.25), ([0.03, 0.08, 0.03], 0.15)], None)
    }

    fn look(photo: &Sample, style: &Sample, change: impl Fn(&mut Controls)) -> Look {
        let mut controls = Controls { match_palette: true, protect_skin: 0.0, ..Controls::default() };
        change(&mut controls);
        Look::fit(photo, style, Method::Mkl, controls).unwrap()
    }

    fn graded(photo: &Sample, look: &Look) -> Vec<Rgb> {
        let place = |i: usize| [(i % W) as f32 + 0.5, (i / W) as f32 + 0.5];
        (0..photo.pixels.len())
            .map(|i| {
                let [x, y] = place(i);
                look.apply_at(photo.pixels[i], x / W as f32, y / H as f32)
            })
            .collect()
    }

    fn pixel(v: &[Rgb], x: f32, y: f32) -> Lab {
        oklab(v[(y * H as f32) as usize * W + (x * W as f32) as usize])
    }

    fn hue(c: Lab) -> f32 {
        c[2].atan2(c[1]).to_degrees()
    }

    fn tint_gap(a: Lab, b: Lab) -> f32 {
        (a[1] - b[1]).hypot(a[2] - b[2])
    }

    const JACKET_AT: (f32, f32) = (0.3, 0.85);
    const WALL_AT: (f32, f32) = (0.08, 0.5);
    const FACE_AT: (f32, f32) = (0.5, 0.45);
    const HAIR_AT: (f32, f32) = (0.5, 0.2);

    #[test]
    fn finds_wall_jacket_hair_and_skin() {
        let photo = portrait();
        let parts = photo.parts();
        let id = |(x, y): (f32, f32)| {
            parts.label[(y * H as f32) as usize * W + (x * W as f32) as usize]
        };
        assert_eq!(id(WALL_AT), 0);
        assert_eq!(id((0.5, 0.05)), 0, "the dark end of the wall is the same wall");
        assert_eq!(id(FACE_AT), SKIN);
        assert!(id(JACKET_AT) != 0 && id(JACKET_AT) != SKIN);
        assert!(parts.parts[id(HAIR_AT) as usize].hair);
    }

    #[test]
    fn each_part_takes_its_own_style_color() {
        let photo = portrait();
        let out = graded(&photo, &look(&photo, &pool(), |_| ()));
        let get = |(x, y)| pixel(&out, x, y);
        assert!((hue(get(WALL_AT)) - hue(oklab(GREEN))).abs() < 8.0);
        assert!((hue(get(JACKET_AT)) - hue(oklab(YELLOW))).abs() < 8.0);
        // Hair and, as this style shows no face, skin stay natural.
        assert!(tint_gap(get(HAIR_AT), oklab(HAIR)) < 0.03);
        assert!(tint_gap(get(FACE_AT), oklab(FACE)) < 0.015);
        // Without the other colors the jacket is only tinted.
        let calm = graded(&photo, &look(&photo, &pool(), |c| c.accents = 0.0));
        let jacket = pixel(&calm, JACKET_AT.0, JACKET_AT.1);
        assert!(tint_gap(jacket, oklab(YELLOW)) > 2.0 * tint_gap(get(JACKET_AT), oklab(YELLOW)));
    }

    #[test]
    fn one_wall_keeps_one_hue_without_edges() {
        let photo = portrait();
        let out = graded(&photo, &look(&photo, &pool(), |_| ()));
        let row: Vec<Lab> = (0..70).map(|y| pixel(&out, 0.05, y as f32 / 70.0)).collect();
        for pair in row.windows(2) {
            assert!(gap2(pair[0], pair[1]).sqrt() < 0.03, "{pair:?}");
            assert!((hue(pair[0]) - hue(row[0])).abs() < 12.0);
        }
    }

    #[test]
    fn hair_below_the_chin_joins_the_head() {
        // 2 is the head, 1 dark patches: one beside it, one reaching far down.
        #[rustfmt::skip]
        let start = vec![
            2, 2, 2, 2, 2,
            1, 0, 0, 0, 1,
            0, 0, 0, 0, 1,
            0, 0, 0, 0, 1,
        ];
        let mut label = start.clone();
        join_to_head(&mut label, 5, 0, 2, |l| l == 1, |i| i / 5 < 2, |_| true);
        assert_eq!(label[5], 2);
        assert_eq!(label[9..], start[9..], "a shirt stays a shirt");
    }

    /// Teal and blue-gray are close, but in a pale picture they are two colors.
    #[test]
    fn pale_styles_keep_their_second_color() {
        let s = style(
            &[([0.22, 0.27, 0.30], 0.6), ([0.20, 0.42, 0.42], 0.25), ([0.75, 0.68, 0.6], 0.15)],
            None,
        );
        let p = s.profile().unwrap().palette;
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(crate::profile::color_name(p[1].color).contains("teal"), "{p:?}");
    }

    #[test]
    fn skin_stands_apart_as_in_the_style() {
        let (skin, around) = (oklab(FACE), [0.4, -0.02, -0.04]);
        let warmth = |c: Lab| Separation::between(c, around).warmth();
        let wanted = Separation { lightness: 0.2, color: [0.06, 0.14] };
        let moved = set_apart(skin, skin, around, wanted, 1.0);
        assert!(warmth(moved) > warmth(skin) + 0.01);
        assert!(tint_gap(moved, skin) < 0.03, "only a small move");
        assert!(tint_gap(set_apart(skin, skin, around, wanted, 0.0), skin) < 1e-3);
    }

    #[test]
    fn skin_follows_the_style_unless_kept() {
        let photo = portrait();
        let warm = [0.75, 0.50, 0.30];
        let s = style(&[(GREEN, 0.7), (warm, 0.3)], Some(warm));
        let at = |keep: f32| {
            pixel(&graded(&photo, &look(&photo, &s, |c| c.protect_skin = keep)), 0.5, 0.45)
        };
        assert!((hue(at(0.0)) - hue(oklab(warm))).abs() < 6.0);
        assert!((at(0.0)[0] - oklab(FACE)[0]).abs() < 0.13);
        assert!(tint_gap(at(1.0), oklab(FACE)) < 0.015);
    }

    #[test]
    fn skin_mask_can_be_switched_off() {
        let photo = portrait();
        let s = pool();
        let shift = |on: bool, x: f32, y: f32| {
            let out = graded(&photo, &look(&photo, &s, |c| (c.skin_mask, c.protect_skin) = (on, 1.0)));
            (pixel(&out, x, y), tint_gap(pixel(&out, x, y), pixel(&photo.pixels, x, y)))
        };
        assert!(shift(true, 0.5, 0.45).1 < 0.02);
        assert!(shift(false, 0.5, 0.45).1 > 0.04, "the face takes a color of the style");
        let (on, off) = (shift(true, WALL_AT.0, WALL_AT.1).0, shift(false, WALL_AT.0, WALL_AT.1).0);
        assert!(tint_gap(on, off) < 1e-3, "the rest does not change");
        let mask = |x: f32, y: f32| {
            let i = (y * H as f32) as usize * W + (x * W as f32) as usize;
            photo.skin_at(photo.pixels[i], x, y)
        };
        assert!(mask(0.5, 0.45) > 0.9 && mask(WALL_AT.0, WALL_AT.1) < 0.05);
    }

    #[test]
    fn skin_can_be_marked_by_hand() {
        let photo = portrait();
        let spot = |x: f32, y: f32| (y * H as f32) as usize * W + (x * W as f32) as usize;
        let mut marks = vec![0i8; W * H];
        // Part of the jacket is skin, the lower face is not.
        for y in 0..H {
            for x in 0..W {
                let (u, v) = (x as f32 / W as f32, y as f32 / H as f32);
                if u > 0.55 && v > 0.75 {
                    marks[y * W + x] = 1;
                } else if v > 0.45 && v < 0.6 {
                    marks[y * W + x] = -1;
                }
            }
        }
        let new = photo.with_marks(&marks);
        let mask = |s: &Sample, x: f32, y: f32| s.skin_at(s.pixels[spot(x, y)], x, y);
        assert!(mask(&photo, 0.7, 0.9) < 0.1 && mask(&new, 0.7, 0.9) > 0.9);
        assert!(mask(&photo, 0.5, 0.5) > 0.9 && mask(&new, 0.5, 0.5) < 0.1);
        assert!(tint_gap(oklab(photo.with_marks(&vec![0; W * H]).skin.unwrap()), oklab(FACE)) < 1e-4);

        // No face found: marks alone are enough, and nothing else is taken.
        let mut none = portrait();
        (none.skin, none.faces) = (None, Vec::new());
        marks.iter_mut().for_each(|m| *m = (*m).max(0));
        let new = none.with_marks(&marks);
        assert!(tint_gap(oklab(new.skin.unwrap()), oklab(JACKET)) < 0.01);
        assert!(mask(&new, 0.7, 0.9) > 0.9 && mask(&new, 0.25, 0.9) < 0.1);
        // Everything removed: no skin at all.
        assert!(photo.with_marks(&vec![-1; W * H]).skin.is_none());
    }

    /// Gray hair and a gray shirt whose shoulders reach above the chin.
    fn gray_shirt() -> Sample {
        const GRAY: Rgb = [0.3, 0.3, 0.3];
        let mut s = portrait();
        for y in 0..H {
            for x in 0..W {
                let (u, v) = (x as f32 / W as f32 - 0.5, y as f32 / H as f32);
                let face = (u / 0.12).hypot((v - 0.4) / 0.14) < 1.0;
                let hair = (u / 0.16).hypot((v - 0.34) / 0.14) < 1.0;
                let shirt = v > 0.47 && u.abs() < 0.4 && (v > 0.54 || u.abs() > 0.13);
                if hair || shirt {
                    s.subject[y * W + x] = 1.0;
                    if !face {
                        s.pixels[y * W + x] = GRAY;
                    }
                } else if !face {
                    (s.subject[y * W + x], s.pixels[y * W + x]) = (0.0, [0.1, 0.35, 0.7]);
                }
            }
        }
        Sample::new(s.pixels, W, s.skin, s.faces, s.subject, true)
    }

    #[test]
    fn a_shoulder_beside_the_chin_is_not_hair() {
        let photo = gray_shirt();
        let hair = |x: f32, y: f32| {
            photo.hair_at(photo.pixels[(y * H as f32) as usize * W + (x * W as f32) as usize], x, y)
        };
        assert!(hair(0.5, 0.22) > 0.9, "{}", hair(0.5, 0.22));
        assert!(hair(0.34, 0.51) < 0.1, "{}", hair(0.34, 0.51));
        assert!(hair(0.5, 0.8) < 0.1);
    }

    #[test]
    fn hair_can_be_marked_by_hand() {
        let photo = gray_shirt();
        let at = |x: f32, y: f32| (y * H as f32) as usize * W + (x * W as f32) as usize;
        let mut marks = vec![0i8; W * H];
        for y in 0..20 {
            for x in 0..20 {
                marks[at(0.3, 0.7) + y * W + x] = KEEP_MARK;
                marks[at(0.46, 0.21) + y / 2 * W + x] = OTHER_MARK;
            }
        }
        let new = photo.with_marks(&marks);
        let hair = |i: usize| {
            let (x, y) = ((i % W) as f32 + 0.5, (i / W) as f32 + 0.5);
            new.hair_at(new.pixels[i], x / W as f32, y / H as f32)
        };
        let (added, gone) = (at(0.3, 0.7) + 10 * W + 10, at(0.46, 0.21) + 4 * W + 10);
        assert!(hair(added) > 0.9, "{}", hair(added));
        assert!(hair(gone) < 0.1, "{}", hair(gone));
        assert!(new.skin.is_some());
    }

    /// Wiping striped hair off the mask gives it one color, not one per strand.
    #[test]
    fn removed_hair_becomes_one_part() {
        let mut photo = portrait();
        for y in 0..H {
            for x in 0..W {
                let i = y * W + x;
                if x % 12 < 5 && photo.pixels[i][0] < 0.36 && photo.subject[i] > 0.5 {
                    photo.pixels[i] = [0.72, 0.62, 0.5];
                }
            }
        }
        let photo = Sample::new(photo.pixels, W, photo.skin, photo.faces, photo.subject, true);
        let marks: Vec<i8> = (0..W * H).map(|i| if i / W < H * 3 / 10 { OTHER_MARK } else { 0 }).collect();
        let parts = photo.with_marks(&marks).parts();
        let row = H / 4;
        let found: Vec<u8> = (W * 42 / 100..W * 58 / 100).map(|x| parts.label[row * W + x]).collect();
        assert!(found.iter().all(|l| *l == found[0]), "{found:?}");
        assert!(!parts.parts[found[0] as usize].hair);
    }

    /// Light strands look like light clothes. Wiped off together with the hair
    /// around them, they must not take the color of the jacket.
    #[test]
    fn removed_light_strands_stay_with_the_hair() {
        let mut photo = portrait();
        let (row, from) = (H * 46 / 100, W * 64 / 100);
        for y in row - 5..row + 5 {
            (from..from + 4).for_each(|x| photo.pixels[y * W + x] = [0.68, 0.60, 0.52]);
        }
        let photo = Sample::new(photo.pixels, W, photo.skin, photo.faces, photo.subject, true);
        let marks: Vec<i8> = (0..W * H)
            .map(|i| {
                let (x, y) = (i % W, i / W);
                let here = (W * 63 / 100..W * 70 / 100).contains(&x) && (H * 3 / 10..H * 55 / 100).contains(&y);
                if here { OTHER_MARK } else { 0 }
            })
            .collect();
        let parts = photo.with_marks(&marks).parts();
        let hair = parts.label[(row - 8) * W + from + 1];
        assert_eq!(parts.label[row * W + from + 1], hair);
        // Nothing that was wiped is kept, not even a little.
        for i in (0..W * H).filter(|i| marks[*i] == OTHER_MARK) {
            for (n, k) in parts.cover[i * parts.layers..][..parts.layers].iter().enumerate() {
                assert!(parts.parts.get(n).is_some_and(|p| !p.hair) || *k == [0.0; 4]);
            }
        }
    }

    /// Only skin follows the style: hair stays as in the photo, also where
    /// someone wiped the skin mask off it.
    #[test]
    fn hair_is_left_alone() {
        let photo = portrait();
        let wiped: Vec<i8> = photo.parts().label.iter().map(|l| if *l == SKIN { 0 } else { -1 }).collect();
        let amber = [0.72, 0.45, 0.12];
        let s = style(&[([0.48, 0.22, 0.07], 0.7), (amber, 0.3)], Some(amber));
        for photo in [photo.with_marks(&wiped), photo] {
            let out = graded(&photo, &look(&photo, &s, |_| ()));
            let i = (HAIR_AT.1 * H as f32) as usize * W + (HAIR_AT.0 * W as f32) as usize;
            assert!(distance2(oklab(out[i]), oklab(photo.pixels[i])).sqrt() < 0.01);
            // Of the skin layer nothing reaches past the edge of the mask.
            let parts = photo.parts();
            let is_skin: Vec<f32> = parts.label.iter().map(|l| f32::from(*l == SKIN)).collect();
            for (j, near) in blur(&is_skin, W, 3).iter().enumerate().filter(|(_, n)| **n == 0.0) {
                let k = parts.cover[j * parts.layers + parts.layers - 1];
                assert!(k.iter().all(|v| v.abs() < 1e-6), "{near} {k:?}");
            }
        }
    }

    /// A dark neck between dark hair: the brush decides, not the likeness.
    #[test]
    fn a_thin_mark_counts_in_full() {
        let photo = portrait();
        let mut marks = vec![0i8; W * H];
        let (x, y) = (W * 66 / 100, H * 2 / 5);
        for v in y - 8..y + 8 {
            (x - 4..x + 5).for_each(|u| marks[v * W + u] = 1);
        }
        let new = photo.with_marks(&marks);
        let (u, v) = ((x as f32 + 0.5) / W as f32, (y as f32 + 0.5) / H as f32);
        assert!(photo.skin_at(photo.pixels[y * W + x], u, v) < 0.2);
        assert!(new.skin_at(new.pixels[y * W + x], u, v) > 0.95);
    }

    /// Real skin varies a little from spot to spot. A strong style must not
    /// turn that into blotches.
    #[test]
    fn skin_does_not_get_blotchy() {
        let mut photo = portrait();
        let s = oklab(FACE);
        let spot = |i: usize| {
            let a = (i as f32 * 30.0).to_radians();
            oklab_to_rgb([s[0], s[1] + 0.012 * a.cos(), s[2] + 0.012 * a.sin()])
        };
        let start = (0.45 * H as f32) as usize * W + W / 2 - 6;
        let pixels = (0..12).map(|i| start + i);
        pixels.clone().for_each(|i| photo.pixels[i] = spot(i));
        let amber = [0.72, 0.45, 0.12];
        let s = style(&[([0.48, 0.22, 0.07], 0.7), (amber, 0.3)], Some(amber));
        let out = graded(&photo, &look(&photo, &s, |_| ()));
        let widest = |v: &[Rgb]| {
            let spots: Vec<Lab> = pixels.clone().map(|i| oklab(v[i])).collect();
            let pairs = spots.iter().flat_map(|a| spots.iter().map(move |b| tint_gap(*a, *b)));
            pairs.fold(0.0, f32::max)
        };
        assert!(widest(&out) < 1.5 * widest(&photo.pixels));
    }

    #[test]
    fn black_and_white_style_gives_black_and_white() {
        let photo = portrait();
        let s = style(&[([0.4; 3], 0.5), ([0.8; 3], 0.3), ([0.1; 3], 0.2)], Some([0.6; 3]));
        for c in graded(&photo, &look(&photo, &s, |_| ())) {
            assert!(size(ab(oklab(c))) < 0.015, "{c:?}");
        }
    }

    /// LUTs know colors only. They must still be close, and smooth.
    #[test]
    fn color_only_version_is_close() {
        let photo = portrait();
        let look = look(&photo, &pool(), |_| ());
        let out = graded(&photo, &look);
        for (x, y) in [WALL_AT, JACKET_AT, HAIR_AT] {
            let i = (y * H as f32) as usize * W + (x * W as f32) as usize;
            assert!(gap2(oklab(look.apply(photo.pixels[i])), oklab(out[i])).sqrt() < 0.08, "{x} {y}");
        }
    }

    #[test]
    fn strange_pictures_stay_valid() {
        let flat = |c: Rgb, n: usize, w: usize| {
            Sample::new(vec![c; n], w, None, Vec::new(), Vec::new(), false)
        };
        let all = [portrait(), pool(), flat([0.5; 3], 400, 20), flat([1.0; 3], 2, 1), flat([0.0; 3], 7, 7)];
        for photo in &all {
            for style in &all {
                let look = look(photo, style, |_| ());
                for c in [[0.0; 3], [1.0; 3], [1.0, 0.0, 0.0], [-0.1, 0.9, 0.1]] {
                    for out in [look.apply(c), look.apply_at(c, 0.0, 1.0)] {
                        let out = to_space(out, Space::Srgb);
                        assert!(out.iter().all(|v| (0.0..=1.0).contains(v)), "{out:?}");
                    }
                }
            }
        }
    }
}
