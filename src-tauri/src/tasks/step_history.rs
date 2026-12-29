use super::{TaskRecord, TaskRun};
use crate::{
    pipeline::{
        brush_execution::BrushExecutionSnapshot, splat_budget::MemoryProtection,
        stage_control::StageOverrides, PipelineEngine, PipelineEvent, PipelineStage,
    },
    presets::{BrushTrainingProfile, PlannerResolutionPlan, ResolvedBrushTrainingPreset},
    project::ImageMatchingStrategy,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, num::NonZeroU32};

// A run can revisit stages for many materials. Keep a contiguous suffix so
// that dropping old starts never joins non-adjacent ranges of journal lines.
pub(super) const MAX_RUN_STEPS: usize = 1024;

/// The start is inclusive. The next start in the same run is exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RunStep {
    pub stage: PipelineStage,
    pub sequence: u64,
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    /// Last determinate stage percentage inside this journal range. The
    /// overall task estimate can stay high across a retry or a new stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_progress: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<StepParameters>,
}

impl RunStep {
    pub(super) fn includes_progress(&self, event: &PipelineEvent) -> bool {
        // An isolated cached 100% endpoint does not open a new range and
        // must not finish the prior Brush attempt either.
        self.sequence <= event.sequence
            && self.stage == event.stage
            && (self.stage != PipelineStage::TrainingSplats
                || self
                    .attempt
                    .zip(event.operation.as_ref())
                    .is_none_or(|(n, op)| op.attempt == 0 || op.attempt == n))
    }
}

/// Only positive numbers and a closed enum cross the desktop boundary. In
/// particular, never copy runtime.config, an operation source or an argv.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepParameters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub training_steps: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_resolution: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_splats: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refine_every: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_features: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching: Option<ImageMatchingStrategy>,
}

fn overrides(config: Option<&Value>) -> StageOverrides {
    config
        .and_then(|v| v.pointer("/inputs/stageControl/overrides"))
        .and_then(|v| StageOverrides::deserialize(v).ok())
        .filter(|v| v.validate().is_ok())
        .unwrap_or_default()
}

impl TaskRecord {
    /// Attribute only changes that reached a runner checkpoint. A request
    /// rejected before launch, an inherited setting and a transport name
    /// provide no evidence that this operator changed a training parameter.
    pub(super) fn observe_configuration(&mut self, configuration: Value) {
        let before = overrides(self.actual_configuration.as_ref());
        let after = overrides(Some(&configuration));
        let changes = StageOverrides {
            training_steps: after
                .training_steps
                .filter(|n| Some(*n) != before.training_steps),
            max_resolution: after
                .max_resolution
                .filter(|n| Some(*n) != before.max_resolution),
            max_splats: after.max_splats.filter(|n| Some(*n) != before.max_splats),
            ..Default::default()
        };
        if !changes.is_empty() {
            if let Some(run) = self
                .runs
                .last_mut()
                .filter(|r| Some(r.run_id) == self.run_id)
            {
                let saved = run.training_changes.get_or_insert_with(Default::default);
                saved.training_steps = changes.training_steps.or(saved.training_steps);
                saved.max_resolution = changes.max_resolution.or(saved.max_resolution);
                saved.max_splats = changes.max_splats.or(saved.max_splats);
            }
        }
        self.actual_configuration = Some(configuration);
    }

