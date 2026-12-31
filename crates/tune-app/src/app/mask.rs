//! Selecting skin by hand: a brush on the user's photo or on the style photo.

use std::collections::HashMap;

use super::*;

const UNDO: usize = 30;

/// What was painted on one picture. Kept while the app is open.
struct Marks {
    /// For each pixel of the small copy: see `Sample::with_marks`.
    now: Vec<i8>,
    undo: Vec<Vec<i8>>,
}

#[derive(Default)]
pub(super) struct Masks {
    marks: HashMap<PathBuf, Marks>,
    /// The picture being painted on.
    editing: Option<Target>,
    kind: Brush,
    brush: f32,
    /// Line of the brush so far, in fractions of the picture.
    stroke: Vec<egui::Pos2>,
    /// Width of the brush, also as a fraction of the picture's width.
    stroke_size: f32,
    /// Shift was held during this scroll. Its momentum goes on after letting go.
    zooming: bool,
    /// Only the result of the last request counts.
    request: HashMap<PathBuf, u64>,
    last_request: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Brush {
    #[default]
    Skin,
    Remove,
    Keep,
    Style,
}

impl Brush {
    fn mark(self) -> i8 {
        match self {
            Brush::Skin => 1,
            Brush::Remove => -1,
            Brush::Keep => 2,
            Brush::Style => -2,
        }
    }

    fn color(self) -> Color32 {
        match self {
            Brush::Skin => Color32::from_rgb(0, 200, 255),
            Brush::Keep => Color32::from_rgb(190, 90, 255),
            Brush::Remove => ERROR,
            Brush::Style => ACCENT,
        }
    }

    fn is_for_skin(self) -> bool {
        matches!(self, Brush::Skin | Brush::Remove)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Photo,
    Style,
}

struct Picture {
    path: PathBuf,
    /// As the app found it, without marks.
    found: Arc<Sample>,
    image: TextureHandle,
    overlay: Option<Overlay<TextureHandle>>,
    color: Option<[f32; 3]>,
    size: egui::Vec2,
}

impl ColorTune {
    pub fn is_editing_mask(&self) -> bool {
        self.masks.editing.is_some()
    }

    fn picture(&self, target: Target) -> Option<Picture> {
        match target {
            Target::Photo => self.photo.as_ref().map(|p| Picture {
                path: p.path.clone(),
                found: p.found.clone(),
                image: p.before.clone(),
                overlay: p.overlay.clone(),
                color: p.sample.skin,
                size: vec2(p.full.width() as f32, p.full.height() as f32),
            }),
            Target::Style => {
                let (path, Some(c)) = self.style.as_ref()? else { return None };
                Some(Picture {
                    path: path.clone(),
                    found: c.found.clone(),
                    image: c.image.clone(),
                    overlay: c.overlay.clone(),
                    color: c.sample.skin,
                    size: c.image.resolution_vec2(),
                })
            }
        }
    }

    fn edit(&mut self, target: Option<Target>) {
        if self.masks.editing == target {
            return;
        }
        self.masks.editing = target;
        self.masks.stroke.clear();
        if self.masks.brush == 0.0 {
            self.masks.brush = 24.0;
        }
        self.view = View::default();
        // The style's mask is only worked out when someone wants to see it.
        if let (Some(Target::Style), Some((_, Some(c)))) = (target, &self.style) {
            if c.overlay.is_none() {
                self.update_mask(Target::Style);
            }
        }
    }

    /// Finds skin again with the marks. Also needed after opening a picture
    /// that was painted on before.
    fn update_mask(&mut self, target: Target) {
        let Some(p) = self.picture(target) else { return };
        let marks = self.masks.marks.get(&p.path).map(|m| m.now.clone()).unwrap_or_default();
        self.masks.last_request += 1;
        self.masks.request.insert(p.path.clone(), self.masks.last_request);
        self.worker.find_skin(self.masks.last_request, p.path, p.found, marks);
    }

