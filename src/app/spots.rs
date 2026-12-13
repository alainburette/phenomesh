use super::chain::{Comparisons, Stamp};
use super::Role;
use crate::align::FitKind;
use crate::compare::Prepared;
use crate::hotspots::{largest, share_beyond, Spot};
use glam::Vec3;
use std::sync::Arc;

pub const COUNT: usize = 5;

const APART_OF_DIAGONAL: f32 = 0.1;

pub struct ShownSpot {
    pub spot: Spot,
    pub position: Vec3,
    pub outward: Vec3,
}

pub struct SpotList {
    pub comparisons: Stamp<Comparisons>,
    pub fit: FitKind,
    pub role: Role,
    pub spots: Vec<ShownSpot>,
    distance: Vec<f32>,
    areas: Vec<f32>,
}

impl SpotList {
    pub fn new(
        c: &Arc<Comparisons>,
        fit: FitKind,
        role: Role,
        wt: &Prepared,
        ko: &Prepared,
    ) -> Option<SpotList> {
        let f = c.fit(fit)?;
        let (lo, hi) = wt.bounds;
        let apart = APART_OF_DIAGONAL * (hi - lo).length();
        let (positions, distance, areas, outward): (&[Vec3], _, _, Box<dyn Fn(usize) -> Vec3>) =
            match role {
                Role::Wt => (
                    &wt.mesh.positions,
                    &f.wt_to_ko.distance,
                    &wt.areas,
                    Box::new(|i| wt.normals[i]),
                ),
                Role::Ko => (
                    &f.ko_aligned.positions,
                    &f.ko_to_wt.distance,
                    &ko.areas,
                    Box::new(|i| {
                        let p = ko.mesh.positions[i];
                        (f.pose.apply(p + ko.normals[i]) - f.pose.apply(p)).normalize_or_zero()
                    }),
                ),
            };
        let spots = largest(positions, distance, apart, COUNT)
            .into_iter()
            .map(|spot| ShownSpot {
                spot,
                position: positions[spot.vertex],
                outward: outward(spot.vertex),
            })
            .collect();
        Some(SpotList {
            comparisons: Stamp::of(c),
            fit,
            role,
            spots,
            distance: distance.clone(),
            areas: areas.clone(),
        })
    }

    pub fn share(&self, beyond: f32) -> Option<f64> {
        share_beyond(&self.distance, &self.areas, beyond)
    }
}
