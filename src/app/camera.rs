use super::notation::MINUS;
use glam::camera::rh::{proj::directx, view::look_at_mat4};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

pub(crate) const ORBIT_RAD_PER_PX: f32 = 0.01;
const ZOOM_RATE: f32 = 0.002;
const FIT_MARGIN: f32 = 1.05;
const MIN_RADIUS: f32 = 1e-6;
const MAX_HALF_FOV: f32 = 89f32.to_radians();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    PosX,
    NegX,
    PosY,
    NegY,
    PosZ,
    NegZ,
}

impl Axis {
    pub const ALL: [Axis; 6] = [
        Axis::PosX,
        Axis::NegX,
        Axis::PosY,
        Axis::NegY,
        Axis::PosZ,
        Axis::NegZ,
    ];

    pub fn label(self) -> String {
        let (sign, letter) = match self {
            Axis::PosX => ('+', 'X'),
            Axis::NegX => (MINUS, 'X'),
            Axis::PosY => ('+', 'Y'),
            Axis::NegY => (MINUS, 'Y'),
            Axis::PosZ => ('+', 'Z'),
            Axis::NegZ => (MINUS, 'Z'),
        };
        format!("{sign}{letter}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelativeView {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub pan: [f32; 3],
}

fn wrap_pitch(pitch: f32) -> f32 {
    if (-PI..=PI).contains(&pitch) {
        pitch
    } else {
        (pitch + PI).rem_euclid(TAU) - PI
    }
}

fn eye_distance_to_contain(
    seen: &[Vec3],
    mid: Vec3,
    [across, upward]: [f32; 2],
    margin: f32,
) -> f32 {
    seen.iter()
        .map(|q| {
            let off = (*q - mid).abs();
            let nearer_than_mid = q.z - mid.z;
            nearer_than_mid + margin * (off.x / across).max(off.y / upward)
        })
        .fold(0.0, f32::max)
}

fn fitted_sphere(min: Vec3, max: Vec3) -> Option<(Vec3, f32)> {
    if !(min.is_finite() && max.is_finite()) {
        return None;
    }
    let (lo, hi) = (min.min(max), min.max(max));
    Some(((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(MIN_RADIUS)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub fov_short_side: f32,
    fitted_radius: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        let mut cam = OrbitCamera {
            target: Vec3::ZERO,
            distance: 1.0,
            yaw: 35f32.to_radians(),
            pitch: 25f32.to_radians(),
            fov_short_side: 30f32.to_radians(),
            fitted_radius: 1.0,
        };
        cam.fit_bounds(Vec3::splat(-0.5), Vec3::splat(0.5));
        cam
    }
}

impl OrbitCamera {
    pub fn fit_bounds(&mut self, min: Vec3, max: Vec3) {
        if let Some((centre, radius)) = fitted_sphere(min, max) {
            self.fit_sphere(centre, radius);
        }
    }

    pub fn fit_points(&mut self, points: impl IntoIterator<Item = Vec3>, size: [f32; 2]) {
        self.fit_points_in(points, size, FIT_MARGIN);
    }

    pub fn fit_points_in(
        &mut self,
        points: impl IntoIterator<Item = Vec3>,
        size: [f32; 2],
        margin: f32,
    ) -> bool {
        let (right, up, eye) = (self.right(), self.up(), self.eye_dir());
        let seen: Vec<Vec3> = points
            .into_iter()
            .map(|p| Vec3::new(p.dot(right), p.dot(up), p.dot(eye)))
            .collect();
        let (lo, hi) = seen.iter().fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(lo, hi), q| (lo.min(*q), hi.max(*q)),
        );
        if !(lo.is_finite() && hi.is_finite()) {
            return false;
        }
        let (mid, half) = ((lo + hi) * 0.5, (hi - lo) * 0.5);
        let [w, h] = size;
        if !(w > 0.0 && h > 0.0) {
            return false;
        }
        let tan = self.half_fov().tan();
        let (across, upward) = if w <= h {
            (tan, tan * h / w)
        } else {
            (tan * w / h, tan)
        };
        let distance = eye_distance_to_contain(&seen, mid, [across, upward], margin);
        self.target = right * mid.x + up * mid.y + eye * mid.z;
        self.fitted_radius = half.length().max(MIN_RADIUS);
        self.distance = distance.max(MIN_RADIUS / tan * margin);
        true
    }

    pub fn fit_sphere(&mut self, centre: Vec3, radius: f32) {
        self.target = centre;
        self.fitted_radius = radius.max(MIN_RADIUS);
        self.distance = self.fitted_radius / self.half_fov().sin() * FIT_MARGIN;
    }

    pub fn relative_to(&self, min: Vec3, max: Vec3) -> Option<RelativeView> {
        let (centre, radius) = fitted_sphere(min, max)?;
        Some(RelativeView {
            yaw: self.yaw,
            pitch: self.pitch,
            distance: self.distance / radius,
            pan: ((self.target - centre) / radius).to_array(),
        })
    }

    pub fn set_relative(&mut self, view: &RelativeView, min: Vec3, max: Vec3) {
        let pan = Vec3::from_array(view.pan);
        let finite = view.yaw.is_finite()
            && view.pitch.is_finite()
            && view.distance.is_finite()
            && pan.is_finite();
        let Some((centre, radius)) = fitted_sphere(min, max).filter(|_| finite) else {
            return;
        };
        self.fit_bounds(min, max);
        self.yaw = view.yaw;
        self.pitch = wrap_pitch(view.pitch);
        self.distance = (view.distance * radius).clamp(radius * 1e-3, radius * 1e3);
        self.target = centre + pan * radius;
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        if !(dx.is_finite() && dy.is_finite()) {
            return;
        }
        let dx = if self.pitch.cos() < 0.0 { -dx } else { dx };
        self.yaw = (self.yaw - dx * ORBIT_RAD_PER_PX).rem_euclid(TAU);
        self.pitch = wrap_pitch(self.pitch + dy * ORBIT_RAD_PER_PX);
    }

    pub fn orbit_degrees(&mut self, across: f32, down: f32) {
        let px = |degrees: f32| degrees.to_radians() / ORBIT_RAD_PER_PX;
        self.orbit(px(across), px(down));
    }

    pub fn pan(&mut self, dx: f32, dy: f32, short_side_px: f32) {
        if !(short_side_px > 0.0 && dx.is_finite() && dy.is_finite()) {
            return;
        }
        let world_per_px = 2.0 * self.distance * self.half_fov().tan() / short_side_px;
        self.target += (self.up() * dy - self.right() * dx) * world_per_px;
    }

    pub fn zoom(&mut self, scroll: f32) {
        if !scroll.is_finite() {
            return;
        }
        let d = self.distance * (-scroll * ZOOM_RATE).exp();
        self.distance = d.clamp(self.fitted_radius * 1e-3, self.fitted_radius * 1e3);
    }

    pub fn zoom_at(&mut self, scroll: f32, dx: f32, dy: f32, short_side_px: f32) {
        if !(short_side_px > 0.0 && dx.is_finite() && dy.is_finite()) {
            return self.zoom(scroll);
        }
        let before = self.distance;
        let world_per_px = 2.0 * before * self.half_fov().tan() / short_side_px;
        let under = (self.right() * dx - self.up() * dy) * world_per_px;
        self.zoom(scroll);
        self.target += under * (1.0 - self.distance / before);
    }

    pub fn face_point(&mut self, point: Vec3, outward: Vec3) {
        if !point.is_finite() {
            return;
        }
        let dir = outward.normalize_or_zero();
        if dir != Vec3::ZERO && dir.is_finite() {
            self.yaw = dir.x.atan2(dir.z);
            self.pitch = dir.y.clamp(-1.0, 1.0).asin();
        }
        self.target = point;
        let framed = self.fitted_radius / self.half_fov().sin() * FIT_MARGIN;
        if framed.is_finite() && framed > 0.0 {
            self.distance = 0.5 * framed;
        }
    }

    pub fn preset(&mut self, axis: Axis) {
        (self.yaw, self.pitch) = match axis {
            Axis::PosX => (FRAC_PI_2, 0.0),
            Axis::NegX => (-FRAC_PI_2, 0.0),
            Axis::PosY => (0.0, FRAC_PI_2),
            Axis::NegY => (0.0, -FRAC_PI_2),
            Axis::PosZ => (0.0, 0.0),
            Axis::NegZ => (PI, 0.0),
        };
    }

    pub fn fitted_radius(&self) -> f32 {
        self.fitted_radius
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.eye_dir() * self.distance
    }

    pub fn view(&self) -> Mat4 {
        look_at_mat4(self.eye(), self.target, self.up())
    }

    pub fn proj(&self, aspect: f32) -> Mat4 {
        let aspect = if aspect.is_finite() && aspect > 0.0 {
            aspect
        } else {
            1.0
        };
        let half = self.half_fov();
        let fov_y = if aspect >= 1.0 {
            2.0 * half
        } else {
            2.0 * (half.tan() / aspect).atan()
        };
        let far = self.distance + 2.0 * self.fitted_radius;
        let near = (self.distance - 2.0 * self.fitted_radius).max(far * 1e-4);
        directx::perspective(fov_y, aspect, near, far)
    }

    pub fn around_frame(&self, view: [f32; 2], frame: [f32; 2]) -> OrbitCamera {
        let short = |[w, h]: [f32; 2]| w.min(h);
        let widen = short(view) / short(frame);
        if !(widen.is_finite() && widen > 1.0) {
            return *self;
        }
        OrbitCamera {
            fov_short_side: 2.0 * (self.half_fov().tan() * widen).atan(),
            ..*self
        }
    }

    pub fn pixels_per_unit(&self, size: [f32; 2]) -> f32 {
        let short = size[0].min(size[1]);
        short / (2.0 * self.distance * self.half_fov().tan())
    }

    fn half_fov(&self) -> f32 {
        (self.fov_short_side * 0.5).clamp(1f32.to_radians(), MAX_HALF_FOV)
    }

    fn eye_dir(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(cp * sy, sp, cp * cy)
    }

    fn up(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(-sp * sy, cp, -sp * cy)
    }

    fn right(&self) -> Vec3 {
        self.up().cross(self.eye_dir())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    fn corners(min: Vec3, max: Vec3) -> impl Iterator<Item = Vec3> {
        (0..8).map(move |i| {
            Vec3::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
            )
        })
    }

    fn assert_inside(cam: &OrbitCamera, aspect: f32, min: Vec3, max: Vec3) {
        let clip_from_world = cam.proj(aspect) * cam.view();
        for c in corners(min, max) {
            let clip = clip_from_world * c.extend(1.0);
            assert!(clip.w > 0.0, "corner {c} behind the eye");
            let ndc = clip.truncate() / clip.w;
            assert!(
                ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0,
                "corner {c} at ndc {ndc} (aspect {aspect})"
            );
            assert!(
                (0.0..=1.0).contains(&ndc.z),
                "corner {c} clipped by near/far: z {}",
                ndc.z
            );
        }
    }

    #[test]
    fn fitted_bounds_project_inside_the_frustum() {
        let (min, max) = (Vec3::splat(-10.0), Vec3::splat(10.0));
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(min, max);
        assert_inside(&cam, 1.6, min, max);
        let (min, max) = (Vec3::new(100.0, -5.0, 20.0), Vec3::new(160.0, 5.0, 21.0));
        cam.preset(Axis::NegY);
        cam.fit_bounds(min, max);
        assert_inside(&cam, 0.5, min, max);
        assert_inside(&cam, 1.6, min, max);
    }

    #[test]
    fn fitted_points_fill_the_tighter_side_inside_the_frustum() {
        let (min, max) = (Vec3::new(100.0, -5.0, 20.0), Vec3::new(160.0, 5.0, 21.0));
        for (axis, size) in [(Axis::NegY, [400.0, 300.0]), (Axis::PosX, [200.0, 500.0])] {
            let mut cam = OrbitCamera::default();
            cam.preset(axis);
            cam.fit_points(corners(min, max), size);
            let aspect = size[0] / size[1];
            assert_inside(&cam, aspect, min, max);
            let clip_from_world = cam.proj(aspect) * cam.view();
            let reach = corners(min, max)
                .map(|c| {
                    let clip = clip_from_world * c.extend(1.0);
                    (clip.x / clip.w).abs().max((clip.y / clip.w).abs())
                })
                .fold(0.0, f32::max);
            assert!(reach > 0.85, "{axis:?}: reaches {reach} of the half frame");
        }
        let mut cam = OrbitCamera::default();
        let before = cam;
        cam.fit_points(std::iter::empty(), [400.0, 300.0]);
        assert_eq!(cam, before, "no points change nothing");
    }

    #[test]
    fn preset_pos_z_looks_down_minus_z() {
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(Vec3::splat(-1.0), Vec3::splat(1.0));
        cam.preset(Axis::PosZ);
        let forward = (cam.target - cam.eye()).normalize();
        assert!(forward.abs_diff_eq(-Vec3::Z, 1e-5), "{forward}");
    }

    #[test]
    fn every_preset_looks_from_its_side() {
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(Vec3::new(3.0, 4.0, 5.0), Vec3::new(7.0, 9.0, 6.0));
        for (axis, side) in [
            (Axis::PosX, Vec3::X),
            (Axis::NegX, -Vec3::X),
            (Axis::PosY, Vec3::Y),
            (Axis::NegY, -Vec3::Y),
            (Axis::PosZ, Vec3::Z),
            (Axis::NegZ, -Vec3::Z),
        ] {
            cam.preset(axis);
            let forward = (cam.target - cam.eye()).normalize();
            assert!(forward.abs_diff_eq(-side, 1e-5), "{axis:?}: {forward}");
            let ahead = cam.view().transform_point3(cam.target);
            assert!(ahead.x.abs() < 1e-4 && ahead.y.abs() < 1e-4 && ahead.z < 0.0);
            assert!(cam.view().is_finite(), "{axis:?}");
        }
    }

    fn seen_from(cam: &OrbitCamera) -> [Vec3; 2] {
        let world_from_view = cam.view().inverse();
        [Vec3::Z, Vec3::Y].map(|v| world_from_view.transform_vector3(v))
    }

    fn turned(yaw: f32, pitch: f32) -> [Vec3; 2] {
        let turn = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(-pitch);
        [Vec3::Z, Vec3::Y].map(|v| turn * v)
    }

    fn assert_seen_from(cam: &OrbitCamera, expected: [Vec3; 2], what: &str) {
        let seen = seen_from(cam);
        assert!(
            (0..2).all(|i| seen[i].abs_diff_eq(expected[i], 1e-5)),
            "{what}: eye and up {seen:?}, not {expected:?}"
        );
    }

    #[test]
    fn orbit_goes_over_the_poles() {
        let mut cam = OrbitCamera {
            yaw: 0.0,
            pitch: 80f32.to_radians(),
            ..OrbitCamera::default()
        };
        cam.orbit(0.0, 20f32.to_radians() / ORBIT_RAD_PER_PX);
        assert_seen_from(
            &cam,
            turned(0.0, 100f32.to_radians()),
            "20° down past the top: upside down, the eye just behind the pole",
        );
        let probe = cam.target.lerp(cam.eye(), 0.1);
        let on_screen = |cam: &OrbitCamera| (cam.view() * probe.extend(1.0)).x;
        let x = on_screen(&cam);
        cam.orbit(5.0, 0.0);
        assert!(
            on_screen(&cam) > x,
            "upside down, a drag to the right still carries the scene's near point right"
        );
        cam.orbit(0.0, 1e6);
        let [eye, _] = seen_from(&cam);
        cam.orbit(0.0, 1.0);
        let [next, _] = seen_from(&cam);
        let turn = eye.cross(next).length().atan2(eye.dot(next));
        assert!(
            (turn - ORBIT_RAD_PER_PX).abs() < 1e-5,
            "after a drag of 10 000 radians a pixel turns the view by {turn} radians"
        );
    }

    #[test]
    fn orbit_turns_by_hundredths_of_a_radian_per_pixel() {
        let mut cam = OrbitCamera::default();
        let (yaw, pitch) = (cam.yaw, cam.pitch);
        cam.orbit(10.0, 5.0);
        assert!(((cam.yaw - yaw).abs() - 0.1).abs() < 1e-5);
        assert!(((cam.pitch - pitch).abs() - 0.05).abs() < 1e-5);
    }

    #[test]
    fn zoom_scales_distance_exponentially() {
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(Vec3::splat(-10.0), Vec3::splat(10.0));
        let d = cam.distance;
        cam.zoom(100.0);
        assert!((cam.distance - d * (-0.2f32).exp()).abs() < 1e-3 * d);
        cam.zoom(-100.0);
        assert!((cam.distance - d).abs() < 1e-3 * d);
    }

    #[test]
    fn zooming_at_the_pointer_keeps_what_is_under_it_in_place() {
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(Vec3::splat(-10.0), Vec3::splat(10.0));
        let (w, h) = (800.0f32, 600.0f32);
        let (dx, dy) = (250.0, -120.0);
        let short = w.min(h);
        let world_per_px = 2.0 * cam.distance * cam.half_fov().tan() / short;
        let under = cam.target + (cam.right() * dx - cam.up() * dy) * world_per_px;
        let on_screen = |cam: &OrbitCamera| {
            let clip = cam.proj(w / h) * cam.view() * under.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            (ndc.x * w / 2.0, -ndc.y * h / 2.0)
        };
        let (x0, y0) = on_screen(&cam);
        assert!(
            (x0 - dx).abs() < 0.5 && (y0 - dy).abs() < 0.5,
            "({x0}, {y0})"
        );
        for scroll in [300.0, -500.0] {
            cam.zoom_at(scroll, dx, dy, short);
            let (x, y) = on_screen(&cam);
            assert!((x - dx).abs() < 0.5 && (y - dy).abs() < 0.5, "({x}, {y})");
        }
        let d = cam.distance;
        cam.zoom_at(100.0, 0.0, 0.0, short);
        assert!((cam.distance - d * (-0.2f32).exp()).abs() < 1e-3 * d);
    }

    #[test]
    fn pan_moves_the_target_across_the_view() {
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(Vec3::splat(-10.0), Vec3::splat(10.0));
        cam.preset(Axis::PosZ);
        let before = cam.target;
        cam.pan(50.0, 20.0, 500.0);
        let moved = cam.target - before;
        assert!(
            moved.x < 0.0 && moved.y > 0.0 && moved.z.abs() < 1e-4,
            "{moved}"
        );
        let held = cam;
        cam.pan(50.0, 20.0, 0.0);
        assert_eq!(cam, held);
    }

    fn close(a: Vec3, b: Vec3, tol: f32) -> bool {
        (a - b).length() <= tol
    }

    #[test]
    fn a_relative_view_round_trips_on_the_same_bounds() {
        let (min, max) = (Vec3::new(-3.0, 1.0, 2.0), Vec3::new(7.0, 5.0, 9.0));
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(min, max);
        cam.orbit(40.0, -25.0);
        cam.zoom(300.0);
        cam.pan(30.0, -12.0, 600.0);
        let rel = cam.relative_to(min, max).unwrap();
        let radius = cam.fitted_radius();
        assert!((rel.distance - cam.distance / radius).abs() < 1e-5);

        let mut other = OrbitCamera::default();
        other.preset(Axis::NegX);
        other.set_relative(&rel, min, max);
        assert!((other.yaw - cam.yaw).abs() < 1e-6 && (other.pitch - cam.pitch).abs() < 1e-6);
        assert!((other.distance - cam.distance).abs() < 1e-4 * cam.distance);
        assert!(close(other.target, cam.target, 1e-4));
        assert!((other.fitted_radius() - radius).abs() < 1e-6);
        assert!((other.eye() - cam.eye()).length() < 1e-3);
    }

    #[test]
    fn a_relative_view_scales_and_moves_with_the_bounds() {
        let (min, max) = (Vec3::new(-1.0, -2.0, -3.0), Vec3::new(4.0, 2.0, 3.0));
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(min, max);
        cam.zoom(-150.0);
        cam.pan(-40.0, 25.0, 500.0);
        let rel = cam.relative_to(min, max).unwrap();
        let shift = Vec3::new(100.0, -50.0, 7.0);
        let mut big = OrbitCamera::default();
        big.set_relative(&rel, min * 2.0 + shift, max * 2.0 + shift);
        assert!((big.distance - 2.0 * cam.distance).abs() < 1e-4 * cam.distance);
        assert!(close(big.target, cam.target * 2.0 + shift, 1e-3));
        assert_eq!((big.yaw, big.pitch), (cam.yaw, cam.pitch));
        assert!((big.fitted_radius() - 2.0 * cam.fitted_radius()).abs() < 1e-5);
    }

    #[test]
    fn a_relative_view_is_kept_sane() {
        let (min, max) = (Vec3::splat(-1.0), Vec3::splat(1.0));
        let mut cam = OrbitCamera::default();
        cam.fit_bounds(min, max);
        let held = cam;
        let nan = Vec3::splat(f32::NAN);
        assert!(cam.relative_to(nan, max).is_none());
        let rel = RelativeView {
            yaw: 0.3,
            pitch: 0.2,
            distance: 3.0,
            pan: [0.0; 3],
        };
        cam.set_relative(&rel, nan, max);
        assert_eq!(cam, held);
        let wild = RelativeView {
            yaw: 0.3,
            pitch: 7.0,
            distance: 1e9,
            pan: [0.5, 0.0, 0.0],
        };
        cam.set_relative(&wild, min, max);
        assert!(
            cam.distance <= cam.fitted_radius() * 1e3 * 1.0001,
            "{}",
            cam.distance
        );
        assert_seen_from(&cam, turned(0.3, 7.0), "a pitch past a full turn");
        let tiny = RelativeView {
            distance: 0.0,
            ..wild
        };
        cam.set_relative(&tiny, min, max);
        assert!(
            cam.distance >= cam.fitted_radius() * 1e-3 * 0.9999,
            "{}",
            cam.distance
        );
    }

    fn pixel_from_centre(cam: &OrbitCamera, size: [f32; 2], p: Vec3) -> [f32; 2] {
        let clip = cam.proj(size[0] / size[1]) * cam.view() * p.extend(1.0);
        [
            0.5 * size[0] * clip.x / clip.w,
            0.5 * size[1] * clip.y / clip.w,
        ]
    }

    #[test]
    fn around_a_frame_the_view_shows_what_an_image_of_the_frame_shows() {
        let mut cam = OrbitCamera::default();
        cam.pan(40.0, -25.0, 500.0);
        let points = corners(Vec3::splat(-0.4), Vec3::new(0.5, 0.3, 0.45));
        let points: Vec<Vec3> = points
            .chain([Vec3::ZERO, Vec3::new(0.2, -0.3, 0.1)])
            .collect();
        for (view, frame) in [
            ([300.0, 500.0], [300.0, 168.75]),
            ([600.0, 300.0], [225.0, 300.0]),
            ([500.0, 400.0], [400.0, 400.0]),
            ([1000.0, 1000.0], [1000.0, 15.625]),
        ] {
            let wide = cam.around_frame(view, frame);
            for &p in &points {
                let in_view = pixel_from_centre(&wide, view, p);
                let in_image = pixel_from_centre(&cam, frame, p);
                for k in 0..2 {
                    assert!(
                        (in_view[k] - in_image[k]).abs() < 1e-3 * view[0].max(view[1]),
                        "{view:?} around {frame:?}: {p} at {in_view:?} in the view, \
                         {in_image:?} in the frame"
                    );
                }
            }
        }
        assert_eq!(
            cam.around_frame([500.0, 400.0], [450.0, 400.0]),
            cam,
            "a frame as high as a wide view needs no widening"
        );
    }
}
