use super::*;
use serde_json::json;

fn active(control: &Control) -> Uuid {
    let snapshot = control.snapshot(vec![]);
    serde_json::from_value(snapshot["active"].clone()).unwrap()
}

#[tokio::test]
async fn unqualified_gui_cancel_cannot_hit_an_external_or_successor_lease() {
    let control = Control::default();
    let auth = Authority::default();
    let rev = control.check_gui_stop(None).unwrap();
    let cli = control.acquire("cli", "generate", &auth).unwrap();
    assert!(control.gui_stop_target(rev, || panic!()).unwrap().is_none());
    assert!(!cli.token().is_cancelled());
    drop(cli);
    let gui = control.acquire("gui", "generate", &auth).unwrap();
    assert!(control.gui_stop_target(rev, || ()).unwrap().is_none());
    assert!(gui.token().is_cancelled());
    assert_eq!(
        gui.bind(Uuid::new_v4(), Uuid::new_v4()).unwrap_err().code,
        "cancelled"
    );
    drop(gui);
    let new = control.acquire("gui", "generate", &auth).unwrap();
    assert!(control.gui_stop_target(rev + 1, || panic!()).is_err());
    assert!(!new.token().is_cancelled());
}

#[tokio::test]
async fn transfer_invalidates_all_connections_even_if_control_round_trips() {
    let control = Control::default();
    let first = control.check("gui", &Authority::default()).unwrap();
    control.transfer(true, first, false, None, None).unwrap();
    assert_eq!(
        control.connect("cli", first).unwrap_err().code,
        "CONTROL_CHANGED"
    );
    let rev = first + 1;
    let session =
        serde_json::from_value(control.connect("cli", rev).unwrap()["session"].clone()).unwrap();
    let auth = Authority {
        session: Some(session),
        listener: None,
        revision: Some(rev),
    };
    assert!(control.check("mcp", &auth).is_err());
    assert!(control.check("cli", &Authority::manual(Some(rev))).is_err());
    assert_eq!(
        control.connect("cli", rev).unwrap_err().code,
        "AGENT_CONNECTED"
    );
    control.check("cli", &auth).unwrap();
    control.transfer(false, rev, false, None, None).unwrap();
    control.transfer(true, rev + 1, false, None, None).unwrap();
    assert!(control.check("cli", &auth).is_err());
    assert!(control
        .check(
            "cli",
            &Authority {
                revision: Some(rev + 2),
                ..auth
            }
        )
        .is_err());
    assert_eq!(control.snapshot(vec![])["connected"], false);
}

#[tokio::test]
async fn history_links_only_the_active_receipt_to_the_bound_run() {
    let control = Control::default();
    let permit = control
        .acquire("cli", "generate", &Authority::default())
        .unwrap();
    let receipt = json!({"operationId": permit.id(), "kind": "generate"});
    let other = json!({"operationId": Uuid::new_v4(), "kind": "generate"});
    let snapshot = || control.snapshot(vec![other.clone(), receipt.clone()]);
    assert_eq!(snapshot()["operations"][1], receipt);
    let (task, run) = (Uuid::new_v4(), Uuid::new_v4());
    permit.bind(task, run).unwrap();
    let linked = snapshot();
    assert_eq!(linked["operations"][0], other);
    assert_eq!(linked["operations"][1]["taskId"], json!(task));
    assert_eq!(linked["operations"][1]["runId"], json!(run));
    assert_eq!(control.snapshot(vec![])["operations"], json!([]));
    drop(permit);
    assert_eq!(snapshot()["operations"][1], receipt);
}

#[tokio::test]
async fn replaying_a_transfer_cannot_cancel_another_run_or_change_the_decision() {
    let control = Control::default();
    let permit = control
        .acquire("gui", "generate", &Authority::default())
        .unwrap();
    let revision = permit.revision();
    let task = Uuid::new_v4();
    let run = Uuid::new_v4();
    permit.bind(task, run).unwrap();
    let (task, run) = (Some(task), Some(run));
    assert!(!control.transfer(true, revision, false, task, run).unwrap());
    assert!(!control
        .transfer(false, revision + 1, false, task, run)
        .unwrap());
    assert_eq!(
        control
            .transfer(false, revision + 1, true, task, run)
            .unwrap_err()
            .code,
        "CONTROL_CHANGED"
    );
    assert!(!permit.token().is_cancelled());
    drop(permit);
    let second = control
        .acquire("gui", "generate", &Authority::default())
        .unwrap();
    assert!(!control
        .transfer(false, revision + 1, false, task, run)
        .unwrap());
    assert!(!control
        .transfer(false, revision + 2, true, Some(second.id()), None)
        .unwrap());
    assert!(!second.token().is_cancelled());
    assert!(!second.handoff().is_cancelled());
}

