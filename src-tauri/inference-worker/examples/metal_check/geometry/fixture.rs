use ooo_splat_inference::{
    self as protocol, geometry_core as core,
    geometry_job::{self as job, ComputeView, Operation, Request},
    identity, sha256, Pinhole,
};
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
};

pub(super) struct Fixture {
    pub views: usize,
    pub points: u64,
    pub camera: Pinhole,
    first_x: f64,
    step_x: f64,
    depth: fn(u32, u32, u32) -> u16,
    gaussian: fn(u64) -> ([f32; 3], [f32; 4]),
}

// Keep the original compute_fixture inputs, including the unrotated ellipses.
pub(super) const SMOKE: Fixture = Fixture {
    views: 4,
    points: 128,
    camera: Pinhole {
        width: 97,
        height: 65,
        fx: 80.,
        fy: 82.,
        cx: 47.5,
        cy: 31.5,
    },
    first_x: -0.18,
    step_x: 0.12,
    depth: |_, x, y| 32000 + ((x + y) % 16) as u16,
    gaussian: |i| {
        let xyz = [
            (i % 8) as f32 * 0.07 - 0.25,
            (i / 8 % 4) as f32 * 0.07 - 0.1,
            [0.8, 1.3, 1.95, 3.5][(i / 32) as usize],
        ];
        (xyz, [1., 0., 0., 0.])
    },
};

// Sixteen 4096-point groups. The eight packed depth maps occupy 2.5 MiB,
// leaving room for scratch and upload staging under the 8 MiB GPU budget.
pub(super) const BENCHMARK: Fixture = Fixture {
    views: 8,
    points: 65_536,
    camera: Pinhole {
        width: 512,
        height: 320,
        fx: 416.,
        fy: 400.,
        cx: 256.,
        cy: 160.,
    },
    first_x: -0.328125,
    step_x: 0.09375,
    depth: |view, x, y| {
        // Shallow ramp and a nearer panel moving across the image with parallax.
        let panel = (260..404).contains(&(x + 24 * view)) && (80..220).contains(&y);
        (31000 + 3 * x + 2 * y - if panel { 5200 } else { 0 }) as u16
    },
    gaussian: |i| {
        // Four jittered depth layers span empty, surface and occluded regions.
        // Rotate the anisotropic footprints in both directions so their
        // projected axes usually have a well-defined orientation. Leave 1/32
        // axis-aligned and one row at y=0 on an exact pixel boundary in all views.
        let xyz = [
            ((i % 128) as f32 - 63.5) / 128.,
            ((i / 128 % 128) as f32 - 64.) * 0.005,
            [1.25, 1.6, 1.9, 2.3][(i / 16384) as usize] + ((i * 37) % 97) as f32 / 1024.,
        ];
        let turn = match i % 32 {
            0 => 0.,
            n if n % 2 == 0 => 0.25,
            _ => -0.375,
        };
        (xyz, [1., 0., 0., turn])
    },
};

fn calibrated(view: &core::View, hash: String) -> ComputeView {
    ComputeView::new(
        view,
        core::Calibration {
            erp_parent: None,
            scale: 4.,
            confidence: 0.9,
            points: 100,
            coverage: 1.,
            check_error: None,
        },
        hash,
    )
}

impl Fixture {
    fn view(&self, i: usize) -> protocol::Result<core::View> {
        Ok(core::View {
            name: format!("view{i}.jpg"),
            camera: self.camera,
            rotation: core::quaternion_matrix([1., 0., 0., 0.])?,
            center: [i as f64 * self.step_x + self.first_x, 0., 0.],
        })
    }

    fn header(&self) -> String {
        let mut header = format!(
            "ply\nformat binary_little_endian 1.0\nelement vertex {}\n",
            self.points
        );
        for field in [
            "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1",
            "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ] {
            header.push_str(&format!("property float {field}\n"));
        }
        header.push_str("end_header\n");
        header
    }

    pub(super) fn write(&self, root: &Path) -> protocol::Result<(Vec<ComputeView>, Operation)> {
        let dir = root.join("dataset/depths");
        fs::create_dir_all(&dir)?;
        let mut views = Vec::with_capacity(self.views);
        for i in 0..self.views {
            let view = self.view(i)?;
            let path = dir.join(view.depth_name());
            core::Depth::from_fn(self.camera.width, self.camera.height, |x, y| {
                image::Luma([(self.depth)(i as u32, x, y)])
            })
            .save(&path)?;
            views.push(calibrated(&view, sha256(&path)?));
        }
        let path = root.join("raw.ply");
        let mut ply = BufWriter::new(File::create_new(&path)?);
        ply.write_all(self.header().as_bytes())?;
        for i in 0..self.points {
            let ([x, y, z], [w, a, b, c]) = (self.gaussian)(i);
            let row = [x, y, z, 0., 0., 0., 0., -4.5, -5., -5.5, w, a, b, c];
            for value in row {
                ply.write_all(&value.to_le_bytes())?;
            }
        }
        ply.flush()?;
        drop(ply);
        Ok((
            views,
            Operation::Votes {
                source_relative: "raw.ply".into(),
                source_sha256: sha256(&path)?,
                count: self.points,
                size: path.metadata()?.len(),
            },
        ))
    }
}

// Bind the entire shape to one fixture. The production execute entry point
// separately verifies the SHA-256 hashes and binary layout before dispatch.
pub(super) fn matches(req: &Request) -> protocol::Result<bool> {
    let Some(sample) = [SMOKE, BENCHMARK]
        .into_iter()
        .find(|s| s.views == req.views.len())
    else {
        return Ok(false);
    };
    if req.dataset_relative != Path::new("dataset") {
        return Ok(false);
    }
    if let Operation::Votes {
        source_relative,
        count,
        size,
        ..
    } = &req.operation
    {
        if source_relative != Path::new("raw.ply")
            || *count != sample.points
            || *size != sample.header().len() as u64 + sample.points * 14 * 4
            || job::owned(&req.project_root, source_relative)?
                .metadata()?
                .len()
                != *size
        {
            return Ok(false);
        }
    }
    for (i, actual) in req.views.iter().enumerate() {
        let view = sample.view(i)?;
        let expected = calibrated(&view, actual.depth_sha256.clone());
        if identity(actual)? != identity(&expected)? {
            return Ok(false);
        }
        let path = job::owned(
            &req.project_root,
            &Path::new("dataset/depths").join(view.depth_name()),
        )?;
        if image::image_dimensions(path)? != (sample.camera.width, sample.camera.height) {
            return Ok(false);
        }
    }
    Ok(true)
}
