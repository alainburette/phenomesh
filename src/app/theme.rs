use eframe::egui::{self, Color32, Context, FontFamily, FontId};

pub const PANEL: Color32 = Color32::WHITE;
pub const SURFACE: Color32 = Color32::WHITE;
pub const WIDGET: Color32 = Color32::from_rgb(0xD9, 0xDD, 0xE3);
pub const WIDGET_HOVER: Color32 = Color32::from_rgb(0xC9, 0xCE, 0xD6);
pub const WIDGET_FACE: Color32 = Color32::WHITE;
pub const FACE_HOVER: Color32 = Color32::from_rgb(0xEE, 0xF0, 0xF4);
pub const WELL: Color32 = Color32::WHITE;
pub const STRIPE: Color32 = Color32::from_rgb(0xF6, 0xF7, 0xF9);

pub const HAIR: Color32 = Color32::from_rgb(0xE3, 0xE5, 0xEA);
pub const BORDER: Color32 = Color32::from_rgb(0x83, 0x8A, 0x96);
pub const BORDER_HOVER: Color32 = Color32::from_rgb(0x5E, 0x65, 0x72);
pub const WINDOW_EDGE: Color32 = Color32::from_rgb(0xD5, 0xD8, 0xDE);

pub const TEXT: Color32 = Color32::from_rgb(0x1F, 0x23, 0x29);
pub const TEXT_STRONG: Color32 = Color32::from_rgb(0x0E, 0x10, 0x14);
pub const TEXT_WEAK: Color32 = Color32::from_rgb(0x5C, 0x63, 0x70);

pub const ACCENT: Color32 = Color32::from_rgb(0x54, 0x42, 0xD6);
pub const ON_ACCENT: Color32 = Color32::WHITE;
pub const SELECTED: Color32 = Color32::from_rgb(0xEC, 0xE9, 0xFD);
pub const SELECTED_TEXT: Color32 = Color32::from_rgb(0x3A, 0x2B, 0xB0);

pub const WARN: Color32 = Color32::from_rgb(0x94, 0x56, 0x0A);
pub const ERROR: Color32 = Color32::from_rgb(0xC0, 0x27, 0x1F);
pub const LINK: Color32 = Color32::from_rgb(0x46, 0x36, 0xC4);

pub const VIEW_PANEL: Color32 = Color32::from_gray(28);
const VIEW_WIDGET: Color32 = Color32::from_gray(44);
const VIEW_WIDGET_HOVER: Color32 = Color32::from_gray(58);
const VIEW_WIDGET_ACTIVE: Color32 = Color32::from_gray(68);
const VIEW_BORDER: Color32 = Color32::from_gray(112);
const VIEW_BORDER_HOVER: Color32 = Color32::from_gray(150);
pub const VIEW_TEXT: Color32 = Color32::from_gray(220);
const VIEW_TEXT_STRONG: Color32 = Color32::from_gray(245);
pub const VIEW_TEXT_WEAK: Color32 = Color32::from_gray(168);
pub const VIEW_SELECTED: Color32 = Color32::from_rgb(0x34, 0x30, 0x6A);
pub const VIEW_SELECTED_TEXT: Color32 = Color32::from_rgb(0xC9, 0xC2, 0xFF);
pub const VIEW_WARN: Color32 = Color32::from_rgb(240, 180, 80);
pub const VIEW_ERROR: Color32 = Color32::from_rgb(240, 105, 105);
const VIEW_LINK: Color32 = Color32::from_rgb(140, 185, 245);

pub const SIZE_CAPTION: f32 = 12.0;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_TITLE: f32 = 19.0;

const BOLD: &str = "bold";
const FIGURE: &str = "figure";

fn bold_family() -> FontFamily {
    FontFamily::Name(BOLD.into())
}

fn figure_family() -> FontFamily {
    FontFamily::Name(FIGURE.into())
}

/// The figure's annotation face at `size`, or the proportional face on a context [`install`] never
/// ran on (egui panics on an unbound family).
pub fn figure_font(ctx: &Context, size: f32) -> FontId {
    let bound = ctx.fonts(|f| f.definitions().families.contains_key(&figure_family()));
    let family = if bound {
        figure_family()
    } else {
        FontFamily::Proportional
    };
    FontId::new(size, family)
}

/// The bold face at `size`, or the proportional face on a context [`install`] never ran on.
pub fn bold_font(ctx: &Context, size: f32) -> FontId {
    let bound = ctx.fonts(|f| f.definitions().families.contains_key(&bold_family()));
    let family = if bound {
        bold_family()
    } else {
        FontFamily::Proportional
    };
    FontId::new(size, family)
}