    pub(super) fn opened(&mut self, path: &Path) {
        if !self.masks.marks.contains_key(path) {
            return;
        }
        for target in [Target::Photo, Target::Style] {
            if self.picture(target).is_some_and(|p| p.path == path) {
                self.update_mask(target);
            }
        }
    }

    pub(super) fn skin_found(&mut self, ctx: &egui::Context, id: u64, path: PathBuf, skin: Option<Skin>) {
        if self.masks.request.get(&path) != Some(&id) {
            return;
        }
        self.masks.request.remove(&path);
        let Some(skin) = skin else {
            self.error("Could not update the skin mask.".into());
            return;
        };
        let overlay = Some(skin.overlay.map(|i| texture(ctx, "mask", i)));
        if let Some(p) = self.photo.as_mut().filter(|p| p.path == path) {
            p.sample = skin.sample.clone();
            p.overlay = overlay.clone();
        }
        if let Some((current, Some(c))) = &mut self.style {
            if *current == path {
                c.sample = skin.sample;
                c.overlay = overlay;
                c.profile = skin.profile;
            }
        }
        // The old result stays on screen until the new one is ready.
        self.look_changed();
    }

    /// Opens the editor; shown next to the mask's switches.
    pub(super) fn mask_button(&mut self, ui: &mut Ui) {
        let ready = self.photo.is_some();
        let help = "Choose exactly what takes the style's skin color. Works on your photo and on \
                    the style photo.";
        if ui.add_enabled(ready, egui::Button::new("Edit skin mask")).on_hover_text(help).clicked() {
            self.edit(Some(Target::Photo));
        }
    }

    pub(super) fn mask_panel(&mut self, ui: &mut Ui) {
        let Some(target) = self.masks.editing else { return };
        ui.label(RichText::new("Edit skin mask").size(16.0).color(BRIGHT));
        ui.add_space(6.0);
        let mut wanted = target;
        choice(ui, "On", |ui| {
            ui.selectable_value(&mut wanted, Target::Photo, "Your photo");
            let style = matches!(self.style, Some((_, Some(_))));
            ui.add_enabled_ui(style, |ui| ui.selectable_value(&mut wanted, Target::Style, "Style photo"))
                .inner
                .on_hover_text("The skin marked here is the skin color your photo takes on.");
        });
        if wanted != target {
            self.edit(Some(wanted));
        }
        choice(ui, "Brush", |ui| {
            let kind = &mut self.masks.kind;
            ui.selectable_value(kind, Brush::Skin, "Add skin").on_hover_text("Takes the style's skin color.");
            ui.selectable_value(kind, Brush::Remove, "Remove")
                .on_hover_text("Wipes skin off the mask. Hair stays as it is, clothes take the style's colors.");
        });
        if wanted == Target::Photo {
            choice(ui, "Other", |ui| {
                let kind = &mut self.masks.kind;
                ui.selectable_value(kind, Brush::Keep, "Keep color")
                    .on_hover_text("Stays as in your photo, like hair.");
                ui.selectable_value(kind, Brush::Style, "Style color")
                    .on_hover_text("Takes the style's colors, for clothes that kept their old color.");
            });
        } else if !self.masks.kind.is_for_skin() {
            self.masks.kind = Brush::Skin;
        }
        ui.add_space(4.0);
        signed_slider(ui, &mut self.masks.brush, 4.0..=120.0, "Brush size", "Zoom in for small places.", |v| {
            format!("{v:.0}")
        });
        let Some(p) = self.picture(wanted) else { return };
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Skin color");
            match p.color {
                Some(c) => {
                    let (rect, _) = ui.allocate_exact_size(vec2(60.0, 20.0), Sense::hover());
                    ui.painter().rect_filled(rect, 4.0, color32(c));
                    ui.label(RichText::new(tune_core::profile::color_name(c)).color(MUTED));
                }
                None => {
                    ui.label(RichText::new("none yet").color(MUTED));
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let marks = self.masks.marks.get_mut(&p.path);
            let can_undo = marks.as_ref().is_some_and(|m| !m.undo.is_empty());
            let undo = ui.add_enabled(can_undo, egui::Button::new("Undo")).clicked()
                || can_undo
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
            let used = marks.as_ref().is_some_and(|m| m.now.iter().any(|v| *v != 0));
            let again = ui
                .add_enabled(used, egui::Button::new("Back to automatic"))
                .on_hover_text("Removes everything you painted on this picture.")
                .clicked();
            if let (Some(m), true) = (marks, undo || again) {
                if undo {
                    m.now = m.undo.pop().unwrap_or_default();
                } else {
                    let empty = vec![0; m.now.len()];
                    m.undo.push(std::mem::replace(&mut m.now, empty));
                }
                self.update_mask(wanted);
            }
        });
        ui.add_space(8.0);
        let about = if self.masks.kind.is_for_skin() {
            "Only blue takes the style's skin color. Hair is found by itself and stays as it is."
        } else {
            "Purple stays as in your photo: hair, and what you add with Keep color. If clothes are \
             purple, paint them with Style color."
        };
        let help = format!(
            "{about} Move the picture with two fingers. Hold Shift and slide two fingers up or down to zoom."
        );
        ui.add(egui::Label::new(RichText::new(help).size(12.0).color(MUTED)).wrap());
        ui.add_space(8.0);
        if wide(ui, theme::primary("Done")).clicked() {
            self.edit(None);
        }
    }

