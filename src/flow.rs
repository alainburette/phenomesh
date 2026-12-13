use crate::grid::{GridSpec, Occupancy};
use glam::Vec3;
use rayon::prelude::*;
use std::fmt;
use std::ops::Range;

pub const MAX_FLOW_CELLS: usize = 20_000_000;

const MAX_RELATIVE_RESIDUAL: f64 = 1e-4;

const MAX_ITERATIONS: usize = 5_000;

const CANCEL_EVERY: usize = 8;

const STEP_VOXELS: f32 = 0.5;

const MAX_STEPS: usize = 1_000_000;

const SEED_SEARCH_RADIUS_CELLS: i64 = 2;

const GHOST_FACE_WEIGHT: f32 = 2.0;

const TOUCHES_UNION: u8 = 1;
const TOUCHES_INTERSECTION: u8 = 2;
const TOUCHES_BOTH: u8 = TOUCHES_UNION | TOUCHES_INTERSECTION;

const CHUNK: usize = 1 << 14;

#[derive(Clone, Copy, PartialEq, Eq)]
struct NeighborCode(u32);

impl NeighborCode {
    const UNION: NeighborCode = NeighborCode(u32::MAX);
    const INTERSECTION: NeighborCode = NeighborCode(u32::MAX - 1);

    fn fits(cells: u64) -> bool {
        cells < u64::from(Self::INTERSECTION.0)
    }

    fn cell(self) -> Option<usize> {
        (self.0 < Self::INTERSECTION.0).then_some(self.0 as usize)
    }

    fn touches(self) -> u8 {
        match self {
            Self::UNION => TOUCHES_UNION,
            Self::INTERSECTION => TOUCHES_INTERSECTION,
            _ => 0,
        }
    }
}

#[derive(Debug)]
pub struct Cancelled;

#[derive(Debug)]
pub enum FlowOutcome {
    Ready(Box<FlowField>),
    Unavailable(String),
}

struct Domain {
    dims: [u32; 3],
    column_span_start: Vec<u32>,
    spans: Vec<[u32; 2]>,
    span_first_cell: Vec<u32>,
    cells: usize,
}

struct XorCell {
    span: usize,
    index: u32,
}

struct RowMut<'a> {
    j: i64,
    spans: Range<usize>,
    first_cell: usize,
    codes: &'a mut [[NeighborCode; 6]],
    touches: &'a mut [u8],
}

impl Domain {
    fn new(xor: &Occupancy) -> Domain {
        let [nx, ny, _] = xor.spec.dims;
        let mut column_span_start = Vec::with_capacity(nx as usize * ny as usize + 1);
        let (mut spans, mut span_first_cell) = (Vec::new(), Vec::new());
        let mut cells = 0u32;
        column_span_start.push(0);
        for j in 0..ny {
            for i in 0..nx {
                for s in xor.column(i, j) {
                    spans.push(*s);
                    span_first_cell.push(cells);
                    cells += s[1] - s[0];
                }
                column_span_start.push(spans.len() as u32);
            }
        }
        span_first_cell.push(cells);
        Domain {
            dims: xor.spec.dims,
            column_span_start,
            spans,
            span_first_cell,
            cells: cells as usize,
        }
    }

    fn column(&self, i: i64, j: i64) -> Range<usize> {
        let [nx, ny, _] = self.dims.map(i64::from);
        if i < 0 || j < 0 || i >= nx || j >= ny {
            return 0..0;
        }
        let col = (j * nx + i) as usize;
        self.column_span_start[col] as usize..self.column_span_start[col + 1] as usize
    }

    fn find(&self, i: i64, j: i64, k: i64) -> Option<XorCell> {
        let r = self.column(i, j);
        let ss = &self.spans[r.clone()];
        let n = ss.partition_point(|s| i64::from(s[1]) <= k);
        let s = ss.get(n)?;
        (i64::from(s[0]) <= k).then(|| XorCell {
            span: r.start + n,
            index: self.span_first_cell[r.start + n] + (k as u32 - s[0]),
        })
    }

    fn cells_of(&self, spans: Range<usize>) -> Range<usize> {
        self.span_first_cell[spans.start] as usize..self.span_first_cell[spans.end] as usize
    }

