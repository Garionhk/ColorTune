mod mask;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, ColorImage, FontId, Layout, Margin, Rect, RichText,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, WidgetInfo,
};
use image::Rgb32FImage;
use tune_core::matching::{Controls, Method, Sample};
use tune_core::palette::Swatch;
use tune_io::picture::{Format, SaveOptions};
use tune_io::{picture, raw};

use crate::theme::{self, ACCENT, ACCENT_TEXT, BG, BORDER, BRIGHT, ERROR, FIELD, MUTED, PANEL};
use crate::view::{fraction, part_of, Place, View};
use crate::worker::{Done, Overlay, Recipe, Region, SaveJob, Skin, Worker};

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub strength: f32,
    pub natural_skin: f32,
    pub keep_brightness: f32,
    pub match_contrast: bool,
    pub match_palette: bool,
    pub accents: f32,
    pub skin_mask: bool,
    /// In stops.
    pub exposure: f32,
    /// -1..1.
    pub contrast: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            strength: 1.0,
            natural_skin: 0.0,
            keep_brightness: 0.0,
            match_contrast: false,
            match_palette: true,
            accents: 1.0,
            skin_mask: true,
            exposure: 0.0,
            contrast: 0.0,
        }
    }
}

const VERSION: u32 = 2;

/// Space to the right of the sliders: the scroll bar and a gap.
const SCROLL_LANE: i8 = 22;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Remembered {
    /// 0 in files from before this field existed.
    #[serde(default)]
    version: u32,
    settings: Settings,
    style_folder: Option<PathBuf>,
    also_lut: bool,
    save: SaveOptions,
}

struct Photo {
    path: PathBuf,
    full: Arc<Rgb32FImage>,
    preview: Arc<Rgb32FImage>,
    sample: Arc<Sample>,
    /// `sample` without what was painted by hand.
    found: Arc<Sample>,
    before: TextureHandle,
    /// The masks to show. For a style only once someone wants to see them.
    overlay: Option<Overlay<TextureHandle>>,
}

impl Photo {
    fn skin(&self) -> Option<&TextureHandle> {
        self.overlay.as_ref()?.skin.as_ref()
    }
}

struct Style {
    path: PathBuf,
    thumb: Option<TextureHandle>,
}

/// The chosen style, once it is loaded.
struct Chosen {
    sample: Arc<Sample>,
    /// As in `Photo`.
    found: Arc<Sample>,
    overlay: Option<Overlay<TextureHandle>>,
    image: TextureHandle,
    swatches: Vec<Swatch>,
    profile: Vec<String>,
}

/// A sharp picture of the zoomed-in part.
struct Detail {
    /// Part of the photo it covers, 0..1.
    region: Rect,
    /// Its pixels per photo pixel.
    sharpness: f32,
    before: TextureHandle,
    /// With the number of the look it shows.
    after: Option<(u64, TextureHandle)>,
}

#[derive(Clone, Copy)]
enum Drag {
    Divider,
    Photo,
}

struct Message {
    text: String,
    is_error: bool,
    file: Option<PathBuf>,
}

pub struct ColorTune {
    worker: Worker,
    remembered: Remembered,
    photo: Option<Photo>,
    loading_photo: Option<PathBuf>,
    styles: Vec<Style>,
    scan: u64,
    style: Option<(PathBuf, Option<Chosen>)>,
    after: Option<TextureHandle>,
    after_colors: Vec<Swatch>,
    /// Changes whenever the colors of the result change.
    look_id: u64,
    detail: Option<Detail>,
    detail_running: Option<(Rect, f32)>,
    view: View,
    place: Option<Place>,
    drag: Option<Drag>,
    /// The style is shown instead of the photo while something is held down.
    peek: bool,
    peek_button: bool,
    show_skin: bool,
    masks: mask::Masks,
    /// Changes with the photo or style, so late results can be told apart.
    preview_id: u64,
    preview_running: bool,
    preview_outdated: bool,
    /// Position of the before/after divider in the visible part, 0..1.
    split: f32,
    saving: bool,
    message: Option<Message>,
    styles_area: Rect,
}

impl ColorTune {
    pub fn new(cc: &eframe::CreationContext<'_>, photo: Option<PathBuf>) -> Self {
        theme::apply(&cc.egui_ctx);
        // Cmd +, - and 0 zoom the photo here, not the whole window.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut remembered: Remembered =
            cc.storage.and_then(|s| eframe::get_value(s, eframe::APP_KEY)).unwrap_or_default();
        // Sliders set for the older way of matching would spoil the new one.
        if remembered.version < VERSION {
            remembered.settings = Settings::default();
            remembered.version = VERSION;
        }
        let mut app = Self {
            worker: Worker::new(cc.egui_ctx.clone()),
            remembered,
            photo: None,
            loading_photo: None,
            styles: Vec::new(),
            scan: 0,
            style: None,
            after: None,
            after_colors: Vec::new(),
            look_id: 0,
            detail: None,
            detail_running: None,
            view: View::default(),
            place: None,
            drag: None,
            peek: false,
            peek_button: false,
            show_skin: false,
            masks: Default::default(),
            preview_id: 0,
            preview_running: false,
            preview_outdated: false,
            split: 0.5,
            saving: false,
            message: None,
            styles_area: Rect::NOTHING,
        };
        if let Some(folder) = app.remembered.style_folder.clone().filter(|f| f.is_dir()) {
            app.open_style_folder(folder);
        }
        if let Some(photo) = photo {
            app.open_photo(photo);
        }
        app
    }

    pub fn open_photo(&mut self, path: PathBuf) {
        self.message = None;
        self.loading_photo = Some(path.clone());
        self.worker.load_photo(path);
    }

    pub fn open_style_folder(&mut self, folder: PathBuf) {
        self.scan += 1;
        self.styles.clear();
        self.worker.list_styles(self.scan, folder.clone());
        self.remembered.style_folder = Some(folder);
    }