    pub(super) fn mask_editor(&mut self, ui: &mut Ui, area: Rect) {
        let Some((target, p)) = self.masks.editing.and_then(|t| Some((t, self.picture(t)?))) else {
            // Its picture is gone or still loading.
            self.edit(None);
            return;
        };
        let place = Place { photo: p.size, area, density: ui.ctx().pixels_per_point() };
        self.place = Some(place);
        let shown = self.view.rect(&place).intersect(area);
        let response = ui.interact(shown, ui.scope_id().with("mask"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Canvas, true, "Paint mask"));
        self.scroll_mask(ui, &response, &place);

        let (space, down) =
            ui.input(|i| (i.key_down(egui::Key::Space), i.pointer.primary_down()));
        let on_it = response.is_pointer_button_down_on();
        if on_it && (space || !down) && self.masks.stroke.is_empty() {
            self.view.pan(response.drag_delta(), &place);
        }
        let rect = self.view.rect(&place);
        let mouse = response.interact_pointer_pos();
        if let (true, true, false, Some(at)) = (on_it, down, space, mouse) {
            let at = fraction(Rect::from_min_max(at, at), rect).min;
            if self.masks.stroke.last() != Some(&at) {
                self.masks.stroke.push(at);
                self.masks.stroke_size = self.masks.brush / rect.width();
            }
        } else if !self.masks.stroke.is_empty() {
            self.finish_stroke(target, &p);
        }

        let painter = ui.painter().with_clip_rect(rect.intersect(area));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(p.image.id(), rect, uv, Color32::WHITE);
        let shows = |o: &Overlay<TextureHandle>| {
            if self.masks.kind.is_for_skin() { o.skin.clone() } else { o.kept.clone() }
        };
        if let Some(mask) = p.overlay.as_ref().and_then(shows) {
            painter.image(mask.id(), rect, uv, Color32::WHITE);
        }
        let color = self.masks.kind.color();
        let size = self.masks.stroke_size * rect.width();
        let line: Vec<_> =
            self.masks.stroke.iter().map(|s| part_of(Rect::from_min_max(*s, *s), rect).min).collect();
        if let [only] = line[..] {
            painter.circle_filled(only, size / 2.0, color);
        } else if line.len() > 1 {
            painter.add(egui::Shape::line(line, Stroke::new(size, color)));
        }
        if let Some(at) = ui.input(|i| i.pointer.latest_pos()).filter(|_| response.contains_pointer()) {
            let icon = if space { egui::CursorIcon::Grab } else { egui::CursorIcon::Crosshair };
            ui.ctx().set_cursor_icon(icon);
            painter.circle_stroke(at, self.masks.brush / 2.0, Stroke::new(1.5, color));
        }
        let title = if target == Target::Photo { "Your photo" } else { "Style" };
        tag(&painter, shown.left_top() + vec2(12.0, 12.0), Align2::LEFT_TOP, title);
        if self.masks.request.contains_key(&p.path) {
            tag(&painter, shown.right_top() + vec2(-12.0, 12.0), Align2::RIGHT_TOP, "Updating…");
        }
    }

