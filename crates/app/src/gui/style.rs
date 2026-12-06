//! Dark, rounded, high-contrast look with a cyan→violet accent.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle};
use pv360_core::config::{FontKind, Rgba};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x0d, 0x10, 0x18);
pub const PANEL: Color32 = Color32::from_rgb(0x13, 0x17, 0x22);
pub const CARD: Color32 = Color32::from_rgb(0x1a, 0x1f, 0x2d);
pub const CARD_HI: Color32 = Color32::from_rgb(0x23, 0x29, 0x3a);
pub const STROKE: Color32 = Color32::from_rgb(0x2a, 0x31, 0x45);
pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe9, 0xf2);
pub const MUTED: Color32 = Color32::from_rgb(0x8b, 0x93, 0xab);
pub const ACCENT: Color32 = Color32::from_rgb(0x22, 0xd3, 0xee);
pub const ACCENT2: Color32 = Color32::from_rgb(0xa8, 0x55, 0xf7);
pub const OK: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);
pub const WARN: Color32 = Color32::from_rgb(0xfb, 0xbf, 0x24);
pub const BAD: Color32 = Color32::from_rgb(0xf8, 0x71, 0x71);

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, kind) in [("noto", FontKind::Regular), ("noto-bold", FontKind::Bold), ("noto-mono", FontKind::Mono)] {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(pv360_core::render::text::font_bytes(kind))));
    }
    // Noto first, egui's bundled fonts behind it for icons/emoji.
    fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "noto".into());
    fonts.families.insert(FontFamily::Name("bold".into()), vec!["noto-bold".into(), "noto".into()]);
    fonts.families.get_mut(&FontFamily::Monospace).unwrap().insert(0, "noto-mono".into());
    // Hack covers arrows (→ ⇄) that the Noto subset and Ubuntu lack.
    fonts.families.get_mut(&FontFamily::Proportional).unwrap().push("Hack".into());
    // Keep the icon/emoji fallbacks for the bold family too.
    let fallback: Vec<String> = fonts.families[&FontFamily::Proportional].iter().skip(1).cloned().collect();
    fonts.families.get_mut(&FontFamily::Name("bold".into())).unwrap().extend(fallback);
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, FontFamily::Name("bold".into()))),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(11.5, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.slider_width = 200.0;
        s.spacing.combo_width = 200.0;
        s.spacing.window_margin = Margin::same(14);

        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.override_text_color = Some(TEXT);
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.faint_bg_color = CARD;
        v.window_corner_radius = CornerRadius::same(14);
        v.window_stroke = Stroke::new(1.0, STROKE);
        v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.5, ACCENT);
        v.hyperlink_color = ACCENT;
        let r = CornerRadius::same(9);
        v.widgets.noninteractive.bg_fill = CARD;
        v.widgets.noninteractive.weak_bg_fill = CARD;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, STROKE);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, MUTED);
        v.widgets.noninteractive.corner_radius = r;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = r;
            w.expansion = 0.0;
        }
        v.widgets.inactive.bg_fill = CARD_HI;
        v.widgets.inactive.weak_bg_fill = CARD_HI;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, STROKE);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.hovered.bg_fill = Color32::from_rgb(0x2c, 0x34, 0x4a);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2c, 0x34, 0x4a);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
        v.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        v.widgets.active.bg_fill = ACCENT.gamma_multiply(0.45);
        v.widgets.active.weak_bg_fill = ACCENT.gamma_multiply(0.45);
        v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        v.slider_trailing_fill = true;
    });
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// A rounded card container.
pub fn card() -> egui::Frame {
    egui::Frame::new().fill(CARD).corner_radius(CornerRadius::same(14)).stroke(Stroke::new(1.0, STROKE)).inner_margin(Margin::same(14))
}

pub fn to_c32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c.0, c.1, c.2, c.3)
}

pub fn from_c32(c: Color32) -> Rgba {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    Rgba(r, g, b, a)
}

/// Colour picker bound to an `Rgba`; returns true when changed.
pub fn color_edit(ui: &mut egui::Ui, c: &mut Rgba) -> bool {
    let mut c32 = to_c32(*c);
    let changed = egui::color_picker::color_edit_button_srgba(ui, &mut c32, egui::color_picker::Alpha::OnlyBlend).changed();
    if changed {
        *c = from_c32(c32);
    }
    changed
}

pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(title.to_uppercase()).font(bold(11.5)).color(MUTED));
}