    fn add_style(&mut self, path: PathBuf) {
        if !self.styles.iter().any(|s| s.path == path) {
            self.styles.insert(0, Style { path: path.clone(), thumb: None });
            self.worker.load_thumbs(self.scan, vec![path.clone()]);
        }
        self.choose_style(path);
    }

    fn choose_style(&mut self, path: PathBuf) {
        self.message = None;
        self.style = Some((path.clone(), None));
        self.worker.load_style(path);
    }

    pub fn save_to(&mut self, to: PathBuf) {
        if self.saving {
            return;
        }
        if let (Some(photo), Some((style, _)), Some(recipe)) =
            (&self.photo, &self.style, self.recipe())
        {
            self.worker.save(SaveJob {
                photo: photo.path.clone(),
                full: photo.full.clone(),
                style: style.clone(),
                recipe,
                to,
                options: self.remembered.save,
                lut: self.remembered.also_lut,
            });
            self.saving = true;
            self.message = None;
        }
    }

    fn recipe(&self) -> Option<Recipe> {
        let photo = self.photo.as_ref()?;
        let style = self.style.as_ref()?.1.as_ref()?;
        let s = &self.remembered.settings;
        let method = if s.match_contrast { Method::Full } else { Method::Mkl };
        let controls = Controls {
            strength: s.strength,
            protect_skin: s.natural_skin,
            keep_brightness: s.keep_brightness,
            match_palette: s.match_palette,
            accents: s.accents,
            skin_mask: s.skin_mask,
            exposure: s.exposure,
            contrast: s.contrast,
        };
        let (photo, style) = (photo.sample.clone(), style.sample.clone());
        Some(Recipe { photo, style, method, controls })
    }

    fn style_loading(&self) -> bool {
        matches!(self.style, Some((_, None)))
    }

    /// A different photo or style: earlier previews no longer apply.
    fn restart_preview(&mut self) {
        self.preview_id += 1;
        self.look_changed();
    }

    fn look_changed(&mut self) {
        self.look_id += 1;
        self.preview_outdated = true;
    }

    fn error(&mut self, text: String) {
        self.message = Some(Message { text, is_error: true, file: None });
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.worker.rx.try_recv() {
            match done {
                Done::Photo(path, result) => {
                    if self.loading_photo.as_ref() != Some(&path) {
                        continue;
                    }
                    self.loading_photo = None;
                    match result {
                        Ok(p) => {
                            self.photo = Some(Photo {
                                path: path.clone(),
                                found: p.sample.clone(),
                                full: p.full,
                                preview: p.preview,
                                sample: p.sample,
                                before: texture(ctx, "before", p.image),
                                overlay: Some(p.overlay.map(|s| texture(ctx, "mask", s))),
                            });
                            self.after = None;
                            self.after_colors = Vec::new();
                            self.detail = None;
                            self.view = View::default();
                            self.split = 0.5;
                            self.restart_preview();
                            self.opened(&path);
                        }
                        Err(e) => self.error(format!("Could not open {}. {e}", name(&path))),
                    }
                }
                Done::Style(path, result) => match (&mut self.style, result) {
                    (Some((current, colors)), Ok(s)) if *current == path => {
                        let image = texture(ctx, "style", s.image);
                        *colors = Some(Chosen {
                            found: s.sample.clone(),
                            sample: s.sample,
                            overlay: None,
                            image,
                            swatches: s.colors,
                            profile: s.profile,
                        });
                        self.restart_preview();
                        self.opened(&path);
                    }
                    (Some((current, _)), Err(e)) if *current == path => {
                        self.style = None;
                        self.after = None;
                        self.after_colors = Vec::new();
                        self.restart_preview();
                        self.error(format!("Could not use {}. {e}", name(&path)));
                    }
                    _ => {}
                },
                Done::StyleList(scan, result) if scan == self.scan => match result {
                    Ok(files) => {
                        self.styles
                            .extend(files.iter().map(|p| Style { path: p.clone(), thumb: None }));
                        self.worker.load_thumbs(scan, files);
                    }
                    Err(e) => self.error(format!("Could not open the style folder. {e}")),
                },
                Done::Thumb(scan, path, image) if scan == self.scan => match image {
                    Some(image) => {
                        let tex = texture(ctx, "thumb", image);
                        if let Some(s) = self.styles.iter_mut().find(|s| s.path == path) {
                            s.thumb = Some(tex);
                        }
                    }
                    None => self.styles.retain(|s| s.path != path),
                },
                Done::Skin(id, path, skin) => self.skin_found(ctx, id, path, skin),
                Done::StyleList(..) | Done::Thumb(..) => {}
                Done::Preview(id, result) => {
                    self.preview_running = false;
                    match result {
                        _ if id != self.preview_id => {}
                        Ok(p) => {
                            self.after = Some(texture(ctx, "after", p.image));
                            self.after_colors = p.colors;
                        }
                        Err(e) => {
                            self.style = None;
                            self.after = None;
                            self.after_colors = Vec::new();
                            self.error(format!("Could not match the colors. {e}"));
                        }
                    }
                }
                Done::Detail(id, detail) => {
                    let running = self.detail_running.take();
                    if let (true, Some((region, sharpness)), Some(d)) =
                        (id == self.look_id, running, detail)
                    {
                        self.detail = Some(Detail {
                            region,
                            sharpness,
                            before: texture(ctx, "detail before", d.before),
                            after: d.after.map(|a| (id, texture(ctx, "detail after", a))),
                        });
                    }
                }
                Done::Saved(result) => {
                    self.saving = false;
                    match result {
                        Ok(file) => {
                            let text = format!("Saved {}", name(&file));
                            self.message = Some(Message { text, is_error: false, file: Some(file) });
                        }
                        Err(e) => self.error(format!("Could not save. {e}")),
                    }
                }
            }
        }
        // One preview at a time. Moving a slider marks it outdated, so the
        // newest position is always the last one drawn.
        if self.preview_outdated && !self.preview_running {
            self.preview_outdated = false;
            if let (Some(recipe), Some(photo)) = (self.recipe(), &self.photo) {
                self.preview_running = true;
                self.worker.preview(self.preview_id, photo.preview.clone(), recipe);
            }
        }
    }