    fn split_rows_mut<'a>(
        &self,
        mut codes: &'a mut [[NeighborCode; 6]],
        mut touches: &'a mut [u8],
    ) -> Vec<RowMut<'a>> {
        let [nx, ny, _] = self.dims.map(i64::from);
        let mut rows = Vec::with_capacity(ny as usize);
        for j in 0..ny {
            let spans = self.column_span_start[(j * nx) as usize] as usize
                ..self.column_span_start[((j + 1) * nx) as usize] as usize;
            let cells = self.cells_of(spans.clone());
            let (row_codes, rest) = std::mem::take(&mut codes).split_at_mut(cells.len());
            codes = rest;
            let (row_touches, rest) = std::mem::take(&mut touches).split_at_mut(spans.len());
            touches = rest;
            rows.push(RowMut {
                j,
                spans,
                first_cell: cells.start,
                codes: row_codes,
                touches: row_touches,
            });
        }
        rows
    }
}

fn in_intersection(inter: &Occupancy, i: i64, j: i64, k: i64) -> bool {
    let [nx, ny, nz] = inter.spec.dims.map(i64::from);
    let in_grid = i >= 0 && j >= 0 && k >= 0 && i < nx && j < ny && k < nz;
    in_grid && inter.contains(i as u32, j as u32, k as u32)
}

pub struct FlowField {
    spec: GridSpec,
    domain: Domain,
    span_connects_surfaces: Vec<bool>,
    u: Vec<f32>,
    inter: Occupancy,
    iterations: usize,
    residual: f64,
    live_cells: usize,
}

impl fmt::Debug for FlowField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlowField")
            .field("spec", &self.spec)
            .field("cells", &self.domain.cells)
            .field("live_cells", &self.live_cells)
            .field("iterations", &self.iterations)
            .field("relative_residual", &self.residual)
            .finish_non_exhaustive()
    }
}

