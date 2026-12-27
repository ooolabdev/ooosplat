//! Invert the renderer's own two calibrated projections over a sparse lens
//! grid. Work in unit vectors so neither the ERP cut nor its poles cause a
//! discontinuity. Both lenses retain the full valid overlap.
use super::{
    apply, check_cancel, normalize, CancellationToken, InsvError, Result, Seam, Stitcher, Uv, Vec3,
    PI, TAU,
};
use image::RgbImage;

const CELLS: usize = 128;
const EDGE: usize = CELLS + 1;
const AREA: usize = EDGE * EDGE;

#[derive(Clone, Copy)]
struct Vertex {
    uv: [Option<Uv>; 2],
    direction: Vec3,
}

impl Stitcher {
    /// Little endian (x,y,z) signed unit vectors scaled by 32767. Rows 0..128
    /// of lens 0 precede rows 0..128 of lens 1. Zero means outside this lens.
    pub(crate) fn lens_map(
        &self,
        index: usize,
        lenses: [&RgbImage; 2],
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        let frame = self.frame(index, lenses, cancel)?;
        let seam = Seam::new(&frame, cancel)?;
        let mut grid = vec![[0i16; 3]; 2 * AREA];
        // Sample the whole sphere, including the two poles. Only two rows of
        // the forward projection are live. The inverse grid is independent of
        // the dimensions of the preview PNG and of the editor's zoom.
        let row = |j: usize| {
            let (down, radius) = (PI * (j as f64 / (2 * CELLS) as f64 - 0.5)).sin_cos();
            (0..=4 * CELLS)
                .map(|i| {
                    let (s, c) = (TAU * (i as f64 / (4 * CELLS) as f64 - 0.5)).sin_cos();
                    let direction = [s * radius, down, c * radius];
                    let ray = apply(&frame.rotation.centre, &direction);
                    let uv = frame
                        .project_node(ray, &seam)
                        .uv
                        .map(|p| p.map(|v| v.map(|x| (x + 0.5) * CELLS as f32 / self.side as f32)));
                    Vertex { uv, direction }
                })
                .collect::<Vec<_>>()
        };
        let mut top = row(0);
        for j in 1..=2 * CELLS {
            check_cancel(cancel)?;
            let next = row(j);
            for i in 0..4 * CELLS {
                let [a, b, c, d] = [top[i], top[i + 1], next[i], next[i + 1]];
                for (lens, dest) in grid.as_chunks_mut::<AREA>().0.iter_mut().enumerate() {
                    // Choose the diagonal with two valid vertices when the
                    // optical rim cuts off just one corner of the quad.
                    if a.uv[lens].is_some() && d.uv[lens].is_some() {
                        triangle([a, b, d], lens, dest);
                        triangle([a, c, d], lens, dest);
                    } else {
                        triangle([a, b, c], lens, dest);
                        triangle([b, c, d], lens, dest);
                    }
                }
            }
            top = next;
        }
        let mut bytes = Vec::with_capacity(grid.len() * 6);
        for lens in grid.as_chunks::<AREA>().0 {
            if lens.iter().all(|&p| p == [0; 3]) {
                return Err(InsvError::Invalid);
            }
            for p in lens {
                for component in p {
                    bytes.extend(component.to_le_bytes());
                }
            }
        }
        check_cancel(cancel)?;
        Ok(bytes)
    }
}

fn triangle(vertices: [Vertex; 3], lens: usize, grid: &mut [[i16; 3]]) {
    let [Some(a), Some(b), Some(c)] = vertices.map(|v| v.uv[lens]) else {
        return;
    };
    let sub = |p: Uv| [p[0] - a[0], p[1] - a[1]];
    let cross = |p: Uv, q: Uv| p[0] * q[1] - p[1] * q[0];
    let (ab, ac) = (sub(b), sub(c));
    let det = cross(ab, ac);
    if !det.is_finite() || det.abs() < 1e-8 {
        return;
    }
    let span = |axis: usize| {
        let lo = a[axis].min(b[axis]).min(c[axis]).ceil() as usize;
        let hi = a[axis].max(b[axis]).max(c[axis]).floor() as usize;
        lo..=hi.min(CELLS)
    };
    for y in span(1) {
        for x in span(0) {
            let p = sub([x as f32, y as f32]);
            let u = cross(p, ac) / det;
            let v = cross(ab, p) / det;
            if u.min(v).min(1. - u - v) < -1e-5 {
                continue;
            }
            let weights = [1. - u - v, u, v].map(f64::from);
            let direction = normalize(&std::array::from_fn(|k| {
                (0..3).map(|i| weights[i] * vertices[i].direction[k]).sum()
            }));
            grid[y * EDGE + x] = direction.map(|d| (d * 32767.).round() as i16);
        }
    }
}
