//! A single, synchronous admission decision for every desktop entrypoint.
//! Never await or emit a Tauri event with the state lock held.
use crate::{
    process::ProcessManager,
    tasks::{Result, ServiceError},
};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::Emitter;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const AGENT_TIMEOUT: Duration = Duration::from_secs(90);

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(crate) struct Control(Arc<Mutex<State>>);

struct State {
    revision: u64,
    catalog_revision: u64,
    ready: bool,
    exiting: bool,
    agent: bool,
    last_transfer: Option<Transfer>,
    connection: Option<Connection>,
    active: Option<Slot>,
    notify: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(PartialEq, Eq)]
struct Transfer {
    agent: bool,
    revision: u64,
    stop: bool,
    active: Option<Uuid>,
    run: Option<Uuid>,
}

struct Connection {
    source: String,
    secret: Uuid,
    seen: Instant,
    disconnected: bool,
}

impl Connection {
    fn online(&self) -> bool {
        !self.disconnected && self.seen.elapsed() < AGENT_TIMEOUT
    }
}

struct Slot {
    id: Uuid,
    task: Option<(Uuid, Uuid)>,
    source: String,
    kind: String,
    started: chrono::DateTime<chrono::Utc>,
    process: ProcessManager,
    handoff: CancellationToken,
}

impl Slot {
    fn identity(&self) -> (Option<Uuid>, Option<Uuid>) {
        match self.task {
            Some((id, run)) => (Some(id), Some(run)),
            None => (Some(self.id), None),
        }
    }
    fn busy(&self) -> ServiceError {
        let mut e = ServiceError::new("TASK_BUSY", "已有任务正在运行");
        if let Some((task, run)) = self.task {
            e.task_id = Some(task);
            e.run_id = Some(run);
        } else {
            e.details = Some(json!({"operationId":self.id}));
        }
        e
    }
}

#[derive(Clone, Default)]
pub(crate) struct Authority {
    pub revision: Option<u64>,
    pub session: Option<Uuid>,
    // An MCP listener is replaced whenever its granted roots change. A
    // pending request from the old listener may not acquire a fresh permit.
    pub listener: Option<CancellationToken>,
}

impl Authority {
    pub fn manual(revision: Option<u64>) -> Self {
        Self {
            revision,
            session: None,
            listener: None,
        }
    }
}

fn stale() -> ServiceError {
    ServiceError::new("CONTROL_CHANGED", "控制权已变更，请刷新后重试")
}

fn unauthorized() -> ServiceError {
    ServiceError::new("CONTROL_NOT_GRANTED", "当前操作方没有控制权")
}

impl State {
    fn open(&self) -> Result<()> {
        if self.exiting {
            Err(ServiceError::new("CLIENT_EXITING", "客户端正在退出"))
        } else if !self.ready {
            Err(ServiceError::new("CLIENT_NOT_READY", "客户端尚未就绪"))
        } else {
            Ok(())
        }
    }

    fn authenticate(&mut self, source: &str, auth: &Authority) -> Result<()> {
        self.open()?;
        if auth
            .listener
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(unauthorized());
        }
        if auth.revision.is_some_and(|r| r != self.revision) {
            return Err(stale());
        }
        if !self.agent && auth.session.is_none() {
            return Ok(());
        }
        let Some(conn) = &mut self.connection else {
            return Err(unauthorized());
        };
        if !self.agent
            || auth.revision != Some(self.revision)
            || auth.session != Some(conn.secret)
            || conn.source != source
            || !conn.online()
        {
            return Err(unauthorized());
        }
        conn.seen = Instant::now();
        Ok(())
    }

    fn verify_target(&self, revision: u64, active: Option<Uuid>, run: Option<Uuid>) -> Result<()> {
        if self.revision != revision {
            return Err(stale());
        }
        if self.active.as_ref().map_or((None, None), Slot::identity) != (active, run) {
            return Err(ServiceError::new(
                "ACTIVE_CHANGED",
                "当前执行已变更，请刷新后重试",
            ));
        }
        Ok(())
    }
}

