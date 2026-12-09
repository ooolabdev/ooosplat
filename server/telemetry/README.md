# Planner evaluation backend integration

The desktop client posts `planner_evaluation` to the existing
`/api/telemetry/event` endpoint. Deploy the database migration before releasing a
client that contains this event.

Backend integration order:

1. Apply `db/migrations/20260928_create_ooosplat_planner_evaluations.sql` if
   the base table is not already installed, then
   `db/migrations/20261208_add_planner_geometry_assistance.sql`.
2. Add `plannerEvaluationEnvelopeSchema` to the endpoint's existing Zod
   `discriminatedUnion("event", ...)`.
3. For this event only, call `toPlannerEvaluationRow` and insert the returned
   fixed-column row into `ooosplat_planner_evaluations` with
   `ON CONFLICT (run_hash) DO NOTHING`.
4. Keep all other event variants on the existing validation and table path;
   extend their existing input-type and error-code vocabularies with `mixed`,
   `moge_inference_failed`, and `geometry_compute_failed` where applicable.

The endpoint must use the same server-side HMAC secret and install-hash helper as
the current telemetry service. The raw `installId` and `runId` are request-only
values and must never be logged or persisted. The optional
`properties.geometryAssistance` extension is a versioned, bounded projection of
the current run. Its unknown keys are stripped recursively, missing or invalid
members normalize to null, and an unsupported version is ignored without
discarding a valid terminal event. Its normalized size is capped at 2 KiB.
The existing strict schema elsewhere is unchanged. Cached-only work has no
new backend or elapsed time; old clients leave the extension null. A completed
RGB fallback remains a completed generation, not a failure.

Multi-source tasks now produce terminal evaluations too. The scalar frame plan
is null when it cannot describe a single verified source; do not interpret null
as zero. Mixed image/video tasks report `mixed`, and an unidentifiable input
type may be null. Compare historical success rates using compatible sample
cohorts. Deploy the compatible receiver and migration before distributing clients
that emit the expanded vocabulary.

The files in this directory are backend integration sources. They are not part of
the desktop TypeScript build because the production endpoint is deployed from a
separate service.
