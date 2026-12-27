//! Transfer only observed, depth-consistent tracks, never another face's scale.
use super::core::{dot, norm, sub, FREE_AGREEMENT, FREE_BACK_PROJECTION, SMOOTHNESS};
use super::*;

fn reprojects(view: &View, point: V3, xy: [f64; 2]) -> bool {
    let [x, y, z] = view.camera_point(point);
    let c = view.camera;
    z > 0.
        && (c.fx * x / z + c.cx - xy[0]).hypot(c.fy * y / z + c.cy - xy[1]) <= FREE_BACK_PROJECTION
}

impl Raster<'_> {
    fn smooth(&self, s: &Sample) -> bool {
        let p = self.pixel(s.xy);
        core::neighborhood(&self.depth, p.map(f64::from)).is_some_and(|(lo, hi)| {
            lo > 0 && hi < u16::MAX && f64::from(hi) <= SMOOTHNESS * f64::from(lo)
        })
    }

    pub(super) fn trusted(&self, s: &Sample, scale: f64) -> bool {
        self.smooth(s)
            && (scale / s.ratio() - 1.).abs() <= FREE_AGREEMENT
            && reprojects(self.view, s.world, s.xy)
    }
}

// Only the frontmost projected surface may be considered for a small patch.
// Multiple faces of one frame and repeated observations of the same point
// cannot increase its weight. The original target tracks are never borrowed.
struct Witness {
    sample: Sample,
    source: usize,
    confirmed: bool,
}

// Called only after the original fit has admitted both spatial folds.
fn scales(samples: &[Sample]) -> [f64; 2] {
    [0, 1].map(|fold| {
        median(
            samples
                .iter()
                .filter(|s| s.fold() == fold)
                .map(|s| s.ratio())
                .collect(),
        )
    })
}