impl Default for Control {
    fn default() -> Self {
        // New process, new control epoch. Integers must round-trip through JS.
        Self(Arc::new(Mutex::new(State {
            revision: (Uuid::new_v4().as_u128() as u64 & ((1 << 48) - 1)) + 1,
            catalog_revision: 0,
            ready: true,
            exiting: false,
            agent: false,
            last_transfer: None,
            connection: None,
            active: None,
            notify: None,
        })))
    }
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn attach(&self, app: tauri::AppHandle) {
        let mut s = self.lock();
        s.ready = false;
        s.notify = Some(Arc::new(move || {
            let _ = app.emit("desktop-control", ());
        }));
    }

    pub fn notify(&self) {
        let notify = self.lock().notify.clone();
        if let Some(f) = notify {
            f()
        }
    }

    /// Catalog changes don't invalidate the current operator's authority.
    pub fn catalog_changed(&self) {
        self.lock().catalog_revision += 1;
        self.notify();
    }

    pub fn ready(&self) {
        self.lock().ready = true;
        self.notify();
    }

    pub fn check_ready(&self) -> Result<()> {
        self.lock().open()
    }

    pub fn busy(&self) -> bool {
        self.lock().active.is_some()
    }

    pub fn require_available(&self, task: Option<Uuid>) -> Result<()> {
        let s = self.lock();
        if let Some(slot) = &s.active {
            if task.is_none() || slot.task.map(|t| t.0) != task {
                return Err(slot.busy());
            }
        }
        Ok(())
    }

    pub fn check(&self, source: &str, auth: &Authority) -> Result<u64> {
        let mut s = self.lock();
        s.authenticate(source, auth)?;
        Ok(s.revision)
    }

    pub fn check_gui_stop(&self, revision: Option<u64>) -> Result<u64> {
        let s = self.lock();
        if revision.is_some_and(|r| r != s.revision) {
            return Err(stale());
        }
        Ok(s.revision)
    }

    /// The small, local connector transaction must not race a handover. Do not
    /// call external processes or await while this guard is held.
    pub(crate) fn manual_change<T>(
        &self,
        revision: u64,
        apply: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let s = self.lock();
        s.open()?;
        if s.agent
            || revision != s.revision
            || s.active.as_ref().is_some_and(|a| a.handoff.is_cancelled())
        {
            return Err(stale());
        }
        apply()
    }

    /// The legacy cancel command predates task IDs. Bind it to a GUI
    /// generation *before* waiting on the registry; never stop a later job.
    pub fn gui_stop_target(
        &self,
        revision: u64,
        cancel_pending: impl FnOnce(),
    ) -> Result<Option<(Uuid, Uuid)>> {
        let s = self.lock();
        if s.revision != revision {
            return Err(stale());
        }
        let Some(slot) = s.active.as_ref().filter(|slot| {
            slot.source == "gui" && matches!(slot.kind.as_str(), "generate" | "reshoot")
        }) else {
            return Ok(None);
        };
        if slot.task.is_none() {
            // bind() checks this token under the same state lock.
            slot.process.cancel();
            cancel_pending();
        }
        Ok(slot.task)
    }

    /// Only the authenticated transport or authorized MCP controller can ask
    /// for a lease. A CLI argv field such as "source" is never an identity.
    pub fn connect(&self, source: &str, revision: u64) -> Result<Value> {
        let mut s = self.lock();
        s.open()?;
        if revision != s.revision {
            return Err(stale());
        }
        if !s.agent {
            return Err(unauthorized());
        }
        if s.connection.as_ref().is_some_and(Connection::online) {
            return Err(ServiceError::new("AGENT_CONNECTED", "已有 Agent 接入"));
        }
        let secret = Uuid::new_v4();
        s.connection = Some(Connection {
            source: source.into(),
            secret,
            seen: Instant::now(),
            disconnected: false,
        });
        drop(s);
        self.notify();
        let control = self.clone();
        tokio::spawn(async move {
            loop {
                let delay = {
                    let mut s = control.lock();
                    let Some(current) = s
                        .connection
                        .as_mut()
                        .filter(|v| v.secret == secret && !v.disconnected)
                    else {
                        return;
                    };
                    if !current.online() {
                        current.disconnected = true;
                        None
                    } else {
                        Some(AGENT_TIMEOUT.saturating_sub(current.seen.elapsed()))
                    }
                };
                let Some(delay) = delay else {
                    control.notify();
                    return;
                };
                tokio::time::sleep(delay).await;
            }
        });
        Ok(json!({"session":secret,"revision":revision,"expiresInSeconds":AGENT_TIMEOUT.as_secs()}))
    }

