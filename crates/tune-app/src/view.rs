//! Which part of the photo is on screen, and how large.

use eframe::egui::{pos2, vec2, Pos2, Rect, Vec2};

#[derive(Clone, Copy)]
pub struct Place {
    /// Photo size in its own pixels.
    pub photo: Vec2,
    /// Room on screen.
    pub area: Rect,
    /// Screen pixels per point.
    pub density: f32,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct View {
    /// Screen pixels per photo pixel, or `None` to fit the window.
    zoom: Option<f32>,
    /// Part of the photo (0..1) in the middle of the area.
    center: Vec2,
}

const MAX_ZOOM: f32 = 4.0;

impl View {
    pub fn is_fit(&self) -> bool {
        self.zoom.is_none()
    }

    fn fit_zoom(p: &Place) -> f32 {
        (p.area.width() / p.photo.x).min(p.area.height() / p.photo.y) * p.density
    }

    pub fn zoom(&self, p: &Place) -> f32 {
        self.zoom.unwrap_or_else(|| Self::fit_zoom(p))
    }

    /// Where the whole photo lies, including parts outside the area.
    pub fn rect(&self, p: &Place) -> Rect {
        let size = p.photo * self.zoom(p) / p.density;
        let min = p.area.center() - if self.is_fit() { size * 0.5 } else { self.center * size };
        let axis = |min: f32, size: f32, low: f32, high: f32| {
            if size <= high - low { (low + high - size) / 2.0 } else { min.clamp(high - size, low) }
        };
        let a = p.area;
        let x = axis(min.x, size.x, a.left(), a.right());
        let y = axis(min.y, size.y, a.top(), a.bottom());
        Rect::from_min_size(pos2(x, y), size)
    }

    /// Zoom while the photo stays in place under `anchor`.
    pub fn set_zoom(&mut self, zoom: f32, anchor: Pos2, p: &Place) {
        let fit = Self::fit_zoom(p);
        if zoom <= fit * 1.001 {
            *self = Self::default();
            return;
        }
        let old = self.rect(p);
        let spot = (anchor - old.min) / old.size();
        let zoom = zoom.min(MAX_ZOOM.max(fit));
        let size = p.photo * zoom / p.density;
        self.zoom = Some(zoom);
        self.center = (p.area.center() - (anchor - spot * size)) / size;
        self.settle(p);
    }

    pub fn pan(&mut self, by: Vec2, p: &Place) {
        if !self.is_fit() {
            self.center -= by / self.rect(p).size();
            self.settle(p);
        }
    }

    /// Forget movement past the photo's edge, or panning back would lag.
    fn settle(&mut self, p: &Place) {
        let rect = self.rect(p);
        self.center = (p.area.center() - rect.min) / rect.size();
    }
}

/// `inner` as fractions of `outer`.
pub fn fraction(inner: Rect, outer: Rect) -> Rect {
    let f = |p: Pos2| ((p - outer.min) / outer.size()).to_pos2();
    Rect::from_min_max(f(inner.min), f(inner.max))
}

/// The reverse of `fraction`.
pub fn part_of(fraction: Rect, outer: Rect) -> Rect {
    let f = |p: Pos2| outer.min + vec2(p.x * outer.width(), p.y * outer.height());
    Rect::from_min_max(f(fraction.min), f(fraction.max))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> Place {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(800.0, 600.0));
        Place { photo: vec2(8000.0, 4000.0), area, density: 2.0 }
    }

    #[test]
    fn zoom_keeps_the_point_under_the_mouse() {
        let (p, mut v) = (place(), View::default());
        assert_eq!(v.rect(&p).size(), vec2(800.0, 400.0));
        let mouse = pos2(300.0, 300.0);
        let spot = |v: &View| (mouse - v.rect(&p).min) / v.rect(&p).size();
        let before = spot(&v);
        v.set_zoom(1.0, mouse, &p);
        assert_eq!(v.rect(&p).size(), vec2(4000.0, 2000.0));
        assert!((spot(&v) - before).length() < 1e-4);
        v.set_zoom(99.0, mouse, &p);
        assert_eq!(v.zoom(&p), MAX_ZOOM);
        v.set_zoom(0.01, mouse, &p);
        assert!(v.is_fit());
    }

    #[test]
    fn pan_stops_at_the_edge() {
        let (p, mut v) = (place(), View::default());
        v.set_zoom(1.0, p.area.center(), &p);
        v.pan(vec2(1e5, 1e5), &p);
        assert_eq!(v.rect(&p).min, p.area.min);
        v.pan(vec2(-10.0, 0.0), &p);
        assert!((v.rect(&p).left() - (p.area.left() - 10.0)).abs() < 0.01);
    }
}