    fn handle_drop(&mut self, ctx: &egui::Context) {
        let Some(path) =
            ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned()))
        else {
            return;
        };
        let on_styles =
            ctx.input(|i| i.pointer.latest_pos()).is_some_and(|p| self.styles_area.contains(p));
        if path.is_dir() {
            self.open_style_folder(path);
        } else if !picture::is_picture(&path) {
            self.error(format!("{} is not a photo this app can open.", name(&path)));
        } else if on_styles {
            self.add_style(path);
        } else {
            self.open_photo(path);
        }
    }

    fn pick_photo(&mut self) {
        if let Some(path) = photo_dialog("Choose your photo").pick_file() {
            self.open_photo(path);
        }
    }

    fn pick_style(&mut self) {
        if let Some(path) = photo_dialog("Choose a photo whose colors you like").pick_file() {
            self.add_style(path);
        }
    }

    fn pick_style_folder(&mut self) {
        let dialog = rfd::FileDialog::new().set_title("Choose a folder of style photos");
        if let Some(folder) = dialog.pick_folder() {
            self.open_style_folder(folder);
        }
    }

    fn pick_save(&mut self) {
        let (Some(photo), Some((style, _))) = (&self.photo, &self.style) else { return };
        let format = self.remembered.save.format;
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save photo")
            .set_file_name(format!("{} - {}.{}", stem(&photo.path), stem(style), format.endings()[0]))
            .add_filter(format.name(), format.endings());
        if let Some(folder) = photo.path.parent() {
            dialog = dialog.set_directory(folder);
        }
        if let Some(to) = dialog.save_file() {
            self.save_to(to);
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
            ui.painter().rect_filled(rect, 7.0, ACCENT);
            let right = Rect::from_min_max(rect.center_top(), rect.max);
            ui.painter().circle_stroke(rect.center(), 7.5, Stroke::new(2.0, ACCENT_TEXT));
            ui.painter().with_clip_rect(right).circle_filled(rect.center(), 7.5, ACCENT_TEXT);
            ui.label(RichText::new("Color Tune").size(17.0).color(BRIGHT));
            ui.label(RichText::new("Give your photo the colors of a photo you love").color(MUTED));
            if self.photo.is_some() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.zoom_bar(ui));
            }
        });
    }

    fn zoom_bar(&mut self, ui: &mut Ui) {
        let Some(place) = self.place else { return };
        let middle = place.area.center();
        let now = self.view.zoom(&place);
        // Right to left.
        let full = egui::Button::selectable(!self.view.is_fit() && (now - 1.0).abs() < 0.005, "100%");
        if ui.add(full).on_hover_text("Real size, to check sharpness and skin").clicked() {
            self.view.set_zoom(1.0, middle, &place);
        }
        let fit = egui::Button::selectable(self.view.is_fit(), "Fit");
        if ui.add(fit).on_hover_text("Show the whole photo").clicked() {
            self.view = View::default();
        }
        let plus = ui.button("+");
        plus.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Zoom in"));
        if plus.on_hover_text("Zoom in. You can also scroll or pinch on the photo.").clicked() {
            self.view.set_zoom(now * 1.5, middle, &place);
        }
        ui.add_sized([48.0, 20.0], egui::Label::new(format!("{:.0}%", now * 100.0)));
        let minus = ui.button("−");
        minus.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Zoom out"));
        if minus.on_hover_text("Zoom out").clicked() {
            self.view.set_zoom(now / 1.5, middle, &place);
        }
        ui.label(RichText::new("Zoom").color(MUTED));
    }

    fn zoom_keys(&mut self, ctx: &egui::Context) {
        let Some(place) = self.place else { return };
        let pressed = |keys: &[egui::Key]| {
            ctx.input_mut(|i| keys.iter().any(|k| i.consume_key(egui::Modifiers::COMMAND, *k)))
        };
        let (middle, now) = (place.area.center(), self.view.zoom(&place));
        if pressed(&[egui::Key::Plus, egui::Key::Equals]) {
            self.view.set_zoom(now * 1.5, middle, &place);
        }
        if pressed(&[egui::Key::Minus]) {
            self.view.set_zoom(now / 1.5, middle, &place);
        }
        if pressed(&[egui::Key::Num0]) {
            self.view = View::default();
        }
    }

    fn side_panel(&mut self, ui: &mut Ui) {
        if self.is_editing_mask() {
            self.peek_button = false;
            self.mask_panel(ui);
            return;
        }
        step(ui, 1, "Your photo", self.photo.is_some());
        let shown = self.loading_photo.as_ref().or(self.photo.as_ref().map(|p| &p.path));
        if let Some(path) = shown.cloned() {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Change photo").clicked() {
                        self.pick_photo();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(name(&path)).color(MUTED)).truncate());
                    });
                });
            });
        } else if wide(ui, theme::primary("Choose photo")).clicked() {
            self.pick_photo();
        }

        ui.add_space(14.0);
        step(ui, 2, "Style", self.style.is_some());
        let hint = match &self.style {
            Some((path, _)) => name(path),
            None => "Click a photo in the row below. Yours will take on its colors.".into(),
        };
        ui.add(egui::Label::new(RichText::new(hint).color(MUTED)).wrap());
        self.peek_button = false;
        if let Some((_, Some(chosen))) = &self.style {
            palette_bar(ui, "Style", &chosen.swatches);
            if !self.after_colors.is_empty() {
                palette_bar(ui, "Yours", &self.after_colors);
            }
            if self.photo.is_some() {
                ui.horizontal(|ui| {
                    let button = ui.button("Hold to see the style").on_hover_text(
                        "Shows the style photo in place of yours, with its 5 major colors. You can \
                         also press and hold on your photo, or hold the space bar.",
                    );
                    self.peek_button = button.is_pointer_button_down_on();
                    let has_mask = self.photo.as_ref().is_some_and(|p| p.skin().is_some());
                    ui.add_enabled_ui(has_mask, |ui| ui.toggle_value(&mut self.show_skin, "Show mask"))
                        .inner
                        .on_hover_text(
                            "Lays the skin mask over the result, in blue. Only what is blue takes the \
                             style's skin color. Not saved with the photo.",
                        )
                        .on_disabled_hover_text("There is no skin mask. Use Edit skin mask to paint one.");
                });
            }
        }
        if let (Some(photo), Some((_, Some(style)))) = (&self.photo, &self.style) {
            let s = &self.remembered.settings;
            let masked = s.skin_mask && s.match_palette;
            if masked && photo.sample.skin.is_some() && style.sample.skin.is_none() {
                let text = "No face found in this style, so skin keeps its own color. You can mark skin with \
                            Edit skin mask.";
                ui.add(egui::Label::new(RichText::new(text).size(12.0).color(MUTED)).wrap());
            }
        }

        ui.add_space(14.0);
        let before = self.remembered.settings;
        ui.horizontal(|ui| {
            step(ui, 3, "Adjust", false);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let changed = before != Settings::default();
                if ui.add_enabled(changed, egui::Button::new("Reset")).clicked() {
                    self.remembered.settings = Settings::default();
                }
            });
        });
        ui.add_enabled_ui(self.after.is_some(), |ui| {
            let s = &mut self.remembered.settings;
            slider(ui, &mut s.strength, "Strength", "How strongly the style is applied.");
            let has_skin = self.photo.as_ref().is_some_and(|p| p.sample.skin.is_some());
            ui.horizontal(|ui| {
                ui.add_enabled(
                    has_skin && s.match_palette,
                    egui::Checkbox::new(&mut s.skin_mask, "Skin mask"),
                )
                .on_hover_text(
                    "On: only the masked skin takes the style's skin color. Off: skin takes the \
                     style's colors like everything else.",
                )
                .on_disabled_hover_text(if has_skin {
                    "Only used together with Match 60-30-10 colors."
                } else {
                    "No face was found in your photo, so there is no skin mask. Use Edit skin mask."
                });
            });
            ui.add_enabled_ui(s.skin_mask || !s.match_palette, |ui| {
                slider(
                    ui,
                    &mut s.natural_skin,
                    "Keep my skin color",
                    "At 0%, skin takes the color of the skin in the style photo. At 100%, skin \
                     keeps its own color.",
                );
            });
            slider(
                ui,
                &mut s.keep_brightness,
                "Keep my brightness",
                "Copies the colors, but keeps your photo as light or dark as it was.",
            );
            signed_slider(
                ui,
                &mut s.exposure,
                -2.0..=2.0,
                "Exposure",
                "Makes the result brighter or darker. +1 is twice the light. Double-click for 0.",
                |v| format!("{v:+.2}"),
            );
            signed_slider(
                ui,
                &mut s.contrast,
                -1.0..=1.0,
                "Contrast",
                "To the right, dark gets darker and light gets lighter. Double-click for 0.",
                |v| format!("{:+.0}", v * 100.0),
            );
            ui.checkbox(&mut s.match_contrast, "Match shadows and highlights")
                .on_hover_text("A closer match for dramatic styles. Check faces afterwards.");
            ui.checkbox(&mut s.match_palette, "Match 60-30-10 colors").on_hover_text(
                "Finds the parts of your photo (background, clothes, hair, skin) and gives each one \
                 a major color of the style, the largest part the main color. Switch it off to copy \
                 the overall mood instead.",
            );
            if s.match_palette {
                slider(
                    ui,
                    &mut s.accents,
                    "Second and accent colors",
                    "Gives clothes, sky and objects the style's other major colors. Faces and \
                     natural hair are left out. Move it down if something looks too colorful.",
                );
            }
        });
        if self.remembered.settings != before {
            self.look_changed();
        }
        ui.add_space(6.0);
        self.mask_button(ui);
    }

    fn save_panel(&mut self, ui: &mut Ui) {
        if let Some(m) = &self.message {
            let color = if m.is_error { ERROR } else { BRIGHT };
            ui.add(egui::Label::new(RichText::new(&m.text).color(color)).wrap());
            if let Some(file) = &m.file {
                if ui.button("Show in folder").clicked() {
                    show_in_folder(file);
                }
            }
        }
        self.save_options(ui);
        ui.checkbox(&mut self.remembered.also_lut, "Also save for video editors (LUT)")
            .on_hover_text("A .cube file with the same colors, for DaVinci Resolve, Premiere or Final Cut. A LUT \
                 knows colors but not places, so it is less exact than the saved photo. Move Second \
                 and accent colors down if skin looks tinted.");
        if self.saving {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().color(ACCENT));
                ui.label("Saving at full size…");
            });
            return;
        }
        let ready = self.after.is_some() && self.loading_photo.is_none() && !self.style_loading();
        ui.add_enabled_ui(ready, |ui| {
            if wide(ui, theme::primary("Save photo")).clicked() {
                self.pick_save();
            }
        });
        ui.label(RichText::new("Your original photo is never changed.").size(12.0).color(MUTED));
    }

    fn save_options(&mut self, ui: &mut Ui) {
        let o = &mut self.remembered.save;
        choice(ui, "File", |ui| {
            let help = |f| match f {
                Format::Jpg => "Small file. Best for sharing and social media.",
                Format::Png => "No quality loss. Large file.",
                Format::Tiff => "For more editing or printing. Very large file.",
                Format::Dng => {
                    "For Lightroom and Camera Raw. Holds the finished colors, not the camera's \
                     original RAW data. Very large file."
                }
            };
            for f in Format::ALL {
                ui.selectable_value(&mut o.format, f, f.name()).on_hover_text(help(f));
            }
        });
        choice(ui, "Colors", |ui| {
            ui.selectable_value(&mut o.adobe_rgb, false, "sRGB")
                .on_hover_text("Looks right everywhere: phones, websites, social media.");
            ui.selectable_value(&mut o.adobe_rgb, true, "Adobe RGB").on_hover_text(
                "Keeps stronger greens and blues, for printing or more editing. Can look dull in \
                 apps and websites that do not support it.",
            );
        });
        choice(ui, "Depth", |ui| {
            let fixed = match o.format {
                Format::Jpg => Some("JPG is always 8-bit."),
                Format::Dng => Some("DNG is always saved as 16-bit here."),
                Format::Png | Format::Tiff => None,
            };
            let now = o.is_sixteen_bit();
            for (deep, name, help) in [
                (false, "8-bit", "Smaller file. Fine for a finished photo."),
                (true, "16-bit", "Smoother skies if you edit more later. Larger file."),
            ] {
                let button = egui::Button::selectable(now == deep, name);
                let r = ui.add_enabled(fixed.is_none(), button).on_hover_text(help);
                if r.on_disabled_hover_text(fixed.unwrap_or_default()).clicked() {
                    o.sixteen_bit = deep;
                }
            }
        });
    }

    fn style_row(&mut self, ui: &mut Ui) {
        let (mut add_one, mut add_folder) = (false, false);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Styles").size(15.0).color(BRIGHT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                add_folder = ui.button("Open style folder").clicked();
                add_one = ui.button("Add style photo").clicked();
            });
        });
        if add_one {
            self.pick_style();
        }
        if add_folder {
            self.pick_style_folder();
        }
        if self.styles.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(
                        "Add photos with colors you like: film stills, or work by photographers you admire.",
                    )
                    .color(MUTED),
                );
            });
            return;
        }
        let mut clicked = None;
        egui::ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                for style in &self.styles {
                    let selected = self.style.as_ref().is_some_and(|s| s.0 == style.path);
                    if style_button(ui, style, selected).clicked() {
                        clicked = Some(style.path.clone());
                    }
                }
            });
        });
        if let Some(path) = clicked {
            self.choose_style(path);
        }
    }

    fn preview(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        if self.is_editing_mask() {
            self.mask_editor(ui, area);
            return;
        }
        let Some(photo) = &self.photo else {
            self.place = None;
            self.welcome(ui, area);
            return;
        };
        let place = Place {
            photo: vec2(photo.full.width() as f32, photo.full.height() as f32),
            area,
            density: ui.ctx().pixels_per_point(),
        };
        self.place = Some(place);
        let shown = self.view.rect(&place).intersect(area);
        let response = ui.interact(shown, ui.scope_id().with("photo"), Sense::click_and_drag());
        response.widget_info(|| {
            WidgetInfo::labeled(egui::Role::Slider, true, "Compare before and after")
        });
        self.move_photo(ui, &response, shown, &place);
        self.peek = self.wants_peek(ui, &response);
        if let (true, Some((_, Some(chosen)))) = (self.peek, &self.style) {
            show_style(ui.painter(), area, chosen, &self.after_colors);
            return;
        }

        let rect = self.view.rect(&place);
        let shown = rect.intersect(area);
        let Some(photo) = &self.photo else { return };
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let painter = ui.painter().with_clip_rect(shown);
        painter.image(photo.before.id(), rect, uv, Color32::WHITE);
        if let Some(d) = &self.detail {
            painter.image(d.before.id(), part_of(d.region, rect), uv, Color32::WHITE);
        }
        let draw_skin = |painter: &egui::Painter| {
            if let (true, Some(skin)) = (self.show_skin, photo.skin()) {
                painter.image(skin.id(), rect, uv, Color32::WHITE);
            }
        };
        if self.after.is_none() {
            draw_skin(&painter);
        }
        if let Some(after) = &self.after {
            let x = shown.left() + shown.width() * self.split;
            let right = painter.with_clip_rect(Rect::from_min_max(pos2(x, shown.top()), shown.max));
            right.image(after.id(), rect, uv, Color32::WHITE);
            if let Some(Detail { region, after: Some((id, after)), .. }) = &self.detail {
                if *id == self.look_id {
                    right.image(after.id(), part_of(*region, rect), uv, Color32::WHITE);
                }
            }
            draw_skin(&right);
            painter.vline(x, shown.y_range(), Stroke::new(2.0, ACCENT));
            let knob = pos2(x, shown.center().y);
            painter.circle_filled(knob, 15.0, ACCENT);
            for side in [-1.0, 1.0] {
                let tip = knob + vec2(side * 9.0, 0.0);
                let back = side * -5.0;
                let points = vec![tip, tip + vec2(back, -5.0), tip + vec2(back, 5.0)];
                painter.add(egui::Shape::convex_polygon(points, ACCENT_TEXT, Stroke::NONE));
            }
            if self.split > 0.12 {
                tag(&painter, shown.left_top() + vec2(12.0, 12.0), Align2::LEFT_TOP, "Before");
            }
            if self.split < 0.88 {
                tag(&painter, shown.right_top() + vec2(-12.0, 12.0), Align2::RIGHT_TOP, "After");
            }
        }
        let shows_mask = self.show_skin && self.after.is_some() && photo.skin().is_some();
        self.sharpen(fraction(shown, rect), &place);
        let busy = if self.loading_photo.is_some() {
            Some("Opening photo…")
        } else if self.style_loading() || (self.after.is_none() && self.style.is_some()) {
            Some("Matching colors…")
        } else {
            None
        };
        match busy {
            Some(text) => tag(&painter, area.center(), Align2::CENTER_CENTER, text),
            None if self.style.is_none() => {
                let at = shown.center_bottom() - vec2(0.0, 16.0);
                tag(&painter, at, Align2::CENTER_BOTTOM, "Now click a style below");
            }
            None if shows_mask => {
                let at = shown.center_bottom() - vec2(0.0, 16.0);
                let s = &self.remembered.settings;
                let text = if s.skin_mask && s.match_palette {
                    "Blue takes the style's skin color. Hair stays as it is."
                } else {
                    "Blue is the skin mask. It is switched off now."
                };
                tag(&painter, at, Align2::CENTER_BOTTOM, text);
            }
            None => {}
        }
    }

    /// Press and hold on the photo without moving, or hold the space bar or
    /// the button. Moving first drags as usual.
    fn wants_peek(&self, ui: &Ui, photo: &egui::Response) -> bool {
        const HOLD: f64 = 0.25;
        if !matches!(self.style, Some((_, Some(_)))) {
            return false;
        }
        let nothing_focused = ui.ctx().memory(|m| m.focused().is_none());
        if self.peek_button || nothing_focused && ui.input(|i| i.key_down(egui::Key::Space)) {
            return true;
        }
        if !photo.is_pointer_button_down_on() || self.drag.is_some() {
            return false;
        }
        let held = ui.input(|i| i.pointer.press_start_time().map_or(0.0, |t| i.time - t));
        if held < HOLD {
            let rest = std::time::Duration::from_secs_f64(HOLD - held + 0.01);
            ui.ctx().request_repaint_after(rest);
        }
        self.peek || held >= HOLD
    }

    fn wheel_zoom(&mut self, ui: &Ui, response: &egui::Response, place: &Place) {
        let pointer = ui.input(|i| i.pointer.latest_pos()).filter(|_| response.contains_pointer());
        let Some(p) = pointer else { return };
        let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
        let factor = pinch * (scroll / 200.0).exp();
        if factor != 1.0 {
            self.view.set_zoom(self.view.zoom(place) * factor, p, place);
        }
    }

    /// Scroll or pinch zooms, dragging moves the divider or the zoomed photo.
    fn move_photo(&mut self, ui: &Ui, response: &egui::Response, shown: Rect, place: &Place) {
        let x = shown.left() + shown.width() * self.split;
        let has_after = self.after.is_some();
        let on_divider = |p: egui::Pos2| has_after && (p.x - x).abs() < 18.0;
        let pointer = ui.input(|i| i.pointer.latest_pos()).filter(|_| response.contains_pointer());
        if let Some(p) = pointer {
            let icon = if self.after.is_some() && (self.view.is_fit() || on_divider(p)) {
                egui::CursorIcon::ResizeHorizontal
            } else if self.view.is_fit() {
                egui::CursorIcon::Default
            } else {
                egui::CursorIcon::Grab
            };
            ui.ctx().set_cursor_icon(icon);
            if response.double_clicked() {
                let zoom = if self.view.is_fit() { 1.0 } else { 0.0 };
                self.view.set_zoom(zoom, p, place);
            }
        }
        self.wheel_zoom(ui, response, place);
        if !response.is_pointer_button_down_on() {
            self.drag = None;
        }
        // Holding still shows the style; moving afterwards must not drag.
        let moved = ui.input(|i| {
            let way = i.pointer.press_origin().zip(i.pointer.latest_pos());
            way.is_some_and(|(from, to)| from.distance(to) > 4.0)
        });
        if response.is_pointer_button_down_on() && moved && !self.peek && self.drag.is_none() {
            let start = ui.input(|i| i.pointer.press_origin()).unwrap_or(shown.center());
            let divider = self.view.is_fit() || on_divider(start);
            self.drag = Some(if divider { Drag::Divider } else { Drag::Photo });
        }
        if let Some(p) = response.interact_pointer_pos() {
            match self.drag {
                Some(Drag::Divider) => {
                    self.split = ((p.x - shown.left()) / shown.width()).clamp(0.0, 1.0);
                }
                Some(Drag::Photo) => self.view.pan(response.drag_delta(), place),
                None => {}
            }
        }
    }

    /// The preview is a small copy. Zoomed in, get the visible part from the
    /// full-size photo.
    fn sharpen(&mut self, visible: Rect, place: &Place) {
        let Some(photo) = &self.photo else { return };
        let wanted = self.view.zoom(place).min(1.0);
        let have = photo.preview.width() as f32 / place.photo.x;
        if wanted <= have * 1.1 || self.detail_running.is_some() {
            return;
        }
        let enough = self.detail.as_ref().is_some_and(|d| {
            d.region.expand(1e-3).contains_rect(visible)
                && d.sharpness >= wanted * 0.9
                && (self.after.is_none() || d.after.as_ref().is_some_and(|a| a.0 == self.look_id))
        });
        if enough {
            return;
        }
        // A little more than visible, so small moves need no new picture.
        let (w, h) = photo.full.dimensions();
        let extra = visible.size() * 0.15;
        let side = |low: f32, high: f32, n: u32| {
            let low = ((low * n as f32).max(0.0) as u32).min(n - 1);
            (low, ((high * n as f32).ceil() as u32).clamp(low + 1, n) - low)
        };
        let (x, rw) = side(visible.left() - extra.x, visible.right() + extra.x, w);
        let (y, rh) = side(visible.top() - extra.y, visible.bottom() + extra.y, h);
        let region = Rect::from_min_size(
            pos2(x as f32 / w as f32, y as f32 / h as f32),
            vec2(rw as f32 / w as f32, rh as f32 / h as f32),
        );
        let longest = ((rw.max(rh) as f32 * wanted).ceil() as u32).max(1);
        self.detail_running = Some((region, wanted));
        let r = Region { x, y, w: rw, h: rh };
        self.worker.detail(self.look_id, photo.full.clone(), r, longest, self.recipe());
    }

    fn welcome(&mut self, ui: &mut Ui, area: Rect) {
        let zone = Rect::from_center_size(
            area.center(),
            vec2(area.width().min(520.0), area.height().min(260.0)),
        );
        let hover = ui.input(|i| !i.raw.hovered_files.is_empty());
        let line = if hover { ACCENT } else { BORDER };
        ui.painter().rect(zone, 16.0, FIELD, Stroke::new(2.0, line), StrokeKind::Inside);
        let (title, hint) = if self.loading_photo.is_some() {
            ("Opening photo…", "RAW files take a few seconds.")
        } else {
            ("Drop your photo here", "RAW, JPG, PNG or TIFF. Or use Choose photo on the right.")
        };
        let p = ui.painter();
        let c = zone.center();
        p.text(c - vec2(0.0, 14.0), Align2::CENTER_CENTER, title, FontId::proportional(24.0), BRIGHT);
        p.text(c + vec2(0.0, 20.0), Align2::CENTER_CENTER, hint, FontId::proportional(14.0), MUTED);
    }
}