    pub fn disconnect(&self, source: &str, auth: &Authority) -> Result<()> {
        let mut s = self.lock();
        s.authenticate(source, auth)?;
        s.connection.as_mut().ok_or_else(unauthorized)?.disconnected = true;
        drop(s);
        self.notify();
        Ok(())
    }

    pub fn revoke(&self, source: &str) {
        let mut s = self.lock();
        if let Some(c) = s.connection.as_mut().filter(|v| v.source == source) {
            c.disconnected = true;
            drop(s);
            self.notify();
        }
    }

    pub fn snapshot(&self, mut operations: Vec<Value>) -> Value {
        let s = self.lock();
        let (active, run) = s.active.as_ref().map_or((None, None), Slot::identity);
        if let Some(slot) = &s.active {
            let id = slot.id.to_string();
            if let Some((task, run)) = slot.task {
                // A pending CLI receipt can outlive its admission. Give the desktop
                // the exact binding for display without changing the stored receipt.
                if let Some(item) = operations.iter_mut().find(|v| v["operationId"] == id) {
                    item["taskId"] = json!(task);
                    item["runId"] = json!(run);
                }
            } else {
                let stopping = slot.process.child_token().is_cancelled();
                if let Some(item) = operations.iter_mut().find(|v| v["operationId"] == id) {
                    if stopping && matches!(item["status"].as_str(), Some("preparing" | "running"))
                    {
                        item["status"] = json!("cancelling");
                    }
                } else {
                    operations.insert(0,json!({
                        "operationId":slot.id,"kind":slot.kind,"source":slot.source,"summary":slot.kind,
                        "status":if stopping{"cancelling"}else{"preparing"},
                        "startedAt":slot.started,"endedAt":null,"taskId":null,"runId":null,
                        "projectId":null,"error":null,"progress":null
                    }));
                }
            }
        }
        let connected = s.connection.as_ref().is_some_and(Connection::online);
        json!({
            "agent":s.agent,"revision":s.revision,"connected":connected,"catalogRevision":s.catalog_revision,
            "offline":s.connection.is_some() && !connected,
            "settling":s.active.as_ref().is_some_and(|slot|slot.handoff.is_cancelled() || slot.process.child_token().is_cancelled()),
            "active":active,"activeRunId":run,"operations":operations,"ready":s.ready && !s.exiting
        })
    }

    pub fn acquire(&self, source: &str, kind: &str, auth: &Authority) -> Result<Permit> {
        let mut s = self.lock();
        s.authenticate(source, auth)?;
        if let Some(slot) = &s.active {
            return Err(slot.busy());
        }
        let id = Uuid::new_v4();
        let process = ProcessManager::new();
        let handoff = CancellationToken::new();
        s.active = Some(Slot {
            id,
            task: None,
            source: source.into(),
            kind: kind.into(),
            started: chrono::Utc::now(),
            process: process.clone(),
            handoff: handoff.clone(),
        });
        let permit = Permit(Arc::new(Lease {
            control: self.clone(),
            id,
            process,
            handoff,
            revision: s.revision,
            agent: s.agent,
            source: source.into(),
        }));
        drop(s);
        self.notify();
        Ok(permit)
    }