    pub(super) fn custom_training(&self) -> bool {
        let Some(actual) = self.actual_configuration.as_ref() else {
            return false;
        };
        let effective = overrides(Some(actual));
        if effective.training_steps.is_none()
            && effective.max_resolution.is_none()
            && effective.max_splats.is_none()
        {
            return false;
        }
        let agent_value = |field: fn(&StageOverrides) -> Option<u32>| {
            let value = field(&effective)?;
            let changed = self.runs.iter().rev().find_map(|run| {
                Some((field(run.training_changes.as_deref()?)?, run.agent_created))
            });
            match changed {
                Some((last, Some(true))) if last == value => Some(value),
                // Pre-existing registries cannot disambiguate mixed operators.
                None if !self.runs.is_empty()
                    && self.runs.iter().all(|r| r.agent_created == Some(true)) =>
                {
                    Some(value)
                }
                _ => None,
            }
        };
        // The original launch excludes an automatic OOM reduction. Compare
        // against this project's frozen profile, including panorama recipes.
        let training = &actual["brush_training"];
        let Some(recipe) = ["initialResolved", "resolved"]
            .into_iter()
            .find_map(|key| ResolvedBrushTrainingPreset::deserialize(&training[key]).ok())
        else {
            return false;
        };
        let steps = if recipe.panorama.is_some() {
            self.configuration
                .panorama_training
                .recipe(self.quality)
                .total_steps
        } else if recipe.profile == BrushTrainingProfile::Legacy {
            self.configuration
                .qualities
                .get(self.quality)
                .automatic_optimization_off
                .brush
                .total_steps
        } else {
            self.configuration
                .brush_profiles
                .get(recipe.profile)
                .total_steps
        };
        if agent_value(|v| v.training_steps)
            .is_some_and(|n| n as usize == recipe.preset.total_steps && n as usize != steps)
        {
            return true;
        }
        if agent_value(|v| v.max_resolution).is_some_and(|limit| {
            recipe.preset.max_resolution == limit
                && PlannerResolutionPlan::deserialize(&actual["resolution_plan"]).is_ok_and(
                    |plan| {
                        limit
                            < plan
                                .working_long_edge()
                                .min(plan.brush_initial_max_resolution)
                    },
                )
        }) {
            return true;
        }
        // A non-binding user ceiling is still recorded by the budget. It
        // changes the recipe only below both the measured and hardware caps.
        let Some(limit) = agent_value(|v| v.max_splats) else {
            return false;
        };
        let proof = &training["fineSplatBudget"]["current"]["protection"];
        recipe.preset.max_splats == Some(limit)
            && recipe
                .configured_max_splats
                .is_some_and(|measured| limit < measured)
            && MemoryProtection::deserialize(proof).is_ok_and(|p| {
                p.user_max_splats == Some(limit) && p.hardware_cap.is_none_or(|cap| limit < cap)
            })
    }

    /// Capture only a real process start. Preparation can have its own
    /// counters and the next continuation can replace the task checkpoint.
    pub(super) fn step_parameters(&self, event: &PipelineEvent) -> Option<StepParameters> {
        if event.operation.as_ref()?.attempt == 0 {
            return None;
        }
        let mut parameters = StepParameters::default();
        match (event.stage, event.engine?) {
            (PipelineStage::TrainingSplats, PipelineEngine::Brush) => {
                parameters.training_steps = NonZeroU32::new(event.total?.try_into().ok()?);
            }
            (PipelineStage::ExtractingFeatures, PipelineEngine::Colmap) => {
                let actual = self.actual_configuration.as_ref()?;
                let preset = self.configuration.qualities.get(self.quality);
                let limit = overrides(Some(actual)).max_features.unwrap_or_else(|| {
                    if actual["inputs"].is_object() || self.planner_enabled {
                        preset.automatic_optimization_on.sfm_max_features
                    } else {
                        preset.automatic_optimization_off.sfm_max_features
                    }
                });
                parameters.max_features = NonZeroU32::new(limit);
            }
            // Reshoots can use a dedicated cross-batch candidate matcher.
            (PipelineStage::Matching, PipelineEngine::Colmap) if self.task_kind != "reshoot" => {
                let actual = self.actual_configuration.as_ref()?;
                parameters.matching = overrides(Some(actual)).matching.or_else(|| {
                    if !actual["inputs"].is_object() {
                        return ImageMatchingStrategy::deserialize(
                            &actual["image_matching_strategy"],
                        )
                        .ok();
                    }
                    // A collection may combine different strategies and a
                    // separate cross-source search. Only label a single input.
                    let [item] = actual
                        .pointer("/inputs/request/items")?
                        .as_array()?
                        .as_slice()
                    else {
                        return None;
                    };
                    match item.pointer("/source/kind")?.as_str()? {
                        "video" => Some(ImageMatchingStrategy::Sequential),
                        "images" | "imageFolder" => {
                            ImageMatchingStrategy::deserialize(&item["imageMatchingStrategy"]).ok()
                        }
                        _ => None,
                    }
                });
            }
            _ => return None,
        }
        (parameters != StepParameters::default()).then_some(parameters)
    }
}