impl eframe::App for ColorTune {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive(&ctx);
        self.handle_drop(&ctx);
        self.zoom_keys(&ctx);
        // Closing now would leave a broken file behind.
        if self.saving && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            let text = "Still saving your photo. You can close the app when it is done.".into();
            self.message = Some(Message { text, is_error: false, file: None });
        }

        let panel = |fill, x, y| egui::Frame::new().fill(fill).inner_margin(Margin::symmetric(x, y));
        egui::Panel::top("header")
            .exact_size(52.0)
            .frame(panel(BG, 16, 0))
            .show(ui, |ui| self.header(ui));
        // The right margin belongs to the contents, so that the scroll bar has
        // room of its own next to the sliders.
        let side = egui::Frame::new().fill(PANEL).inner_margin(Margin { right: 0, ..Margin::symmetric(18, 16) });
        let content = egui::Frame::new().inner_margin(Margin { right: SCROLL_LANE, ..Margin::ZERO });
        egui::Panel::right("side").exact_size(304.0).resizable(false).frame(side).show(
            ui,
            |ui| {
                egui::Panel::bottom("save")
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(content.fill(PANEL))
                    .show(ui, |ui| self.save_panel(ui));
                let bar = &mut ui.spacing_mut().scroll;
                (bar.bar_width, bar.bar_outer_margin) = (8.0, 4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| content.show(ui, |ui| self.side_panel(ui)));
            },
        );
        let styles = egui::Panel::bottom("styles")
            .exact_size(170.0)
            .resizable(false)
            .frame(panel(PANEL, 16, 10))
            .show(ui, |ui| self.style_row(ui));
        self.styles_area = styles.response.rect;
        egui::CentralPanel::default()
            .frame(panel(BG, 16, 16))
            .show(ui, |ui| self.preview(ui));
        // Start work caused by this frame's clicks now, not at the next event.
        if self.preview_outdated && !self.preview_running {
            ctx.request_repaint();
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.remembered);
    }
}