impl Scene<'_> {
    fn neighbors(
        &self,
        target: usize,
        faces: &BTreeMap<usize, Face>,
        strong: &[(u32, usize)],
    ) -> Vec<usize> {
        let group = faces[&target].group;
        let pos = strong.partition_point(|&(g, _)| g < group);
        let view = &self.views[target];
        // Bound both pose screening and the number of projected tracks.
        let mut nearby = strong[pos.saturating_sub(128)..(pos + 128).min(strong.len())]
            .iter()
            .filter_map(|&(g, i)| {
                if g == group {
                    return None;
                }
                let other = &self.views[i];
                let facing = dot(view.rotation[2], other.rotation[2]);
                let baseline = norm(sub(view.center, other.center)) / faces[&i].range;
                (facing > 0. && baseline > 0. && baseline < 1.)
                    .then_some((baseline + 1. - facing, i))
            })
            .collect::<Vec<_>>();
        nearby.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        nearby.into_iter().take(24).map(|(_, i)| i).collect()
    }

    fn transfer(
        &self,
        raster: &Raster<'_>,
        own: &[Sample],
        faces: &BTreeMap<usize, Face>,
        neighbors: &[usize],
    ) -> Result<Vec<Sample>> {
        // Do not select a fold's additional samples using its held-out fold.
        let local = scales(own);
        let known: HashSet<_> = own.iter().map(|s| s.world.map(f64::to_bits)).collect();
        let occupied: HashSet<_> = own.iter().map(|s| s.cell()).collect();
        let (near, far) = core::free_cosines();
        let independent = core::independent_cosine();
        let mut pixels = BTreeMap::<[u32; 2], Witness>::new();
        for &i in neighbors {
            cancelled(self.cancel)?;
            let source = &self.views[i];
            for &world in &faces[&i].references {
                let Some(s) = raster.sample(world, None) else {
                    continue;
                };
                if occupied.contains(&s.cell()) || known.contains(&world.map(f64::to_bits)) {
                    continue;
                }
                let cell = pixels.entry(s.cell()).or_insert(Witness {
                    sample: s,
                    source: i,
                    confirmed: false,
                });
                if s.z < cell.sample.z {
                    *cell = Witness {
                        sample: s,
                        source: i,
                        confirmed: false,
                    };
                }
                if cell.confirmed
                    || cell.sample.world != world
                    || faces[&cell.source].group == faces[&i].group
                {
                    continue;
                }
                let a = &self.views[cell.source];
                let ray = sub(world, raster.view.center);
                let ra = sub(world, a.center);
                let rb = sub(world, source.center);
                if !core::independent_pair(ra, rb, independent) || !raster.smooth(&s) {
                    continue;
                }
                let k = local[s.fold()] / s.ratio();
                if (k - 1.).abs() > FREE_AGREEMENT {
                    continue;
                }
                let predicted = std::array::from_fn(|j| raster.view.center[j] + k * ray[j]);
                // The target measurement must return to both supporting images,
                // with useful parallax. Occlusion and a locally wrong depth are
                // both reasons to discard this candidate.
                cell.confirmed = [(a, ra), (source, rb)].into_iter().all(|(v, r)| {
                    let cos = dot(ray, r) / (norm(ray) * norm(r));
                    let [x, y, z] = v.camera_point(world);
                    let c = v.camera;
                    cos < near
                        && cos > far
                        && reprojects(v, predicted, [c.fx * x / z + c.cx, c.fy * y / z + c.cy])
                });
            }
        }
        // Several training-camera patches may map to one downsampled depth pixel.
        let mut used: HashSet<_> = own.iter().map(|s| raster.pixel(s.xy)).collect();
        let mut extra = pixels
            .into_values()
            .filter(|w| w.confirmed && used.insert(raster.pixel(w.sample.xy)))
            .map(|w| w.sample)
            .collect::<Vec<_>>();
        // Even many nearby cameras cannot outvote the target's measurements.
        if extra.len() > own.len() {
            extra = (0..own.len())
                .map(|i| extra[i * extra.len() / own.len()])
                .collect();
        }
        Ok(extra)
    }

    pub(super) fn complete(
        &self,
        faces: &BTreeMap<usize, Face>,
        output: &mut BTreeMap<String, Calibration>,
    ) -> Result<()> {
        let mut strong = faces
            .iter()
            .filter(|(_, f)| !f.references.is_empty())
            .map(|(&i, f)| (f.group, i))
            .collect::<Vec<_>>();
        strong.sort_unstable();
        if strong.len() < 2 {
            return Ok(());
        }
        for (&i, face) in faces {
            cancelled(self.cancel)?;
            let local = face.first;
            // Both checkerboard folds must already be measurable locally.
            // No rescue for tiny support, degenerate layouts or a bad fit.
            let Some(local_error) = local.check_error else {
                continue;
            };
            if local.confidence >= RELIABLE_CONFIDENCE
                || local.coverage == 0.
                || local_error > core::FREE_CONFLICT
            {
                continue;
            }
            let neighbors = self.neighbors(i, faces, &strong);
            if neighbors.len() < 2 {
                continue;
            }
            let raster = self.raster(i)?;
            let mut samples = self.measured(i, &raster)?;
            if raster.score(&samples, local.erp_parent) != local {
                return Err(invalid("Panorama calibration inputs changed"));
            }
            let measured = samples.len();
            let extra = self.transfer(&raster, &samples, faces, &neighbors)?;
            if [0, 1]
                .iter()
                .any(|&i| extra.iter().filter(|s| s.fold() == i).count() < 8)
            {
                continue;
            }
            samples.extend(extra);
            let mut updated = raster.score(&samples, local.erp_parent);
            // Recheck only the original target observations against the other
            // fold of the proposed fit. Consensus cannot dilute local error.
            let med = scales(&samples);
            let check = median(
                samples[..measured]
                    .iter()
                    .map(|s| (med[1 - s.fold()] / s.ratio() - 1.).abs())
                    .collect(),
            );
            let Some(combined_error) = updated.check_error else {
                continue;
            };
            let error = check.max(local_error).max(combined_error);
            updated.check_error = Some(error);
            updated.confidence = confidence(updated.points, updated.coverage, error);
            if updated.confidence >= RELIABLE_CONFIDENCE
                && (updated.scale / local.scale - 1.).abs() <= FREE_AGREEMENT
            {
                output.insert(raster.view.key(), updated);
            }
        }
        Ok(())
    }
}
