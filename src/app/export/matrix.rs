use super::super::matrix::Matrix;
use super::super::render::{BACKGROUND, WHITE_BACKGROUND};
use super::{
    blend_pixel, draw_line, draw_text, fill_blended, line_height, scale_for, text_width,
    unprintable, ExportBackground, Ink, MAX_EXPORT_PIXELS,
};
use ab_glyph::{FontRef, PxScale};
use anyhow::bail;
use glam::Vec2;

const PIXELS_PER_POINT: f32 = 3.0;
const MARGIN_PT: f32 = 14.0;
const TEXT_PT: f32 = 10.0;
const GRID_PT: f32 = 420.0;
const MIN_CELL_PT: f32 = 4.0;
const MAX_CELL_PT: f32 = 26.0;
const MAX_NAME_CHARS: usize = 28;
const BAR_PT: [f32; 2] = [180.0, 9.0];

fn px(pt: f32) -> f32 {
    pt * PIXELS_PER_POINT
}

#[derive(Clone, Copy)]
struct Pen<'a> {
    font: &'a FontRef<'a>,
    size: PxScale,
    colour: [u8; 3],
}

impl Pen<'_> {
    fn write(&self, img: &mut image::RgbaImage, at: (f32, f32), text: &str) {
        draw_text(img, self.font, self.size, at, text, self.colour);
    }

    fn width(&self, text: &str) -> f32 {
        text_width(self.font, self.size, text)
    }

    fn line_height(&self) -> f32 {
        line_height(self.font, self.size)
    }
}

fn printable_truncated(name: &str) -> String {
    let missing = unprintable(name);
    let mut out: String = name
        .chars()
        .map(|c| if missing.contains(&c) { '?' } else { c })
        .collect();
    if out.chars().count() > MAX_NAME_CHARS {
        out = out.chars().take(MAX_NAME_CHARS - 1).collect();
        out.push('…');
    }
    out
}

