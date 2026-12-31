//! Drives the whole window with real clicks and drawing.
//! Set `COLORTUNE_SHOTS=<folder>` to also save pictures of the screen.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::vec2;
use egui_kittest::{kittest::{NodeT as _, Queryable as _}, Harness};
use image::{Rgb, RgbImage};

use crate::app::ColorTune;

type App = Harness<'static, ColorTune>;

fn window() -> App {
    let mut h = Harness::builder()
        .with_size(vec2(1280.0, 860.0))
        .with_context_setup(|ctx| {
            // eframe does this for the real app.
            let provider = egui_system_font_provider::SystemFontProvider::new();
            ctx.add_font_provider(std::sync::Arc::new(provider));
        })
        .wgpu()
        .build_eframe(|cc| ColorTune::new(cc, None));
    h.run_steps(3);
    h
}

fn wait(h: &mut App, what: &str, done: impl Fn(&ColorTune) -> bool) {
    let start = Instant::now();
    while !done(h.state()) {
        assert!(start.elapsed() < Duration::from_secs(90), "timed out: {what}; {:?}; {}", h.state().message(), h.state().status());
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    eprintln!("{what}: {:.1}s", start.elapsed().as_secs_f32());
    h.run_steps(3);
}

fn shot(h: &mut App, name: &str) {
    if let Some(folder) = std::env::var_os("COLORTUNE_SHOTS") {
        h.render().expect("draw").save(Path::new(&folder).join(format!("{name}.png"))).unwrap();
    }
}

struct Files(PathBuf);

impl Files {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("color-tune-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("styles")).unwrap();
        let make = |tint: [f32; 3]| {
            RgbImage::from_fn(300, 200, |x, y| {
                let v = [x as f32 / 300.0, y as f32 / 200.0, (x + y) as f32 / 500.0];
                Rgb(std::array::from_fn(|i| ((0.2 + 0.6 * v[i]) * tint[i] * 255.0) as u8))
            })
        };
        make([1.0, 1.0, 1.0]).save(dir.join("photo.png")).unwrap();
        make([1.0, 0.6, 0.3]).save(dir.join("styles/warm.png")).unwrap();
        make([0.3, 0.6, 1.0]).save(dir.join("styles/cold.png")).unwrap();
        std::fs::write(dir.join("styles/notes.txt"), "not a photo").unwrap();
        std::fs::write(dir.join("broken.jpg"), "not a photo").unwrap();
        Self(dir)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn starts_with_a_clear_first_step() {
    let mut h = window();
    h.get_by_label("Choose photo");
    assert!(h.get_by_label("Save photo").accesskit_node().is_disabled());
    shot(&mut h, "1-start");
}

#[test]
fn choose_style_adjust_and_save() {
    let files = Files::new("flow");
    let original = std::fs::read(files.path("photo.png")).unwrap();
    let mut h = window();
    h.state_mut().open_photo(files.path("photo.png"));
    h.state_mut().open_style_folder(files.path("styles"));
    wait(&mut h, "styles", |a| a.style_count() == 2);
    h.get_by_label("warm.png").click();
    h.run_steps(2);
    wait(&mut h, "preview", |a| a.is_ready());
    shot(&mut h, "2-matched");

    // Drag the divider.
    let photo = h.get_by_label("Compare before and after").rect();
    h.drag_at(photo.center());
    h.step();
    h.hover_at(photo.center() - vec2(photo.width() * 0.25, 0.0));
    h.step();
    h.drop_at(photo.center() - vec2(photo.width() * 0.25, 0.0));
    h.run_steps(2);
    assert!((h.state().split() - 0.25).abs() < 0.02, "{}", h.state().split());

    // Holding still shows the style; moving then does not drag; letting go
    // returns to the photo.
    h.run_steps(30);
    let split = h.state().split();
    let at = photo.center() + vec2(60.0, 30.0);
    h.drag_at(at);
    h.step();
    assert!(!h.state().shows_style(), "a short click shows nothing");
    h.run_steps(30);
    assert!(h.state().shows_style());
    shot(&mut h, "2-style-held");
    h.hover_at(at + vec2(80.0, 0.0));
    h.run_steps(2);
    assert!(h.state().shows_style() && h.state().split() == split);
    h.drop_at(at + vec2(80.0, 0.0));
    h.run_steps(2);
    assert!(!h.state().shows_style() && h.state().split() == split);
    h.key_down(eframe::egui::Key::Space);
    h.run_steps(2);
    assert!(h.state().shows_style());
    h.key_up(eframe::egui::Key::Space);
    h.run_steps(2);
    assert!(!h.state().shows_style());

    // No face in this picture, so there is no mask to switch.
    assert!(h.get_by_label("Skin mask").accesskit_node().is_disabled());
    assert!(h.get_by_label("Show mask").accesskit_node().is_disabled());

    // Marking skin by hand makes one; undo takes it away again.
    h.get_by_label("Edit skin mask").scroll_to_me();
    h.run_steps(20);
    h.get_by_label("Edit skin mask").click();
    h.run_steps(3);
    assert!(h.state().is_editing_mask());
    let canvas = h.get_by_label("Paint mask").rect();
    h.drag_at(canvas.center());
    h.step();
    h.hover_at(canvas.center() + vec2(120.0, 40.0));
    h.step();
    h.drop_at(canvas.center() + vec2(120.0, 40.0));
    h.run_steps(2);
    wait(&mut h, "marks", |a| a.mask_is_ready());
    assert!(h.state().photo_has_skin());
    shot(&mut h, "2-mask-editor");
    // The remove brush over the same line wipes it away.
    h.get_by_label("Remove").click();
    h.run_steps(2);
    h.drag_at(canvas.center());
    h.step();
    h.hover_at(canvas.center() + vec2(120.0, 40.0));
    h.step();
    h.drop_at(canvas.center() + vec2(120.0, 40.0));
    h.run_steps(2);
    wait(&mut h, "remove", |a| a.mask_is_ready());
    shot(&mut h, "2-mask-removed");
    assert!(!h.state().photo_has_skin());
    h.get_by_label("Undo").click();
    h.run_steps(2);
    wait(&mut h, "undo remove", |a| a.mask_is_ready());
    assert!(h.state().photo_has_skin());
    h.get_by_label("Add skin").click();
    h.run_steps(2);
    h.get_by_label("Undo").click();
    h.run_steps(2);
    wait(&mut h, "undo", |a| a.mask_is_ready());
    assert!(!h.state().photo_has_skin());
    h.get_by_label("Style photo").click();
    h.run_steps(2);
    wait(&mut h, "style mask", |a| a.mask_is_ready());
    h.drag_at(canvas.center());
    h.step();
    h.drop_at(canvas.center());
    h.run_steps(2);
    wait(&mut h, "style marks", |a| a.mask_is_ready());
    assert!(h.state().style_has_skin() && !h.state().photo_has_skin());
    h.get_by_label("Done").click();
    h.run_steps(2);
    assert!(!h.state().is_editing_mask());
    wait(&mut h, "after marking", |a| a.is_ready());

    // Full strength: the result must be clearly warmer than the photo.
    let s = h.state_mut().settings();
    // This test picture has no main color, so match the overall mood.
    (s.strength, s.natural_skin, s.match_palette) = (1.0, 0.0, false);
    wait(&mut h, "new preview", |a| a.is_ready());
    h.state_mut().set_also_lut(true);
    let out = files.path("result.jpg");
    h.state_mut().save_to(out.clone());
    wait(&mut h, "save", |a| !a.is_saving());
    assert_eq!(h.state().message(), Some(("Saved result.jpg", false)));
    h.get_by_label("Show in folder");
    let blue = |p: &Path| {
        let img = image::open(p).unwrap().into_rgb8();
        img.pixels().map(|p| p.0[2] as f32).sum::<f32>() / (img.width() * img.height()) as f32
    };
    assert!(blue(&out) < 0.5 * blue(&files.path("photo.png")));
    assert!(std::fs::read_to_string(files.path("result.cube")).unwrap().contains("LUT_3D_SIZE 33"));

    // Every choice in the save panel ends up in the file.
    assert!(h.get_by_label("16-bit").accesskit_node().is_disabled(), "JPG is always 8-bit");
    for label in ["PNG", "Adobe RGB", "16-bit"] {
        h.get_by_label(label).click();
        h.run_steps(2);
    }
    let o = h.state().save_options_now();
    assert!(o.adobe_rgb && o.is_sixteen_bit());
    // A wrong ending is corrected.
    h.state_mut().save_to(files.path("wide.jpg"));
    wait(&mut h, "save png", |a| !a.is_saving());
    assert_eq!(h.state().message(), Some(("Saved wide.jpg.png", false)));
    let png = image::open(files.path("wide.jpg.png")).unwrap();
    assert_eq!(png.color(), image::ColorType::Rgb16);
    shot(&mut h, "2-save-options");
    h.state_mut().save_to(files.path("wide.jpg"));
    wait(&mut h, "no silent replacing", |a| !a.is_saving());
    assert!(h.state().message().unwrap().1);

    // Saving over the original is refused.
    h.state_mut().save_to(files.path("photo.png"));
    wait(&mut h, "refusal", |a| !a.is_saving());
    assert!(h.state().message().unwrap().1);
    assert_eq!(std::fs::read(files.path("photo.png")).unwrap(), original);
}

#[test]
fn zoom_pan_and_palette() {
    let files = Files::new("zoom");
    RgbImage::from_fn(3000, 2000, |x, y| Rgb([(x / 12) as u8, (y / 8) as u8, ((x ^ y) % 256) as u8]))
        .save(files.path("large.png"))
        .unwrap();
    let mut h = window();
    h.state_mut().open_photo(files.path("large.png"));
    h.state_mut().open_style_folder(files.path("styles"));
    wait(&mut h, "styles", |a| a.style_count() == 2);
    wait(&mut h, "photo", |a| a.has_photo());
    h.get_by_label("warm.png").click();
    h.run_steps(2);
    wait(&mut h, "preview", |a| a.is_ready());
    h.get_by_role_and_label(eframe::egui::accesskit::Role::Button, "100%").click();
    h.run_steps(2);
    assert!(!h.state().view().is_fit());
    wait(&mut h, "sharp part", |a| a.has_detail());

    // Away from the divider, dragging moves the photo.
    let (view, split) = (h.state().view(), h.state().split());
    let at = h.get_by_label("Compare before and after").rect().center() + vec2(150.0, 60.0);
    h.drag_at(at);
    h.step();
    h.hover_at(at + vec2(-100.0, -40.0));
    h.step();
    h.drop_at(at + vec2(-100.0, -40.0));
    h.run_steps(2);
    assert!(h.state().view() != view && h.state().split() == split);
    h.get_by_label("Zoom out").click();
    h.run_steps(2);
    h.get_by_label("Fit").click();
    h.run_steps(2);
    assert!(h.state().view().is_fit());
    wheel(&mut h, at, 120.0);
    assert!(!h.state().view().is_fit(), "scrolling zooms");

    // In the mask editor two fingers only move; Shift makes them zoom.
    h.get_by_label("Edit skin mask").scroll_to_me();
    h.run_steps(20);
    h.get_by_label("Edit skin mask").click();
    h.run_steps(3);
    let at = h.get_by_label("Paint mask").rect().center();
    wheel(&mut h, at, 120.0);
    assert!(h.state().view().is_fit(), "only Shift zooms");
    h.event(eframe::egui::Event::Zoom(2.0));
    h.run_steps(5);
    assert!(h.state().view().is_fit(), "pinching does not zoom");
    let shift = eframe::egui::Modifiers::SHIFT;
    wheel_with(&mut h, at, vec2(0.0, 240.0), shift);
    let zoomed = h.get_by_label("Paint mask").rect();
    assert!(!h.state().view().is_fit());
    let before = h.state().view();
    wheel_with(&mut h, at, vec2(-60.0, -40.0), Default::default());
    assert!(h.state().view() != before, "two fingers move");
    assert_eq!(h.get_by_label("Paint mask").rect().size(), zoomed.size());
    wheel_with(&mut h, at, vec2(0.0, -600.0), shift);
    assert!(h.state().view().is_fit());
    h.get_by_label("Done").click();
    h.run_steps(3);

    h.get_by_label("Match 60-30-10 colors").scroll_to_me();
    h.run_steps(20);
    h.get_by_label("Match 60-30-10 colors").click();
    h.run_steps(2);
    wait(&mut h, "palette preview", |a| a.is_ready());
    assert!(!h.state_mut().settings().match_palette);
}

fn wheel(h: &mut App, at: eframe::egui::Pos2, by: f32) {
    wheel_with(h, at, vec2(0.0, by), Default::default());
}

fn wheel_with(h: &mut App, at: eframe::egui::Pos2, by: eframe::egui::Vec2, keys: eframe::egui::Modifiers) {
    h.hover_at(at);
    h.step();
    h.event(eframe::egui::Event::ModifiersChanged(keys));
    h.event(eframe::egui::Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: by,
        phase: eframe::egui::TouchPhase::Move,
        source: eframe::egui::MouseWheelSource::Unknown,
        modifiers: keys,
    });
    h.run_steps(30);
    h.event(eframe::egui::Event::ModifiersChanged(Default::default()));
    h.step();
}

#[test]
fn mouse_wheel_moves_the_style_row() {
    let files = Files::new("wheel");
    for i in 0..12 {
        std::fs::copy(files.path("photo.png"), files.path(&format!("styles/{i:02}.png"))).unwrap();
    }
    let mut h = window();
    h.state_mut().open_style_folder(files.path("styles"));
    wait(&mut h, "styles", |a| a.style_count() == 14);
    let start = h.get_by_label("00.png").rect();
    wheel(&mut h, start.center(), -120.0);
    assert!(h.get_by_label("00.png").rect().left() < start.left() - 50.0);
}

/// The scroll bar must never lie on the sliders, however small the window is.
#[test]
fn scroll_bar_has_its_own_space() {
    for (w, height) in [(900.0, 640.0), (1280.0, 860.0), (1920.0, 1300.0)] {
        let mut h = window();
        h.set_size(vec2(w, height));
        h.run_steps(3);
        // Over the bar: it is widest then.
        h.hover_at(eframe::egui::pos2(w - 8.0, 300.0));
        h.run_steps(30);
        shot(&mut h, &format!("10-scroll-{w}"));
        let right = h
            .get_all_by_role(eframe::egui::accesskit::Role::Slider)
            .map(|s| s.rect().right())
            .fold(0.0, f32::max);
        assert!(right > w - 60.0 && right <= w - 20.0, "{right} in {w}");
        assert!(h.get_by_label("Save photo").rect().right() <= w - 20.0);
    }
}

#[test]
fn unreadable_photo_is_explained() {
    let files = Files::new("broken");
    let mut h = window();
    h.state_mut().open_photo(files.path("broken.jpg"));
    wait(&mut h, "message", |a| a.message().is_some());
    let (text, is_error) = h.state().message().unwrap();
    assert!(is_error && text.contains("broken.jpg"), "{text}");
}

/// `COLORTUNE_PHOTO=… COLORTUNE_STYLES=… COLORTUNE_SHOTS=… cargo test -- --ignored`
#[test]
#[ignore = "needs real photos"]
fn real_photos() {
    let var = |n: &str| PathBuf::from(std::env::var_os(n).unwrap_or_else(|| panic!("set {n}")));
    let mut h = window();
    h.state_mut().open_style_folder(var("COLORTUNE_STYLES"));
    h.state_mut().open_photo(var("COLORTUNE_PHOTO"));
    let pick = std::env::var("COLORTUNE_PICK").expect("set COLORTUNE_PICK");
    wait(&mut h, "photo", |a| a.has_photo());
    wait(&mut h, "all styles", |a| a.all_styles_loaded());
    h.get_by_label_contains(&pick).scroll_to_me();
    h.run_steps(30);
    h.get_by_label_contains(&pick).click();
    h.run_steps(2);
    wait(&mut h, "preview", |a| a.is_ready());
    shot(&mut h, "3-real");
    (h.state_mut().settings().exposure, h.state_mut().settings().contrast) = (0.5, 0.3);
    h.run_steps(2);
    wait(&mut h, "light", |a| a.is_ready());
    shot(&mut h, "8-light");
    (h.state_mut().settings().exposure, h.state_mut().settings().contrast) = (0.0, 0.0);
    h.get_by_label("Edit skin mask").scroll_to_me();
    h.run_steps(20);
    h.get_by_label("Edit skin mask").click();
    h.run_steps(3);
    // The neck, which the app misses in part.
    let c = h.get_by_label("Paint mask").rect();
    let at = |x: f32, y: f32| c.min + vec2(x * c.width(), y * c.height());
    h.drag_at(at(0.46, 0.61));
    h.step();
    h.hover_at(at(0.52, 0.63));
    h.step();
    h.drop_at(at(0.52, 0.63));
    h.run_steps(2);
    wait(&mut h, "neck", |a| a.mask_is_ready());
    shot(&mut h, "9-edit-photo");
    h.get_by_label("Remove").click();
    h.run_steps(2);
    h.drag_at(at(0.46, 0.61));
    h.step();
    h.hover_at(at(0.52, 0.63));
    h.step();
    h.drop_at(at(0.52, 0.63));
    h.run_steps(2);
    wait(&mut h, "removed", |a| a.mask_is_ready());
    shot(&mut h, "9-edit-removed");
    h.get_by_label("Keep color").click();
    h.run_steps(2);
    shot(&mut h, "9-edit-keep");
    h.get_by_label("Style photo").click();
    h.run_steps(2);
    wait(&mut h, "style skin", |a| a.mask_is_ready());
    shot(&mut h, "9-edit-style");
    h.get_by_label("Done").click();
    h.run_steps(2);
    wait(&mut h, "marked", |a| a.is_ready());
    h.key_down(eframe::egui::Key::Space);
    h.run_steps(2);
    shot(&mut h, "4-style");
    h.key_up(eframe::egui::Key::Space);
    h.run_steps(2);
    h.get_by_label("Skin mask").scroll_to_me();
    h.run_steps(20);
    if !h.get_by_label("Skin mask").accesskit_node().is_disabled() {
        h.get_by_label("Show mask").scroll_to_me();
        h.run_steps(20);
        h.get_by_label("Show mask").click();
        h.run_steps(2);
        shot(&mut h, "6-mask");
        h.get_by_label("Show mask").click();
        h.get_by_label("Skin mask").scroll_to_me();
        h.run_steps(20);
        h.get_by_label("Skin mask").click();
        h.run_steps(2);
        assert!(!h.state_mut().settings().skin_mask);
        wait(&mut h, "without mask", |a| a.is_ready());
        shot(&mut h, "7-mask-off");
        h.get_by_label("Skin mask").click();
        h.run_steps(2);
        wait(&mut h, "with mask", |a| a.is_ready());
    }
    h.get_by_role_and_label(eframe::egui::accesskit::Role::Button, "100%").click();
    h.run_steps(2);
    wait(&mut h, "sharp part", |a| a.has_detail());
    shot(&mut h, "5-zoom");
}
