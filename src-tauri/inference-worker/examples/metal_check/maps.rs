use super::Check;
use image::{DynamicImage, ImageBuffer, ImageFormat, ImageReader, Luma, RgbImage};
use ooo_splat_inference::{
    geometry_job::owned, read_receipt, receipt_dir, sha256, ImageInput, Pinhole, Request,
    MOGE2_MAX_EDGE,
};
use serde_json::{json, Value};
use std::{fs, io::BufReader, path::Path};

pub(super) struct Maps {
    depth: ImageBuffer<Luma<u16>, Vec<u16>>,
    normal: RgbImage,
}

pub(super) fn sample(root: &Path, work: &Path) -> Check<ImageInput> {
    let source = owned(root, Path::new("sample.png")).map_err(|_| "sample_path")?;
    if !source.is_file() {
        return Err("sample_missing");
    }
    let dir = work.join("images");
    fs::create_dir(&dir).map_err(|_| "workspace")?;
    let path = dir.join("sample.png");
    fs::copy(source, &path).map_err(|_| "sample_copy")?;
    let file = fs::File::open(&path).map_err(|_| "sample_open")?;
    let (width, height) = ImageReader::with_format(BufReader::new(file), ImageFormat::Png)
        .into_dimensions()
        .map_err(|_| "sample_png")?;
    if !(1..=4_000_000).contains(&(u64::from(width) * u64::from(height))) {
        return Err("sample_dimensions");
    }
    Ok(ImageInput {
        name: "sample.png".into(),
        sha256: sha256(&path).map_err(|_| "sample_hash")?,
        camera: Pinhole {
            width,
            height,
            fx: f64::from(width),
            fy: f64::from(width),
            cx: f64::from(width) / 2.,
            cy: f64::from(height) / 2.,
        },
    })
}

fn dimensions(camera: Pinhole) -> (u32, u32) {
    let scale = (f64::from(MOGE2_MAX_EDGE) / f64::from(camera.width.max(camera.height))).min(1.);
    let edge = |n| (f64::from(n) * scale).round().max(1.) as u32;
    (edge(camera.width), edge(camera.height))
}

fn raster(path: &Path, (w, h): (u32, u32), layout: [u8; 5]) -> Check<DynamicImage> {
    // Check the encoded IHDR before the decoder can expand a palette, change
    // bit depth or allocate a raster outside the expected camera dimensions.
    let data = fs::read(path).map_err(|_| "raster_read")?;
    if data.len() < 33
        || &data[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"
        || data[16..20] != w.to_be_bytes()
        || data[20..24] != h.to_be_bytes()
        || data[24..29] != layout
    {
        return Err("raster_format");
    }
    image::load_from_memory_with_format(&data, ImageFormat::Png).map_err(|_| "raster_decode")
}

pub(super) fn read(req: &Request, image: &ImageInput, item: &mut Value) -> Check<Maps> {
    let work = req.output_root.parent().ok_or("workspace")?;
    let dir = receipt_dir(req, image, true).map_err(|_| "map_identity")?;
    let rel = dir.strip_prefix(work).map_err(|_| "output_path")?;
    for name in ["receipt.json", "depth.png", "normal.png"] {
        let path = owned(work, &rel.join(name)).map_err(|_| "output_path")?;
        let meta = path.metadata().map_err(|_| "output_missing")?;
        if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
            return Err("output_invalid");
        }
    }
    // The protocol reader binds both SHA-256 digests, dimensions, version,
    // normals flag and receipt identity to the original camera and device.
    let receipt = read_receipt(req, image, true)
        .map_err(|_| "receipt_invalid")?
        .ok_or("receipt_missing")?;
    // The shared reader permits extension fields. The candidate smoke check
    // requires the exact map descriptors emitted by this worker.
    let wire: Value =
        serde_json::from_slice(&fs::read(dir.join("receipt.json")).map_err(|_| "receipt_missing")?)
            .map_err(|_| "receipt_invalid")?;
    if wire["depth"] != json!(receipt.depth) || wire["normal"] != json!(receipt.normal) {
        return Err("receipt_map_descriptor");
    }
    let size = dimensions(image.camera);
    if (receipt.depth.width, receipt.depth.height) != size {
        return Err("map_dimensions");
    }
    let DynamicImage::ImageLuma16(depth) = raster(&dir.join("depth.png"), size, [16, 0, 0, 0, 0])?
    else {
        return Err("depth_format");
    };
    let DynamicImage::ImageRgb8(normal) = raster(&dir.join("normal.png"), size, [8, 2, 0, 0, 0])?
    else {
        return Err("normal_format");
    };
    let mut valid = 0;
    let mut paired = 0;
    for (&z, n) in depth.iter().zip(normal.pixels()) {
        if z != 0 {
            valid += 1;
            if n.0 != [0; 3] {
                paired += 1;
            }
        } else if n.0 != [0; 3] {
            return Err("normal_outside_depth");
        }
    }
    item["width"] = json!(size.0);
    item["height"] = json!(size.1);
    item["validDepthPixels"] = json!(valid);
    item["pairedNormalPixels"] = json!(paired);
    if paired == 0 {
        return Err("no_paired_pixels");
    }
    Ok(Maps { depth, normal })
}