fn step(ui: &mut Ui, number: u8, title: &str, done: bool) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
        let (fill, text) = if done { (ACCENT, ACCENT_TEXT) } else { (FIELD, BRIGHT) };
        ui.painter().circle(rect.center(), 12.0, fill, Stroke::new(1.0, ACCENT));
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            number,
            FontId::proportional(13.0),
            text,
        );
        ui.label(RichText::new(title).size(16.0).color(BRIGHT));
    });
}

fn row_title(ui: &mut Ui, width: f32, text: RichText) {
    ui.allocate_ui_with_layout(vec2(width, 22.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(width);
        ui.label(text);
    });
}

fn choice(ui: &mut Ui, title: &str, buttons: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding = vec2(8.0, 4.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        row_title(ui, 48.0, RichText::new(title).color(MUTED));
        buttons(ui);
    });
}

fn palette_bar(ui: &mut Ui, title: &str, swatches: &[Swatch]) {
    let row = ui.horizontal(|ui| {
        let title = RichText::new(title).size(12.0).color(MUTED);
        row_title(ui, 36.0, title);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
        draw_palette(ui.painter(), bar, swatches, 11.0);
    });
    row.response.on_hover_text("The major colors, and how much of the picture they cover");
}

/// Major colors, as wide as their share of the picture.
fn draw_palette(painter: &egui::Painter, bar: Rect, swatches: &[Swatch], text_size: f32) {
    // Even a tiny accent stays visible.
    let width = |s: &Swatch| s.share.max(0.12);
    let total: f32 = swatches.iter().map(width).sum();
    let mut x = bar.left();
    for s in swatches {
        let size = vec2(bar.width() * width(s) / total, bar.height());
        let part = Rect::from_min_size(pos2(x, bar.top()), size);
        x = part.right();
        painter.rect_filled(part, 0.0, color32(s.color));
        let light = 0.3 * s.color[0] + 0.6 * s.color[1] + 0.1 * s.color[2] > 0.5;
        let ink = if light { Color32::BLACK } else { Color32::WHITE };
        let text = format!("{:.0}%", s.share * 100.0);
        let font = FontId::proportional(text_size);
        painter.text(part.center(), Align2::CENTER_CENTER, text, font, ink);
    }
    painter.rect_stroke(bar, 0.0, Stroke::new(1.0, BORDER), StrokeKind::Outside);
}