pub fn solve_flow(
    wt: &Occupancy,
    ko: &Occupancy,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<FlowOutcome, Cancelled> {
    solve_flow_with_budget(wt, ko, cancelled, MAX_FLOW_CELLS)
}

pub fn solve_flow_with_budget(
    wt: &Occupancy,
    ko: &Occupancy,
    cancelled: &(dyn Fn() -> bool + Sync),
    max_cells: usize,
) -> Result<FlowOutcome, Cancelled> {
    let go_on = || if cancelled() { Err(Cancelled) } else { Ok(()) };
    go_on()?;
    let inter = wt.and(ko);
    let xor = wt.or(ko).and_not(&inter);
    go_on()?;
    let n = xor.count();
    if n == 0 {
        return Ok(FlowOutcome::Unavailable(
            "no space between the surfaces".into(),
        ));
    }
    if n > max_cells as u64 || !NeighborCode::fits(n) {
        return Ok(FlowOutcome::Unavailable(format!(
            "{n} cells exceed the flow budget"
        )));
    }
    let domain = Domain::new(&xor);
    drop(xor);
    go_on()?;
    let Neighbors {
        codes,
        span_touches,
    } = neighbors(&domain, &inter);
    go_on()?;
    let touches = component_touches(&domain, &span_touches);
    let span_connects_surfaces: Vec<bool> = touches.iter().map(|&t| t == TOUCHES_BOTH).collect();
    go_on()?;

    let b = right_hand_side(&domain, &codes, &span_connects_surfaces);
    let live_cells = span_connects_surfaces
        .iter()
        .enumerate()
        .filter(|&(_, &connects)| connects)
        .map(|(s, _)| domain.cells_of(s..s + 1).len())
        .sum();
    go_on()?;
    let mut u = vec![0f32; domain.cells];
    let CgOutcome::Converged {
        iterations,
        relative_residual,
    } = conjugate_gradient(&codes, &b, &mut u, cancelled)?
    else {
        return Ok(FlowOutcome::Unavailable(
            "the flow solve did not converge".into(),
        ));
    };
    drop((codes, b));
    fill_one_sided_components(&domain, &touches, &mut u);
    go_on()?;
    Ok(FlowOutcome::Ready(Box::new(FlowField {
        spec: inter.spec,
        domain,
        span_connects_surfaces,
        u,
        inter,
        iterations,
        residual: relative_residual,
        live_cells,
    })))
}

struct Neighbors {
    codes: Vec<[NeighborCode; 6]>,
    span_touches: Vec<u8>,
}

fn neighbors(d: &Domain, inter: &Occupancy) -> Neighbors {
    let [nx, _, _] = d.dims.map(i64::from);
    let code = |i: i64, j: i64, k: i64| -> NeighborCode {
        match d.find(i, j, k) {
            Some(c) => NeighborCode(c.index),
            None if in_intersection(inter, i, j, k) => NeighborCode::INTERSECTION,
            None => NeighborCode::UNION,
        }
    };
    let mut codes = vec![[NeighborCode(0); 6]; d.cells];
    let mut span_touches = vec![0u8; d.spans.len()];
    d.split_rows_mut(&mut codes, &mut span_touches)
        .into_par_iter()
        .for_each(|row| {
            let RowMut {
                j,
                spans: row_spans,
                first_cell: row_first,
                codes: row_codes,
                touches: row_touches,
            } = row;
            for i in 0..nx {
                for s in d.column(i, j) {
                    let [k0, k1] = d.spans[s];
                    let mut touches = 0u8;
                    for (c, k) in d.cells_of(s..s + 1).zip(k0..k1) {
                        let k = i64::from(k);
                        let n = [
                            if k > i64::from(k0) {
                                NeighborCode(c as u32 - 1)
                            } else {
                                code(i, j, k - 1)
                            },
                            if k + 1 < i64::from(k1) {
                                NeighborCode(c as u32 + 1)
                            } else {
                                code(i, j, k + 1)
                            },
                            code(i - 1, j, k),
                            code(i + 1, j, k),
                            code(i, j - 1, k),
                            code(i, j + 1, k),
                        ];
                        for v in n {
                            touches |= v.touches();
                        }
                        row_codes[c - row_first] = n;
                    }
                    row_touches[s - row_spans.start] = touches;
                }
            }
        });
    Neighbors {
        codes,
        span_touches,
    }
}

fn component_touches(d: &Domain, span_touches: &[u8]) -> Vec<u8> {
    fn root(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            let p = parent[parent[x as usize] as usize];
            parent[x as usize] = p;
            x = p;
        }
        x
    }
    let mut parent: Vec<u32> = (0..d.spans.len() as u32).collect();
    let [nx, ny, _] = d.dims.map(i64::from);
    for j in 0..ny {
        for i in 0..nx {
            let here = d.column(i, j);
            for there in [d.column(i + 1, j), d.column(i, j + 1)] {
                let (mut a, mut b) = (here.start, there.start);
                while a < here.end && b < there.end {
                    let (sa, sb) = (d.spans[a], d.spans[b]);
                    if sa[0] < sb[1] && sb[0] < sa[1] {
                        let (ra, rb) = (root(&mut parent, a as u32), root(&mut parent, b as u32));
                        parent[ra.max(rb) as usize] = ra.min(rb);
                    }
                    if sa[1] <= sb[1] {
                        a += 1;
                    } else {
                        b += 1;
                    }
                }
            }
        }
    }
    let mut touches = vec![0u8; d.spans.len()];
    for (s, &t) in span_touches.iter().enumerate() {
        let r = root(&mut parent, s as u32) as usize;
        touches[r] |= t;
    }
    (0..d.spans.len())
        .map(|s| touches[root(&mut parent, s as u32) as usize])
        .collect()
}

fn right_hand_side(
    d: &Domain,
    codes: &[[NeighborCode; 6]],
    span_connects_surfaces: &[bool],
) -> Vec<f32> {
    let mut b: Vec<f32> = codes
        .par_iter()
        .map(|n| GHOST_FACE_WEIGHT * n.iter().filter(|&&c| c == NeighborCode::UNION).count() as f32)
        .collect();
    for (s, _) in span_connects_surfaces
        .iter()
        .enumerate()
        .filter(|&(_, &connects)| !connects)
    {
        b[d.cells_of(s..s + 1)].fill(0.0);
    }
    b
}

fn fill_one_sided_components(d: &Domain, component_touches: &[u8], u: &mut [f32]) {
    for (s, &touches) in component_touches.iter().enumerate() {
        if touches != TOUCHES_BOTH {
            let v = if touches == TOUCHES_INTERSECTION {
                0.0
            } else {
                1.0
            };
            u[d.cells_of(s..s + 1)].fill(v);
        }
    }
}

