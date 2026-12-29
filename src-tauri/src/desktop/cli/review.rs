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
        id: Uuid,
        #[arg(long)]
        run_id: Uuid,
        #[arg(long)]
        offset: Option<u32>,
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..=32))]
        limit: Option<u32>,
        #[arg(long)]
        view: Option<String>,
        #[arg(long, requires="view", value_delimiter=',', num_args=1..=4)]
        crop: Vec<u32>,
    },
    /// Decide one reviewed run. This never grants control or upload permission.
    Decide {
        id: Uuid,
        #[arg(long)]
        run_id: Uuid,
        #[arg(long)]
        evidence: String,
        #[arg(long,value_parser=["approve","correct","retry","reject"])]
        decision: String,
        #[arg(long)]
        reason: String,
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
            caller.review_decide(id, run_id, decision, engines).await
        }
    }
}
