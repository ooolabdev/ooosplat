//! Local, read-only review of the exact, host-authorized publication candidate.
//! Keep both cameras and splats in Brush's COLMAP world. The viewer's Z half
//! turn applies to *both* of them and is unnecessary for this projection.

use crate::{
    error::{Result, SplatError},
    reconstruction::{
        geometry::{cancelled, image_error, invalid},
        splat_transform::validate_training_ply,
    },
};
use image::{codecs::png::PngEncoder, ImageEncoder, RgbImage};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

mod cameras;
mod dataset;
mod splats;

#[cfg(test)]
mod tests;

const VIEW_COUNT: usize = 3;
const MAX_EDGE: u32 = 1280;
const BAD_PLY: &str = "ARTIFACT_INVALID Review PLY does not match the sealed candidate SHA-256";
const BAD_OUTPUT: &str =
    "INVALID_ARGUMENT Review output must be a new empty directory outside the project";
const TOO_FEW: &str =
    "INSUFFICIENT_EVIDENCE Review requires at least three distinct training images and camera poses with visible Gaussians";

pub(crate) async fn evidence(
    project: &Path,
    candidate: &Path,
    expected_sha256: &str,
    output: &Path,
    cancel: CancellationToken,
) -> Result<Value> {
    cancelled(&cancel)?;
    let project = project.to_owned();
    let candidate = candidate.to_owned();
    let expected = expected_sha256.to_owned();
    let output = output.to_owned();
    let token = cancel.child_token();
    // Dropping an RPC must not leave an unobserved worker publishing images.
    let _guard = token.clone().drop_guard();
    tokio::task::spawn_blocking(move || review(&project, &candidate, &expected, &output, &token))
        .await
        .map_err(|e| SplatError::Process(format!("Review rendering worker failed: {e}")))?
}

fn review(
    project: &Path,
    candidate: &Path,
    expected: &str,
    output: &Path,
    cancel: &CancellationToken,
) -> Result<Value> {
    cancelled(cancel)?;
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(BAD_PLY));
    }
    super::runner::owned_path(project, candidate)?;
    if !candidate.is_file() {
        return Err(invalid(BAD_PLY));
    }
    let output = destination(&project.canonicalize()?, output)?;
    let (info, degree, sha) = validate_training_ply(candidate, cancel)?;
    if !sha.eq_ignore_ascii_case(expected) {
        return Err(invalid(BAD_PLY));
    }

    let mut dataset = dataset::Dataset::load(project, cancel)?;
    let registered = dataset.views.len();
    let mut images = Vec::new();
    let mut files = Vec::new();
    let mut sources = Vec::new();
    let mut chosen = Vec::new();
    let mut empty = 0;
    let mut misses = 0;
    while images.len() < VIEW_COUNT {
        cancelled(cancel)?;
        let Some(view) = dataset.next_view(&chosen, misses, cancel)? else {
            return Err(invalid(TOO_FEW));
        };
        let (source, source_hash) = dataset.source(&view, cancel)?;
        // Different filenames (including hard links and re-encoded copies)
        // alone cannot establish different photographic evidence.
        let pixels = (source.dimensions(), Sha256::digest(source.as_raw()));
        if sources.contains(&pixels) {
            continue;
        }
        let Some(render) = splats::render(candidate, &sha, &view, cancel)? else {
            empty += 1;
            misses += 1;
            continue;
        };
        misses = 0;
        sources.push(pixels);
        let file = format!("review-{:02}.png", images.len() + 1);
        let png = comparison(&source, &render.image, cancel)?;
        images.push(json!({
            "file": file, "view": view.pose.name, "imageId": view.id, "cameraId": view.camera_id,
            "sourceSha256": source_hash, "sourceWidth": view.original.0, "sourceHeight": view.original.1,
            "cameraModel": view.model, "width": source.width() * 2, "height": source.height(),
            "projectedSplats": render.projected, "coveredPixels": render.covered,
            "sha256": format!("{:x}", Sha256::digest(&png)),
        }));
        files.push((file, png));
        chosen.push(view);
    }

    // Nothing is written until all the views and all the consumed PLY bytes
    // have been verified. The caller owns the surrounding delivery transaction.
    publish(&output, &files, cancel)?;
    Ok(json!({
        "images": images, "sha256": sha, "splatCount": info.splat_count, "shDegree": degree,
        "registeredViews": registered, "skippedEmptyViews": empty,
        "renderer": "cpu-gaussian-splatting", "layout": {"left":"trainingImage", "right":"render"},
        "approximations": [
            "First-order covariance projection with frustum-limited Jacobian and 0.3 pixel² low-pass variance",
            "Center-depth compositing, near plane 1e-6, alpha range 1/255 to 0.99, transmittance cutoff 0.0001",
            "Black background, source alpha composited over black, no separate training masks",
            "Longest edge per panel at most 1280 pixels"
        ],
    }))
}

fn comparison(left: &RgbImage, right: &RgbImage, cancel: &CancellationToken) -> Result<Vec<u8>> {
    if left.dimensions() != right.dimensions() {
        return Err(invalid("Mismatched review panel dimensions"));
    }
    let mut pair = RgbImage::new(left.width() * 2, left.height());
    image::imageops::replace(&mut pair, left, 0, 0);
    image::imageops::replace(&mut pair, right, i64::from(left.width()), 0);
    cancelled(cancel)?;
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes)
        .write_image(
            pair.as_raw(),
            pair.width(),
            pair.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(image_error)?;
    cancelled(cancel)?;
    Ok(bytes)
}

fn destination(project: &Path, output: &Path) -> Result<PathBuf> {
    let parent = output
        .parent()
        .ok_or_else(|| invalid(BAD_OUTPUT))?
        .canonicalize()?;
    let path = parent.join(output.file_name().ok_or_else(|| invalid(BAD_OUTPUT))?);
    if path.starts_with(project) || project.starts_with(&path) {
        return Err(invalid(BAD_OUTPUT));
    }
    ensure_empty(&path)?;
    Ok(path)
}

fn ensure_empty(path: &Path) -> Result<()> {
    super::runner::owned_path(path.parent().ok_or_else(|| invalid(BAD_OUTPUT))?, path)?;
    if path.try_exists()? && (!path.is_dir() || fs::read_dir(path)?.next().transpose()?.is_some()) {
        return Err(invalid(BAD_OUTPUT));
    }
    Ok(())
}

fn publish(output: &Path, files: &[(String, Vec<u8>)], cancel: &CancellationToken) -> Result<()> {
    cancelled(cancel)?;
    ensure_empty(output)?;
    let create = !output.try_exists()?;
    if create {
        fs::create_dir(output)?;
    }
    let mut written = Vec::new();
    let result = (|| {
        for (name, bytes) in files {
            cancelled(cancel)?;
            let path = output.join(name);
            super::runner::owned_path(output, &path)?;
            let mut file = File::create_new(&path)?;
            written.push(path);
            file.write_all(bytes)?;
            file.flush()?;
        }
        cancelled(cancel)
    })();
    if result.is_err() {
        // Never recursively remove a destination or unlink a competing file.
        for path in written {
            if super::runner::owned_path(output, &path).is_ok() {
                let _ = fs::remove_file(path);
            }
        }
        if create {
            let _ = fs::remove_dir(output);
        }
    }
    result
}