    /// Two fingers or the wheel move the picture; with Shift, up and down zooms.
    fn scroll_mask(&mut self, ui: &Ui, response: &egui::Response, place: &Place) {
        let pointer = ui.input(|i| i.pointer.latest_pos()).filter(|_| response.contains_pointer());
        // Moving the picture under a running stroke would bend it.
        let (Some(p), true) = (pointer, self.masks.stroke.is_empty()) else { return };
        let (by, shift, scrolling) =
            ui.input(|i| (i.smooth_scroll_delta(), i.modifiers.shift, i.is_scrolling()));
        self.masks.zooming = shift || self.masks.zooming && scrolling;
        if by == egui::Vec2::ZERO {
            return;
        }
        if self.masks.zooming {
            // With Shift held, egui and some mice turn up and down into sideways.
            let factor = ((by.x + by.y) / 200.0).exp();
            self.view.set_zoom(self.view.zoom(place) * factor, p, place);
        } else {
            self.view.pan(by, place);
        }
    }

    fn finish_stroke(&mut self, target: Target, p: &Picture) {
        let line = std::mem::take(&mut self.masks.stroke);
        let (w, h) = (p.found.width, p.found.height());
        let marks = self
            .masks
            .marks
            .entry(p.path.clone())
            .or_insert_with(|| Marks { now: vec![0; w * h], undo: Vec::new() });
        marks.undo.push(marks.now.clone());
        if marks.undo.len() > UNDO {
            marks.undo.remove(0);
        }
        let value = self.masks.kind.mark();
        paint(&mut marks.now, w, &line, self.masks.stroke_size, value);
        self.update_mask(target);
    }

    #[cfg(test)]
    pub fn mask_is_ready(&self) -> bool {
        self.masks.request.is_empty()
    }
}

/// Marks every pixel closer to the line than half of `size` (a fraction of
/// the width), and at least the pixels right under it.
fn paint(marks: &mut [i8], w: usize, line: &[egui::Pos2], size: f32, value: i8) {
    let h = marks.len() / w;
    let reach = (size * w as f32 / 2.0).max(0.75);
    let points: Vec<_> = line.iter().map(|p| pos2(p.x * w as f32, p.y * h as f32)).collect();
    for i in 0..points.len() {
        let (a, b) = (points[i], points[(i + 1).min(points.len() - 1)]);
        let span = |a: f32, b: f32, n: usize| {
            let low = (a.min(b) - reach).floor().max(0.0) as usize;
            low..((a.max(b) + reach).ceil().max(0.0) as usize).min(n)
        };
        let way = b - a;
        for y in span(a.y, b.y, h) {
            for x in span(a.x, b.x, w) {
                let p = pos2(x as f32 + 0.5, y as f32 + 0.5) - a;
                let t = (p.dot(way) / way.length_sq().max(1e-6)).clamp(0.0, 1.0);
                if (p - way * t).length() <= reach {
                    marks[y * w + x] = value;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brush_marks_a_line_without_gaps() {
        let mut m = vec![0i8; 100 * 50];
        paint(&mut m, 100, &[pos2(0.1, 0.5), pos2(0.9, 0.5)], 0.1, 1);
        assert!((10..90).all(|x| m[25 * 100 + x] == 1));
        assert!(m[10 * 100 + 50] == 0 && m[25 * 100 + 99] == 0);
        paint(&mut m, 100, &[pos2(0.5, 0.5)], 0.1, -1);
        assert!(m[25 * 100 + 50] == -1 && m[25 * 100 + 20] == 1);
        // Outside the picture is fine.
        paint(&mut m, 100, &[pos2(-0.5, -0.5), pos2(1.5, 1.5)], 0.1, 1);
    }
}
