//! Extra CLI fields only. Never rewrite the persisted project status, a run
//! receipt or the desktop notification contract just to explain a stop.
use super::*;
use crate::tasks::{review, TaskRecord};

pub(super) fn explain(value: &mut Value) {
    if !value.is_object() {
        return;
    }
    let status = value["status"].as_str().unwrap_or("");
    let preparing = value["taskId"].is_string()
        && value["projectId"].is_null()
        && matches!(status, "starting" | "preparing" | "running" | "created");
    let waiting = status == "waiting";
    let pending =
        waiting && value["review"]["pending"].is_string() && value["review"]["closed"] != true;
    let state = match status {
        _ if preparing => "preparing",
        "starting" | "created" => "preparing",
        "waiting" if pending => "waitingForReview",
        "waiting" if value["review"]["closed"] == true => "interrupted",
        other => other,
    }
    .to_owned();
    value["executionState"] = json!(state);
    if waiting {
        value["waitingReason"] = if pending {
            json!("review")
        } else if value["review"]["closed"] == true {
            json!("reviewClosed")
        } else {
            json!("checkpoint")
        };
    }
    if preparing {
        value["projectId"] = Value::Null;
        value["nextAction"] = json!(format!("task status {}", value["taskId"].as_str().unwrap()));
    }
}

pub(super) fn receipt(mut value: Value) -> Value {
    // Artifact status ("candidate", "active", ...) is not an execution
    // state. In particular keep inspect identical to the creation receipt.
    if value["status"].is_string()
        && (value["operationId"].is_string() || value["taskId"].is_string())
        && !value["id"].is_string()
    {
        explain(&mut value);
    }
    value
}

pub(super) fn list_task(value: &mut Value) {
    for (old, new) in [
        ("task_id", "taskId"),
        ("run_id", "runId"),
        ("project_id", "projectId"),
    ] {
        value[new] = value[old].clone();
    }
    explain(value);
}

pub(super) fn project_task(task: &TaskRecord) -> Value {
    let mut summary = json!({"taskId":task.task_id,"runId":task.run_id,"projectId":task.project_id,
        "status":task.status,"actions":review::actions(task),"substage":task.substage,
        "review":task.review.as_deref().map(|review|review.checkpoint())});
    explain(&mut summary);
    summary
}

pub(super) fn project(value: &mut Value, task: Option<&Value>, active: Option<&Value>) {
    value["projectId"] = value["id"].clone();
    value["executionState"] = value["status"].clone();
    if let Some(op) = active {
        value["executionState"] = op["status"].clone();
        value["activeOperationId"] = op["operationId"].clone();
        value["actions"] = json!(["status", "cancel"]);
    } else if let Some(t) = task.filter(|_| value["adoptedArtifactId"].is_null()) {
        for field in [
            "taskId",
            "runId",
            "executionState",
            "waitingReason",
            "actions",
            "substage",
        ] {
            if let Some(v) = t.get(field) {
                value[field] = v.clone();
            }
        }
    } else if value["finalPly"].is_string() {
        value["executionState"] = json!("completed");
        value["actions"] = json!(["render", "export"]);
    } else {
        value["actions"] = json!([]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_projection_for_list_inspect_wait_and_review_without_changing_storage_state() {
        let mut item = json!({"task_id":"t","run_id":"r","project_id":"p","status":"waiting","actions":["resume"]});
        list_task(&mut item);
        assert_eq!(item["taskId"], item["task_id"]);
        let mut row = json!({"id":"p","status":"interrupted"});
        project(&mut row, Some(&item), None);
        assert_eq!(row["executionState"], "waiting");
        assert_eq!(row["waitingReason"], "checkpoint");
        assert_eq!(row["status"], "interrupted");
        item["review"] = json!({"pending":"delivery"});
        explain(&mut item);
        assert_eq!(item["executionState"], "waitingForReview");
        let accepted = receipt(json!({"taskId":"t","status":"running"}));
        assert_eq!(accepted["nextAction"], "task status t");
        assert_eq!(accepted["executionState"], "preparing");
        let version = json!({"id":"v","status":"candidate","operationId":"o","taskId":"t"});
        assert_eq!(receipt(version.clone()), version);
    }
}
