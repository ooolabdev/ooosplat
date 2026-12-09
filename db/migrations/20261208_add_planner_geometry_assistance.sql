BEGIN;

-- Reference schema upgrade for existing deployments of the original SQL.
-- The deployed WebScene service uses its corresponding 006 migration.
ALTER TABLE ooosplat_planner_evaluations
    ADD COLUMN IF NOT EXISTS geometry_assistance JSONB,
    ALTER COLUMN input_type DROP NOT NULL,
    DROP CONSTRAINT IF EXISTS planner_eval_geometry_assistance,
    ADD CONSTRAINT planner_eval_geometry_assistance CHECK (
        geometry_assistance IS NULL OR (
            jsonb_typeof(geometry_assistance) = 'object'
            AND octet_length(geometry_assistance::text) <= 2048
        )
    ),
    DROP CONSTRAINT IF EXISTS planner_eval_input_type,
    ADD CONSTRAINT planner_eval_input_type CHECK (
        input_type IS NULL OR input_type IN ('video', 'images', 'mixed')
    ),
    DROP CONSTRAINT IF EXISTS planner_eval_error_code,
    ADD CONSTRAINT planner_eval_error_code CHECK (
        error_code IS NULL OR error_code IN (
            'engine_unavailable', 'invalid_input', 'ffprobe_failed', 'ffmpeg_failed',
            'colmap_feature_failed', 'colmap_matching_failed', 'colmap_mapper_failed',
            'low_registered_images', 'brush_failed', 'brush_out_of_memory',
            'brush_device_lost', 'disk_space_low', 'io_failed',
            'moge_inference_failed', 'geometry_compute_failed', 'unknown'
        )
    );

COMMIT;
