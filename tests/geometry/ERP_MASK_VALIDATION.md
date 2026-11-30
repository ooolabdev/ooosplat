# ERP depth calibration and COLMAP photo masks

Windows validation on 2026-11-30. The source projects and published PLYs were
read-only. Outputs were written to separate test directories. No MoGe inference
or Brush training was rerun.

## ERP replay

The reconstruction contained 86 registered spherical images and 16,799 sparse
points. The training model contained 516 pinhole faces. Those faces deliberately
have no spherical 2D observations, so using their own tracks previously produced
zero reliable depth scales. Using only the 3D points observed by each parent
and projecting into its actual face camera gave **423 reliable faces across 86
source poses**, using the same depth PNGs and the unchanged 0.4 confidence cutoff.

The original unfiltered PLY contained **425,809** Gaussians. Counts below are
candidate removals, not verified visual defects. One vote is a manual preview
choice; automatic publication uses the saved minimum of two.

| View policy | 1 vote (manual) | 2 votes (default) | 3 votes |
| --- | ---: | ---: | ---: |
| Original project's all-view policy | 5,020 | 3,491 | 3,098 |
| Current bounded-64 policy | 5,027 | 3,094 | 2,706 |

For the all-view replay the Windows Vulkan worker (RTX 3060 Ti) and CPU
reference produced byte-identical vote files, SHA-256
`f1acce9d5f2e74e71fe49531447112502ccad1ec96d22f1682dcc9be209c4e25`.
In the 92° overlap, only the interior of the owning cube face can add a positive
vote; surface/conflict vetoes remain active in all faces. A GPU fixture also
compares free-space maps with the CPU implementation. An older worker without
parent-aware voting falls back to the reference implementation for these jobs.

## Ordinary room photos

All 311 JPEGs used the fast photo recipe. New preparation produced **zero mask
files**; both training and SfM copies matched the source bytes. All 311 SfM
images also matched the earlier run's working files in source order. Replaying
the recorded feature extraction, sequence matching and Mapper arguments with
isolated outputs and without `--ImageReader.mask_path` registered **311/311**
images (65,122 sparse points; earlier masked run: 311/311 and 65,003 points).
One run took 2.80 s for photo preparation, 13.94 s for feature extraction,
191.72 s for matching and 134.33 s for Mapper. These are separate stage
measurements, not an end-to-end speed guarantee.

Real Alpha, including an entirely opaque Alpha channel, and existing bound
masks are not discarded. Only a masked feature group receives opaque padding.
Older saved photo preparation policies keep their original behavior.

## Scope

Rust regression tests cover parent tracks, projection, mixed ordinary views,
overlap, cache identity and mask-group boundaries. Opt-in real-data tests are
`real_room_no_placeholder_masks` and `real_erp_anchor_and_vote_replay`. For
the native comparison use `prepare_native_geometry_benchmark` with
`OOOSPLAT_GEOMETRY_BENCHMARK_ERP_VOTES_ONLY=1` and `native_project_parity`.
Desktop recipe tests use mock generation engines and do not measure quality.
No claim is made about PSNR, visual false positives or native GPU parity on
macOS/Linux from these runs.

The final Windows run passed all seven targeted native-window recipe tests,
including mixed masked and unmasked feature groups. The full Rust workspace
suite, frontend suite, production frontend build, formatting and Clippy also
passed.
