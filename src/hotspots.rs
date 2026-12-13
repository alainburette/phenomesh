use glam::Vec3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub vertex: usize,
    pub distance: f32,
}

pub fn largest(positions: &[Vec3], distance: &[f32], apart: f32, count: usize) -> Vec<Spot> {
    let mut order: Vec<usize> = (0..distance.len().min(positions.len()))
        .filter(|&i| distance[i].is_finite())
        .collect();
    order.sort_unstable_by(|&a, &b| distance[b].abs().total_cmp(&distance[a].abs()));
    let apart_sq = apart * apart;
    let mut picked: Vec<Spot> = Vec::with_capacity(count);
    for i in order {
        if picked.len() == count {
            break;
        }
        let p = positions[i];
        if picked
            .iter()
            .all(|s| positions[s.vertex].distance_squared(p) >= apart_sq)
        {
            picked.push(Spot {
                vertex: i,
                distance: distance[i],
            });
        }
    }
    picked
}

pub fn share_beyond(distance: &[f32], areas: &[f32], beyond: f32) -> Option<f64> {
    let (mut over, mut total) = (0.0_f64, 0.0_f64);
    for (&d, &a) in distance.iter().zip(areas) {
        if d.is_finite() && a.is_finite() && a > 0.0 {
            total += f64::from(a);
            if d.abs() > beyond {
                over += f64::from(a);
            }
        }
    }
    (total > 0.0).then(|| over / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_region_gives_one_spot_however_many_vertices_it_has() {
        let positions: Vec<Vec3> = (0..21)
            .map(|i| Vec3::new(i as f32 * 0.5, 0.0, 0.0))
            .collect();
        let mut distance = vec![0.1_f32; 21];
        distance[0] = 9.0;
        distance[1] = 8.9;
        distance[2] = 8.8;
        distance[20] = -7.0;
        distance[19] = -6.9;
        distance[10] = f32::NAN;
        let spots = largest(&positions, &distance, 3.0, 3);
        let got: Vec<(usize, f32)> = spots.iter().map(|s| (s.vertex, s.distance)).collect();
        assert_eq!(got[..2], [(0, 9.0), (20, -7.0)]);
        assert_eq!(spots.len(), 3, "a third spot, away from both");
        assert!(positions[spots[2].vertex].x >= 3.0 && positions[spots[2].vertex].x <= 7.0);
        assert!(largest(&positions, &distance, 3.0, 0).is_empty());
    }

    #[test]
    fn the_share_is_weighted_by_area_and_counts_both_sides() {
        let distance = [5.0, -5.0, 1.0, f32::NAN];
        let areas = [1.0, 1.0, 2.0, 10.0];
        assert_eq!(share_beyond(&distance, &areas, 2.0), Some(0.5));
        assert_eq!(share_beyond(&distance, &areas, 6.0), Some(0.0));
        assert_eq!(share_beyond(&[f32::NAN], &[1.0], 1.0), None);
    }
}