/// The style photo in place of the user's, with the major colors of both and
/// the style's look in words.
fn show_style(painter: &egui::Painter, area: Rect, style: &Chosen, yours: &[Swatch]) {
    const ROW: f32 = 40.0;
    const TITLE: f32 = 56.0;
    const LINE: f32 = 20.0;
    let rows = if yours.is_empty() { 1.0 } else { 2.0 };
    let bottom = rows * (ROW + 8.0) + 8.0 + style.profile.len() as f32 * LINE;
    let room = Rect::from_min_max(area.min, area.max - vec2(0.0, bottom));
    let size = style.image.resolution_vec2();
    let scale = (room.width() / size.x).min(room.height() / size.y);
    let photo = Rect::from_center_size(room.center(), size * scale);
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    painter.image(style.image.id(), photo, uv, Color32::WHITE);
    tag(painter, photo.left_top() + vec2(12.0, 12.0), Align2::LEFT_TOP, "Style");
    let mut y = room.bottom() + 16.0;
    for (title, swatches) in [("Style", &style.swatches[..]), ("Yours", yours)] {
        if swatches.is_empty() {
            continue;
        }
        let middle = pos2(area.left(), y + ROW / 2.0);
        painter.text(middle, Align2::LEFT_CENTER, title, FontId::proportional(14.0), BRIGHT);
        let bar = Rect::from_min_max(pos2(area.left() + TITLE, y), pos2(area.right(), y + ROW));
        draw_palette(painter, bar, swatches, 14.0);
        y += ROW + 8.0;
    }
    for line in &style.profile {
        let at = pos2(area.left() + TITLE, y);
        painter.text(at, Align2::LEFT_TOP, line, FontId::proportional(13.0), MUTED);
        y += LINE;
    }
}

