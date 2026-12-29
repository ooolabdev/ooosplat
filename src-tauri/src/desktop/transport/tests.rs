//! No test calls the public discovery path or starts a Tauri app.
use super::*;
use serde_json::json;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

fn isolated(root: &std::path::Path, token: &str) -> Endpoint {
    std::fs::write(root.join(".owner"), token).unwrap();
    let ep = Endpoint::isolated(root.to_owned(), token).unwrap();
    #[cfg(unix)]
    let ep = Endpoint {
        directory: root.join("private"),
        ..ep
    };
    ep
}

#[tokio::test]
async fn only_the_correct_scenario_and_live_owner_can_exchange_a_request() {
    #[cfg(unix)]
    let root = tempfile::tempdir_in("/tmp").unwrap();
    #[cfg(windows)]
    let root = tempfile::tempdir().unwrap();
    let token = uuid::Uuid::new_v4().to_string();
    let endpoint = isolated(root.path(), &token);
    assert!(Endpoint::isolated(root.path().to_owned(), &"x".repeat(36)).is_err());
    let another = tempfile::tempdir().unwrap();
    let other = isolated(another.path(), &token);
    assert_ne!(endpoint.namespace, other.namespace);
    let before = platform::connect(&endpoint).await.err().unwrap();
    assert_eq!(before.code, "CLIENT_NOT_RUNNING");
    assert!(before.message.contains("OOOSplat"));
    let instance = Instance::new().unwrap();
    let mut listener = platform::Listener::bind(&endpoint, &instance).unwrap();
    assert!(platform::Listener::bind(&endpoint, &instance).is_err());
    assert!(platform::connect(&other).await.is_err());
    let request = json!({"command":"inspect","path":"素材 1.png"});
    let stop = CancellationToken::new();
    let server = async {
        let stream = listener.accept().await.unwrap().unwrap();
        protocol::serve(
            stream,
            &instance.key,
            &stop,
            |value| async move { Ok(value) },
        )
        .await
        .unwrap();
    };
    let client = async {
        let (stream, got) = platform::connect(&endpoint).await.unwrap();
        assert_eq!(got.pid, instance.pid);
        let reply = protocol::call(stream, &got.key, &OnceLock::new(), request.clone())
            .await
            .unwrap();
        assert_eq!(request, reply);
    };
    timeout(Duration::from_secs(10), async {
        tokio::join!(server, client);
    })
    .await
    .unwrap();
    drop(listener);
    assert!(!endpoint.ticket().exists());
    assert!(!root.path().join("invocations.json").exists());
}

#[tokio::test]
async fn authenticated_errors_keep_their_ids_and_restarted_hosts_do_not_get_the_next_request() {
    let (a, b) = duplex(1024);
    let key = random().unwrap();
    let pin = OnceLock::new();
    let stop = CancellationToken::new();
    let mut busy = ServiceError::new("TASK_BUSY", "busy");
    busy.task_id = Some(uuid::Uuid::new_v4());
    busy.run_id = Some(uuid::Uuid::new_v4());
    busy.details = Some(json!({"stage":"saving"}));
    let expected = serde_json::to_value(&busy).unwrap();
    let (response, server) = tokio::join!(
        protocol::call(a, &key, &pin, json!("start")),
        protocol::serve(b, &key, &stop, |_| async move { Err(busy) })
    );
    server.unwrap();
    assert_eq!(
        serde_json::to_value(response.unwrap_err()).unwrap(),
        expected
    );
    for (caller, host, code) in [
        ([1; 32], [2; 32], "CLIENT_AUTH_FAILED"),
        ([3; 32], [3; 32], "CLIENT_INSTANCE_CHANGED"),
    ] {
        let (a, b) = duplex(1024);
        let (response, server) = tokio::join!(
            protocol::call(a, &caller, &pin, json!("cancel")),
            protocol::serve(b, &host, &stop, |_| async {
                panic!("untrusted request was dispatched")
            })
        );
        assert_eq!(response.unwrap_err().code, code);
        assert!(server.is_err());
    }
}

#[tokio::test]
async fn losing_the_waiter_does_not_cancel_accepted_work() {
    let (a, b) = duplex(1024);
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let stop = CancellationToken::new();
    let pin = OnceLock::new();
    let key = random().unwrap();
    let completed = std::sync::atomic::AtomicBool::new(false);
    let observed = &completed;
    let host = protocol::serve(b, &key, &stop, |_| async move {
        entered.send(()).unwrap();
        wait.await.unwrap();
        observed.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(Value::Null)
    });
    let caller = async {
        tokio::select! {
            result = protocol::call(a, &key, &pin, json!("submit")) => panic!("unexpected reply {result:?}"),
            ready = started => ready.unwrap(),
        }
        release.send(()).unwrap();
    };
    let (server, ()) = tokio::join!(host, caller);
    assert_eq!(server.unwrap_err().code, "CLIENT_DISCONNECTED");
    assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn wrong_build_oversized_length_and_tampered_body_never_dispatch() {
    let key = random().unwrap();
    let stop = CancellationToken::new();
    for (version, len, code) in [
        ([0; 32], 1, "CLIENT_VERSION_MISMATCH"),
        (
            Sha256::digest(protocol::BUILD).into(),
            u32::MAX,
            "CLIENT_PROTOCOL_ERROR",
        ),
        (
            Sha256::digest(protocol::BUILD).into(),
            2,
            "CLIENT_AUTH_FAILED",
        ),
    ] {
        let (mut a, b) = duplex(1024);
        let peer = async {
            a.write_all(&[1; 32]).await.unwrap();
            a.write_all(&version).await.unwrap();
            a.read_exact(&mut [0; 96]).await.unwrap();
            if len != 1 {
                a.write_u32(len).await.unwrap();
                if len == 2 {
                    a.write_all(&[0; 32]).await.unwrap();
                    a.write_all(b"{}").await.unwrap();
                }
            }
        };
        let ((), server) = tokio::join!(
            peer,
            protocol::serve(b, &key, &stop, |_| async { panic!("invalid packet") })
        );
        assert_eq!(server.unwrap_err().code, code);
    }
    stop.cancel();
    let (_idle, stream) = duplex(64);
    protocol::serve(stream, &key, &stop, |_| async { panic!("shutting down") })
        .await
        .unwrap();
}
