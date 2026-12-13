use super::notation::{self, Measure};
use super::palette::{AutoOr, DivergingScale, SequentialScale};
use super::render::{MapKind, Style};
use crate::distance::weighted_percentile;
use crate::metrics::Unit;

pub const MIN_CONTOUR_RANGE: f32 = 1e-3;
const MIN_SPAN: f32 = 1e-6;
const MIN_RELATIVE_SPAN: f32 = 1.5e-7;
const NO_VALUE: [u8; 4] = [0x80, 0x80, 0x80, 255];

pub fn lut_diverging(scale: DivergingScale) -> [[u8; 4]; 256] {
    use colorous::{BROWN_GREEN, PURPLE_GREEN, PURPLE_ORANGE, RED_BLUE, SPECTRAL};
    // colorous runs each of these from its first-named colour (red, purple, brown) at 0 to the
    // second at 1, so every one is flipped to put the named high colour at index 255.
    let gradient = match scale {
        DivergingScale::RedBlue => RED_BLUE,
        DivergingScale::PurpleOrange => PURPLE_ORANGE,
        DivergingScale::PurpleGreen => PURPLE_GREEN,
        DivergingScale::BrownTeal => BROWN_GREEN,
        DivergingScale::Spectral => SPECTRAL,
    };
    std::array::from_fn(|i| {
        let t = i as f64 / 255.0;
        let c = gradient.eval_continuous(1.0 - t);
        [c.r, c.g, c.b, 255]
    })
}

pub fn lut_sequential(scale: SequentialScale) -> [[u8; 4]; 256] {
    use colorous::{CIVIDIS, GREYS, INFERNO, MAGMA, PLASMA, VIRIDIS};
    let gradient = match scale {
        SequentialScale::Viridis => VIRIDIS,
        SequentialScale::Cividis => CIVIDIS,
        SequentialScale::Magma => MAGMA,
        SequentialScale::Inferno => INFERNO,
        SequentialScale::Plasma => PLASMA,
        SequentialScale::Greys => GREYS,
    };
    std::array::from_fn(|i| {
        let c = gradient.eval_continuous(i as f64 / 255.0);
        [c.r, c.g, c.b, 255]
    })
}

pub fn lut_for(
    kind: MapKind,
    diverging: DivergingScale,
    sequential: SequentialScale,
) -> [[u8; 4]; 256] {
    match kind {
        MapKind::Sequential => lut_sequential(sequential),
        MapKind::Diverging => lut_diverging(diverging),
    }
}

pub fn safe_range(min: f32, max: f32) -> (f32, f32) {
    if min.is_finite() && max.is_finite() && max - min >= MIN_SPAN {
        return (min, max);
    }
    let mid = if min.is_finite() && max.is_finite() {
        (min + max) * 0.5
    } else {
        0.0
    };
    let half = MIN_SPAN.max(mid.abs() * MIN_RELATIVE_SPAN);
    (mid - half, mid + half)
}

pub fn distance_extent(values: &[f32], weights: &[f32]) -> f32 {
    let abs: Vec<f32> = values.iter().map(|v| v.abs()).collect();
    let p = weighted_percentile(&abs, weights, 0.99);
    if p.is_finite() {
        p.max(0.0) as f32
    } else {
        0.0
    }
}