fn angle(a: [u8; 3], b: [u8; 3]) -> f64 {
    let decode = |v: u8| f64::from(v) / 127.5 - 1.;
    let (a, b) = (a.map(decode), b.map(decode));
    let dot = |x: [f64; 3], y: [f64; 3]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
    let cosine = dot(a, b) / (dot(a, a) * dot(b, b)).sqrt().max(1e-12);
    cosine.clamp(-1., 1.).acos().to_degrees()
}

// Match scripts/inference-bundle.py::map_metrics on the intersection of valid
// depths, including its independent overlap gate on the union.
pub(super) fn compare(cpu: &Maps, gpu: &Maps, item: &mut Value) -> Check<()> {
    let size = cpu.depth.dimensions();
    if [
        gpu.depth.dimensions(),
        cpu.normal.dimensions(),
        gpu.normal.dimensions(),
    ] != [size; 3]
    {
        return Err("map_registration");
    }
    let (mut intersection, mut union, mut delta, mut degrees) = (0u64, 0u64, 0u64, 0.);
    let depths = cpu.depth.iter().zip(gpu.depth.iter());
    let normals = cpu.normal.pixels().zip(gpu.normal.pixels());
    for ((&a, &b), (n, m)) in depths.zip(normals) {
        union += u64::from(a != 0 || b != 0);
        if a != 0 && b != 0 {
            intersection += 1;
            delta += u64::from(a.abs_diff(b));
            degrees += angle(n.0, m.0);
        }
    }
    if intersection == 0 {
        return Err("no_common_depth");
    }
    let count = intersection as f64;
    let iou = count / union as f64;
    let mae = delta as f64 / (65535. * count);
    let mean_angle = degrees / count;
    item["commonPixels"] = json!(intersection);
    item["validIou"] = json!(iou);
    item["normalizedDepthMae"] = json!(mae);
    item["meanNormalDegrees"] = json!(mean_angle);
    if iou < 0.98 {
        Err("depth_overlap")
    } else if mae > 0.01 {
        Err("depth_error")
    } else if mean_angle > 3. {
        Err("normal_error")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_depth_mask_and_both_error_gates_are_independent() {
        let make = || Maps {
            depth: ImageBuffer::from_pixel(10, 10, Luma([32000])),
            normal: RgbImage::from_pixel(10, 10, image::Rgb([128, 128, 255])),
        };
        let cpu = make();
        let mut gpu = make();
        let mut item = json!({});
        gpu.depth.as_mut()[..2].fill(0);
        compare(&cpu, &gpu, &mut item).unwrap();
        assert_eq!(item["validIou"], 0.98);
        gpu.depth.as_mut()[2] = 0;
        assert_eq!(compare(&cpu, &gpu, &mut item), Err("depth_overlap"));
        gpu.depth.as_mut().fill(34000);
        assert_eq!(compare(&cpu, &gpu, &mut item), Err("depth_error"));
        gpu.depth = cpu.depth.clone();
        gpu.normal = RgbImage::from_pixel(10, 10, image::Rgb([255, 128, 128]));
        assert_eq!(compare(&cpu, &gpu, &mut item), Err("normal_error"));
        gpu.normal = RgbImage::new(20, 5);
        assert_eq!(compare(&cpu, &gpu, &mut item), Err("map_registration"));
    }
}
