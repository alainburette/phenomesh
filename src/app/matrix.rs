use crate::batch::Group;

pub fn order(groups: &[Option<Group>]) -> Vec<usize> {
    let rank = |g: Option<Group>| match g {
        Some(Group::One) => 0,
        Some(Group::Two) => 1,
        None => 2,
    };
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by_key(|&i| rank(groups[i]));
    order
}

#[derive(Clone, Debug, PartialEq)]
pub struct Matrix {
    pub names: Vec<String>,
    pub groups: Vec<Option<Group>>,
    pub animals: Vec<usize>,
    pub values: Vec<Option<f64>>,
    pub title: String,
    pub ends: [String; 2],
    pub group_names: [String; 2],
}

impl Matrix {
    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn value(&self, row: usize, column: usize) -> Option<f64> {
        self.values[row * self.len() + column]
    }

    pub fn range(&self) -> Option<(f64, f64)> {
        self.values
            .iter()
            .flatten()
            .copied()
            .fold(None, |acc, v| match acc {
                None => Some((v, v)),
                Some((lo, hi)) => Some((lo.min(v), hi.max(v))),
            })
    }

    pub fn colour(&self, value: Option<f64>, lut: &[[u8; 4]; 256]) -> Option<[u8; 3]> {
        let (lo, hi) = self.range()?;
        let value = value?;
        let t = if hi > lo {
            (value - lo) / (hi - lo)
        } else {
            0.5
        };
        let [r, g, b, _] = lut[(t.clamp(0.0, 1.0) * 255.0).round() as usize];
        Some([r, g, b])
    }

    pub fn blocks(&self) -> Vec<(Group, usize, usize)> {
        [Group::One, Group::Two]
            .into_iter()
            .filter_map(|g| {
                let first = self.groups.iter().position(|x| *x == Some(g))?;
                let rows = self.groups.iter().filter(|x| **x == Some(g)).count();
                Some((g, first, rows))
            })
            .collect()
    }

    pub fn row_label(&self, row: usize) -> String {
        format!("{}  {}", row + 1, self.names[row])
    }
}