pub fn render(
    m: &Matrix,
    lut: &[[u8; 4]; 256],
    colours: [[u8; 3]; 2],
    background: ExportBackground,
) -> anyhow::Result<image::RgbaImage> {
    let n = m.len();
    if n < 2 {
        bail!("a matrix needs two animals");
    }
    let Ok(font) = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT) else {
        bail!("the built-in font did not load");
    };
    let (fill, ink) = match background {
        ExportBackground::Dark => (BACKGROUND.0, Ink::ON_DARK),
        ExportBackground::White => (WHITE_BACKGROUND.0, Ink::ON_WHITE),
    };
    let cell = px((GRID_PT / n as f32).clamp(MIN_CELL_PT, MAX_CELL_PT));
    let pen = Pen {
        font: &font,
        size: scale_for(&font, px(TEXT_PT)),
        colour: ink.text,
    };
    let number_pen = Pen {
        size: scale_for(&font, px(TEXT_PT).min(cell * 0.8)),
        ..pen
    };
    let line = pen.line_height();
    let labels: Vec<String> = (0..n)
        .map(|r| format!("{}  {}", r + 1, printable_truncated(&m.names[r])))
        .collect();
    let label_w = labels.iter().map(|l| pen.width(l)).fold(0.0, f32::max);
    let dot = line * 0.6;
    let margin = px(MARGIN_PT);
    let title = printable_truncated(&m.title);
    let left = margin + dot + px(4.0) + label_w + px(8.0);
    let top = margin + line * 1.6 + number_pen.line_height() + px(4.0);
    let grid_w = n as f32 * cell;
    let bar = [px(BAR_PT[0]), px(BAR_PT[1])];
    let key: Vec<(usize, String)> = m
        .blocks()
        .iter()
        .map(|(g, _, rows)| {
            let name = printable_truncated(&m.group_names[g.index()]);
            (g.index(), format!("{name} ({rows})"))
        })
        .collect();
    let below = px(10.0) + bar[1] + px(4.0) + line + if key.is_empty() { 0.0 } else { line * 1.4 };
    let width = (left + grid_w.max(bar[0]) + margin).ceil();
    let height = (top + grid_w + below + margin).ceil();
    if (width as u64) * (height as u64) > MAX_EXPORT_PIXELS {
        bail!(
            "the matrix of {n} animals would be {width} × {height} pixels, more than a PNG may be"
        );
    }
    let mut img = image::RgbaImage::from_pixel(
        width as u32,
        height as u32,
        image::Rgba([fill[0], fill[1], fill[2], 255]),
    );
    pen.write(&mut img, (margin, margin), &title);
    let numbers_y = margin + line * 1.6;
    for c in 0..n {
        let t = (c + 1).to_string();
        let x = left + (c as f32 + 0.5) * cell - 0.5 * number_pen.width(&t);
        number_pen.write(&mut img, (x, numbers_y), &t);
    }
    let cross = |img: &mut image::RgbaImage, x: f32, y: f32| {
        let inset = cell * 0.2;
        let (a, b) = (
            Vec2::new(x + inset, y + inset),
            Vec2::new(x + cell - inset, y + cell - inset),
        );
        draw_line(img, a, b, px(0.6), ink.text, 140);
        draw_line(
            img,
            Vec2::new(a.x, b.y),
            Vec2::new(b.x, a.y),
            px(0.6),
            ink.text,
            140,
        );
    };
    for (r, label) in labels.iter().enumerate() {
        let y = top + r as f32 * cell;
        let label_y = y + 0.5 * cell - 0.5 * line;
        if let Some(g) = m.groups[r] {
            let centre = Vec2::new(margin + 0.5 * dot, y + 0.5 * cell);
            draw_disc(&mut img, centre, 0.4 * dot, colours[g.index()]);
        }
        pen.write(&mut img, (margin + dot + px(4.0), label_y), label);
        for c in 0..n {
            if r == c {
                continue;
            }
            let x = left + c as f32 * cell;
            match m.colour(m.value(r, c), lut) {
                Some(colour) => fill_blended(
                    &mut img,
                    (x.round() as i64, y.round() as i64),
                    (
                        (x + cell).round() as i64 - x.round() as i64,
                        (y + cell).round() as i64 - y.round() as i64,
                    ),
                    colour,
                    255,
                ),
                None => cross(&mut img, x, y),
            }
        }
    }
    for (g, first, rows) in m.blocks() {
        let a = Vec2::new(left + first as f32 * cell, top + first as f32 * cell);
        let b = a + Vec2::splat(rows as f32 * cell);
        let colour = colours[g.index()];
        let w = px(1.2);
        for (from, to) in [
            (a, Vec2::new(b.x, a.y)),
            (Vec2::new(b.x, a.y), b),
            (b, Vec2::new(a.x, b.y)),
            (Vec2::new(a.x, b.y), a),
        ] {
            draw_line(&mut img, from, to, w, colour, 255);
        }
    }
    let bar_y = top + grid_w + px(10.0);
    if m.range().is_some() {
        draw_color_bar(&mut img, &pen, lut, &m.ends, Vec2::new(left, bar_y), bar);
    }
    let key_y = bar_y + bar[1] + px(4.0) + line * 1.4;
    draw_group_key(&mut img, &pen, &key, colours, Vec2::new(left, key_y), dot);
    Ok(img)
}

fn draw_color_bar(
    img: &mut image::RgbaImage,
    pen: &Pen<'_>,
    lut: &[[u8; 4]; 256],
    ends: &[String; 2],
    at: Vec2,
    size: [f32; 2],
) {
    let steps = size[0].round() as i64;
    for s in 0..steps {
        let [r, g, b, _] = lut[(s * 255 / (steps - 1).max(1)) as usize];
        fill_blended(
            img,
            (at.x.round() as i64 + s, at.y.round() as i64),
            (1, size[1].round() as i64),
            [r, g, b],
            255,
        );
    }
    let ends_y = at.y + size[1] + px(4.0);
    let ends = ends.each_ref().map(|e| printable_truncated(e));
    pen.write(img, (at.x, ends_y), &ends[0]);
    let hi_w = pen.width(&ends[1]);
    pen.write(img, (at.x + size[0] - hi_w, ends_y), &ends[1]);
}

fn draw_group_key(
    img: &mut image::RgbaImage,
    pen: &Pen<'_>,
    key: &[(usize, String)],
    colours: [[u8; 3]; 2],
    at: Vec2,
    dot: f32,
) {
    let line = pen.line_height();
    let mut x = at.x;
    for (g, label) in key {
        draw_disc(
            img,
            Vec2::new(x + 0.5 * dot, at.y + 0.5 * line),
            0.4 * dot,
            colours[*g],
        );
        pen.write(img, (x + dot + px(3.0), at.y), label);
        x += dot + px(3.0) + pen.width(label) + px(14.0);
    }
}

