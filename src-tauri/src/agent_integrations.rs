//! Optional, local connectors. Installation is not an Agent session and never
//! modifies an Agent's permissions, shell environment or MCP configuration.
mod connection;
mod discovery;
mod managed;

use crate::tasks::{Result, ServiceError, TaskService};
use discovery::Environment;
use managed::Managed;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

static CHANGES: Mutex<()> = Mutex::const_new(());
const CLIENTS: [Client; 4] = [
    Client::Codex,
    Client::Claude,
    Client::WorkBuddy,
    Client::Dsh,
];
const ONBOARDED: &str = "agent-onboarding-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[value(rename_all = "lower")]
#[serde(rename_all = "lowercase")]
pub(super) enum Client {
    Codex,
    Claude,
    WorkBuddy,
    Dsh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Available,
    Configured,
    Repair,
    Conflict,
    Missing,
    Unsupported,
}

#[derive(Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Connect,
    Repair,
    Remove,
    Manual,
    Enable,
    Disable,
    Verify,
}

#[derive(Serialize)]
struct Summary {
    client: Client,
    state: State,
    manual: bool,
    disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

#[derive(Serialize)]
pub(crate) struct Integrations {
    clients: Vec<Summary>,
    onboarded: bool,
}

fn problem(state: State) -> ServiceError {
    let (code, message) = match state {
        State::Missing => ("CLIENT_NOT_FOUND", "请先安装并打开一次此应用。"),
        State::Unsupported => ("CLIENT_UNSUPPORTED", "请检查此应用是否支持本机接入。"),
        State::Conflict => (
            "INTEGRATION_CONFLICT",
            "已有其他配置或内容已被修改，已保留原内容。",
        ),
        State::Repair => ("INTEGRATION_REPAIR", "请在更多操作中选择修复接入。"),
        _ => (
            "INTEGRATION_FAILED",
            "无法完成接入，请检查写入权限和磁盘空间。",
        ),
    };
    ServiceError::new(code, message)
}

fn unavailable() -> ServiceError {
    ServiceError::new(
        "CLI_UNAVAILABLE",
        "无法连接当前版本的 OOOSplat，请检查安装是否完整。",
    )
}

fn failed() -> ServiceError {
    problem(State::Available)
}

struct Package {
    executable: PathBuf,
    command: Vec<u8>,
}

impl Package {
    fn current(client: Option<Client>) -> Result<Self> {
        let binary = if cfg!(feature = "e2e") {
            "ooosplat-e2e"
        } else {
            "ooosplat"
        };
        let executable = std::env::current_exe()
            .map_err(|_| unavailable())?
            .with_file_name(format!("{binary}{}", std::env::consts::EXE_SUFFIX));
        Self::new(executable, client)
    }

    fn new(executable: PathBuf, client: Option<Client>) -> Result<Self> {
        let command = serde_json::to_vec_pretty(&serde_json::json!({
            "version":1, "appVersion":env!("CARGO_PKG_VERSION"),
            "client":client,
            "executable":executable.to_str().ok_or_else(unavailable)?,
        }))?;
        Ok(Self {
            executable,
            command,
        })
    }