fn color32(c: [f32; 3]) -> Color32 {
    let [r, g, b] = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    Color32::from_rgb(r, g, b)
}

/// A slider with its own range and way of writing the value. If the range
/// has a zero inside, double-clicking goes back to it.
fn signed_slider(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    title: &str,
    help: &str,
    text: impl Fn(f32) -> String,
) {
    ui.horizontal(|ui| {
        ui.label(title).on_hover_text(help);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(text(*value)).color(MUTED));
        });
    });
    ui.spacing_mut().slider_width = ui.available_width();
    let has_zero = *range.start() < 0.0;
    let near_zero = 0.02 * range.end();
    let response = ui.add(egui::Slider::new(value, range).show_value(false)).on_hover_text(help);
    if has_zero && (response.double_clicked() || value.abs() < near_zero) {
        *value = 0.0;
    }
    let now = *value as f64;
    response.widget_info(|| WidgetInfo::slider(true, now, title));
}

fn slider(ui: &mut Ui, value: &mut f32, title: &str, help: &str) {
    ui.horizontal(|ui| {
        ui.label(title).on_hover_text(help);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(format!("{:.0}%", *value * 100.0)).color(MUTED));
        });
    });
    ui.spacing_mut().slider_width = ui.available_width();
    let response = ui
        .add(egui::Slider::new(value, 0.0..=1.0).show_value(false).trailing_fill(true))
        .on_hover_text(help);
    let now = *value as f64;
    response.widget_info(|| WidgetInfo::slider(true, now, title));
}

