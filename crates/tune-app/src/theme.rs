//! EasyAI look: near-black panels, one vivid orange, dark text on orange.

use eframe::egui::{
    self, vec2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, RichText, Stroke,
};

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const BG: Color32 = hex(0x0A0A0B);
pub const PANEL: Color32 = hex(0x0C0C0E);
pub const FIELD: Color32 = hex(0x18181B);
pub const BORDER: Color32 = hex(0x26262A);
pub const TEXT: Color32 = hex(0xE9E9EC);
pub const BRIGHT: Color32 = hex(0xF2F2F4);
pub const MUTED: Color32 = hex(0x9A9AA1);
pub const ACCENT: Color32 = hex(0xFF6A00);
pub const ACCENT_HOVER: Color32 = hex(0xFF7E22);
pub const ACCENT_TEXT: Color32 = hex(0x120800);
pub const ERROR: Color32 = hex(0xFF7A7E);

pub fn apply(ctx: &egui::Context) {
    // The computer's own font. Characters it lacks, such as Chinese file
    // names, come from other system fonts.
    let candidates = [
        "/System/Library/Fonts/SFNS.ttf",
        r"C:\Windows\Fonts\SegUIVar.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    if let Some(font) = candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert("system".into(), FontData::from_owned(font).into());
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "system".into());
        ctx.set_fonts(fonts);
    }
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = FIELD;
        v.selection.bg_fill = ACCENT;
        v.selection.stroke.color = ACCENT_TEXT;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.noninteractive.fg_stroke.color = TEXT;
        let states = [
            (&mut v.widgets.inactive, FIELD, BORDER),
            (&mut v.widgets.hovered, hex(0x222226), ACCENT),
            (&mut v.widgets.active, hex(0x2C2C30), ACCENT),
        ];
        for (w, fill, line) in states {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke.color = BRIGHT;
            w.corner_radius = CornerRadius::same(8);
        }
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 8.0);
        s.interaction.selectable_labels = false;
        // A normal mouse wheel also moves the sideways row of styles.
        s.always_scroll_the_only_direction = true;
        for font in s.text_styles.values_mut() {
            font.size = 14.0;
        }
    });
}

/// The one orange button on screen: what to do next.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).size(16.0).color(ACCENT_TEXT))
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .corner_radius(10)
}