fn install_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        (
            "plex-sans",
            &include_bytes!("../../assets/IBMPlexSans-Regular.ttf")[..],
        ),
        (
            "plex-sans-semibold",
            &include_bytes!("../../assets/IBMPlexSans-SemiBold.ttf")[..],
        ),
        (
            "plex-mono",
            &include_bytes!("../../assets/IBMPlexMono-Regular.ttf")[..],
        ),
    ] {
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_static(bytes)),
        );
    }
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    let egui_default_proportional = proportional.clone();
    proportional.insert(0, "plex-sans".to_owned());
    let mut bold = vec!["plex-sans-semibold".to_owned()];
    bold.extend(egui_default_proportional.iter().cloned());
    fonts.families.insert(bold_family(), bold);
    fonts
        .families
        .insert(figure_family(), egui_default_proportional);
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "plex-mono".to_owned());
    ctx.set_fonts(fonts);
}

pub fn view_visuals() -> egui::Visuals {
    use egui::Stroke;
    let mut v = egui::Visuals::dark();
    v.panel_fill = VIEW_PANEL;
    v.extreme_bg_color = Color32::from_gray(16);
    v.weak_text_color = Some(VIEW_TEXT_WEAK);
    v.hyperlink_color = VIEW_LINK;
    v.warn_fg_color = VIEW_WARN;
    v.error_fg_color = VIEW_ERROR;
    v.selection.bg_fill = VIEW_SELECTED;
    v.selection.stroke = Stroke::new(1.0, VIEW_SELECTED_TEXT);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = VIEW_PANEL;
    w.noninteractive.weak_bg_fill = VIEW_PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, VIEW_WIDGET_HOVER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, VIEW_TEXT);
    w.inactive.bg_fill = VIEW_WIDGET;
    w.inactive.weak_bg_fill = VIEW_WIDGET;
    w.inactive.bg_stroke = Stroke::new(1.0, VIEW_BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, VIEW_TEXT);
    w.hovered.bg_fill = VIEW_WIDGET_HOVER;
    w.hovered.weak_bg_fill = VIEW_WIDGET_HOVER;
    w.hovered.bg_stroke = Stroke::new(1.0, VIEW_BORDER_HOVER);
    w.hovered.fg_stroke = Stroke::new(1.5, VIEW_TEXT_STRONG);
    w.active.bg_fill = VIEW_WIDGET_ACTIVE;
    w.active.weak_bg_fill = VIEW_WIDGET_ACTIVE;
    w.active.bg_stroke = Stroke::new(2.0, VIEW_TEXT_STRONG);
    w.active.fg_stroke = Stroke::new(2.0, VIEW_TEXT_STRONG);
    w.open.bg_fill = VIEW_WIDGET_HOVER;
    w.open.weak_bg_fill = VIEW_WIDGET_HOVER;
    w.open.bg_stroke = Stroke::new(1.0, VIEW_BORDER_HOVER);
    shape_widgets(&mut v);
    v
}

fn shape_widgets(v: &mut egui::Visuals) {
    let radius = egui::CornerRadius::same(4);
    let w = &mut v.widgets;
    for state in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        state.corner_radius = radius;
    }
}

fn chrome_visuals() -> egui::Visuals {
    use egui::{Shadow, Stroke};
    let mut v = egui::Visuals::light();
    v.panel_fill = PANEL;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0, WINDOW_EDGE);
    v.window_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(16, 20, 32, 38),
    };
    v.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(16, 20, 32, 34),
    };
    v.extreme_bg_color = WELL;
    v.faint_bg_color = STRIPE;
    v.code_bg_color = STRIPE;
    v.weak_text_color = Some(TEXT_WEAK);
    v.hyperlink_color = LINK;
    v.warn_fg_color = WARN;
    v.error_fg_color = ERROR;
    v.selection.bg_fill = SELECTED;
    v.selection.stroke = Stroke::new(1.0, SELECTED_TEXT);
    v.text_cursor.stroke = Stroke::new(2.0, ACCENT);
    v.slider_trailing_fill = false;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, HAIR);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.bg_fill = WIDGET;
    w.inactive.weak_bg_fill = WIDGET_FACE;
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.hovered.bg_fill = WIDGET_HOVER;
    w.hovered.weak_bg_fill = FACE_HOVER;
    w.hovered.bg_stroke = Stroke::new(1.0, BORDER_HOVER);
    w.hovered.fg_stroke = Stroke::new(1.5, TEXT_STRONG);
    w.active.bg_fill = WIDGET_HOVER;
    w.active.weak_bg_fill = FACE_HOVER;
    w.active.bg_stroke = Stroke::new(2.0, TEXT_STRONG);
    w.active.fg_stroke = Stroke::new(2.0, TEXT_STRONG);
    w.open.bg_fill = WIDGET_HOVER;
    w.open.weak_bg_fill = FACE_HOVER;
    w.open.bg_stroke = Stroke::new(1.0, BORDER_HOVER);
    shape_widgets(&mut v);
    v
}

