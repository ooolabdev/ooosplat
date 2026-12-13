//! Evidence for a *direct* COLMAP output check. The caller owns the receipt
//! until it accepts or rejects that output. No filesystem or last-call lookup.
use super::logs::FrozenLog;
use crate::{
    error::{Result, SplatError},
    pipeline::{event::PipelineOperation, PipelineEngine},
    process::ProcessTermination,
};
use std::{cell::RefCell, future::Future};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    FeatureExtraction,
    FeatureDatabase,
    Matching,
    MatchingDatabase,
    MapperInitialization,
    MapperExecution,
    SubmodelCheck,
    ModelAdoption,
    Unknown,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Self::FeatureExtraction => "feature_extraction",
            Self::FeatureDatabase => "feature_database",
            Self::Matching => "matching",
            Self::MatchingDatabase => "matching_database",
            Self::MapperInitialization => "mapper_initialization",
            Self::MapperExecution => "mapper_execution",
            Self::SubmodelCheck => "submodel_check",
            Self::ModelAdoption => "model_adoption",
            Self::Unknown => "unknown",
        }
    }

    fn command(operation: &str) -> Self {
        match operation {
            "feature_extractor" => Self::FeatureExtraction,
            "mapper" | "pose_prior_mapper" => Self::MapperExecution,
            "matches_importer"
            | "exhaustive_matcher"
            | "sequential_matcher"
            | "spatial_matcher"
            | "vocab_tree_matcher"
            | "vocab_tree_retriever" => Self::Matching,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug)]
struct Invocation {
    run: Uuid,
    operation: PipelineOperation,
    process_id: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Output {
    invocation: Option<Invocation>,
    pub log: Option<FrozenLog>,
    pub exit_code: Option<i32>,
    pub counts: Option<(u64, u64)>,
    pub no_model: bool,
}

struct Pending {
    expected: Step,
    watching: bool,
    rejection: Option<Step>,
    output: Output,
}

// Scoped only around calls whose products will actually be checked. Started
// and LogClosed are synchronous observer callbacks in the process future.
// A callback outside that future cannot access the receipt.
tokio::task_local! { static PENDING: RefCell<Pending>; }

pub(crate) async fn observe<T>(
    step: Step,
    call: impl Future<Output = Result<T>>,
) -> (Result<T>, Option<Step>, Output) {
    let pending = Pending {
        expected: if step == Step::MapperInitialization {
            Step::MapperExecution
        } else {
            step
        },
        watching: false,
        rejection: None,
        output: Output::default(),
    };
    PENDING
        .scope(RefCell::new(pending), async {
            let result = call.await;
            PENDING.with(|slot| {
                let mut pending = slot.borrow_mut();
                (
                    result,
                    pending.rejection,
                    std::mem::take(&mut pending.output),
                )
            })
        })
        .await
}

/// Every native retry, including a Ceres fallback, starts from no evidence.
pub(crate) fn invoking(command: &str) {
    let _ = PENDING.try_with(|slot| {
        let mut pending = slot.borrow_mut();
        pending.output = Output::default();
        pending.rejection = None;
        pending.watching =
            Step::command(command) == pending.expected && command != "vocab_tree_retriever";
    });
}

pub(crate) fn started(run: Uuid, operation: &PipelineOperation, process_id: u32) {
    let _ = PENDING.try_with(|slot| {
        let mut pending = slot.borrow_mut();
        if pending.watching {
            pending.output = Output {
                invocation: Some(Invocation {
                    run,
                    operation: operation.clone(),
                    process_id,
                }),
                ..Default::default()
            };
        }
    });
}

/// The actual successful status is useful even if the log could not be sealed.
pub(crate) fn succeeded(termination: &ProcessTermination) {
    let _ = PENDING.try_with(|slot| {
        let mut pending = slot.borrow_mut();
        let output = &mut pending.output;
        if output.invocation.is_some() {
            if termination.exit_code != output.exit_code || termination.signal.is_some() {
                output.log = None;
            }
            output.exit_code = termination.exit_code;
        }
    });
}

pub(crate) fn seal(
    run: Uuid,
    operation: &PipelineOperation,
    process_id: u32,
    termination: &ProcessTermination,
    tail: impl FnOnce() -> Option<FrozenLog>,
) {
    let _ = PENDING.try_with(|slot| {
        let mut pending = slot.borrow_mut();
        let output = &mut pending.output;
        if output.matches(run, operation)
            && output
                .invocation
                .as_ref()
                .is_some_and(|i| i.process_id == process_id)
            && termination.exit_code == Some(0)
            && termination.signal.is_none()
        {
            output.exit_code = termination.exit_code;
            output.log = tail();
        }
    });
}

/// An initialization check can reject a successful invocation before the
/// outer selector runs. Never attribute an aggregate decision to a later seed.
pub(crate) fn rejected(step: Step) {
    let _ = PENDING.try_with(|slot| slot.borrow_mut().rejection = Some(step));
}

pub(crate) fn detach() {
    let _ = PENDING.try_with(|slot| slot.borrow_mut().output = Output::default());
}

impl Output {
    pub fn matches(&self, run: Uuid, operation: &PipelineOperation) -> bool {
        self.invocation.as_ref().is_some_and(|i| {
            i.run == run
                && i.operation.id == operation.id
                && i.operation.attempt == operation.attempt
                && i.operation.source_id == operation.source_id
        })
    }