    fn files(&self) -> [(&'static str, &[u8]); 4] {
        [
            (
                "SKILL.md",
                include_bytes!("../agent-guidance/ooosplat/SKILL.md"),
            ),
            ("references/command.json", &self.command),
            (
                "references/workflows.md",
                include_bytes!("../agent-guidance/ooosplat/references/workflows.md"),
            ),
            (
                "references/review.md",
                include_bytes!("../agent-guidance/ooosplat/references/review.md"),
            ),
        ]
    }
}

fn marker(data: &Path) -> bool {
    let path = data.join(ONBOARDED);
    discovery::regular(&path, false) && std::fs::metadata(&path).is_ok_and(|m| m.len() == 0)
}

fn compatible(stdout: &[u8]) -> bool {
    let Ok(reply) = serde_json::from_slice::<serde_json::Value>(stdout) else {
        return false;
    };
    reply["version"] == env!("CARGO_PKG_VERSION")
        && reply["requiresDesktop"] == true
        && reply["commands"].as_array().is_some_and(|cmds| {
            ["generate", "control", "task"]
                .iter()
                .all(|command| cmds.iter().any(|v| v == command))
        })
}

async fn check_sibling(package: &Package) -> Result<()> {
    use std::{process::Stdio, time::Duration};
    if !discovery::regular(&package.executable, false) {
        return Err(unavailable());
    }
    let mut cmd = tokio::process::Command::new(&package.executable);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(
        Duration::from_secs(12),
        cmd.args(["capabilities", "--json"])
            .current_dir(package.executable.parent().ok_or_else(unavailable)?)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    if output.status.success() && compatible(&output.stdout) {
        Ok(())
    } else {
        Err(unavailable())
    }
}

fn describe(env: &Environment, client: Client, package: &Package) -> Result<Summary> {
    let prefs = connection::preferences(&env.data, client)?;
    let mut state = env.root(client).map_or(State::Unsupported, |root| {
        if prefs.manual {
            if connection::verify_manual(&env.data, client, &root, package).is_ok() {
                State::Configured
            } else {
                State::Conflict
            }
        } else {
            Managed::new(&env.data, client, &root).inspect(&package.files())
        }
    });
    if state == State::Available && !env.installed(client) {
        state = State::Missing;
    } else if state == State::Configured && !discovery::regular(&package.executable, false) {
        state = State::Repair;
    }
    Ok(Summary {
        client,
        state,
        manual: prefs.manual,
        disabled: prefs.disabled,
        reason: (state == State::Configured).then_some("new_session"),
    })
}

fn snapshot(env: &Environment) -> Result<Integrations> {
    let clients = CLIENTS
        .into_iter()
        .map(|client| describe(env, client, &Package::current(Some(client))?))
        .collect::<Result<Vec<_>>>()?;
    let onboarded = env.legacy_case()
        || marker(&env.data)
        || clients.iter().any(|s| s.state == State::Configured);
    Ok(Integrations { clients, onboarded })
}

#[tauri::command]
pub(crate) async fn agent_integrations() -> Result<Integrations> {
    let _guard = CHANGES.lock().await;
    tokio::task::spawn_blocking(|| snapshot(&Environment::current()?))
        .await
        .map_err(|_| failed())?
}

#[tauri::command]
pub(crate) async fn agent_connection_guide(client: Option<Client>) -> Result<PathBuf> {
    let _guard = CHANGES.lock().await;
    tokio::task::spawn_blocking(move || {
        let env = Environment::current()?;
        let root = client.and_then(|c| env.root(c));
        connection::guide(
            &env.data,
            client,
            root.as_deref(),
            &Package::current(client)?,
        )
    })
    .await
    .map_err(|_| failed())?
}

// Only named integrations participate in per-client preferences. The existing
// global control check is always authoritative, including for generic clients.
// Serialize admission with toggles, without touching the current lease.
pub(crate) async fn connect(
    control: &crate::desktop::Control,
    client: Option<Client>,
    via: &str,
    revision: u64,
) -> Result<serde_json::Value> {
    let Some(client) = client else {
        return control.connect(via, revision);
    };
    let _guard = CHANGES.lock().await;
    tokio::task::spawn_blocking(move || {
        let env = Environment::current()?;
        let status = describe(&env, client, &Package::current(Some(client))?)?;
        if status.disabled {
            return Err(ServiceError::new(
                "INTEGRATION_DISABLED",
                "此客户端的新连接已停用。",
            ));
        }
        if status.state != State::Configured {
            return Err(problem(status.state));
        }
        Ok(())
    })
    .await
    .map_err(|_| failed())??;
    control.connect(via, revision)
}

#[tauri::command]
pub(crate) async fn dismiss_agent_onboarding() -> Result<()> {
    let _guard = CHANGES.lock().await;
    let env = Environment::current()?;
    if !marker(&env.data) {
        tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(env.data.join(ONBOARDED))
            .await
            .map_err(|_| failed())?;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn manage_agent_integration(
    state: tauri::State<'_, TaskService>,
    client: Client,
    action: Action,
) -> Result<Integrations> {
    let control = state.control.clone();
    let guarded = matches!(
        action,
        Action::Connect | Action::Repair | Action::Remove | Action::Manual
    );
    let revision = if guarded {
        Some(
            control
                .check("gui", &crate::desktop::Authority::manual(None))
                .map_err(|_| ServiceError::new("CONTROL_CHANGED", "请先在顶栏切回人工接管。"))?,
        )
    } else {
        None
    };
    let env = Environment::current()?;
    let package = Package::current(Some(client))?;
    if matches!(
        action,
        Action::Connect | Action::Repair | Action::Verify | Action::Manual
    ) {
        check_sibling(&package).await?;
    }
    let _guard = CHANGES.lock().await;
    tokio::task::spawn_blocking(move || {
        let apply = || change(&env, client, &package, action);
        if let Some(revision) = revision {
            control.manual_change(revision, apply)?;
        } else {
            apply()?;
        }
        snapshot(&env)
    })
    .await
    .map_err(|_| failed())?
}

fn change(env: &Environment, client: Client, package: &Package, action: Action) -> Result<()> {
    let mut prefs = connection::preferences(&env.data, client)?;
    if action == Action::Remove && prefs.manual {
        prefs.manual = false;
        prefs.disabled = false;
        return connection::save(&env.data, client, prefs);
    }
    let root = env
        .root(client)
        .ok_or_else(|| problem(State::Unsupported))?;
    let managed = Managed::new(&env.data, client, &root);
    match action {
        Action::Enable | Action::Disable | Action::Verify => {
            let summary = describe(env, client, package)?;
            if summary.state != State::Configured {
                return Err(problem(summary.state));
            }
            if action != Action::Verify {
                prefs.disabled = action == Action::Disable;
                connection::save(&env.data, client, prefs)?;
            }
            Ok(())
        }
        Action::Manual => {
            connection::verify_manual(&env.data, client, &root, package)?;
            prefs.manual = true;
            connection::save(&env.data, client, prefs)
        }
        Action::Connect | Action::Repair | Action::Remove if prefs.manual => {
            Err(problem(State::Conflict))
        }
        Action::Connect | Action::Repair => {
            if !env.installed(client) {
                return Err(problem(State::Missing));
            }
            managed
                .install(&package.files(), action == Action::Repair)
                .map_err(problem)
        }
        Action::Remove => {
            managed.remove().map_err(problem)?;
            if prefs.disabled {
                prefs.disabled = false;
                connection::save(&env.data, client, prefs)?;
            }
            Ok(())
        }
    }
}

/// Skip unconfigured profiles entirely. Updating a known, unmodified package
/// must never depend on enabling MCP or finding a binary on the user's PATH.
pub(crate) fn refresh_managed() {
    tauri::async_runtime::spawn(async {
        let _guard = CHANGES.lock().await;
        let (Ok(env), Ok(package)) = (Environment::current(), Package::current(None)) else {
            return;
        };
        if !discovery::regular(&env.data.join("agent-integrations"), true) {
            return;
        }
        let Ok(true) = tokio::task::spawn_blocking({
            let env = env.clone();
            let data = env.data.clone();
            move || {
                CLIENTS.into_iter().any(|client| {
                    env.root(client).is_some()
                        && discovery::regular(
                            &data
                                .join("agent-integrations")
                                .join(format!("{}.json", client.key())),
                            false,
                        )
                })
            }
        })
        .await
        else {
            return;
        };
        if check_sibling(&package).await.is_err() {
            return;
        }
        let _ = tokio::task::spawn_blocking(move || {
            for client in CLIENTS {
                if let (Some(root), Ok(package)) =
                    (env.root(client), Package::current(Some(client)))
                {
                    let _ = Managed::new(&env.data, client, &root).update(&package.files());
                }
            }
        })
        .await;
    });
}

impl Client {
    fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::WorkBuddy => "workbuddy",
            Self::Dsh => "dsh",
        }
    }
}
