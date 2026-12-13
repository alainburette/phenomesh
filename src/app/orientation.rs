use crate::scene::PleiadScene;
use glam::{Mat4, Vec2, Vec3};

pub const GIZMO_SIZE_PT: f32 = 70.0;
pub const GIZMO_MARGIN_PT: f32 = 12.0;
const ARM_LENGTH_PT: f32 = 20.0;
const LABEL_GAP_PT: f32 = 8.0;
const LABEL_SIZE_PT: f32 = 13.0;
const OUTLINE_WIDTH_PT: f32 = 1.0;
const LINE_WIDTH_PT: f32 = 1.5;
const END_ON_LENGTH: f32 = 0.3;

pub const LINE_GRAY: [u8; 3] = [205, 205, 205];
pub const LABEL_FILL: [u8; 3] = [255, 255, 255];
pub const LABEL_OUTLINE: [u8; 3] = [20, 20, 20];
pub const BACK_ALPHA: u8 = 100;
pub const OUTLINE_OFFSETS: [(f32, f32); 8] = [
    (-1.0, -1.0),
    (0.0, -1.0),
    (1.0, -1.0),
    (-1.0, 0.0),
    (1.0, 0.0),
    (-1.0, 1.0),
    (0.0, 1.0),
    (1.0, 1.0),
];

pub const PERENS_LEGEND: &str =
    "L = left, R = right, V = ventral, D = dorsal, P = posterior, A = anterior";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisGlyph {
    pub dir: Vec2,
    pub depth: f32,
}