#[tokio::test]
async fn handoff_before_binding_never_launches_an_old_admission() {
    for actor in ["cli", "mcp", "gui"] {
        let control = Control::default();
        let permit = control
            .acquire(actor, "generate", &Authority::default())
            .unwrap();
        let rev = permit.revision();
        control
            .transfer(true, rev, false, Some(permit.id()), None)
            .unwrap();
        assert!(!permit.token().is_cancelled());
        assert_eq!(
            permit
                .bind(Uuid::new_v4(), Uuid::new_v4())
                .unwrap_err()
                .code,
            "CONTROL_CHANGED"
        );
        assert_eq!(active(&control), permit.id());
        drop(permit);
        assert!(control.snapshot(vec![])["active"].is_null());
    }
}

#[tokio::test]
async fn finish_step_is_not_cancel_and_cleanup_holds_the_lease() {
    let control = Control::default();
    let permit = control
        .acquire("gui", "generate", &Authority::default())
        .unwrap();
    let task = Uuid::new_v4();
    let run = Uuid::new_v4();
    permit.bind(task, run).unwrap();
    let rev = permit.revision();
    assert!(control
        .transfer(true, rev, true, Some(task), Some(Uuid::new_v4()))
        .is_err());
    assert!(!permit.token().is_cancelled());
    assert_eq!(active(&control), task);
    control
        .transfer(true, rev, false, Some(task), Some(run))
        .unwrap();
    assert!(permit.handoff().is_cancelled());
    assert!(!permit.token().is_cancelled());
    assert_eq!(control.snapshot(vec![])["settling"], true);
    assert!(!control.allow_exit());
    control
        .transfer(false, rev + 1, true, Some(task), Some(run))
        .unwrap();
    assert!(permit.token().is_cancelled());
    let copy = permit.clone();
    drop(permit);
    assert_eq!(
        control.require_available(None).unwrap_err().code,
        "TASK_BUSY"
    );
    drop(copy);
    assert!(!control.busy());
    assert!(control.allow_exit());
    assert_eq!(control.check_ready().unwrap_err().code, "CLIENT_EXITING");
}

#[test]
fn concurrent_entrypoints_share_one_slot() {
    let control = Control::default();
    let barrier = std::sync::Barrier::new(3);
    let mut accepted = vec![];
    std::thread::scope(|scope| {
        let control = &control;
        let barrier = &barrier;
        let callers = ["gui", "cli", "mcp"].map(|source| {
            scope.spawn(move || {
                barrier.wait();
                control.acquire(source, "test", &Authority::default())
            })
        });
        for caller in callers {
            match caller.join().unwrap() {
                Ok(guard) => accepted.push(guard),
                Err(error) => assert_eq!(error.code, "TASK_BUSY"),
            }
        }
    });
    assert_eq!(accepted.len(), 1);
    assert_eq!(active(&control), accepted[0].id());
    let old = accepted.pop().unwrap();
    control.cancel(old.id(), old.revision()).unwrap();
    assert!(old.token().is_cancelled());
    let id = old.id();
    drop(old);
    let current = control
        .acquire("mcp", "next", &Authority::default())
        .unwrap();
    assert!(control.cancel(id, current.revision()).is_err());
    assert!(!current.token().is_cancelled());
}

#[tokio::test]
async fn disconnect_neither_releases_nor_cancels_an_accepted_operation() {
    let control = Control::default();
    let rev = control.check("gui", &Authority::default()).unwrap();
    control.transfer(true, rev, false, None, None).unwrap();
    let session = control.connect("mcp", rev + 1).unwrap()["session"].clone();
    let auth = Authority {
        revision: Some(rev + 1),
        session: Some(serde_json::from_value(session).unwrap()),
        listener: None,
    };
    let permit = control.acquire("mcp", "export", &auth).unwrap();
    control.revoke("mcp");
    let snapshot = control.snapshot(vec![]);
    assert_eq!(snapshot["offline"], json!(true));
    assert_eq!(snapshot["connected"], json!(false));
    assert!(control.check("mcp", &auth).is_err());
    assert!(!permit.token().is_cancelled());
    assert_eq!(active(&control), permit.id());
}