impl StepParameters {
    fn with_brush(self, execution: &BrushExecutionSnapshot) -> Option<Self> {
        let reported = |key: &str| execution.config.get(key)?.parse::<NonZeroU32>().ok();
        let preset = execution.configuration.map(|v| v.preset);
        let parameters = Self {
            // train_iters is the requested schedule. The runtime's total
            // can also include additional LOD refinement iterations.
            training_steps: reported("train_iters")
                .or_else(|| reported("total_iters"))
                .or(self.training_steps)
                .or_else(|| NonZeroU32::new(preset?.total_steps.try_into().ok()?)),
            max_resolution: reported("max_resolution")
                .or_else(|| NonZeroU32::new(preset?.max_resolution)),
            max_splats: reported("max_splats").or_else(|| NonZeroU32::new(preset?.max_splats?)),
            refine_every: reported("refine_every")
                .or_else(|| NonZeroU32::new(preset?.refine_every)),
            ..Self::default()
        };
        (parameters != Self::default()).then_some(parameters)
    }
}

impl TaskRun {
    /// Brush already persists launch settings and runtime evidence per
    /// process. Project them only for this run, including older registries.
    pub(super) fn desktop_steps(&self) -> VecDeque<RunStep> {
        let mut steps = self.step_history.clone();
        if self.brush_executions.is_empty() {
            return steps;
        }
        for step in steps
            .iter_mut()
            .filter(|s| s.stage == PipelineStage::TrainingSplats)
        {
            let Some(attempt) = step.attempt.filter(|n| *n > 0) else {
                continue;
            };
            let mut matches = self.brush_executions.iter().filter(|execution| {
                execution
                    .operation
                    .as_ref()
                    .is_some_and(|op| op.attempt == attempt)
            });
            if let (Some(execution), None) = (matches.next(), matches.next()) {
                step.parameters = step.parameters.unwrap_or_default().with_brush(execution);
            }
        }
        steps
    }

    /// Called only for accepted, non-terminal Stage events that indicate work.
    pub(super) fn observe_step(
        &mut self,
        event: &PipelineEvent,
        parameters: Option<StepParameters>,
    ) {
        // A legacy event without a journal sequence cannot delimit a range.
        if event.stage == PipelineStage::Created || event.sequence == 0 {
            return;
        }
        // Training preparation may launch its own COLMAP process. Its counter
        // is independent of Brush's, even though both report TrainingSplats.
        let attempt = event
            .operation
            .as_ref()
            .map(|op| op.attempt)
            .filter(|&n| n > 0)
            .filter(|_| {
                event.stage != PipelineStage::TrainingSplats
                    || event.substage.as_deref().is_none_or(|s| s == "training")
            });
        if let Some(step) = self
            .step_history
            .back_mut()
            .filter(|s| s.stage == event.stage)
        {
            // Preparation and the first process share the original start.
            // New operations (including independent groups of images) can
            // report the same attempt. Only a higher attempt starts a retry.
            match (step.attempt, attempt) {
                (Some(previous), Some(next)) if next > previous => {}
                _ => {
                    step.attempt = step.attempt.or(attempt);
                    step.parameters = step.parameters.or(parameters);
                    return;
                }
            }
        }
        if self.step_history.len() == MAX_RUN_STEPS {
            self.step_history.pop_front();
        }
        self.step_history.push_back(RunStep {
            stage: event.stage,
            sequence: event.sequence,
            timestamp: event.timestamp,
            attempt,
            stage_progress: None,
            parameters,
        });
    }
}