fn apply(codes: &[[NeighborCode; 6]], x: &[f32], y: &mut [f32]) -> f64 {
    y.par_chunks_mut(CHUNK)
        .zip(codes.par_chunks(CHUNK))
        .enumerate()
        .map(|(c, (y, codes))| {
            let x0 = c * CHUNK;
            let mut dot = 0f64;
            for (o, (y, n)) in y.iter_mut().zip(codes).enumerate() {
                let xi = x[x0 + o];
                let mut v = 6.0 * xi;
                for &m in n {
                    match m.cell() {
                        Some(neighbor) => v -= x[neighbor],
                        None => v += (GHOST_FACE_WEIGHT - 1.0) * xi,
                    }
                }
                *y = v;
                dot += f64::from(xi) * f64::from(v);
            }
            dot
        })
        .sum()
}

fn norm2(v: &[f32]) -> f64 {
    v.par_chunks(CHUNK)
        .map(|c| c.iter().map(|&a| f64::from(a) * f64::from(a)).sum::<f64>())
        .sum()
}

enum CgOutcome {
    Converged {
        iterations: usize,
        relative_residual: f64,
    },
    Stalled,
}

fn conjugate_gradient(
    codes: &[[NeighborCode; 6]],
    b: &[f32],
    u: &mut [f32],
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<CgOutcome, Cancelled> {
    let bb = norm2(b);
    if bb == 0.0 {
        return Ok(CgOutcome::Converged {
            iterations: 0,
            relative_residual: 0.0,
        });
    }
    let n = b.len();
    let mut r = b.to_vec();
    let mut p = b.to_vec();
    let mut ap = vec![0f32; n];
    let mut rr = bb;
    let goal = MAX_RELATIVE_RESIDUAL * MAX_RELATIVE_RESIDUAL * bb;
    let mut it = 0;
    while it < MAX_ITERATIONS {
        if it % CANCEL_EVERY == 0 && cancelled() {
            return Err(Cancelled);
        }
        it += 1;
        let pap = apply(codes, &p, &mut ap);
        if pap.is_nan() || pap <= 0.0 {
            break;
        }
        let alpha = (rr / pap) as f32;
        let recurrence_residual2: f64 = u
            .par_chunks_mut(CHUNK)
            .zip(r.par_chunks_mut(CHUNK))
            .zip(p.par_chunks(CHUNK).zip(ap.par_chunks(CHUNK)))
            .map(|((u, r), (p, ap))| {
                let mut s = 0f64;
                for i in 0..u.len() {
                    u[i] += alpha * p[i];
                    r[i] -= alpha * ap[i];
                    s += f64::from(r[i]) * f64::from(r[i]);
                }
                s
            })
            .sum();
        if recurrence_residual2 <= goal && true_residual2(codes, b, u, &mut ap) <= goal {
            break;
        }
        let beta = (recurrence_residual2 / rr) as f32;
        rr = recurrence_residual2;
        p.par_chunks_mut(CHUNK)
            .zip(r.par_chunks(CHUNK))
            .for_each(|(p, r)| {
                for (p, &r) in p.iter_mut().zip(r) {
                    *p = r + beta * *p;
                }
            });
    }
    let relative_residual = (true_residual2(codes, b, u, &mut ap) / bb).sqrt();
    Ok(if relative_residual <= MAX_RELATIVE_RESIDUAL {
        CgOutcome::Converged {
            iterations: it,
            relative_residual,
        }
    } else {
        CgOutcome::Stalled
    })
}

fn true_residual2(codes: &[[NeighborCode; 6]], b: &[f32], u: &[f32], scratch: &mut [f32]) -> f64 {
    apply(codes, u, scratch);
    scratch
        .par_chunks(CHUNK)
        .zip(b.par_chunks(CHUNK))
        .map(|(a, b)| {
            a.iter()
                .zip(b)
                .map(|(&a, &b)| (f64::from(b) - f64::from(a)).powi(2))
                .sum::<f64>()
        })
        .sum()
}

struct SeedCell {
    cell: [i64; 3],
    span: usize,
    holds_seed: bool,
}

struct Sample {
    u: f32,
    gradient: Vec3,
}

impl FlowField {
    pub fn trace(&self, start: Vec3, max_arc: f32) -> Option<Vec<Vec3>> {
        if !start.is_finite() || max_arc.is_nan() || max_arc <= 0.0 {
            return None;
        }
        let vox = self.spec.voxel;
        let h = STEP_VOXELS * vox;
        let seed = self.nearest_cell(start)?;
        if !self.span_connects_surfaces[seed.span] {
            return None;
        }
        let mut line = vec![start];
        let mut arc = 0.0;
        let mut p = start;
        if !seed.holds_seed {
            let [i, j, k] = seed.cell;
            p = self.spec.origin + vox * (Vec3::new(i as f32, j as f32, k as f32) + 0.5);
            arc = start.distance(p);
            line.push(p);
        }
        let steps = ((max_arc - arc) / h).ceil().min(MAX_STEPS as f32).max(0.0) as usize + 1;
        let mut up = self.sample(p).u;
        for _ in 0..steps {
            if arc > max_arc {
                return None;
            }
            let q = p + h * self.rk2_direction(p, h)?;
            let uq = self.sample(q).u;
            if uq <= 0.0 {
                let t = if up > uq {
                    (up / (up - uq)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if arc + t * h > max_arc {
                    return None;
                }
                line.push(p + t * (q - p));
                return Some(line);
            }
            arc += h;
            if !self.in_connected_span_or_intersection(q) {
                return None;
            }
            line.push(q);
            (p, up) = (q, uq);
        }
        None
    }

    pub fn iterations(&self) -> usize {
        self.iterations
    }

    pub fn relative_residual(&self) -> f64 {
        self.residual
    }

    pub fn xor_cells(&self) -> usize {
        self.domain.cells
    }

    pub fn spec(&self) -> &GridSpec {
        &self.spec
    }

    fn nearest_cell(&self, p: Vec3) -> Option<SeedCell> {
        let q = (p - self.spec.origin) / self.spec.voxel;
        if q.abs().max_element() > 1e9 {
            return None;
        }
        let c = q.floor().as_i64vec3();
        if let Some(found) = self.domain.find(c.x, c.y, c.z) {
            return Some(SeedCell {
                cell: [c.x, c.y, c.z],
                span: found.span,
                holds_seed: true,
            });
        }
        let r = SEED_SEARCH_RADIUS_CELLS;
        let mut best: Option<(f32, SeedCell)> = None;
        for dk in -r..=r {
            for dj in -r..=r {
                for di in -r..=r {
                    let [i, j, k] = [c.x + di, c.y + dj, c.z + dk];
                    if let Some(found) = self.domain.find(i, j, k) {
                        let center = Vec3::new(i as f32, j as f32, k as f32) + 0.5;
                        let d = center.distance_squared(q);
                        if best.as_ref().is_none_or(|b| d < b.0) {
                            let cell = SeedCell {
                                cell: [i, j, k],
                                span: found.span,
                                holds_seed: false,
                            };
                            best = Some((d, cell));
                        }
                    }
                }
            }
        }
        best.map(|(_, cell)| cell)
    }

    fn value(&self, i: i64, j: i64, k: i64) -> f32 {
        match self.domain.find(i, j, k) {
            Some(c) => self.u[c.index as usize],
            None => self.ghost_value(i, j, k),
        }
    }

    fn ghost_value(&self, i: i64, j: i64, k: i64) -> f32 {
        let g = self.boundary_value(i, j, k);
        let (mut sum, mut n) = (0.0, 0);
        for [di, dj, dk] in [
            [-1, 0, 0],
            [1, 0, 0],
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
        ] {
            if let Some(c) = self.domain.find(i + di, j + dj, k + dk) {
                sum += self.u[c.index as usize];
                n += 1;
            }
        }
        if n == 0 {
            g
        } else {
            GHOST_FACE_WEIGHT * g - sum / n as f32
        }
    }

    fn boundary_value(&self, i: i64, j: i64, k: i64) -> f32 {
        if in_intersection(&self.inter, i, j, k) {
            0.0
        } else {
            1.0
        }
    }

    fn sample(&self, p: Vec3) -> Sample {
        let q = (p - self.spec.origin) / self.spec.voxel - 0.5;
        let b = q.floor();
        let f = q - b;
        let b = b.as_i64vec3();
        let mut v = [[[0f32; 2]; 2]; 2];
        for (dz, plane) in v.iter_mut().enumerate() {
            for (dy, row) in plane.iter_mut().enumerate() {
                for (dx, v) in row.iter_mut().enumerate() {
                    *v = self.value(b.x + dx as i64, b.y + dy as i64, b.z + dz as i64);
                }
            }
        }
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let x00 = lerp(v[0][0][0], v[0][0][1], f.x);
        let x10 = lerp(v[0][1][0], v[0][1][1], f.x);
        let x01 = lerp(v[1][0][0], v[1][0][1], f.x);
        let x11 = lerp(v[1][1][0], v[1][1][1], f.x);
        let y0 = lerp(x00, x10, f.y);
        let y1 = lerp(x01, x11, f.y);
        let u = lerp(y0, y1, f.z);
        let dx = {
            let d00 = v[0][0][1] - v[0][0][0];
            let d10 = v[0][1][1] - v[0][1][0];
            let d01 = v[1][0][1] - v[1][0][0];
            let d11 = v[1][1][1] - v[1][1][0];
            lerp(lerp(d00, d10, f.y), lerp(d01, d11, f.y), f.z)
        };
        let dy = lerp(x10 - x00, x11 - x01, f.z);
        let dz = y1 - y0;
        Sample {
            u,
            gradient: Vec3::new(dx, dy, dz) / self.spec.voxel,
        }
    }

    fn descent(&self, p: Vec3) -> Option<Vec3> {
        let g = self.sample(p).gradient;
        let m = g.length();
        (m.is_finite() && m * self.spec.voxel > 1e-6).then(|| -g / m)
    }

    fn rk2_direction(&self, p: Vec3, h: f32) -> Option<Vec3> {
        let euler = self.descent(p)?;
        Some(self.descent(p + 0.5 * h * euler).unwrap_or(euler))
    }

    fn in_connected_span_or_intersection(&self, p: Vec3) -> bool {
        let q = ((p - self.spec.origin) / self.spec.voxel)
            .floor()
            .as_i64vec3();
        match self.domain.find(q.x, q.y, q.z) {
            Some(c) => self.span_connects_surfaces[c.span],
            None => in_intersection(&self.inter, q.x, q.y, q.z),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::voxelize;
    use crate::mesh::Mesh;
    use crate::test_support::{boxy, cube, uv_sphere};
    use std::f32::consts::{PI, TAU};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    fn pair(a: &Mesh, b: &Mesh, voxel: f32) -> (Occupancy, Occupancy) {
        let spec = GridSpec::covering(a.bounds().unwrap(), b.bounds().unwrap(), voxel).unwrap();
        (voxelize(a, &spec).0, voxelize(b, &spec).0)
    }

    fn ready(o: Result<FlowOutcome, Cancelled>) -> FlowField {
        match o {
            Ok(FlowOutcome::Ready(f)) => *f,
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    fn arc_length(line: &[Vec3]) -> f32 {
        line.windows(2).map(|w| w[0].distance(w[1])).sum()
    }

    fn fibonacci_sphere_directions(n: usize) -> Vec<Vec3> {
        let golden = PI * (3.0 - 5f32.sqrt());
        (0..n)
            .map(|i| {
                let z = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
                let r = (1.0 - z * z).sqrt();
                let phi = golden * i as f32;
                Vec3::new(r * phi.cos(), r * phi.sin(), z)
            })
            .collect()
    }

    #[test]
    fn nested_spheres_give_radial_curves() {
        let outer = uv_sphere(Vec3::ZERO, 14.0, 64, 128);
        let inner = uv_sphere(Vec3::ZERO, 10.0, 64, 128);
        let (wt, ko) = pair(&outer, &inner, 0.5);
        let f = ready(solve_flow(&wt, &ko, &|| false));
        assert!(f.relative_residual() <= 1e-4, "{f:?}");
        let (mut worst_r, mut worst_angle, mut worst_arc) = (0f32, 0f32, 0f32);
        for d in fibonacci_sphere_directions(80) {
            let line = f
                .trace(14.0 * d, 8.0)
                .unwrap_or_else(|| panic!("no curve from {d}"));
            let end = *line.last().unwrap();
            let arc = arc_length(&line);
            worst_r = worst_r.max((end.length() - 10.0).abs());
            worst_angle = worst_angle.max(end.angle_between(d).to_degrees());
            worst_arc = worst_arc.max((arc - 4.0).abs() / 4.0);
        }
        println!(
            "nested spheres: worst |r_end - 10| {worst_r:.3}, angle {worst_angle:.2} deg, \
             arc error {:.1} %, {} iterations",
            100.0 * worst_arc,
            f.iterations()
        );
        assert!(worst_r <= 0.5, "end radius off by {worst_r}");
        assert!(worst_angle <= 8.0, "end direction off by {worst_angle} deg");
        assert!(worst_arc <= 0.25, "arc length off by {}", 100.0 * worst_arc);
    }

    #[test]
    fn curves_do_not_cross() {
        let c = Vec3::new(2.5, 0.0, 0.0);
        let outer = uv_sphere(Vec3::ZERO, 14.0, 64, 128);
        let inner = uv_sphere(c, 10.0, 64, 128);
        let (wt, ko) = pair(&outer, &inner, 0.5);
        let f = ready(solve_flow(&wt, &ko, &|| false));
        let n = 50;
        let ends: Vec<f32> = (0..n)
            .map(|i| {
                let t = TAU * i as f32 / n as f32;
                let seed = 14.0 * Vec3::new(t.cos(), t.sin(), 0.0);
                let line = f
                    .trace(seed, 20.0)
                    .unwrap_or_else(|| panic!("no curve from {seed}"));
                let e = *line.last().unwrap() - c;
                e.y.atan2(e.x)
            })
            .collect();
        let mut total = 0.0;
        for i in 0..n {
            let mut d = ends[(i + 1) % n] - ends[i];
            if d <= -PI {
                d += TAU;
            } else if d > PI {
                d -= TAU;
            }
            assert!(d > 0.0, "endpoints {i} and {} swap order", (i + 1) % n);
            total += d;
        }
        assert!((total - TAU).abs() < 1e-3, "endpoints wind {total} rad");
    }

    #[test]
    fn disjoint_objects_have_no_curves() {
        let a = cube(Vec3::ZERO, 10.0);
        let b = cube(Vec3::new(20.0, 0.0, 0.0), 10.0);
        let (wt, ko) = pair(&a, &b, 1.0);
        match solve_flow(&wt, &ko, &|| false) {
            Ok(FlowOutcome::Ready(f)) => {
                for x in [0.0, 5.0, 10.0, 20.0, 25.0, 30.0] {
                    for p in [
                        Vec3::new(x, 5.0, 10.0),
                        Vec3::new(x, 5.0, 0.0),
                        Vec3::new(x, 0.0, 5.0),
                        Vec3::new(x, 5.0, 5.0),
                    ] {
                        assert!(f.trace(p, 100.0).is_none(), "curve from {p}");
                    }
                }
            }
            Ok(FlowOutcome::Unavailable(_)) => {}
            Err(Cancelled) => panic!("not cancelled"),
        }
    }

    #[test]
    fn budget_and_empty_are_unavailable() {
        let outer = uv_sphere(Vec3::ZERO, 14.0, 32, 64);
        let inner = uv_sphere(Vec3::ZERO, 10.0, 32, 64);
        let (wt, ko) = pair(&outer, &inner, 0.5);
        let n = wt.count() - ko.count();
        match solve_flow_with_budget(&wt, &ko, &|| false, 10) {
            Ok(FlowOutcome::Unavailable(r)) => {
                assert!(r.contains("budget"), "{r}");
                assert_eq!(r, format!("{n} cells exceed the flow budget"));
            }
            other => panic!("{other:?}"),
        }
        match solve_flow(&wt, &wt, &|| false) {
            Ok(FlowOutcome::Unavailable(r)) => assert_eq!(r, "no space between the surfaces"),
            other => panic!("{other:?}"),
        }
        let none = wt.and_not(&wt);
        match solve_flow(&none, &none, &|| false) {
            Ok(FlowOutcome::Unavailable(r)) => assert_eq!(r, "no space between the surfaces"),
            other => panic!("{other:?}"),
        }
    }

    fn small_shell() -> (Occupancy, Occupancy) {
        let outer = uv_sphere(Vec3::ZERO, 14.0, 32, 64);
        let inner = uv_sphere(Vec3::ZERO, 10.0, 32, 64);
        pair(&outer, &inner, 0.5)
    }

    #[test]
    fn cancel_before_the_solve_is_cancelled() {
        let (wt, ko) = small_shell();
        assert!(solve_flow(&wt, &ko, &|| true).is_err());
    }

    #[test]
    fn every_later_stage_and_the_iterations_notice_a_cancel() {
        let (wt, ko) = small_shell();
        for after in [1, 3, 5, 8] {
            let calls = AtomicUsize::new(0);
            let cancel = || calls.fetch_add(1, Ordering::Relaxed) >= after;
            assert!(solve_flow(&wt, &ko, &cancel).is_err(), "after {after}");
        }
    }

    #[test]
    fn trace_rejects_bad_input_and_short_arcs() {
        let outer = uv_sphere(Vec3::ZERO, 14.0, 32, 64);
        let inner = uv_sphere(Vec3::ZERO, 10.0, 32, 64);
        let (wt, ko) = pair(&outer, &inner, 0.5);
        let f = ready(solve_flow(&wt, &ko, &|| false));
        let seed = Vec3::new(0.0, 14.0, 0.0);
        assert!(f.trace(seed, 8.0).is_some());
        assert!(f.trace(seed, 2.0).is_none(), "arc cap ignored");
        assert!(f.trace(seed, f32::NAN).is_none());
        assert!(f.trace(Vec3::splat(f32::NAN), 8.0).is_none());
        assert!(
            f.trace(Vec3::new(0.0, 40.0, 0.0), 8.0).is_none(),
            "far seed"
        );
        assert!(f.trace(Vec3::new(0.0, 14.0, 0.0), f32::INFINITY).is_some());
    }

    fn peak_rss_mib() -> f64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                let line = s.lines().find(|l| l.starts_with("VmHWM:"))?.to_string();
                line.split_whitespace().nth(1)?.parse::<f64>().ok()
            })
            .map_or(f64::NAN, |kb| kb / 1024.0)
    }

    fn bump(x: f32, y: f32) -> f32 {
        20.0 * (x * TAU / 200.0).sin() * (y * TAU / 250.0).cos()
    }

    fn curved_sheet(size: f32, z0: f32, thick: f32) -> Mesh {
        let mut m = boxy(
            Vec3::new(0.0, 0.0, z0),
            Vec3::new(size, size, z0 + thick),
            6.0,
        );
        for p in &mut m.positions {
            p.z += bump(p.x, p.y);
        }
        m
    }

    #[test]
    #[ignore = "measures the process's peak RSS; run alone with scripts/run-example-tests.sh"]
    fn synthetic_sheets_meet_targets() {
        let size = 290.0;
        let (thick, wt_z0, ko_z0) = (40.0, 0.0, 30.0);
        let a = curved_sheet(size, wt_z0, thick);
        let b = curved_sheet(size, ko_z0, thick);
        let (wt, ko) = pair(&a, &b, 1.0);
        let xor = wt.or(&ko).and_not(&wt.and(&ko)).count();
        let before = peak_rss_mib();
        let t = Instant::now();
        let f = ready(solve_flow(&wt, &ko, &|| false));
        let solve = t.elapsed();
        let after_solve = peak_rss_mib();

        let (ko_top, intersection_top) = (ko_z0 + thick, wt_z0 + thick);
        let (edge_margin, pitch, seeds_per_side) = (20.0, 5.0, 50);
        let t = Instant::now();
        let mut ok = 0;
        let mut worst = 0f32;
        let mut n = 0;
        for i in 0..seeds_per_side {
            for j in 0..seeds_per_side {
                let (x, y) = (
                    edge_margin + pitch * i as f32,
                    edge_margin + pitch * j as f32,
                );
                let seed = Vec3::new(x, y, ko_top + bump(x, y));
                n += 1;
                if let Some(line) = f.trace(seed, 100.0) {
                    ok += 1;
                    let end = *line.last().unwrap();
                    let gap = (end.z - (intersection_top + bump(end.x, end.y))).abs();
                    worst = worst.max(gap);
                }
            }
        }
        let tracing = t.elapsed();
        let peak = peak_rss_mib();
        println!(
            "synthetic sheets: {xor} XOR cells, solve {solve:.2?} ({} iterations, relative \
             residual {:.2e}), {ok}/{n} curves traced in {tracing:.2?}, worst end distance \
             from the intersection top {worst:.2} voxels, peak RSS {before:.0} MiB before, \
             {after_solve:.0} MiB after the solve, {peak:.0} MiB at the end",
            f.iterations(),
            f.relative_residual()
        );
        assert!((4_000_000..6_500_000).contains(&xor), "{xor} XOR cells");
        assert!(f.relative_residual() <= 1e-4);
        assert!(solve.as_secs_f64() < 4.0, "solve took {solve:?}");
        assert!(ok * 100 >= n * 95, "{ok}/{n} curves");
        assert!(worst <= 1.0, "end {worst} voxels from the intersection");
        assert!(peak < 2048.0, "peak RSS {peak:.0} MiB");
    }
}
