//! A failed dual-camera reconstruction can retry with the prepared panorama.
//! Finish the change of representation before the database recovery barrier.
use super::*;
use stage_control::review;

pub(in crate::pipeline::runner) async fn panorama_fallback(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    inputs: &InputCheckpoint,
    run: Option<Uuid>,
    cancel: &CancellationToken,
) -> Result<Box<PipelineStateFile>> {
    check(cancel)?;
    let mut next = Box::new(state.clone());
    next.inputs = Some(inputs.clone());
    // Neither the failed mapper nor its two-camera database is an input to
    // this check. Verify the original preparation before changing its key.
    next.features_complete = false;
    next.matching_complete = false;
    next.actual_transparency = None;
    let reviewed = stage_control::review_enabled(&next) && review::has_ai(inputs, false);
    if review::has_supplemental(&next) || review::needs_masks(&next)? {
        return Err(invalid());
    }
    recapture(paths, &mut next, true, cancel).await?;

    let checkpoint = next.inputs.as_mut().ok_or_else(invalid)?;
    checkpoint.insv_rig.take().ok_or_else(invalid)?;
    for source in &mut checkpoint.sources {
        source.camera_ids.clear();
        source.camera_assignment = None;
    }
    if reviewed {
        let owner = paths.clone();
        let token = cancel.clone();
        next = blocking(move || {
            let inputs = next.inputs.as_mut().ok_or_else(invalid)?;
            let [source] = inputs.sources.as_mut_slice() else {
                return Err(invalid());
            };
            let set = source.mask_preparation.as_deref_mut().ok_or_else(invalid)?;
            for (name, view) in &mut set.views {
                // Both initial preparation and eye corrections write the
                // principal-eye composite to the active lossless generation.
                // Its RGB, alpha and strict foreground are authoritative.
                let pixels = prepared_pixels(&owner, name, view, &token)?;
                let receipt = view.review.as_deref_mut().ok_or_else(invalid)?;
                // Both eyes share the independently frozen custom limits in
                // these same stabilized coordinates. Keep them and the edit
                // history, never infer a restore limit from the composite.
                receipt.measure(&pixels, &token)?;
                // Bridge also uses the presence of lens selections to choose
                // how to prepare additions. Move the whole set together.
                let lenses = view.lens_masks.take().ok_or_else(invalid)?;
                if lenses.background.is_some() != receipt.background.is_some()
                    || lenses.foreground.is_some() != receipt.foreground.is_some()
                {
                    return Err(invalid());
                }
            }
            Ok(next)
        })
        .await?;
    }

    ArtifactRecorder::default()
        .record(paths, &mut next, run, cancel)
        .await?;
    if reviewed {
        // Reject a broken limit, edit history or frame mapping before writing
        // a checkpoint that cannot be reviewed. The ordinary masks boundary
        // must still stop for a new approval, even in the same invocation.
        let owner = paths.clone();
        let token = cancel.clone();
        next = blocking(move || {
            Index::load(&owner, &next, &next, false, &token)?;
            if !review::needs_masks(&next)? {
                return Err(invalid());
            }
            Ok(next)
        })
        .await?;
    }
    check(cancel)?;
    Ok(next)
}