pub fn orientation_axes(view: Mat4) -> [AxisGlyph; 3] {
    [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| {
        let eye = view.transform_vector3(axis).normalize_or_zero();
        AxisGlyph {
            dir: Vec2::new(eye.x, eye.y),
            depth: eye.z,
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndNames {
    pub plus: &'static str,
    pub minus: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisLabels {
    pub ends: [EndNames; 3],
    pub legend: Option<&'static str>,
}

pub fn axis_labels(scene: Option<&PleiadScene>) -> AxisLabels {
    match scene {
        Some(s) if s.atlas.starts_with("perens_lsfm_mouse") => AxisLabels {
            ends: [("L", "R"), ("V", "D"), ("P", "A")].map(|(plus, minus)| EndNames {
                plus,
                minus: Some(minus),
            }),
            legend: Some(PERENS_LEGEND),
        },
        _ => AxisLabels {
            ends: ["X", "Y", "Z"].map(|plus| EndNames { plus, minus: None }),
            legend: None,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Line {
        from: Vec2,
        to: Vec2,
        width: f32,
        alpha: u8,
    },
    Label {
        at: Vec2,
        text: &'static str,
        size: f32,
        outline: f32,
        alpha: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orientation {
    pub axes: [AxisGlyph; 3],
    pub labels: AxisLabels,
}

pub fn gizmo_centre(corner: Vec2, scale: f32) -> Vec2 {
    corner - Vec2::splat((GIZMO_MARGIN_PT + 0.5 * GIZMO_SIZE_PT) * scale)
}

fn end_alpha(depth: f32) -> u8 {
    const SIN_30_DEG: f32 = 0.5;
    let t = ((depth + SIN_30_DEG) / SIN_30_DEG).clamp(0.0, 1.0);
    (f32::from(BACK_ALPHA) + t * f32::from(255 - BACK_ALPHA)).round() as u8
}

struct AxisEnd {
    axis: usize,
    dir: Vec2,
    depth: f32,
    name: Option<&'static str>,
    opposite_named: bool,
}

impl AxisEnd {
    fn label_hidden_behind_opposite(&self) -> bool {
        self.opposite_named && self.depth < 0.0 && self.dir.length() < END_ON_LENGTH
    }

    fn label_gap_pt(&self) -> f32 {
        LABEL_GAP_PT * (self.dir.length() / END_ON_LENGTH).min(1.0)
    }
}

impl Orientation {
    pub fn new(view: Mat4, scene: Option<&PleiadScene>) -> Self {
        Orientation {
            axes: orientation_axes(view),
            labels: axis_labels(scene),
        }
    }

    pub fn marks(&self, centre: Vec2, scale: f32) -> Vec<Mark> {
        let mut ends = Vec::with_capacity(6);
        for (axis, (glyph, names)) in self.axes.iter().zip(self.labels.ends).enumerate() {
            ends.push(AxisEnd {
                axis,
                dir: glyph.dir,
                depth: glyph.depth,
                name: Some(names.plus),
                opposite_named: names.minus.is_some(),
            });
            ends.push(AxisEnd {
                axis,
                dir: -glyph.dir,
                depth: -glyph.depth,
                name: names.minus,
                opposite_named: true,
            });
        }
        ends.sort_by(|a, b| a.depth.total_cmp(&b.depth).then(a.axis.cmp(&b.axis)));
        let mut marks = Vec::with_capacity(12);
        for end in ends {
            let screen = Vec2::new(end.dir.x, -end.dir.y);
            let alpha = end_alpha(end.depth);
            let tip = centre + screen * ARM_LENGTH_PT * scale;
            marks.push(Mark::Line {
                from: centre,
                to: tip,
                width: LINE_WIDTH_PT * scale,
                alpha,
            });
            if let Some(text) = end.name.filter(|_| !end.label_hidden_behind_opposite()) {
                marks.push(Mark::Label {
                    at: tip + screen.normalize_or_zero() * end.label_gap_pt() * scale,
                    text,
                    size: LABEL_SIZE_PT * scale,
                    outline: OUTLINE_WIDTH_PT * scale,
                    alpha,
                });
            }
        }
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::camera::{Axis, OrbitCamera, ORBIT_RAD_PER_PX};
    use std::f32::consts::FRAC_PI_2;

    fn from(axis: Axis) -> OrbitCamera {
        let mut cam = OrbitCamera::default();
        cam.preset(axis);
        cam
    }

    fn screen_up(view: Mat4) -> Vec3 {
        view.inverse().transform_vector3(Vec3::Y)
    }

    fn close(a: Vec2, b: Vec2) -> bool {
        a.abs_diff_eq(b, 1e-5)
    }

    #[test]
    fn ends_at_one_depth_are_drawn_in_x_y_z_order() {
        let glyph = |x: f32, y: f32, depth: f32| AxisGlyph {
            dir: Vec2::new(x, y),
            depth,
        };
        let o = Orientation {
            axes: [
                glyph(0.9, 0.0, 0.25),
                glyph(0.0, 0.9, -0.25),
                glyph(-0.6, -0.6, 0.25),
            ],
            labels: axis_labels(None),
        };
        let tips: Vec<Vec2> = o
            .marks(Vec2::ZERO, 1.0)
            .into_iter()
            .filter_map(|mark| match mark {
                Mark::Line { to, .. } => Some(to),
                Mark::Label { .. } => None,
            })
            .collect();
        let tip = |x: f32, y: f32| Vec2::new(x, -y) * ARM_LENGTH_PT;
        assert_eq!(
            tips,
            [
                tip(-0.9, 0.0),
                tip(0.0, 0.9),
                tip(0.6, 0.6),
                tip(0.9, 0.0),
                tip(0.0, -0.9),
                tip(-0.6, -0.6),
            ],
            "the far ends X−, Y+, Z− tie, then the near ends X+, Y−, Z+"
        );
    }

    #[test]
    fn from_plus_z_the_z_axis_is_end_on_toward_the_viewer() {
        let view = from(Axis::PosZ).view();
        let [x, y, z] = orientation_axes(view);
        assert!(z.dir.length() < 1e-5, "{z:?}");
        assert!(z.depth > 0.999, "the + end points at the viewer: {z:?}");
        assert!(close(x.dir, Vec2::X), "X points right: {x:?}");
        let up = screen_up(view);
        assert!(up.abs_diff_eq(Vec3::Y, 1e-5), "{up}");
        assert!(close(y.dir, Vec2::Y), "{y:?}");
        assert!(x.depth.abs() < 1e-5 && y.depth.abs() < 1e-5);
    }

    #[test]
    fn from_plus_x_the_x_axis_is_end_on() {
        let [x, y, z] = orientation_axes(from(Axis::PosX).view());
        assert!(x.dir.length() < 1e-5 && x.depth > 0.999, "{x:?}");
        assert!(close(y.dir, Vec2::Y), "{y:?}");
        assert!(close(z.dir, -Vec2::X), "{z:?}");
    }

    #[test]
    fn the_top_and_bottom_views_follow_the_camera_up_vector() {
        for (axis, z_on_screen, y_depth) in
            [(Axis::PosY, -Vec2::Y, 1.0), (Axis::NegY, Vec2::Y, -1.0)]
        {
            let view = from(axis).view();
            let [x, y, z] = orientation_axes(view);
            assert!(close(x.dir, Vec2::X), "{axis:?}: {x:?}");
            assert!(close(z.dir, z_on_screen), "{axis:?}: {z:?}");
            assert!((y.depth - y_depth).abs() < 1e-5, "{axis:?}: {y:?}");
            let up = screen_up(view);
            assert!((z.dir.y - up.z).abs() < 1e-5, "{axis:?}: Z follows up {up}");
        }
    }

    #[test]
    fn every_view_gives_a_rotated_frame() {
        let mut cam = OrbitCamera::default();
        cam.orbit(-73.0, 41.0);
        cam.pan(12.0, -30.0, 400.0);
        cam.zoom(-200.0);
        for view in [cam.view(), OrbitCamera::default().view()] {
            let axes = orientation_axes(view);
            for a in axes {
                let len = a.dir.length_squared() + a.depth * a.depth;
                assert!((len - 1.0).abs() < 1e-5, "{a:?}");
            }
            let v = axes.map(|a| Vec3::new(a.dir.x, a.dir.y, a.depth));
            assert!(v[0].cross(v[1]).abs_diff_eq(v[2], 1e-5), "right-handed");
        }
    }

    #[test]
    fn pan_and_zoom_do_not_move_the_axes() {
        let mut cam = OrbitCamera::default();
        let before = orientation_axes(cam.view());
        cam.pan(80.0, -45.0, 300.0);
        cam.zoom(400.0);
        let after = orientation_axes(cam.view());
        for (a, b) in before.iter().zip(&after) {
            assert!(close(a.dir, b.dir) && (a.depth - b.depth).abs() < 1e-5);
        }
    }

    #[test]
    fn a_quarter_orbit_seen_from_above_turns_the_axes_a_quarter() {
        let mut cam = from(Axis::PosZ);
        cam.pitch = 89f32.to_radians();
        let before = orientation_axes(cam.view());
        cam.orbit(FRAC_PI_2 / ORBIT_RAD_PER_PX, 0.0);
        let after = orientation_axes(cam.view());
        let mut turns = Vec::new();
        for i in [0, 2] {
            let (a, b) = (before[i].dir, after[i].dir);
            assert!(a.length() > 0.99 && b.length() > 0.99, "{a} {b}");
            turns.push(a.angle_to(b));
        }
        for turn in &turns {
            assert!((turn.abs() - FRAC_PI_2).abs() < 1e-3, "{turns:?}");
        }
        assert_eq!(turns[0].signum(), turns[1].signum(), "{turns:?}");
        assert!(before[1].dir.length() < 0.02 && after[1].dir.length() < 0.02);
    }

    fn scene(atlas: &str) -> PleiadScene {
        PleiadScene {
            atlas: atlas.to_string(),
            node_ids: vec![8],
            sample_dirs: vec![],
        }
    }

    #[test]
    fn a_perens_scene_names_the_ends_anatomically() {
        let labels = axis_labels(Some(&scene("perens_lsfm_mouse_20um:1.2")));
        assert_eq!(
            labels.ends.map(|e| (e.plus, e.minus)),
            [("L", Some("R")), ("V", Some("D")), ("P", Some("A"))]
        );
        assert_eq!(
            labels.legend,
            Some("L = left, R = right, V = ventral, D = dorsal, P = posterior, A = anterior")
        );
    }

    #[test]
    fn anything_else_gets_plain_axis_names() {
        let plain = axis_labels(None);
        assert_eq!(
            plain.ends.map(|e| (e.plus, e.minus)),
            [("X", None), ("Y", None), ("Z", None)]
        );
        assert_eq!(plain.legend, None);
        for atlas in [
            "allen_mouse_25um:3",
            "PERENS_LSFM_MOUSE",
            "my_perens_lsfm_mouse",
            "",
        ] {
            assert_eq!(axis_labels(Some(&scene(atlas))), plain, "{atlas:?}");
        }
    }

    fn labels_of(marks: &[Mark]) -> Vec<&'static str> {
        marks
            .iter()
            .filter_map(|m| match m {
                Mark::Label { text, .. } => Some(*text),
                Mark::Line { .. } => None,
            })
            .collect()
    }

    fn alpha(m: &Mark) -> u8 {
        match m {
            Mark::Line { alpha, .. } | Mark::Label { alpha, .. } => *alpha,
        }
    }

    #[test]
    fn marks_draw_far_ends_first_and_dimmer() {
        let perens = scene("perens_lsfm_mouse_20um:1.2");
        let o = Orientation::new(OrbitCamera::default().view(), Some(&perens));
        let centre = Vec2::new(500.0, 400.0);
        let marks = o.marks(centre, 1.0);
        let lines = marks
            .iter()
            .filter(|m| matches!(m, Mark::Line { .. }))
            .count();
        assert_eq!(lines, 6, "two half lines per axis");
        let names = labels_of(&marks);
        assert_eq!(names.len(), 6);
        let (back, front) = names.split_at(3);
        let mut back = back.to_vec();
        let mut front = front.to_vec();
        back.sort_unstable();
        front.sort_unstable();
        assert_eq!(back, ["A", "D", "R"]);
        assert_eq!(front, ["L", "P", "V"]);
        let alphas: Vec<u8> = marks.iter().map(alpha).collect();
        assert!(alphas.windows(2).all(|w| w[0] <= w[1]), "{alphas:?}");
        assert_eq!(alpha(marks.last().unwrap()), 255);
        assert!(alpha(&marks[0]) < 255);
        for m in &marks {
            let points = match m {
                Mark::Line { from, to, .. } => vec![*from, *to],
                Mark::Label { at, size, .. } => {
                    vec![*at + Vec2::splat(0.5 * size), *at - Vec2::splat(0.5 * size)]
                }
            };
            for p in points {
                assert!(
                    (p - centre).abs().max_element() <= 0.5 * GIZMO_SIZE_PT,
                    "{m:?} outside the box"
                );
            }
        }
    }

    #[test]
    fn an_end_on_axis_shows_only_the_end_toward_the_viewer() {
        let perens = scene("perens_lsfm_mouse_20um:1.2");
        let o = Orientation::new(from(Axis::PosZ).view(), Some(&perens));
        let centre = Vec2::new(100.0, 100.0);
        let marks = o.marks(centre, 1.0);
        let names = labels_of(&marks);
        assert!(
            !names.contains(&"A"),
            "anterior is hidden behind P: {names:?}"
        );
        assert_eq!(names.last(), Some(&"P"), "posterior is on top");
        let Some(Mark::Label { at, .. }) = marks.last() else {
            panic!("{marks:?}");
        };
        assert!(at.distance(centre) < 1e-3, "end-on, at the centre");
        let at_of = |name| {
            marks.iter().find_map(|m| match m {
                Mark::Label { at, text, .. } if *text == name => Some(*at),
                _ => None,
            })
        };
        assert!(at_of("L").unwrap().x > centre.x + 20.0);
        assert!(at_of("R").unwrap().x < centre.x - 20.0);
        assert!(at_of("V").unwrap().y < centre.y - 20.0);
        assert!(at_of("D").unwrap().y > centre.y + 20.0);
        for name in ["L", "R", "V", "D"] {
            let m = marks
                .iter()
                .find(|m| matches!(m, Mark::Label { text, .. } if *text == name))
                .unwrap();
            assert_eq!(alpha(m), 255, "{name}");
        }
    }

    #[test]
    fn every_end_on_label_sits_on_the_centre() {
        let perens = scene("perens_lsfm_mouse_20um:1.2");
        let centre = Vec2::new(100.0, 100.0);
        for (axis, front, hidden) in [
            (Axis::PosX, "L", "R"),
            (Axis::NegX, "R", "L"),
            (Axis::PosY, "V", "D"),
            (Axis::NegY, "D", "V"),
            (Axis::PosZ, "P", "A"),
            (Axis::NegZ, "A", "P"),
        ] {
            let marks = Orientation::new(from(axis).view(), Some(&perens)).marks(centre, 2.0);
            let names = labels_of(&marks);
            assert!(!names.contains(&hidden), "{axis:?}: {names:?}");
            let Some(Mark::Label { at, text, .. }) = marks.last() else {
                panic!("{marks:?}");
            };
            assert_eq!(*text, front, "{axis:?}");
            assert!(at.distance(centre) < 0.01, "{axis:?}: {front} at {at}");
        }
        for (axis, end_on) in [
            (Axis::PosX, "X"),
            (Axis::NegX, "X"),
            (Axis::PosY, "Y"),
            (Axis::NegY, "Y"),
            (Axis::PosZ, "Z"),
            (Axis::NegZ, "Z"),
        ] {
            let marks = Orientation::new(from(axis).view(), None).marks(centre, 2.0);
            let mut names = labels_of(&marks);
            names.sort_unstable();
            assert_eq!(names, ["X", "Y", "Z"], "{axis:?}");
            let at = marks
                .iter()
                .find_map(|m| match m {
                    Mark::Label { at, text, .. } if *text == end_on => Some(*at),
                    _ => None,
                })
                .unwrap();
            assert!(at.distance(centre) < 0.01, "{axis:?}: {end_on} at {at}");
        }
    }

    #[test]
    fn plain_names_label_only_the_plus_ends_and_scale_with_the_gizmo() {
        let o = Orientation::new(OrbitCamera::default().view(), None);
        let centre = Vec2::new(300.0, 200.0);
        let one = o.marks(centre, 1.0);
        let mut names = labels_of(&one);
        names.sort_unstable();
        assert_eq!(names, ["X", "Y", "Z"]);
        let two = o.marks(centre, 2.0);
        assert_eq!(one.len(), two.len());
        let off = |p: Vec2| p - centre;
        for (a, b) in one.iter().zip(&two) {
            match (a, b) {
                (
                    Mark::Line {
                        to: t1, width: w1, ..
                    },
                    Mark::Line {
                        to: t2, width: w2, ..
                    },
                ) => {
                    assert!((off(*t1) * 2.0).abs_diff_eq(off(*t2), 1e-4));
                    assert_eq!(w1 * 2.0, *w2);
                }
                (
                    Mark::Label {
                        at: a1,
                        size: s1,
                        outline: o1,
                        ..
                    },
                    Mark::Label {
                        at: a2,
                        size: s2,
                        outline: o2,
                        ..
                    },
                ) => {
                    assert!((off(*a1) * 2.0).abs_diff_eq(off(*a2), 1e-4));
                    assert_eq!((s1 * 2.0, o1 * 2.0), (*s2, *o2));
                }
                _ => panic!("{a:?} vs {b:?}"),
            }
        }
    }

    #[test]
    fn the_gizmo_sits_in_the_bottom_right_corner() {
        let corner = Vec2::new(800.0, 600.0);
        let c = gizmo_centre(corner, 1.0);
        assert_eq!(c, corner - Vec2::splat(GIZMO_MARGIN_PT + 35.0));
        assert_eq!(
            gizmo_centre(corner, 2.0),
            corner - Vec2::splat(2.0 * (GIZMO_MARGIN_PT + 35.0))
        );
    }
}