pub fn install(ctx: &Context) {
    use egui::TextStyle;
    install_fonts(ctx);
    let mut style = (*ctx.global_style()).clone();
    style.visuals = chrome_visuals();

    let s = &mut style.spacing;
    s.item_spacing = egui::vec2(8.0, 6.0);
    s.window_margin = egui::Margin::same(16);
    s.menu_margin = egui::Margin::symmetric(8, 6);
    s.button_padding = egui::vec2(8.0, 4.0);
    s.indent = 16.0;
    s.interact_size.y = 24.0;
    s.slider_width = 120.0;
    s.combo_width = 140.0;
    s.icon_width = 16.0;
    s.icon_width_inner = 10.0;
    s.scroll.foreground_color = true;

    let proportional = |size| FontId::new(size, FontFamily::Proportional);
    let t = &mut style.text_styles;
    t.insert(TextStyle::Heading, FontId::new(SIZE_TITLE, bold_family()));
    t.insert(TextStyle::Body, proportional(SIZE_BODY));
    t.insert(TextStyle::Button, proportional(SIZE_BODY));
    t.insert(TextStyle::Small, proportional(SIZE_CAPTION));
    t.insert(
        TextStyle::Monospace,
        FontId::new(SIZE_BODY, FontFamily::Monospace),
    );

    ctx.all_styles_mut(|target| *target = style.clone());
}

#[cfg(test)]
pub fn contrast(a: Color32, b: Color32) -> f64 {
    let lin = |v: u8| {
        let s = f64::from(v) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = |c: Color32| 0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b());
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_text_and_boundaries_meet_wcag_aa() {
        for behind in [PANEL, SURFACE, STRIPE, FACE_HOVER] {
            for (name, fg, min) in [
                ("text", TEXT, 4.5),
                ("weak text", TEXT_WEAK, 4.5),
                ("link", LINK, 4.5),
                ("warning", WARN, 4.5),
                ("error", ERROR, 4.5),
                ("control border", BORDER, 3.0),
                ("selected border", SELECTED_TEXT, 3.0),
            ] {
                let ratio = contrast(fg, behind);
                assert!(ratio >= min, "{name} is {ratio:.2}:1 on {behind:?}");
            }
        }
        assert!(contrast(SELECTED_TEXT, SELECTED) >= 4.5, "selected text");
        assert!(contrast(ON_ACCENT, ACCENT) >= 4.5, "the primary button");
        assert!(contrast(TEXT_STRONG, FACE_HOVER) >= 3.0, "the focus ring");
    }

    #[test]
    fn the_view_text_meets_wcag_aa_on_the_dark_view() {
        for (name, fg, behind) in [
            ("text", VIEW_TEXT, VIEW_PANEL),
            ("weak text", VIEW_TEXT_WEAK, VIEW_PANEL),
            ("selected text", VIEW_SELECTED_TEXT, VIEW_SELECTED),
            ("warning", VIEW_WARN, VIEW_PANEL),
            ("error", VIEW_ERROR, VIEW_PANEL),
            ("link", VIEW_LINK, VIEW_PANEL),
        ] {
            let ratio = contrast(fg, behind);
            assert!(ratio >= 4.5, "{name} is {ratio:.2}:1 on {behind:?}");
        }
    }

    #[test]
    fn install_binds_the_bold_family_used_by_headings() {
        let ctx = Context::default();
        install(&ctx);
        let _ = ctx.run_ui(Default::default(), |ui| {
            ui.heading("Files");
        });
        let bound = ctx.fonts(|f| f.definitions().families.contains_key(&bold_family()));
        assert!(bound);
        assert_eq!(figure_font(&ctx, 15.0).family, figure_family());
        let bare = Context::default();
        let _ = bare.run_ui(Default::default(), |_| {});
        assert_eq!(figure_font(&bare, 15.0).family, FontFamily::Proportional);
    }
}