pub fn show(
    ui: &mut egui::Ui,
    m: &Matrix,
    colours: [egui::Color32; 2],
    lut: &[[u8; 4]; 256],
    value_text: impl Fn(f64) -> String,
) -> Option<(usize, usize)> {
    let n = m.len();
    if n < 2 {
        return None;
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::TextStyle::Small.resolve(ui.style());
    let text = ui.visuals().text_color();
    let weak = ui.visuals().weak_text_color();
    let label_width = (0..n)
        .map(|r| {
            ui.painter()
                .layout_no_wrap(m.row_label(r), font.clone(), text)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let dot = font.size * 0.7;
    let left = label_width + dot + 12.0;
    let cell = ((ui.available_width() - left - 8.0) / n as f32).clamp(10.0, 32.0);
    let header = font.size + 8.0;
    let bar = font.size * 3.5;
    let size = egui::vec2(left + n as f32 * cell, header + n as f32 * cell + bar);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let painter = ui.painter_at(rect);
    let grid = egui::Rect::from_min_size(
        rect.min + egui::vec2(left, header),
        egui::vec2(n as f32 * cell, n as f32 * cell),
    );
    let cell_rect = |r: usize, c: usize| {
        egui::Rect::from_min_size(
            grid.min + egui::vec2(c as f32 * cell, r as f32 * cell),
            egui::vec2(cell, cell),
        )
    };
    let colour_of = |v: Option<f64>| {
        m.colour(v, lut)
            .map(|[r, g, b]| egui::Color32::from_rgb(r, g, b))
    };
    for r in 0..n {
        let y = grid.min.y + (r as f32 + 0.5) * cell;
        if let Some(g) = m.groups[r] {
            painter.circle_filled(
                egui::pos2(rect.min.x + dot * 0.5, y),
                dot * 0.4,
                colours[g.index()],
            );
        }
        painter.text(
            egui::pos2(rect.min.x + dot + 4.0, y),
            egui::Align2::LEFT_CENTER,
            m.row_label(r),
            font.clone(),
            text,
        );
        painter.text(
            egui::pos2(
                grid.min.x + (r as f32 + 0.5) * cell,
                rect.min.y + header * 0.5,
            ),
            egui::Align2::CENTER_CENTER,
            (r + 1).to_string(),
            small.clone(),
            weak,
        );
        for c in 0..n {
            if r == c {
                continue;
            }
            let at = cell_rect(r, c).shrink(0.5);
            match colour_of(m.value(r, c)) {
                Some(colour) => {
                    painter.rect_filled(at, 0.0, colour);
                }
                None => {
                    let stroke = egui::Stroke::new(1.0, weak);
                    painter.line_segment([at.left_top(), at.right_bottom()], stroke);
                    painter.line_segment([at.right_top(), at.left_bottom()], stroke);
                }
            }
        }
    }
    for (g, first, rows) in m.blocks() {
        let block = egui::Rect::from_min_max(
            cell_rect(first, first).min,
            cell_rect(first + rows - 1, first + rows - 1).max,
        );
        painter.rect_stroke(
            block,
            0.0,
            egui::Stroke::new(2.0, colours[g.index()]),
            egui::StrokeKind::Middle,
        );
    }
    let bar_rect = egui::Rect::from_min_size(
        egui::pos2(grid.min.x, grid.max.y + font.size * 0.8),
        egui::vec2(grid.width().min(320.0), font.size * 0.9),
    );
    if m.range().is_some() {
        const STEPS: usize = 64;
        let w = bar_rect.width() / STEPS as f32;
        for s in 0..STEPS {
            let [r, g, b, _] = lut[s * 255 / (STEPS - 1)];
            painter.rect_filled(
                egui::Rect::from_min_size(
                    bar_rect.min + egui::vec2(s as f32 * w, 0.0),
                    egui::vec2(w + 0.5, bar_rect.height()),
                ),
                0.0,
                egui::Color32::from_rgb(r, g, b),
            );
        }
        let below = bar_rect.max.y + 2.0;
        painter.text(
            egui::pos2(bar_rect.min.x, below),
            egui::Align2::LEFT_TOP,
            &m.ends[0],
            small.clone(),
            text,
        );
        painter.text(
            egui::pos2(bar_rect.max.x, below),
            egui::Align2::RIGHT_TOP,
            &m.ends[1],
            small.clone(),
            text,
        );
        painter.text(
            egui::pos2(bar_rect.center().x, below),
            egui::Align2::CENTER_TOP,
            &m.title,
            small,
            text,
        );
    }
    let hovered = |pos: egui::Pos2| {
        if !grid.contains(pos) {
            return None;
        }
        let c = ((pos.x - grid.min.x) / cell) as usize;
        let r = ((pos.y - grid.min.y) / cell) as usize;
        (r < n && c < n && r != c).then_some((r, c))
    };
    let at = response.hover_pos().and_then(hovered);
    let clicked = response
        .clicked()
        .then(|| response.interact_pointer_pos().and_then(hovered))
        .flatten();
    if let Some((r, c)) = at {
        let number = match m.value(r, c) {
            Some(v) => value_text(v),
            None => "no number".to_string(),
        };
        response.on_hover_text_at_pointer(format!(
            "{} and {}: {number}\nClick to open the pair",
            m.names[r], m.names[c]
        ));
    }
    clicked.map(|(r, c)| (m.animals[r], m.animals[c]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matrix(groups: Vec<Option<Group>>, values: Vec<Option<f64>>) -> Matrix {
        let n = groups.len();
        Matrix {
            names: (0..n).map(|i| format!("A{i}")).collect(),
            groups,
            animals: (0..n).collect(),
            values,
            title: "ASSD (µm)".into(),
            ends: ["1".into(), "3".into()],
            group_names: ["WT".into(), "KO".into()],
        }
    }

    #[test]
    fn groups_come_first_and_make_blocks_on_the_diagonal() {
        let groups = [None, Some(Group::Two), Some(Group::One), Some(Group::Two)];
        assert_eq!(order(&groups), [2, 1, 3, 0]);
        let ordered = order(&groups).iter().map(|&i| groups[i]).collect();
        let m = matrix(ordered, vec![None; 16]);
        assert_eq!(m.blocks(), [(Group::One, 0, 1), (Group::Two, 1, 2)]);
        assert_eq!(m.range(), None);
        assert_eq!(m.row_label(1), "2  A1");
    }

    #[test]
    fn colours_span_the_range_and_a_missing_number_has_none() {
        let m = matrix(
            vec![None; 3],
            vec![
                None,
                Some(1.0),
                Some(3.0),
                Some(1.0),
                None,
                None,
                Some(3.0),
                None,
                None,
            ],
        );
        let lut: [[u8; 4]; 256] = std::array::from_fn(|i| [i as u8, 0, 0, 255]);
        assert_eq!(m.range(), Some((1.0, 3.0)));
        assert_eq!(m.colour(Some(1.0), &lut), Some([0, 0, 0]));
        assert_eq!(m.colour(Some(3.0), &lut), Some([255, 0, 0]));
        assert_eq!(m.colour(Some(2.0), &lut), Some([128, 0, 0]));
        assert_eq!(m.colour(None, &lut), None);
    }
}
