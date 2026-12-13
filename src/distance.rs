use crate::spatial::MeshIndex;
use glam::Vec3;
use rayon::prelude::*;

#[derive(Clone, Debug, Default)]
pub struct Correspondence {
    pub distance: Vec<f32>,
    pub closest: Vec<Vec3>,
    pub face: Vec<u32>,
}

pub fn signed_distances(points: &[Vec3], other: &MeshIndex) -> Correspondence {
    let rows: Vec<(f32, Vec3, u32)> = points
        .par_iter()
        .map(|&p| {
            let c = other.closest(p);
            let d = if other.is_inside(p) {
                -c.distance
            } else {
                c.distance
            };
            (d, c.point, c.face)
        })
        .collect();
    let mut out = Correspondence {
        distance: Vec::with_capacity(rows.len()),
        closest: Vec::with_capacity(rows.len()),
        face: Vec::with_capacity(rows.len()),
    };
    for (d, p, f) in rows {
        out.distance.push(d);
        out.closest.push(p);
        out.face.push(f);
    }
    out
}

pub fn weighted_percentile(values: &[f32], weights: &[f32], q: f64) -> f64 {
    let mut pairs: Vec<(f64, f64)> = values
        .iter()
        .zip(weights)
        .filter(|(v, _)| !v.is_nan())
        .map(|(&v, &w)| (f64::from(v), f64::from(w)))
        .collect();
    let total: f64 = pairs.iter().map(|p| p.1).sum();
    if pairs.is_empty() || total.is_nan() || total <= 0.0 {
        return f64::NAN;
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    struct Midpoint {
        pos: f64,
        value: f64,
    }
    let mut before = 0.0;
    let mut prev: Option<Midpoint> = None;
    for &(v, w) in &pairs {
        let pos = (before + w / 2.0) / total;
        before += w;
        if q <= pos {
            return match prev {
                None => v,
                Some(Midpoint { pos: p0, value: v0 }) if pos > p0 => {
                    v0 + (v - v0) * (q - p0) / (pos - p0)
                }
                Some(_) => v,
            };
        }
        prev = Some(Midpoint { pos, value: v });
    }
    prev.map_or(f64::NAN, |p| p.value)
}

#[derive(Clone, Copy, Debug)]
pub struct DistanceStats {
    pub assd: f64,
    pub rms: f64,
    pub hausdorff: f64,
    pub hd95: f64,
    pub mean_signed_wt_to_ko: f64,
}

pub fn distance_stats(
    wt_to_ko: &[f32],
    wt_areas: &[f32],
    ko_to_wt: &[f32],
    ko_areas: &[f32],
) -> DistanceStats {
    let (mut sw, mut swd, mut swd2, mut hausdorff) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut accumulate = |d: &[f32], a: &[f32]| {
        for (&d, &w) in d.iter().zip(a) {
            if d.is_nan() {
                continue;
            }
            let (d, w) = (f64::from(d), f64::from(w));
            sw += w;
            swd += w * d.abs();
            swd2 += w * d * d;
            hausdorff = hausdorff.max(d.abs());
        }
    };
    accumulate(wt_to_ko, wt_areas);
    accumulate(ko_to_wt, ko_areas);

    let (mut sws, mut swsd) = (0.0f64, 0.0f64);
    for (&d, &w) in wt_to_ko.iter().zip(wt_areas) {
        if !d.is_nan() {
            sws += f64::from(w);
            swsd += f64::from(w) * f64::from(d);
        }
    }

    let abs = |d: &[f32]| d.iter().map(|x| x.abs()).collect::<Vec<f32>>();
    let hd95 = weighted_percentile(&abs(wt_to_ko), wt_areas, 0.95).max(weighted_percentile(
        &abs(ko_to_wt),
        ko_areas,
        0.95,
    ));

    DistanceStats {
        assd: swd / sw,
        rms: (swd2 / sw).sqrt(),
        hausdorff: if sw > 0.0 { hausdorff } else { f64::NAN },
        hd95,
        mean_signed_wt_to_ko: swsd / sws,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::uv_sphere;

    #[test]
    fn concentric_spheres_have_known_signed_distances() {
        let inner = uv_sphere(Vec3::ZERO, 10.0, 64, 128);
        let outer = uv_sphere(Vec3::ZERO, 12.0, 64, 128);
        let d_in = signed_distances(&inner.positions, &MeshIndex::new(&outer).unwrap()).distance;
        let d_out = signed_distances(&outer.positions, &MeshIndex::new(&inner).unwrap()).distance;
        let worst_in = d_in.iter().map(|d| (d + 2.0).abs()).fold(0.0, f32::max);
        let worst_out = d_out.iter().map(|d| (d - 2.0).abs()).fold(0.0, f32::max);
        println!("concentric worst errors: inner {worst_in}, outer {worst_out}");
        assert!(d_in.iter().all(|d| (d + 2.0).abs() < 0.05));
        assert!(d_out.iter().all(|d| (d - 2.0).abs() < 0.05));
    }

    #[test]
    fn identical_surfaces_have_zero_stats() {
        let s = uv_sphere(Vec3::ZERO, 10.0, 32, 64);
        let idx = MeshIndex::new(&s).unwrap();
        let d = signed_distances(&s.positions, &idx).distance;
        let a = s.vertex_areas();
        let st = distance_stats(&d, &a, &d, &a);
        assert!(st.assd < 1e-4, "{st:?}");
        assert!(st.rms < 1e-4, "{st:?}");
        assert!(st.hausdorff < 1e-4, "{st:?}");
        assert!(st.hd95 < 1e-4, "{st:?}");
        assert!(st.mean_signed_wt_to_ko.abs() < 1e-4, "{st:?}");
    }

    #[test]
    fn weighted_percentile_basics() {
        let w = [1.0; 4];
        let v = [1.0, 2.0, 3.0, 4.0];
        assert!((weighted_percentile(&v, &w, 0.5) - 2.5).abs() < 1e-12);
        assert_eq!(weighted_percentile(&v, &w, 0.0), 1.0);
        assert_eq!(weighted_percentile(&v, &w, 1.0), 4.0);
        assert!((weighted_percentile(&v, &w, 0.25) - 1.5).abs() < 1e-12);
        let v = [1.0, f32::NAN, 3.0];
        assert!((weighted_percentile(&v, &[1.0; 3], 0.5) - 2.0).abs() < 1e-12);
        assert!(weighted_percentile(&[f32::NAN], &[1.0], 0.5).is_nan());
        assert!(weighted_percentile(&[1.0, 2.0], &[0.0, 0.0], 0.5).is_nan());
        assert!(weighted_percentile(&[], &[], 0.5).is_nan());
        assert!(weighted_percentile(&[1.0, 10.0], &[1.0, 9.0], 0.5) > 5.0);
    }

    #[test]
    fn stats_combine_both_directions_by_area() {
        let st = distance_stats(&[1.0], &[1.0], &[-3.0], &[3.0]);
        assert!((st.assd - 2.5).abs() < 1e-12);
        assert!((st.rms - (28.0f64 / 4.0).sqrt()).abs() < 1e-12);
        assert_eq!(st.hausdorff, 3.0);
        assert_eq!(st.hd95, 3.0);
        assert_eq!(st.mean_signed_wt_to_ko, 1.0);
    }
}