pub fn thickness_extent(wt: &[f32], wt_weights: &[f32], ko: &[f32], ko_weights: &[f32]) -> f32 {
    distance_extent(wt, wt_weights).max(distance_extent(ko, ko_weights))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ContourSpacing {
    #[default]
    Auto,
    Off,
    Every(f32),
}

impl ContourSpacing {
    pub fn from_length(length: AutoOr<f32>) -> ContourSpacing {
        match length {
            AutoOr::Auto => ContourSpacing::Auto,
            AutoOr::Set(s) if s.is_finite() && s > 0.0 => ContourSpacing::Every(s),
            AutoOr::Set(_) => ContourSpacing::Off,
        }
    }

    pub fn length(self) -> AutoOr<f32> {
        match self {
            ContourSpacing::Auto => AutoOr::Auto,
            ContourSpacing::Off => AutoOr::Set(0.0),
            ContourSpacing::Every(s) => AutoOr::Set(s),
        }
    }
}

pub fn scalar_style(map: MapKind, extent: f32, spacing: ContourSpacing, contours: bool) -> Style {
    let extent = if extent.is_finite() {
        extent.max(0.0)
    } else {
        0.0
    };
    let (min, max) = match map {
        MapKind::Diverging => safe_range(-extent, extent),
        MapKind::Sequential => safe_range(0.0, extent),
    };
    let contour = if contours && extent >= MIN_CONTOUR_RANGE {
        match spacing {
            ContourSpacing::Every(s) if s.is_finite() && s > 0.0 => Some(s),
            ContourSpacing::Every(_) | ContourSpacing::Off => None,
            ContourSpacing::Auto => Some(extent / 5.0),
        }
    } else {
        None
    };
    Style::Scalar {
        map,
        min,
        max,
        contour,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThicknessMode {
    Wt,
    Ko,
    Difference,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColorBar {
    pub lut: [[u8; 4]; 256],
    pub min: f32,
    pub max: f32,
    pub units: String,
    pub note: Option<String>,
}

impl ColorBar {
    pub fn new(lut: [[u8; 4]; 256], min: f32, max: f32, units: &str, note: Option<String>) -> Self {
        ColorBar {
            lut,
            min,
            max,
            units: units.to_string(),
            note,
        }
    }

    pub fn for_style(
        style: &Style,
        scales: (DivergingScale, SequentialScale),
        units: &str,
        note: Option<String>,
    ) -> Option<Self> {
        match *style {
            Style::Scalar { map, min, max, .. } => Some(Self::new(
                lut_for(map, scales.0, scales.1),
                min,
                max,
                units,
                note,
            )),
            _ => None,
        }
    }

    pub fn color_at(&self, value: f32) -> [u8; 4] {
        if value.is_nan() {
            return NO_VALUE;
        }
        let t = ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0);
        self.lut[(t * 255.0).round() as usize]
    }

    pub fn ticks(&self) -> Vec<(f32, String)> {
        let span = self.max - self.min;
        let label = |v: f32| tick_label(v, &self.units);
        let mut ticks = vec![(0.0, label(self.min))];
        if self.min < 0.0 && self.max > 0.0 && span > 0.0 {
            ticks.push((-self.min / span, label(0.0)));
        }
        ticks.push((1.0, label(self.max)));
        ticks
    }
}

fn tick_label(v: f32, units: &str) -> String {
    notation::quantity(Some(f64::from(v)), Measure::new(Unit::Length, units))
}

pub fn bar_height(view_h: f32, scale: f32) -> f32 {
    (view_h * 0.4).clamp(80.0 * scale, 260.0 * scale)
}

const LEGEND_TEXT_PT: f32 = 14.0;
const LEGEND_WRAP_PT: f32 = 220.0;

pub const COMPACT_LEGEND_BELOW: f32 = 700.0;

pub fn paint_color_bar(
    painter: &egui::Painter,
    origin: egui::Pos2,
    bar: &ColorBar,
    height: f32,
    scale: f32,
    with_note: bool,
) -> egui::Rect {
    const SLICES: usize = 96;
    let pad = 8.0 * scale;
    let bar_width = 16.0 * scale;
    let gap = 6.0 * scale;
    let text_color = egui::Color32::from_gray(230);
    let font = super::theme::figure_font(painter.ctx(), LEGEND_TEXT_PT * scale);

    let ticks: Vec<_> = bar
        .ticks()
        .into_iter()
        .map(|(f, text)| (f, painter.layout_no_wrap(text, font.clone(), text_color)))
        .collect();
    let label_width = ticks.iter().map(|(_, g)| g.size().x).fold(0.0, f32::max);
    let note = bar.note.as_ref().filter(|_| with_note).map(|n| {
        let wrap = (bar_width + gap + label_width).max(LEGEND_WRAP_PT * scale);
        painter.layout(
            n.clone(),
            super::theme::figure_font(painter.ctx(), LEGEND_TEXT_PT * scale),
            text_color,
            wrap,
        )
    });
    let width = pad + bar_width + gap + label_width + pad;
    let note_size = note.as_ref().map_or(egui::Vec2::ZERO, |g| g.size());
    let width = width.max(note_size.x + 2.0 * pad);
    let total_height = pad + height + pad + note.as_ref().map_or(0.0, |_| note_size.y + pad);
    let panel = egui::Rect::from_min_size(origin, egui::vec2(width, total_height));
    painter.rect_filled(panel, 0.0, egui::Color32::from_black_alpha(150));

    let bar_rect =
        egui::Rect::from_min_size(origin + egui::vec2(pad, pad), egui::vec2(bar_width, height));
    let step = height / SLICES as f32;
    for i in 0..SLICES {
        let f = 1.0 - (i as f32 + 0.5) / SLICES as f32;
        let c = bar.lut[(f * 255.0).round() as usize];
        let top = bar_rect.top() + i as f32 * step;
        let slice = egui::Rect::from_min_max(
            egui::pos2(bar_rect.left(), top),
            egui::pos2(bar_rect.right(), (top + step + 0.5).min(bar_rect.bottom())),
        );
        painter.rect_filled(slice, 0.0, egui::Color32::from_rgb(c[0], c[1], c[2]));
    }
    for (f, galley) in ticks {
        let y = bar_rect.bottom() - f * height;
        let h = galley.size().y;
        let top = (y - h * 0.5).clamp(bar_rect.top(), bar_rect.bottom() - h);
        painter.line_segment(
            [
                egui::pos2(bar_rect.right() - 4.0 * scale, y),
                egui::pos2(bar_rect.right(), y),
            ],
            egui::Stroke::new(scale, egui::Color32::from_gray(20)),
        );
        painter.galley(egui::pos2(bar_rect.right() + gap, top), galley, text_color);
    }
    if let Some(galley) = note {
        painter.galley(
            egui::pos2(origin.x + pad, bar_rect.bottom() + pad),
            galley,
            text_color,
        );
    }
    panel
}

#[derive(Clone, Debug, PartialEq)]
pub struct SwatchKey {
    pub entries: Vec<KeyEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyEntry {
    pub rgb: [u8; 3],
    pub label: String,
    pub cross: Option<[u8; 3]>,
}

pub const KEY_CROSS: [f32; 2] = [0.64, 0.16];

pub const KEY_SWATCH_PT: f32 = 14.0;
pub const KEY_ROW_GAP_PT: f32 = 5.0;

pub fn paint_swatch_key(
    painter: &egui::Painter,
    origin: egui::Pos2,
    key: &SwatchKey,
    scale: f32,
    max_width: f32,
) -> egui::Rect {
    let pad = 8.0 * scale;
    let gap = 6.0 * scale;
    let swatch = KEY_SWATCH_PT * scale;
    let row_gap = KEY_ROW_GAP_PT * scale;
    let text_color = egui::Color32::from_gray(230);
    let font = super::theme::figure_font(painter.ctx(), LEGEND_TEXT_PT * scale);
    let wrap = (LEGEND_WRAP_PT * scale)
        .min(max_width - 2.0 * pad - swatch - gap)
        .max(1.0);
    let rows: Vec<_> = key
        .entries
        .iter()
        .map(|e| {
            let galley = painter.layout(e.label.clone(), font.clone(), text_color, wrap);
            (e.rgb, e.cross, galley)
        })
        .collect();
    let text_w = rows.iter().map(|(.., g)| g.size().x).fold(0.0, f32::max);
    let row_h = |g: &std::sync::Arc<egui::Galley>| g.size().y.max(swatch);
    let gaps = (rows.len() as f32 - 1.0).max(0.0) * row_gap;
    let size = egui::vec2(
        pad + swatch + gap + text_w + pad,
        pad + rows.iter().map(|(.., g)| row_h(g)).sum::<f32>() + gaps + pad,
    );
    let panel = egui::Rect::from_min_size(origin, size);
    painter.rect_filled(panel, 0.0, egui::Color32::from_black_alpha(150));
    let mut top = origin.y + pad;
    for (rgb, cross, galley) in rows {
        let first = galley
            .rows
            .first()
            .map_or(swatch, |r| r.height())
            .max(swatch);
        let square = egui::Rect::from_min_size(
            egui::pos2(origin.x + pad, top + (first - swatch) * 0.5),
            egui::vec2(swatch, swatch),
        );
        painter.rect_filled(square, 0.0, egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
        if let Some(c) = cross {
            let [long, thick] = KEY_CROSS.map(|share| share * swatch);
            let colour = egui::Color32::from_rgb(c[0], c[1], c[2]);
            for size in [egui::vec2(long, thick), egui::vec2(thick, long)] {
                let arm = egui::Rect::from_center_size(square.center(), size);
                painter.rect_filled(arm, 0.0, colour);
            }
        }
        let h = row_h(&galley);
        let line = galley.rows.first().map_or(0.0, |r| r.height());
        painter.galley(
            egui::pos2(square.right() + gap, top + (first - line) * 0.5),
            galley,
            text_color,
        );
        top += h + row_gap;
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::palette::Settings;
    use crate::app::render::{MapKind, Style};

    fn default_lut(kind: MapKind) -> [[u8; 4]; 256] {
        let defaults = Settings::default();
        lut_for(kind, defaults.diverging, defaults.sequential)
    }

    #[test]
    fn diverging_lut_is_red_at_the_top_and_blue_at_the_bottom() {
        let l = default_lut(MapKind::Diverging);
        assert!(l[255][0] > l[255][2]);
        assert!(l[0][2] > l[0][0]);
    }

    #[test]
    fn sequential_lut_runs_from_dark_purple_to_yellow_and_is_opaque() {
        let l = default_lut(MapKind::Sequential);
        assert!(l[0][2] > l[0][1] && l[0][0] < 100, "{:?}", l[0]);
        assert!(
            l[255][0] > 200 && l[255][1] > 200 && l[255][2] < 80,
            "{:?}",
            l[255]
        );
        assert!(default_lut(MapKind::Diverging).iter().all(|c| c[3] == 255));
        assert!(l.iter().all(|c| c[3] == 255));
        let mid = default_lut(MapKind::Diverging)[128];
        assert!(mid[0] > 230 && mid[1] > 230 && mid[2] > 230, "{mid:?}");
    }

    fn viridis_or_flipped_red_blue(kind: MapKind) -> [[u8; 4]; 256] {
        std::array::from_fn(|i| {
            let t = i as f64 / 255.0;
            let c = match kind {
                MapKind::Sequential => colorous::VIRIDIS.eval_continuous(t),
                MapKind::Diverging => colorous::RED_BLUE.eval_continuous(1.0 - t),
            };
            [c.r, c.g, c.b, 255]
        })
    }

    #[test]
    fn default_scales_are_flipped_red_blue_and_viridis() {
        assert_eq!(
            lut_diverging(DivergingScale::RedBlue),
            viridis_or_flipped_red_blue(MapKind::Diverging)
        );
        assert_eq!(
            lut_sequential(SequentialScale::Viridis),
            viridis_or_flipped_red_blue(MapKind::Sequential)
        );
        assert_eq!(
            default_lut(MapKind::Diverging),
            viridis_or_flipped_red_blue(MapKind::Diverging)
        );
        assert_eq!(
            default_lut(MapKind::Sequential),
            viridis_or_flipped_red_blue(MapKind::Sequential)
        );
    }

    fn dist(a: [u8; 4], b: [u8; 3]) -> f64 {
        (0..3)
            .map(|k| (a[k] as f64 - b[k] as f64).powi(2))
            .sum::<f64>()
            .sqrt()
    }

    #[test]
    fn every_diverging_scale_puts_its_named_colour_high() {
        let hue = |name: &str| match name {
            "red" => [200, 40, 40],
            "purple" => [100, 40, 140],
            "brown" => [140, 80, 20],
            other => panic!("no reference for {other}"),
        };
        for scale in DivergingScale::ALL {
            let l = lut_diverging(scale);
            let want = hue(scale.high_end_name());
            assert!(
                dist(l[255], want) < dist(l[0], want),
                "{scale:?}: high {:?} vs low {:?}",
                l[255],
                l[0]
            );
            assert!(l.iter().all(|c| c[3] == 255), "{scale:?} opaque");
            let mid = l[128];
            assert!(mid.iter().take(3).all(|&v| v > 150), "{scale:?} {mid:?}");
        }
    }

    #[test]
    fn sequential_scales_are_opaque_and_have_two_different_ends() {
        for scale in SequentialScale::ALL {
            let l = lut_sequential(scale);
            assert!(l.iter().all(|c| c[3] == 255), "{scale:?}");
            assert_ne!(l[0], l[255], "{scale:?}");
        }
        let g = lut_sequential(SequentialScale::Greys);
        assert!(g[255][0] < 60 && g[0][0] > 200, "{:?} {:?}", g[0], g[255]);
        let m = lut_sequential(SequentialScale::Magma);
        assert!(m[255][0] > 200 && m[0][0] < 30);
    }

    #[test]
    fn zero_span_ranges_are_widened() {
        assert_eq!(safe_range(0.0, 0.0), (-1e-6, 1e-6));
        assert_eq!(safe_range(2.0, 5.0), (2.0, 5.0));
        let (lo, hi) = safe_range(10.0, 10.0);
        assert!(lo < 10.0 && hi > 10.0);
        assert_eq!(safe_range(f32::NAN, 1.0), (-1e-6, 1e-6));
        assert_eq!(safe_range(5.0, 2.0).0, 3.5 - 1e-6);
    }

    #[test]
    fn contours_are_off_for_tiny_ranges_and_by_spacing_zero() {
        let on = |extent, spacing| match scalar_style(MapKind::Diverging, extent, spacing, true) {
            Style::Scalar { contour, .. } => contour,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            on(10.0, ContourSpacing::Auto),
            Some(2.0),
            "default is range / 5"
        );
        assert_eq!(on(10.0, ContourSpacing::Every(0.5)), Some(0.5));
        assert_eq!(on(10.0, ContourSpacing::Off), None);
        assert_eq!(
            on(10.0, ContourSpacing::Every(0.0)),
            None,
            "spacing 0 disables"
        );
        assert_eq!(on(5e-4, ContourSpacing::Auto), None, "below 1e-3 units");
        assert_eq!(on(5e-4, ContourSpacing::Every(1e-4)), None);
        assert!(on(2e-3, ContourSpacing::Auto).is_some());
        assert_eq!(on(f32::NAN, ContourSpacing::Auto), None);
        assert!(matches!(
            scalar_style(MapKind::Sequential, 10.0, ContourSpacing::Auto, false),
            Style::Scalar { contour: None, .. }
        ));
    }

    #[test]
    fn identical_surfaces_draw_no_contours() {
        let extent = distance_extent(&[0.0; 8], &[1.0; 8]);
        assert!(matches!(
            scalar_style(MapKind::Diverging, extent, ContourSpacing::Auto, true),
            Style::Scalar { contour: None, .. }
        ));
    }

    #[test]
    fn style_ranges_are_symmetric_for_diverging_and_start_at_zero_for_sequential() {
        let Style::Scalar { min, max, map, .. } =
            scalar_style(MapKind::Diverging, 4.0, ContourSpacing::Auto, true)
        else {
            panic!()
        };
        assert_eq!((min, max, map), (-4.0, 4.0, MapKind::Diverging));
        let Style::Scalar { min, max, .. } =
            scalar_style(MapKind::Sequential, 90.0, ContourSpacing::Auto, false)
        else {
            panic!()
        };
        assert_eq!((min, max), (0.0, 90.0));
        let Style::Scalar { min, max, .. } =
            scalar_style(MapKind::Sequential, 0.0, ContourSpacing::Auto, false)
        else {
            panic!()
        };
        assert!(max > min);
        let Style::Scalar { min, max, .. } =
            scalar_style(MapKind::Diverging, 0.0, ContourSpacing::Auto, true)
        else {
            panic!()
        };
        assert_eq!((min, max), (-1e-6, 1e-6));
    }

    #[test]
    fn extents_use_the_area_weighted_99th_percentile() {
        let d: Vec<f32> = (1..=100)
            .map(|i| if i % 2 == 0 { i as f32 } else { -(i as f32) })
            .collect();
        let w = vec![1.0; 100];
        let e = distance_extent(&d, &w);
        assert!((98.0..=100.0).contains(&e), "{e}");
        assert_eq!(distance_extent(&[f32::NAN], &[1.0]), 0.0);
        assert_eq!(distance_extent(&[], &[]), 0.0);
        let e = distance_extent(&[1.0, 50.0], &[1.0, 1000.0]);
        assert!(e > 40.0, "{e}");
    }

    #[test]
    fn thickness_shares_one_range_across_both_objects() {
        let w = vec![1.0; 100];
        let wt: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let ko: Vec<f32> = (0..100).map(|i| 2.0 * i as f32).collect();
        let shared = thickness_extent(&wt, &w, &ko, &w);
        assert!(shared > distance_extent(&wt, &w) + 50.0, "{shared}");
        assert_eq!(shared, thickness_extent(&ko, &w, &wt, &w), "symmetric");
        let nan = vec![f32::NAN; 100];
        assert_eq!(
            thickness_extent(&wt, &w, &nan, &w),
            distance_extent(&wt, &w)
        );
        assert_eq!(thickness_extent(&nan, &w, &nan, &w), 0.0);
    }

    #[test]
    fn color_bar_ticks_mark_min_zero_and_max_in_units() {
        let bar = ColorBar::new(default_lut(MapKind::Diverging), -4.0, 4.0, "µm", None);
        let t = bar.ticks();
        assert_eq!(t.len(), 3);
        assert_eq!((t[0].0, t[1].0, t[2].0), (0.0, 0.5, 1.0));
        assert_eq!(t[0].1, "−4.000 µm");
        assert_eq!(t[1].1, "0 µm");
        assert_eq!(t[2].1, "4.000 µm");

        let bar = ColorBar::new(
            default_lut(MapKind::Sequential),
            0.0,
            120.0,
            "µm",
            Some("note".into()),
        );
        let t = bar.ticks();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].1, "0 µm");
        assert_eq!(t[1].1, "120.0 µm");
        assert_eq!(bar.note.as_deref(), Some("note"));
        assert_eq!(bar.lut, default_lut(MapKind::Sequential));

        assert_eq!(
            ColorBar::new(default_lut(MapKind::Sequential), 1.0, 2.0, "", None)
                .ticks()
                .len(),
            2
        );
    }

    #[test]
    fn color_bar_colour_follows_the_lut() {
        let bar = ColorBar::new(default_lut(MapKind::Diverging), -1.0, 1.0, "µm", None);
        assert_eq!(bar.color_at(-1.0), bar.lut[0]);
        assert_eq!(bar.color_at(1.0), bar.lut[255]);
        assert_eq!(bar.color_at(2.0), bar.lut[255], "clamped");
        assert_eq!(bar.color_at(f32::NAN), [0x80, 0x80, 0x80, 255], "no value");
    }
    #[test]
    fn the_color_bar_paints_inside_a_panel_that_grows_with_its_note() {
        let ctx = egui::Context::default();
        let mut panels = Vec::new();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            for note in [
                None,
                Some("A longer note that wraps over several lines.".to_string()),
            ] {
                let bar = ColorBar::new(default_lut(MapKind::Diverging), -2.0, 2.0, "µm", note);
                for with_note in [true, false] {
                    panels.push(paint_color_bar(
                        painter,
                        egui::pos2(10.0, 10.0),
                        &bar,
                        120.0,
                        1.0,
                        with_note,
                    ));
                }
            }
        });
        assert_eq!(panels.len(), 4);
        assert!(panels[0].min == egui::pos2(10.0, 10.0) && panels[0].height() > 120.0);
        assert!(panels[2].height() > panels[0].height());
        assert!(panels[2].width() > panels[0].width(), "the note widens it");
        assert_eq!(panels[1], panels[0], "no note to leave out");
        assert_eq!(
            panels[3], panels[0],
            "the note left out, the panel hugs the bar"
        );
    }

    #[test]
    fn a_scaled_color_bar_is_the_same_legend_larger() {
        let ctx = egui::Context::default();
        let mut panels = Vec::new();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let note = Some("A longer note that wraps over several lines.".to_string());
            let bar = ColorBar::new(default_lut(MapKind::Diverging), -2.0, 2.0, "µm", note);
            for scale in [1.0, 3.0] {
                panels.push(paint_color_bar(
                    ui.painter(),
                    egui::pos2(0.0, 0.0),
                    &bar,
                    120.0 * scale,
                    scale,
                    true,
                ));
            }
        });
        let ratio = panels[1].size() / panels[0].size();
        assert!(
            (ratio.x - 3.0).abs() < 0.1 && (ratio.y - 3.0).abs() < 0.1,
            "{panels:?}"
        );
    }
}
