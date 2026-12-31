use super::*;
use crate::tasks::review::{Decision, ReviewPlan};

#[derive(Debug, clap::Args)]
pub(super) struct Options {
    /// Explicitly request autonomous review against this deliverable.
    #[arg(long, conflicts_with = "source_project")]
    review_goal: Option<String>,
    /// Maximum corrections or retries per checkpoint (default 2).
    #[arg(long, requires = "review_goal", value_parser = clap::value_parser!(u8).range(0..=5))]
    review_retries: Option<u8>,
    /// Deadline per pending review (default 30 minutes).
    #[arg(long, requires = "review_goal", value_parser = clap::value_parser!(u32).range(1..=1440))]
    review_timeout_minutes: Option<u32>,
    /// Requested final export format; does not itself authorize export.
    #[arg(long, requires = "review_goal", value_parser=["ply","compressed-ply","sog","spz"])]
    review_output: Option<String>,
}

impl Options {
    pub(super) fn plan(&self) -> Result<Option<ReviewPlan>> {
        self.review_goal
            .as_ref()
            .map(|goal| {
                let plan = ReviewPlan {
                    goal: goal.trim().to_string(),
                    max_retries: self.review_retries.unwrap_or(2),
                    timeout_minutes: self.review_timeout_minutes.unwrap_or(30),
                    output: self.review_output.clone().unwrap_or_else(|| "ply".into()),
                };
                plan.validate()
                    .map_err(|_| SplatError::Process("INVALID_ARGUMENT".into()))?;
                Ok(plan)
            })
            .transpose()
    }
}

#[derive(Debug, Subcommand)]
pub(super) enum ReviewAction {
    /// Inspect bound evidence without approving it. Crop uses full-size pixels.
    Inspect {
        /// Task UUID with a pending Agent review.
        id: Uuid,
        /// Current waiting run UUID from task status.
        #[arg(long)]
        run_id: Uuid,
        /// Zero-based starting view for mask evidence.
        #[arg(long)]
        offset: Option<u32>,
        /// Maximum mask views to return in this page (1–32).
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..=32))]
        limit: Option<u32>,
        /// Exact view name from the mask evidence; use to inspect one view or request a crop.
        #[arg(long)]
        view: Option<String>,
        /// Crop x,y,width,height in full-resolution pixels for the named view.
        #[arg(long, requires="view", value_delimiter=',', num_args=1..=4)]
        crop: Vec<u32>,
    },
    /// Decide one reviewed run. This never grants control or upload permission.
    Decide {
        /// Task UUID for the review being decided.
        id: Uuid,
        /// Waiting run UUID bound to the evidence. Read task status again after continuing.
        #[arg(long)]
        run_id: Uuid,
        /// Evidence token from review inspect. Inspect again after changing input, version, run or session.
        #[arg(long)]
        evidence: String,
        /// Approve the inspected result, correct masks, retry with supported settings or reject.
        #[arg(long,value_parser=["approve","correct","retry","reject"])]
        decision: String,
        /// Nonempty review rationale (up to 1024 characters); do not include credentials.
        #[arg(long)]
        reason: String,
        /// Attest that the required images were actually reviewed. Never set this on the user’s behalf without review.
        #[arg(long)]
        visual: bool,
        /// One local mask patch as a JSON object.
        #[arg(long)]
        patch: Option<String>,
        #[command(flatten)]
        tweaks: Tweaks,
    },
}

pub(super) async fn command(
    service: &TaskService,
    auth: &Authority,
    action: ReviewAction,
    engines: crate::engines::EnginePaths,
    telemetry: TelemetryService,
) -> ServiceResult<Value> {
    let caller = service.as_actor("cli", auth.clone());
    match action {
        ReviewAction::Inspect {
            id,
            run_id,
            offset,
            limit,
            view,
            crop,
        } => {
            let mut opts = json!({"offset":offset,"limit":limit,"view":view});
            opts.as_object_mut().unwrap().retain(|_, v| !v.is_null());
            match crop.as_slice() {
                [] => {}
                [x, y, width, height] => {
                    opts["crop"] = json!({"x":x,"y":y,"width":width,"height":height})
                }
                _ => return Err(invalid("--crop requires x,y,width,height")),
            }
            caller.review_inspect(id, run_id, opts).await
        }
        ReviewAction::Decide {
            id,
            run_id,
            evidence,
            decision,
            reason,
            visual,
            patch,
            tweaks,
        } => {
            let patch = patch
                .map(|v| serde_json::from_str(&v))
                .transpose()
                .map_err(|_| invalid("Invalid review patch"))?;
            let decision = Decision {
                evidence,
                decision,
                reason,
                visual,
                patch,
                overrides: tweaks.resolve()?,
            };
            caller
                .review_decide(id, run_id, decision, engines, Some(telemetry))
                .await
        }
    }
}