fn wide(ui: &mut Ui, button: egui::Button) -> egui::Response {
    ui.add_sized([ui.available_width(), 46.0], button)
}

fn style_button(ui: &mut Ui, style: &Style, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(138.0, 92.0), Sense::click());
    let label = name(&style.path);
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, &label));
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, 8.0, FIELD);
        if let Some(thumb) = &style.thumb {
            // Fill the button, cropping whatever does not fit.
            let (want, have) = (rect.aspect_ratio(), thumb.aspect_ratio());
            let keep = vec2((want / have).min(1.0), (have / want).min(1.0));
            let uv = Rect::from_center_size(pos2(0.5, 0.5), keep);
            egui::Image::new(thumb).uv(uv).corner_radius(8).paint_at(ui, rect);
        }
        let line = if selected {
            Stroke::new(3.0, ACCENT)
        } else if response.hovered() || response.has_focus() {
            Stroke::new(2.0, theme::ACCENT_HOVER)
        } else {
            Stroke::new(1.0, BORDER)
        };
        ui.painter().rect_stroke(rect, 8.0, line, StrokeKind::Inside);
    }
    response.on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Text on a dark pill, readable over any photo.
fn tag(painter: &egui::Painter, at: egui::Pos2, align: Align2, text: &str) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(13.0), BRIGHT);
    let rect = align.anchor_size(at, galley.size() + vec2(20.0, 10.0));
    painter.rect_filled(rect, 8.0, Color32::from_black_alpha(190));
    painter.galley(rect.min + vec2(10.0, 5.0), galley, BRIGHT);
}

fn texture(ctx: &egui::Context, name: &str, image: ColorImage) -> TextureHandle {
    ctx.load_texture(name, image, TextureOptions::LINEAR)
}

fn photo_dialog(title: &str) -> rfd::FileDialog {
    let mut types = vec!["jpg", "jpeg", "png", "tif", "tiff"];
    types.extend(raw::extensions());
    rfd::FileDialog::new().set_title(title).add_filter("Photos", &types)
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// File name without its ending. Also turns the invisible special space in
/// macOS screenshot names into a normal one.
fn stem(path: &Path) -> String {
    let s = path.file_stem().unwrap_or_default().to_string_lossy();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn show_in_folder(file: &Path) {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    let child = Command::new("open").arg("-R").arg(file).spawn();
    #[cfg(target_os = "windows")]
    let child = Command::new("explorer").arg("/select,").arg(file).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let child = Command::new("xdg-open").arg(file.parent().unwrap_or(file)).spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
impl ColorTune {
    pub fn is_ready(&self) -> bool {
        self.after.is_some()
            && !self.style_loading()
            && !self.preview_running
            && !self.preview_outdated
    }
    pub fn photo_has_skin(&self) -> bool {
        self.photo.as_ref().is_some_and(|p| p.sample.skin.is_some())
    }
    pub fn style_has_skin(&self) -> bool {
        matches!(&self.style, Some((_, Some(c))) if c.sample.skin.is_some())
    }
    pub fn has_photo(&self) -> bool {
        self.photo.is_some()
    }
    pub fn all_styles_loaded(&self) -> bool {
        !self.styles.is_empty() && self.styles.iter().all(|s| s.thumb.is_some())
    }
    pub fn status(&self) -> String {
        format!(
            "photo {}, style {:?}, after {}, running {}, thumbs {}/{}",
            self.photo.is_some(),
            self.style.as_ref().map(|s| s.1.is_some()),
            self.after.is_some(),
            self.preview_running,
            self.style_count(),
            self.styles.len(),
        )
    }
    pub fn is_saving(&self) -> bool {
        self.saving
    }
    pub fn message(&self) -> Option<(&str, bool)> {
        self.message.as_ref().map(|m| (m.text.as_str(), m.is_error))
    }
    pub fn settings(&mut self) -> &mut Settings {
        self.look_changed();
        &mut self.remembered.settings
    }
    pub fn save_options_now(&self) -> SaveOptions {
        self.remembered.save
    }
    pub fn view(&self) -> View {
        self.view
    }
    pub fn has_detail(&self) -> bool {
        let sharp = |d: &Detail| d.after.as_ref().is_some_and(|a| a.0 == self.look_id);
        self.detail_running.is_none() && self.detail.as_ref().is_some_and(sharp)
    }
    pub fn set_also_lut(&mut self, on: bool) {
        self.remembered.also_lut = on;
    }
    pub fn shows_style(&self) -> bool {
        self.peek
    }
    pub fn split(&self) -> f32 {
        self.split
    }
    pub fn style_count(&self) -> usize {
        self.styles.iter().filter(|s| s.thumb.is_some()).count()
    }
}