    /// `true` means this call alone must propagate the stop to the task ledger.
    /// A replay must not stop a later run or turn a handoff into cancellation.
    pub fn transfer(
        &self,
        agent: bool,
        revision: u64,
        stop: bool,
        active: Option<Uuid>,
        run: Option<Uuid>,
    ) -> Result<bool> {
        let mut s = self.lock();
        s.open()?;
        let request = Transfer {
            agent,
            revision,
            stop,
            active,
            run,
        };
        if s.last_transfer.as_ref() == Some(&request) {
            return Ok(false);
        }
        s.verify_target(revision, active, run)?;
        if s.agent == agent {
            return Ok(false);
        }
        if agent && stop {
            return Err(unauthorized());
        }
        s.revision += 1;
        s.last_transfer = Some(request);
        s.agent = agent;
        s.connection = None;
        if let Some(slot) = &s.active {
            slot.handoff.cancel();
            if stop {
                slot.process.cancel();
            }
        }
        drop(s);
        self.notify();
        Ok(stop)
    }

    pub fn cancel(&self, id: Uuid, revision: u64) -> Result<()> {
        let s = self.lock();
        s.verify_target(revision, Some(id), None)?;
        if let Some(slot) = &s.active {
            slot.process.cancel();
        }
        drop(s);
        self.notify();
        Ok(())
    }

    /// Called even when the UI believes it is idle: no late RPC may slip
    /// between the idle decision and the operating system closing the window.
    pub fn allow_exit(&self) -> bool {
        let mut s = self.lock();
        if s.active.is_some() {
            return false;
        }
        s.exiting = true;
        true
    }

    pub fn stop_and_exit(
        &self,
        revision: u64,
        active: Option<Uuid>,
        run: Option<Uuid>,
    ) -> Result<()> {
        let mut s = self.lock();
        s.verify_target(revision, active, run)?;
        s.exiting = true;
        if let Some(slot) = &s.active {
            slot.process.cancel();
        }
        drop(s);
        self.notify();
        Ok(())
    }
}

struct Lease {
    control: Control,
    id: Uuid,
    process: ProcessManager,
    handoff: CancellationToken,
    source: String,
    revision: u64,
    agent: bool,
}

#[derive(Clone)]
pub(crate) struct Permit(Arc<Lease>);

impl Permit {
    pub(crate) fn notify(&self) {
        self.0.control.notify();
    }

    pub fn id(&self) -> Uuid {
        self.0.id
    }
    pub fn revision(&self) -> u64 {
        self.0.revision
    }
    pub fn agent(&self) -> bool {
        self.0.agent
    }
    pub fn source(&self) -> &str {
        &self.0.source
    }
    pub fn token(&self) -> CancellationToken {
        self.0.process.child_token()
    }
    pub(crate) fn admission_cancelled(&self) -> ServiceError {
        // The GUI suppresses its existing lower-case cancellation code.
        // CLI/MCP keep their public upper-case service error.
        if self.source() == "gui" {
            ServiceError::new("cancelled", crate::error::SplatError::Cancelled.to_string())
        } else {
            crate::error::SplatError::Cancelled.into()
        }
    }
    pub fn process(&self) -> &ProcessManager {
        &self.0.process
    }
    pub fn handoff(&self) -> CancellationToken {
        self.0.handoff.clone()
    }
    pub fn bind(&self, task: Uuid, run: Uuid) -> Result<()> {
        let mut s = self.0.control.lock();
        let slot = s
            .active
            .as_mut()
            .filter(|slot| slot.id == self.id())
            .ok_or_else(stale)?;
        if slot.task.is_some() || self.token().is_cancelled() {
            return Err(self.admission_cancelled());
        }
        // A handoff may finish an already bound step, but an outstanding
        // admission must not start a new run under the previous owner.
        if slot.handoff.is_cancelled() {
            return Err(stale());
        }
        slot.task = Some((task, run));
        drop(s);
        self.0.control.notify();
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut s = self.control.lock();
        if s.active.as_ref().is_some_and(|v| v.id == self.id) {
            s.active = None;
            drop(s);
            self.control.notify();
        }
    }
}