fn draw_disc(img: &mut image::RgbaImage, centre: Vec2, radius: f32, colour: [u8; 3]) {
    let (lo, hi) = (
        centre - Vec2::splat(radius + 1.0),
        centre + Vec2::splat(radius + 1.0),
    );
    for y in lo.y.floor() as i64..hi.y.ceil() as i64 {
        for x in lo.x.floor() as i64..hi.x.ceil() as i64 {
            let d = Vec2::new(x as f32 + 0.5, y as f32 + 0.5).distance(centre);
            let coverage = (radius + 0.5 - d).clamp(0.0, 1.0);
            blend_pixel(img, x, y, colour, (coverage * 255.0).round() as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::Group;

    fn matrix(n: usize) -> Matrix {
        let groups: Vec<Option<Group>> = (0..n)
            .map(|i| match i % 3 {
                0 => Some(Group::One),
                1 => Some(Group::Two),
                _ => None,
            })
            .collect();
        let order = super::super::super::matrix::order(&groups);
        let mut values = vec![None; n * n];
        for r in 0..n {
            for c in 0..n {
                if r != c && (r, c) != (0, 1) && (r, c) != (1, 0) {
                    values[r * n + c] = Some((r + c) as f64);
                }
            }
        }
        Matrix {
            names: order
                .iter()
                .map(|i| format!("Animal_{i} with a rather long folder name"))
                .collect(),
            groups: order.iter().map(|&i| groups[i]).collect(),
            animals: order,
            values,
            title: "ASSD (µm)".into(),
            ends: ["1.0 µm".into(), "9.0 µm".into()],
            group_names: ["WT".into(), "KO".into()],
        }
    }

    #[test]
    fn a_matrix_png_draws_its_cells_groups_and_bar() {
        let lut: [[u8; 4]; 256] = std::array::from_fn(|i| [i as u8, 40, 255 - i as u8, 255]);
        let m = matrix(6);
        let img = render(
            &m,
            &lut,
            [[0, 114, 178], [230, 159, 0]],
            ExportBackground::White,
        )
        .unwrap();
        assert!(img.width() > 400 && img.height() > 400);
        let has = |rgb: [u8; 3]| img.pixels().any(|p| p.0[..3] == rgb);
        assert!(has([0, 40, 255]), "the smallest value's colour");
        assert!(has([255, 40, 0]), "the largest value's colour");
        assert!(
            has([0, 114, 178]) && has([230, 159, 0]),
            "both groups' colours"
        );
        assert!(has(WHITE_BACKGROUND.0));

        let dark = render(
            &m,
            &lut,
            [[0, 114, 178], [230, 159, 0]],
            ExportBackground::Dark,
        )
        .unwrap();
        assert_eq!(dark.get_pixel(0, 0).0[..3], BACKGROUND.0);
    }

    #[test]
    fn many_animals_shrink_the_cells_and_too_many_are_refused_before_drawing() {
        let lut = [[128u8, 128, 128, 255]; 256];
        let small = render(&matrix(4), &lut, [[0; 3]; 2], ExportBackground::Dark).unwrap();
        let large = render(&matrix(80), &lut, [[0; 3]; 2], ExportBackground::Dark).unwrap();
        assert!(large.width() < 4 * small.width(), "cells shrink to fit");
        assert!(render(&matrix(1), &lut, [[0; 3]; 2], ExportBackground::Dark).is_err());

        let mut huge = matrix(3);
        let n = 3000;
        huge.names = (0..n).map(|i| i.to_string()).collect();
        huge.groups = vec![None; n];
        huge.animals = (0..n).collect();
        huge.values = Vec::new();
        assert!(render(&huge, &lut, [[0; 3]; 2], ExportBackground::Dark).is_err());
    }

    #[test]
    fn long_or_unprintable_names_are_cut_and_marked() {
        assert_eq!(printable_truncated("WT_1"), "WT_1");
        let long = printable_truncated(&"x".repeat(40));
        assert_eq!(long.chars().count(), MAX_NAME_CHARS);
        assert!(long.ends_with('…'));
    }
}