    /// Only the ordinary mapper's explicit stage transition hands its receipt
    /// to a different operation. Even an adjacent process is not a validator.
    pub fn handoff(&mut self, run: Uuid, validation: PipelineOperation) {
        if let Some(i) = &mut self.invocation {
            if i.run == run
                && validation.attempt == 0
                && i.operation.id.checked_add(1) == Some(validation.id)
                && i.operation.source_id == validation.source_id
            {
                i.operation = validation;
                return;
            }
        }
        *self = Self::default();
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Summary {
    step: Step,
    outcome: &'static str,
    exit_code: Option<i32>,
    counts: Option<(u64, u64)>,
}

impl Summary {
    pub fn validation(step: Step, error: &SplatError, output: &Output) -> Self {
        let outcome = if error.io_error().is_some() {
            "io_error"
        } else if output.no_model {
            "no_usable_model"
        } else if matches!(
            step,
            Step::MapperExecution | Step::FeatureExtraction | Step::Matching | Step::Unknown
        ) {
            "unknown"
        } else {
            "validation_rejected"
        };
        Self {
            step,
            outcome,
            exit_code: output.exit_code,
            counts: output.counts,
        }
    }

    pub fn failure(error: &SplatError) -> Option<Self> {
        match error {
            SplatError::EngineProcess(f) if f.engine == PipelineEngine::Colmap => {
                let step = Step::command(&f.operation);
                (step != Step::Unknown).then(|| Self {
                    step,
                    outcome: if f.is_mapper_geometry_failure() {
                        "geometry_failure"
                    } else {
                        "process_failure"
                    },
                    exit_code: f.termination.exit_code,
                    counts: None,
                })
            }
            SplatError::Diagnostic { source, .. }
            | SplatError::MapperInitializationEvidence { source, .. } => Self::failure(source),
            _ => None,
        }
    }

    pub fn detail(&self) -> String {
        let number = |n: Option<u64>| n.map_or_else(|| "unknown".into(), |v| v.to_string());
        format!(
            "COLMAP step={} outcome={} exit_code={} registered_images={} points_3d={}",
            self.step.name(),
            self.outcome,
            self.exit_code
                .map_or_else(|| "unknown".into(), |v| v.to_string()),
            number(self.counts.map(|c| c.0)),
            number(self.counts.map(|c| c.1)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wrong_run_operation_source_attempt_or_pid_cannot_seal_a_success() {
        let run = Uuid::new_v4();
        let op = PipelineOperation {
            id: 7,
            source_id: Some("first".into()),
            attempt: 2,
        };
        let status = ProcessTermination {
            exit_code: Some(0),
            ..Default::default()
        };
        let (_, _, output) = observe(Step::Matching, async {
            invoking("matches_importer");
            started(run, &op, 31);
            for (owner, operation, process) in [
                (Uuid::new_v4(), op.clone(), 31),
                (
                    run,
                    PipelineOperation {
                        id: 8,
                        ..op.clone()
                    },
                    31,
                ),
                (
                    run,
                    PipelineOperation {
                        attempt: 3,
                        ..op.clone()
                    },
                    31,
                ),
                (
                    run,
                    PipelineOperation {
                        source_id: None,
                        ..op.clone()
                    },
                    31,
                ),
                (run, op.clone(), 32),
            ] {
                seal(owner, &operation, process, &status, || {
                    panic!("foreign range read")
                });
            }
            succeeded(&status);
            Ok(())
        })
        .await;
        assert_eq!(output.exit_code, Some(0));
        assert!(output.log.is_none());
        seal(run, &op, 31, &status, || panic!("scope already ended"));
    }
}
