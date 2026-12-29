# Working in a desktop project

Read the current schema before forming a command (for example `sfm features --schema` or `task resume --schema`). Pass each user path as one literal argument. Use stable absolute input paths and new output destinations. A schema query or dry run does not authorize execution.

## Choosing a project

- On takeover or reconnection, check the user's target against the task or artifact receipts. Use `project list` and pass the relevant `projects[].id` to `project inspect <id>`. Never infer ownership from the open window, a name, a directory alone or the most recent run. If the target is ambiguous, ask which project to use before writing.
- For the same originals, prefer continuing the existing task or running a step in its project, including work started manually. Sampling more frames from the same video, changing masks or settings, retraining and exporting do not introduce new source media. A fresh `generate` creates a separate project; if that is the only way to do the requested work, explain this before proceeding.
- For new photos or videos, normally start a new project. For a reshoot, pass only the additions to `generate` with `--source-project <original-id>` and the confirmed options. The original is the reference, not the destination. Use the returned new project ID for follow-up work. Do not treat extra samples from the original video as a reshoot.

## Inputs and choices

- Use `generate --inspect` to identify photos, ordinary video, 2:1 panoramas, dual-lens INSV and input groups. Respect detected projections, paired originals, original frame numbers and time stamps. Do not force a perspective interpretation of a panorama.
- Preserve user alpha and external masks. Background means keep a subject; foreground means exclude an obstruction, not remove the entire background. For people and shadows do not assume every dark region is a shadow. Check required models before requesting AI. Never auto-download missing weights. See [review](review.md) for corrections.
- Confirm small sets, image order, projection, reshoot condition, camera relation and GPU choices with the user when needed.
- For a new full run use `generate`, with `--input-manifest` for grouped materials. Use `--stop-after` only for an explicitly requested checkpoint. Respect the user's quality target, hardware limits and maximum retry budget.

## Individual steps

- For subsequent steps, use the receipt's `projectId` and the completed result's `result.artifactId`.
- Run only the requested step. For source media, `extract` (alias `process`), `mask`, `sfm` and `sfm features` take either `--project-id <uuid>` or `--new-project <name>`, never both. When the user wants a separate empty project, use `project create --name <name>` and pass its returned `projectId` to the step. Preflight checks ownership too. `--dry-run` never creates a project.
- `sfm match`, `sfm map`, `geometry` and `train` require a registered upstream result. For all `sfm` stages, `geometry` and `train`, prefer `--from-artifact <id>` to reuse a verified result. It inherits the upstream project. An explicit `--project-id` must match. A path passed with `--input` always requires explicit project selection, and a registered output must stay in its original project. Never combine `--from-artifact` with `--input` or `--new-project`. Legacy receipts without a project are read-only.
- Check `artifact list --project-id <uuid>` and `artifact inspect <id>` before using a result. The `--task-id` filter is reserved for reconstruction candidates of a paused full task and cannot be combined with `--project-id`. Adopting a different feature result can invalidate dependent matches and reconstructions. Adjust training steps, resolution and point limits only at supported boundaries. Do not retry an exhausted memory fallback.
- A standalone `train` produces a candidate. It leaves the project's current model unchanged. Only when authorized to make that specific result current, use `artifact adopt <id> --revision <revision>` with its inspected revision, then verify the project again. A request to train or compare candidates alone does not authorize adoption.

## Execute and recover

1. Use `--request-id` with one stable unique value per supported compute submission. Prefer `--no-wait` for long calculations. Keep the project ID distinct from the operation, task and run IDs. Poll `task status <operationId>` for an individual step or `task status <taskId>` for a full task. Check the returned project ID before continuing and send heartbeats during long waits. Do not echo channel secrets or unrelated tasks.
2. If disconnected, first read control and the original receipt/status. Reconnect only under active authorization. Resolve an uncertain submission with its unchanged ID and arguments, never a new training request. On busy, stale revision, retry exhaustion or missing evidence stop and report. Never reset retry limits. After a restart do not automatically resume paused work.
3. Continue an ordinary waiting run with `task resume <taskId> --run-id <runId>`. A new run invalidates the old ID. Agent review waits instead require the review protocol. For supported ordinary photos compare `artifact list --task-id <taskId>`, `artifact inspect <id> --task-id <taskId>`, and a new candidate made with `artifact create`. Compare registered views, omissions, coverage and camera positions. Adopt only the chosen candidate with its current revision; re-inspect after changes. Never edit internal project files.
4. Confirm the current model in the completed project before `export --project-id <id> --format <format>` or `render --project-id <id>` with the requested camera options. Do not approve a coordinate change without permission. Reopen and verify the requested output against the same project and model. Compare counts and actual views when needed. Do not report delivery based only on an exit code. Report the verified location or explain why verification is incomplete.
