use std::{
    ffi::OsString,
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use tokio::{
    fs,
    fs::OpenOptions,
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

use crate::error::{Result, SplatError};

pub mod resources;

#[cfg(unix)]
fn signal_process_group(process_id: u32, signal: libc::c_int) -> std::io::Result<()> {
    // The child is made the leader of a new process group before spawn, so a
    // negative PID targets it and every descendant that stays in that group.
    let result = unsafe { libc::kill(-(process_id as libc::pid_t), signal) };
    if result == 0 {
        Ok(())
    } else {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        }
    }
}

#[cfg(unix)]
struct ProcessGroupGuard(u32);
#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        let _ = signal_process_group(self.0, libc::SIGKILL);
    }
}

struct StreamTasksGuard {
    finished: Arc<AtomicBool>,
    handles: Vec<tokio::task::AbortHandle>,
}
impl Drop for StreamTasksGuard {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Relaxed);
        for handle in &self.handles {
            handle.abort();
        }
    }
}

#[cfg(windows)]
mod windows_job {
    use std::{io, mem::size_of, ptr};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD,
                THREADENTRY32,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::{
                OpenProcess, OpenThread, ResumeThread, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
                THREAD_SUSPEND_RESUME,
            },
        },
    };

    pub struct WindowsJob(HANDLE);

    // Windows kernel handles are process-wide values and may be moved between
    // executor threads. Ownership still remains unique through this wrapper.
    unsafe impl Send for WindowsJob {}

    impl WindowsJob {
        pub fn create() -> io::Result<Self> {
            // SAFETY: Both optional pointers are null and the returned owned handle is
            // closed in Drop. SetInformation receives a correctly sized initialized struct.
            unsafe {
                let handle = CreateJobObjectW(ptr::null(), ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) == 0
                {
                    let error = io::Error::last_os_error();
                    CloseHandle(handle);
                    return Err(error);
                }
                Ok(Self(handle))
            }
        }

        pub fn assign(&self, process_id: u32) -> io::Result<()> {
            // SAFETY: OpenProcess returns an owned handle for the supplied child PID;
            // it remains valid through assignment and is closed on every path.
            unsafe {
                let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, process_id);
                if process.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let result = AssignProcessToJobObject(self.0, process);
                let error = if result == 0 {
                    Some(io::Error::last_os_error())
                } else {
                    None
                };
                CloseHandle(process);
                error.map_or(Ok(()), Err)
            }
        }

        pub fn resume_primary_thread(&self, process_id: u32) -> io::Result<()> {
            // SAFETY: Snapshot and thread handles are closed on every path, and the
            // enumeration structure advertises its exact size to Windows.
            unsafe {
                let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                if snapshot == INVALID_HANDLE_VALUE {
                    return Err(io::Error::last_os_error());
                }
                let mut entry: THREADENTRY32 = std::mem::zeroed();
                entry.dwSize = size_of::<THREADENTRY32>() as u32;
                let mut has_entry = Thread32First(snapshot, &mut entry) != 0;
                while has_entry {
                    if entry.th32OwnerProcessID == process_id {
                        let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                        if thread.is_null() {
                            let error = io::Error::last_os_error();
                            CloseHandle(snapshot);
                            return Err(error);
                        }
                        let result = ResumeThread(thread);
                        let error = (result == u32::MAX).then(io::Error::last_os_error);
                        CloseHandle(thread);
                        CloseHandle(snapshot);
                        return error.map_or(Ok(()), Err);
                    }
                    has_entry = Thread32Next(snapshot, &mut entry) != 0;
                }
                CloseHandle(snapshot);
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "找不到暂停的子进程主线程",
                ))
            }
        }

        pub fn terminate(&self) {
            // SAFETY: self.0 is a live job handle owned by this value.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for WindowsJob {
        fn drop(&mut self) {
            // SAFETY: The handle is owned and closed exactly once here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ProcessStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone)]
pub enum ProcessUpdate {
    LogOpened {
        path: PathBuf,
        offset: u64,
    },
    /// The execution's termination row has been written. The interval is now
    /// safe to freeze without including a later process appending to this file.
    LogClosed {
        path: PathBuf,
        end: u64,
        success: bool,
        termination: ProcessTermination,
    },
    Exited {
        executable: PathBuf,
        exit_code: Option<i32>,
    },
    Started {
        process_id: u32,
    },
    Line {
        stream: ProcessStream,
        line: String,
    },
    Heartbeat {
        elapsed_ms: u64,
    },
    Resources(resources::ProcessResources),
}

pub type ProcessObserver = Arc<dyn Fn(ProcessUpdate) + Send + Sync>;

#[derive(Clone)]
pub struct ProcessSpec {
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub working_directory: Option<PathBuf>,
    pub log_path: Option<PathBuf>,
    pub observer: Option<ProcessObserver>,
}

#[derive(Debug, Clone)]
pub struct ProcessOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub termination: ProcessTermination,
    pub stdout: String,
    pub stderr: String,
}

/// Status of this invocation, never inferred from an earlier appended log.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessTermination {
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core_dumped: Option<bool>,
}

impl ProcessTermination {
    fn from_status(status: std::process::ExitStatus) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            Self {
                exit_code: status.code(),
                signal: status.signal(),
                core_dumped: status.signal().map(|_| status.core_dumped()),
                ..Self::default()
            }
        }
        #[cfg(not(unix))]
        Self {
            exit_code: status.code(),
            windows_status: status.code().map(|code| format!("0x{:08X}", code as u32)),
            ..Self::default()
        }
    }

    pub fn abnormal(&self) -> bool {
        self.signal.is_some()
            || matches!(
                self.windows_status.as_deref(),
                // Known native exceptions; arbitrary nonzero/negative application
                // exit codes are not proof of a crash or of its underlying cause.
                Some(
                    "0xC0000005"
                        | "0xC000001D"
                        | "0xC0000094"
                        | "0xC0000096"
                        | "0xC00000FD"
                        | "0xC0000374"
                        | "0xC0000409"
                        | "0x80000003"
                )
            )
    }
}

impl std::fmt::Display for ProcessTermination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit_code: {:?}", self.exit_code)?;
        if let Some(status) = &self.windows_status {
            write!(f, " ({status})")?;
        }
        if let Some(signal) = self.signal {
            write!(f, "; signal: {signal}; core_dumped: {:?}", self.core_dumped)?;
        }
        Ok(())
    }
}

pub(crate) fn private_adapter_line(line: &str) -> bool {
    [
        "AdapterInfo {",
        "adapterPciBusId",
        "device_pci_bus_id",
        "adapterRegistryId",
        "RegistryId",
        "RegistryID",
        "registryId",
        "registryID",
        "registry_id",
        "webgpuBinding",
    ]
    .iter()
    .any(|key| line.contains(key))
}

impl ProcessOutput {
    /// Returns a bounded tail of the engine output so command errors retain the
    /// useful cause without sending an unbounded log through the Tauri bridge.
    pub fn failure_detail(&self) -> String {
        const MAX_CHARS: usize = 4_096;
        let source = if self.stderr.trim().is_empty() {
            self.stdout.trim()
        } else {
            self.stderr.trim()
        };
        let safe;
        let source = if private_adapter_line(source) {
            safe = source
                .lines()
                .filter(|line| !private_adapter_line(line))
                .collect::<Vec<_>>()
                .join("\n");
            safe.as_str()
        } else {
            source
        };
        let mut tail = source.chars().rev().take(MAX_CHARS).collect::<Vec<_>>();
        tail.reverse();
        tail.into_iter().collect()
    }
}

#[derive(Clone, Default)]
pub struct ProcessManager {
    short_probe: bool,
    interruptible_drain: bool,
    output_capture_limit: Option<usize>,
    complete_stdout_limit: Option<usize>,
    frame_output: Option<(usize, tokio::sync::mpsc::Sender<Vec<u8>>)>,
    lifecycle: Option<ProcessObserver>,
    facts: Option<Arc<dyn Fn(crate::pipeline::run_observation::Fact) + Send + Sync>>,
    cancellation: CancellationToken,
    active_runs: Arc<AtomicUsize>,
}

struct ActiveRunGuard(Arc<AtomicUsize>);

impl ActiveRunGuard {
    fn new(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter.clone())
    }
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            short_probe: false,
            interruptible_drain: false,
            output_capture_limit: None,
            complete_stdout_limit: None,
            frame_output: None,
            cancellation: CancellationToken::new(),
            lifecycle: None,
            facts: None,
            active_runs: Arc::default(),
        }
    }

    pub fn with_lifecycle(mut self, observer: ProcessObserver) -> Self {
        self.lifecycle = Some(observer);
        self
    }

    pub(crate) fn with_run_facts(
        mut self,
        sink: impl Fn(crate::pipeline::run_observation::Fact) + Send + Sync + 'static,
    ) -> Self {
        self.facts = Some(Arc::new(sink));
        self
    }

    pub(crate) fn observes_run_facts(&self) -> bool {
        self.facts.is_some()
    }

    pub(crate) fn observe_fact(&self, fact: crate::pipeline::run_observation::Fact) {
        if let Some(sink) = &self.facts {
            sink(fact);
        }
    }

    /// Streaming probes consume every observer event but retain only a bounded
    /// diagnostic tail. Ordinary engine callers retain their existing behavior.
    pub(crate) fn with_output_capture_limit(mut self, limit: usize) -> Self {
        self.output_capture_limit = Some(limit);
        self
    }

    /// Structured stdout is a complete document, not a diagnostic tail. Keep
    /// its prefix up to this bound and drain any excess without accumulating
    /// it; a successful process with excess output is returned as an error.
    /// Stderr retains the ordinary diagnostic capture policy. Structured
    /// stdout is not emitted as line-oriented progress through the observer.
    pub(crate) fn with_complete_stdout_limit(mut self, limit: usize) -> Self {
        self.complete_stdout_limit = Some(limit);
        self
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub fn child_token(&self) -> CancellationToken {
        self.cancellation.child_token()
    }

    /// Stop one bounded probe without cancelling its parent or sibling runs.
    pub(crate) fn child_process_manager(&self) -> Self {
        Self {
            cancellation: self.child_token(),
            ..self.clone()
        }
    }

    pub(crate) fn short_probe(&self) -> Self {
        Self {
            short_probe: true,
            ..self.child_process_manager()
        }
    }

    /// A separately cancellable worker with normal lifecycle, resource and
    /// heartbeat observers. Cancellation also bounds inherited output pipes.
    pub(crate) fn watched_worker(&self) -> Self {
        Self {
            interruptible_drain: true,
            ..self.child_process_manager()
        }
    }

    pub(crate) fn has_active_processes(&self) -> bool {
        self.active_runs.load(Ordering::Acquire) != 0
    }

    pub async fn run(&self, spec: ProcessSpec) -> Result<ProcessOutput> {
        self.run_with_environment(spec, &[]).await
    }

    /// Raw pixels must not reach the text logger, tail buffer, or observers.
    /// A bounded sink lets the stitcher apply backpressure to both decoders.
    pub(crate) async fn run_frames(
        &self,
        spec: ProcessSpec,
        bytes: usize,
        sink: tokio::sync::mpsc::Sender<Vec<u8>>,
    ) -> Result<ProcessOutput> {
        let mut worker = self.watched_worker();
        worker.frame_output = Some((bytes, sink));
        Box::pin(worker.run(spec)).await
    }

    /// Runs a child with overrides that apply only to that process. The parent
    /// environment is never mutated, which keeps engine-specific GPU settings
    /// from leaking into OOOSplat or other bundled tools.
    pub async fn run_with_environment(
        &self,
        spec: ProcessSpec,
        environment: &[(OsString, OsString)],
    ) -> Result<ProcessOutput> {
        self.run_configured(spec, environment, false).await
    }

    /// A portable extension must not discover system Python packages, user
    /// environment overrides or an unrelated CUDA installation.
    pub(crate) async fn run_isolated(
        &self,
        spec: ProcessSpec,
        environment: &[(OsString, OsString)],
    ) -> Result<ProcessOutput> {
        self.run_configured(spec, environment, true).await
    }

    async fn run_configured(
        &self,
        spec: ProcessSpec,
        environment: &[(OsString, OsString)],
        isolated: bool,
    ) -> Result<ProcessOutput> {
        if self.cancellation.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        // Declared before child/job guards: it is released only after their
        // cleanup, including cancellation and an early launch failure.
        let _active = ActiveRunGuard::new(&self.active_runs);
        #[cfg(feature = "e2e")]
        if crate::testing::enabled() {
            // The simulator has one dispatch future for every engine. Keep
            // it out of the already nested pipeline and Bridge futures.
            return Box::pin(crate::testing::execute(
                spec,
                environment,
                self.lifecycle.clone(),
                self.cancellation.clone(),
                self.complete_stdout_limit,
            ))
            .await;
        }
        if !spec.executable.is_file() {
            return Err(SplatError::EngineMissing(
                spec.executable.display().to_string(),
            ));
        }

        let started = Instant::now();
        #[cfg(windows)]
        let job = windows_job::WindowsJob::create().map_err(|error| {
            SplatError::Process(format!("无法创建 Windows Job Object：{error}"))
        })?;
        let mut command = Command::new(&spec.executable);
        if isolated {
            command.env_clear().stdin(Stdio::null());
        }
        command
            .args(&spec.args)
            .envs(environment.iter().map(|(key, value)| (key, value)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(directory) = &spec.working_directory {
            command.current_dir(directory);
        }

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_SUSPENDED: u32 = 0x0000_0004;
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }

        let mut child = command.spawn().map_err(|error| SplatError::EngineStart {
            engine: spec.executable.display().to_string(),
            detail: error.to_string(),
        })?;
        let process_id = child
            .id()
            .ok_or_else(|| SplatError::Process("无法读取子进程 ID".into()))?;
        #[cfg(unix)]
        let _group = ProcessGroupGuard(process_id);
        #[cfg(windows)]
        {
            if let Err(error) = job.assign(process_id) {
                job.terminate();
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(SplatError::Process(format!(
                    "无法把子进程加入 Windows Job Object：{error}"
                )));
            }
            if let Err(error) = job.resume_primary_thread(process_id) {
                job.terminate();
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(SplatError::Process(format!(
                    "无法恢复子进程主线程：{error}"
                )));
            }
        }
        if let Some(observer) = &spec.observer {
            observer(ProcessUpdate::Started { process_id });
        }

        let log_file = if let Some(path) = &spec.log_path {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).await?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .await?;
            let opened = ProcessUpdate::LogOpened {
                path: path.clone(),
                offset: file.metadata().await?.len(),
            };
            if let Some(observer) = &self.lifecycle {
                observer(opened.clone());
            }
            if let Some(observer) = &spec.observer {
                observer(opened);
            }
            let args = spec
                .args
                .iter()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\n  ");
            file.write_all(
                format!(
                    "executable: {}\narguments:\n  {}\n",
                    spec.executable.display(),
                    args
                )
                .as_bytes(),
            )
            .await?;
            Some(Arc::new(Mutex::new(file)))
        } else {
            None
        };
        let stdout_reader = child.stdout.take().expect("stdout is piped");
        let stdout_observer = spec.observer.clone();
        let stdout_log = log_file.clone();
        let stdout_tail_limit = self.output_capture_limit;
        let complete_stdout_limit = self.complete_stdout_limit;
        let frame_output = self.frame_output.clone();
        let stdout_task = tokio::spawn(async move {
            if let Some((size, sink)) = frame_output {
                pump_frames(stdout_reader, size, sink).await
            } else if let Some(limit) = complete_stdout_limit {
                pump_complete_stdout(stdout_reader, stdout_log, limit).await
            } else {
                let bytes = pump_stream(
                    stdout_reader,
                    ProcessStream::Stdout,
                    stdout_observer,
                    stdout_log,
                    stdout_tail_limit,
                )
                .await?;
                Ok(CapturedStdout {
                    total_bytes: bytes.len() as u64,
                    bytes,
                })
            }
        });
        let stderr_task = tokio::spawn(pump_stream(
            child.stderr.take().expect("stderr is piped"),
            ProcessStream::Stderr,
            spec.observer.clone(),
            log_file.clone(),
            self.output_capture_limit,
        ));
        let finished = Arc::new(AtomicBool::new(false));
        let resource_task = spec
            .observer
            .clone()
            .filter(|_| !self.short_probe)
            .map(|observer| resources::spawn(process_id, observer));
        let heartbeat_task = spec
            .observer
            .clone()
            .filter(|_| !self.short_probe)
            .map(|observer| {
                let finished = finished.clone();
                tokio::spawn(async move {
                    while !finished.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        if !finished.load(Ordering::Relaxed) {
                            observer(ProcessUpdate::Heartbeat {
                                elapsed_ms: started.elapsed().as_millis() as u64,
                            });
                        }
                    }
                })
            });

        let mut stream_handles = vec![stdout_task.abort_handle(), stderr_task.abort_handle()];
        if let Some(task) = &heartbeat_task {
            stream_handles.push(task.abort_handle());
        }
        let _streams = StreamTasksGuard {
            finished: finished.clone(),
            handles: stream_handles,
        };
        let stdout_abort = stdout_task.abort_handle();
        let stderr_abort = stderr_task.abort_handle();
        let drain = async { tokio::join!(stdout_task, stderr_task) };
        tokio::pin!(drain);
        let status = tokio::select! {
            status = child.wait() => status?,
            _ = self.cancellation.cancelled() => {
                #[cfg(windows)]
                job.terminate();
                #[cfg(unix)]
                {
                    let _ = signal_process_group(process_id, libc::SIGTERM);
                    if tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_err() {
                        let _ = signal_process_group(process_id, libc::SIGKILL);
                        let _ = child.wait().await;
                    } else {
                        // The direct child can exit while a descendant ignores SIGTERM.
                        // The process-group ID remains usable until the last member exits.
                        let _ = signal_process_group(process_id, libc::SIGKILL);
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                }
                finished.store(true, Ordering::Relaxed);
                drop(resource_task);
                if let Some(task) = heartbeat_task { task.abort(); }
                if self.interruptible_drain {
                    finish_readers(&mut drain, stdout_abort, stderr_abort).await?;
                } else {
                    stdout_abort.abort();
                    stderr_abort.abort();
                    if self.short_probe {
                        let _ = drain.await;
                    }
                }
                if let Some(log_path) = &spec.log_path {
                    let note = async {
                        if let Some(parent) = log_path.parent() { fs::create_dir_all(parent).await?; }
                        let mut file = OpenOptions::new().create(true).append(true).open(log_path).await?;
                        file.write_all(format!("cancelled after {} ms\n\n", started.elapsed().as_millis()).as_bytes()).await
                    }.await;
                    if let Err(error) = note {
                        // This is an explanatory note after our own process
                        // termination, not a new generation failure.
                        tracing::warn!(%error, "Could not append the cancellation note");
                    }
                }
                return Err(SplatError::Cancelled);
            }
        };
        finished.store(true, Ordering::Relaxed);
        if let Some(task) = &heartbeat_task {
            task.abort();
        }
        if let Some(task) = resource_task {
            task.stop().await;
        }
        if let Some(task) = heartbeat_task {
            let _ = task.await;
        }

        // A worker can exit while a descendant still owns either pipe. Keep
        // cancellation live until both EOFs, without truncating normal output.
        let (stdout, stderr) = tokio::select! {
            streams=&mut drain=>streams,
            _=self.cancellation.cancelled(), if self.short_probe || self.interruptible_drain=>{
                #[cfg(windows)]
                job.terminate();
                #[cfg(unix)]
                let _=signal_process_group(process_id,libc::SIGKILL);
                // Keep the same pinned join across cancellation: one reader
                // may have reached EOF while the other pipe was inherited.
                if self.interruptible_drain {
                    finish_readers(&mut drain, stdout_abort, stderr_abort).await?;
                } else if tokio::time::timeout(Duration::from_millis(200),&mut drain).await.is_err(){
                    stdout_abort.abort();
                    stderr_abort.abort();
                    let _=drain.await;
                }
                return Err(SplatError::Cancelled);
            }
        };
        let stdout = stdout.map_err(|error| SplatError::Process(error.to_string()))??;
        let stderr = stderr.map_err(|error| SplatError::Process(error.to_string()))??;
        // A requested cancellation may race with wait() becoming ready. Do not
        // turn our own process termination into a crash/failure diagnostic.
        if self.cancellation.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        if let Some(observer) = &self.lifecycle {
            observer(ProcessUpdate::Exited {
                executable: spec.executable.clone(),
                exit_code: status.code(),
            });
        }
        let output = ProcessOutput {
            success: status.success(),
            exit_code: status.code(),
            termination: ProcessTermination::from_status(status),
            stdout: String::from_utf8_lossy(&stdout.bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        };

        if let Some(file) = log_file {
            let mut file = file.lock().await;
            file.write_all(
                format!(
                    "{}\nelapsed_ms: {}\n\n",
                    output.termination,
                    started.elapsed().as_millis()
                )
                .as_bytes(),
            )
            .await?;
            // Provenance collection is best effort: failure to stat the log
            // must not replace the engine's actual result.
            let end = if file.flush().await.is_ok() {
                file.metadata().await.ok().map(|metadata| metadata.len())
            } else {
                None
            };
            drop(file);
            if let (Some(observer), Some(path), Some(end)) = (&spec.observer, &spec.log_path, end) {
                observer(ProcessUpdate::LogClosed {
                    path: path.clone(),
                    end,
                    success: output.success,
                    termination: output.termination.clone(),
                });
            }
        }
        if let Some(observer) = &spec.observer {
            observer(ProcessUpdate::Exited {
                executable: spec.executable.clone(),
                exit_code: output.exit_code,
            });
        }

        // Preserve a real process failure (and cancellation above), rather
        // than replacing it with a secondary metadata-size error. Complete
        // the normal process/log lifecycle before rejecting partial stdout.
        if let Some(limit) = self
            .complete_stdout_limit
            .filter(|&limit| output.success && stdout.total_bytes > limit as u64)
        {
            return Err(SplatError::Process(format!(
                "Structured stdout capture limit exceeded: stdout_bytes={}; limit_bytes={limit}; stdout_truncated=true; {}",
                stdout.total_bytes, output.termination
            )));
        }

        Ok(output)
    }
}

type ReaderResult<T> = std::result::Result<std::io::Result<T>, tokio::task::JoinError>;

// Preserve I/O failures already observed by a reader, even when the other
// pipe is held by a descendant. Only our own reader aborts are expected.
async fn finish_readers<A, B>(
    mut drain: impl std::future::Future<Output = (ReaderResult<A>, ReaderResult<B>)> + Unpin,
    stdout: tokio::task::AbortHandle,
    stderr: tokio::task::AbortHandle,
) -> Result<()> {
    let (out, err) = match tokio::time::timeout(Duration::from_millis(200), &mut drain).await {
        Ok(done) => done,
        Err(_) => {
            stdout.abort();
            stderr.abort();
            drain.await
        }
    };
    for result in [out.map(|r| r.map(drop)), err.map(|r| r.map(drop))] {
        match result {
            Ok(r) => r?,
            Err(e) if e.is_cancelled() => {}
            Err(e) => return Err(SplatError::Process(e.to_string())),
        }
    }
    Ok(())
}

struct CapturedStdout {
    bytes: Vec<u8>,
    total_bytes: u64,
}

async fn pump_frames<R: AsyncRead + Unpin>(
    mut pipe: R,
    size: usize,
    sink: tokio::sync::mpsc::Sender<Vec<u8>>,
) -> std::io::Result<CapturedStdout> {
    loop {
        let mut pixels = vec![0; size];
        if pipe.read(&mut pixels[..1]).await? == 0 {
            break;
        }
        pipe.read_exact(&mut pixels[1..]).await?;
        sink.send(pixels).await.map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "frame consumer closed")
        })?;
    }
    Ok(CapturedStdout {
        bytes: Vec::new(),
        total_bytes: 0,
    })
}

/// Fixed-size reads also bound memory for metadata emitted as one enormous
/// line. Keep draining after overflow so the child cannot block on a full pipe.
async fn pump_complete_stdout<R: AsyncRead + Unpin>(
    mut reader: R,
    log: Option<Arc<Mutex<tokio::fs::File>>>,
    limit: usize,
) -> std::io::Result<CapturedStdout> {
    let mut bytes = Vec::new();
    let mut total_bytes = 0_u64;
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(read as u64);
        let retained = read.min(limit.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&chunk[..retained]);
        if let Some(file) = &log {
            file.lock().await.write_all(&chunk[..read]).await?;
        }
    }
    Ok(CapturedStdout { bytes, total_bytes })
}

async fn pump_stream<R: AsyncRead + Unpin>(
    reader: R,
    stream: ProcessStream,
    observer: Option<ProcessObserver>,
    log: Option<Arc<Mutex<tokio::fs::File>>>,
    capture_limit: Option<usize>,
) -> std::io::Result<Vec<u8>> {
    let mut reader = BufReader::new(reader);
    let mut collected = std::collections::VecDeque::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).await?;
        if read == 0 {
            break;
        }
        collected.extend(line.iter().copied());
        if let Some(limit) = capture_limit {
            let discard = collected.len().saturating_sub(limit);
            collected.drain(..discard);
        }
        if let Some(file) = &log {
            file.lock().await.write_all(&line).await?;
        }
        if let Some(observer) = &observer {
            observer(ProcessUpdate::Line {
                stream,
                line: String::from_utf8_lossy(&line).trim().to_string(),
            });
        }
    }
    Ok(collected.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn watched_worker_keeps_observers_and_drains_inherited_pipes_without_losing_io() {
        let parent = ProcessManager::new().with_lifecycle(Arc::new(|_| {}));
        let child = parent.watched_worker();
        assert!(child.interruptible_drain && child.lifecycle.is_some() && !child.short_probe);
        assert!(!parent.interruptible_drain && !parent.short_probe);
        child.cancel();
        assert!(!parent.child_token().is_cancelled());
        for failed in [true, false] {
            let out = tokio::spawn(async move {
                if failed {
                    Err(std::io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            });
            let err = tokio::spawn(std::future::pending::<std::io::Result<()>>());
            let stdout = out.abort_handle();
            let stderr = err.abort_handle();
            let drain = async { tokio::join!(out, err) };
            tokio::pin!(drain);
            let result = tokio::time::timeout(
                Duration::from_secs(3),
                finish_readers(&mut drain, stdout.clone(), stderr.clone()),
            )
            .await
            .unwrap();
            assert!(stdout.is_finished() && stderr.is_finished());
            if failed {
                assert!(
                    matches!(result, Err(SplatError::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied)
                );
            } else {
                result.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn complete_stdout_preserves_document_bytes_and_limit_boundary() {
        let document = format!("{{\"metadata\":\"{}\"}}", "相机".repeat(20_000)).into_bytes();
        assert!(document.len() > 64 * 1024);
        for limit in [document.len(), document.len() + 1] {
            let captured = pump_complete_stdout(document.as_slice(), None, limit)
                .await
                .unwrap();
            assert_eq!(captured.total_bytes, document.len() as u64);
            assert_eq!(captured.bytes, document);
        }
    }

    #[tokio::test]
    async fn complete_stdout_overflow_drains_a_large_single_line_with_bounded_capture() {
        let input = vec![b'1'; 1024 * 1024];
        for limit in [0, 1, 64 * 1024] {
            let captured = pump_complete_stdout(input.as_slice(), None, limit)
                .await
                .unwrap();
            assert_eq!(captured.total_bytes, input.len() as u64);
            assert_eq!(captured.bytes.len(), limit);
            assert_eq!(captured.bytes, input[..limit]);
        }
    }

    #[cfg(any(windows, unix))]
    fn structured_output_command(exit_code: i32, wait: bool) -> (PathBuf, Vec<OsString>) {
        #[cfg(windows)]
        {
            (
                system_executable("WindowsPowerShell/v1.0/powershell.exe"),
                vec![
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-Command".into(),
                    format!(
                        "[Console]::Out.Write('0123456789'); [Console]::Error.WriteLine('diagnostic-tail'); {} exit {exit_code}",
                        if wait { "Start-Sleep -Seconds 30;" } else { "" },
                    ).into(),
                ],
            )
        }
        #[cfg(unix)]
        {
            (
                PathBuf::from("/bin/sh"),
                vec![
                    "-c".into(),
                    format!(
                        "printf '0123456789'; printf 'diagnostic-tail\\n' >&2; {} exit {exit_code}",
                        if wait { "sleep 30;" } else { "" },
                    )
                    .into(),
                ],
            )
        }
    }

    #[cfg(any(windows, unix))]
    #[tokio::test]
    async fn complete_stdout_does_not_change_stderr_tail_or_real_exit_failure() {
        for (limit, exit_code) in [(10, 0), (9, 0), (9, 7)] {
            let (executable, args) = structured_output_command(exit_code, false);
            let manager = ProcessManager::new()
                .with_output_capture_limit(6)
                .with_complete_stdout_limit(limit);
            let result = tokio::time::timeout(
                Duration::from_secs(10),
                manager.run(ProcessSpec {
                    executable,
                    args,
                    working_directory: None,
                    log_path: None,
                    observer: None,
                }),
            )
            .await
            .unwrap();
            assert!(!manager.has_active_processes());
            if exit_code == 0 && limit == 9 {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("stdout_bytes=10"), "{error}");
                assert!(error.contains("limit_bytes=9"), "{error}");
                assert!(error.contains("stdout_truncated=true"), "{error}");
                assert!(error.contains("exit_code: Some(0)"), "{error}");
                assert!(!error.contains("0123456789"));
            } else {
                let output = result.unwrap();
                assert_eq!(output.exit_code, Some(exit_code));
                assert_eq!(output.success, exit_code == 0);
                assert_eq!(output.stdout, &"0123456789"[..limit]);
                assert!(output.stderr.ends_with("tail\n") || output.stderr.ends_with("tail\r\n"));
                assert!(output.stderr.len() <= 6);
            }
        }
    }

    #[cfg(any(windows, unix))]
    #[tokio::test]
    async fn complete_stdout_overflow_does_not_override_cancellation() {
        let (executable, args) = structured_output_command(0, true);
        let manager = ProcessManager::new()
            .with_output_capture_limit(16)
            .with_complete_stdout_limit(1);
        let cancel = manager.clone();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.run(ProcessSpec {
                executable,
                args,
                working_directory: None,
                log_path: None,
                observer: Some(Arc::new(move |update| {
                    if let ProcessUpdate::Line {
                        stream: ProcessStream::Stderr,
                        line,
                    } = update
                    {
                        if line == "diagnostic-tail" {
                            cancel.cancel();
                        }
                    }
                })),
            }),
        )
        .await
        .unwrap();
        assert!(matches!(result, Err(SplatError::Cancelled)));
        assert!(!manager.has_active_processes());
    }

    #[test]
    fn probe_cancellation_is_local_and_parent_cancellation_still_propagates() {
        let parent = ProcessManager::new();
        let child = parent.child_process_manager();
        let sibling = parent.child_process_manager();
        let _active = ActiveRunGuard::new(&child.active_runs);
        assert!(parent.has_active_processes());
        child.cancel();
        assert!(!parent.child_token().is_cancelled());
        assert!(!sibling.child_token().is_cancelled());
        parent.cancel();
        assert!(sibling.child_token().is_cancelled());
    }

    #[test]
    fn activity_is_shared_by_clones_and_released_on_guard_drop() {
        let manager = ProcessManager::new();
        let observer = manager.clone();
        assert!(!observer.has_active_processes());
        {
            let _first = ActiveRunGuard::new(&manager.active_runs);
            let second = ActiveRunGuard::new(&manager.active_runs);
            assert!(observer.has_active_processes());
            drop(second);
            assert!(observer.has_active_processes());
        }
        assert!(!observer.has_active_processes());
    }
    use tokio::io::AsyncWriteExt;

    #[cfg(any(windows, unix))]
    #[tokio::test]
    async fn scoped_log_interval_is_sealed_after_the_termination_row() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gps.log");
        std::fs::write(&path, "previous attempt\n").unwrap();
        let start = std::fs::metadata(&path).unwrap().len();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = events.clone();
        #[cfg(windows)]
        let (executable, args) = (
            system_executable("cmd.exe"),
            vec![
                "/D".into(),
                "/C".into(),
                "echo scoped-output & exit /B 7".into(),
            ],
        );
        #[cfg(unix)]
        let (executable, args) = (
            PathBuf::from("/bin/sh"),
            vec!["-c".into(), "printf 'scoped-output\\n'; exit 7".into()],
        );
        let output = ProcessManager::new()
            .run(ProcessSpec {
                executable,
                args,
                working_directory: Some(directory.path().to_owned()),
                log_path: Some(path.clone()),
                observer: Some(Arc::new(move |event| {
                    let name = match event {
                        ProcessUpdate::Started { .. } => "started",
                        ProcessUpdate::LogOpened { offset, .. } => {
                            assert_eq!(offset, start);
                            "opened"
                        }
                        ProcessUpdate::LogClosed {
                            path,
                            end,
                            success,
                            termination,
                        } => {
                            assert!(!success);
                            assert_eq!(termination.exit_code, Some(7));
                            let text = std::fs::read_to_string(&path).unwrap();
                            assert!(text.contains("scoped-output"));
                            assert!(text.contains("exit_code: Some(7)"));
                            assert!(text.contains("elapsed_ms:"));
                            assert_eq!(text.len() as u64, end);
                            "closed"
                        }
                        ProcessUpdate::Exited { .. } => "exited",
                        _ => return,
                    };
                    received.lock().unwrap().push(name);
                })),
            })
            .await
            .unwrap();
        assert!(!output.success);
        assert_eq!(
            *events.lock().unwrap(),
            ["started", "opened", "closed", "exited"]
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn isolated_windows_exit_status_preserves_signed_and_hex_codes() {
        // Controlled helper exits, not a reproduction of COLMAP heap corruption.
        for (code, status, abnormal) in [
            (1, "0x00000001", false),
            (101, "0x00000065", false),
            (-1073740940, "0xC0000374", true),
        ] {
            let output = ProcessManager::new()
                .run(ProcessSpec {
                    executable: system_executable("cmd.exe"),
                    args: vec!["/D".into(), "/C".into(), format!("exit /B {code}").into()],
                    working_directory: None,
                    log_path: None,
                    observer: None,
                })
                .await
                .unwrap();
            assert!(!output.success);
            assert_eq!(output.exit_code, Some(code));
            assert_eq!(output.termination.exit_code, Some(code));
            assert_eq!(output.termination.windows_status.as_deref(), Some(status));
            assert_eq!(output.termination.abnormal(), abnormal);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_signal_exit_retains_signal_without_inventing_oom() {
        let output = ProcessManager::new()
            .run(ProcessSpec {
                executable: PathBuf::from("/bin/sh"),
                args: vec!["-c".into(), "kill -TERM $$".into()],
                working_directory: None,
                log_path: None,
                observer: None,
            })
            .await
            .unwrap();
        assert_eq!(output.termination.exit_code, None);
        assert_eq!(output.termination.signal, Some(libc::SIGTERM));
        assert_eq!(output.termination.core_dumped, Some(false));
        assert!(output.termination.abnormal());
    }

    #[tokio::test]
    async fn known_cancellation_does_not_launch_or_report_a_failure() {
        let manager = ProcessManager::new();
        manager.cancel();
        assert!(matches!(
            manager
                .run(ProcessSpec {
                    executable: PathBuf::from("must-not-be-launched"),
                    args: vec![],
                    working_directory: None,
                    log_path: None,
                    observer: None,
                })
                .await,
            Err(SplatError::Cancelled)
        ));
    }

    #[cfg(any(windows, unix))]
    #[tokio::test]
    async fn cancellation_note_failure_cannot_replace_cancelled() {
        let directory = tempfile::tempdir().unwrap();
        let log = directory.path().join("engine.log");
        let moved_log = directory.path().join("opened-engine.log");
        let manager = ProcessManager::new();
        let cancel = manager.clone();
        let redirected = log.clone();
        let manager = manager.with_lifecycle(Arc::new(move |event| {
            if matches!(event, ProcessUpdate::LogOpened { .. }) {
                // Only this test's log is redirected. The already open raw
                // writer stays valid, but the later explanation cannot open it.
                std::fs::rename(&redirected, &moved_log).unwrap();
                std::fs::create_dir(&redirected).unwrap();
                cancel.cancel();
            }
        }));
        #[cfg(windows)]
        let (executable, args) = (
            system_executable("WindowsPowerShell/v1.0/powershell.exe"),
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                "Start-Sleep -Seconds 30".into(),
            ],
        );
        #[cfg(unix)]
        let (executable, args) = (
            PathBuf::from("/bin/sh"),
            vec!["-c".into(), "sleep 30".into()],
        );
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.run(ProcessSpec {
                executable,
                args,
                working_directory: Some(directory.path().to_owned()),
                log_path: Some(log),
                observer: None,
            }),
        )
        .await
        .unwrap();
        assert!(matches!(result, Err(SplatError::Cancelled)));
    }

    #[tokio::test]
    async fn bounded_capture_preserves_all_observer_lines() {
        let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = lines.clone();
        let output = pump_stream(
            &b"frame=0\nframe=1\nframe=2\n"[..],
            ProcessStream::Stdout,
            Some(Arc::new(move |update| {
                if let ProcessUpdate::Line { line, .. } = update {
                    seen.lock().unwrap().push(line);
                }
            })),
            None,
            Some(8),
        )
        .await;
        assert_eq!(output.unwrap(), b"frame=2\n");
        assert_eq!(lines.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn bounded_stream_capture_preserves_engine_failure_evidence() {
        use crate::failure::{EngineFailureEvidence, EngineProcessFailure};
        use crate::pipeline::PipelineEngine;
        let evidence = Arc::new(std::sync::Mutex::new(EngineFailureEvidence::default()));
        let seen = evidence.clone();
        let observer: ProcessObserver = Arc::new(move |update| {
            if let ProcessUpdate::Line { line, .. } = update {
                seen.lock().unwrap().observe(&line);
            }
        });
        let stdout = pump_stream(
            &b"GPU initialization started\nwgpu error: Out of Memory\ntruncated output tail\n"[..],
            ProcessStream::Stdout,
            Some(observer.clone()),
            None,
            Some(8),
        )
        .await
        .unwrap();
        let stderr = pump_stream(
            &b"failed to load dataset: early eof\n"[..],
            ProcessStream::Stderr,
            Some(observer),
            None,
            Some(8),
        )
        .await
        .unwrap();
        let output = ProcessOutput {
            success: false,
            exit_code: Some(101),
            termination: ProcessTermination {
                exit_code: Some(101),
                ..Default::default()
            },
            stdout: String::from_utf8(stdout).unwrap(),
            stderr: String::from_utf8(stderr).unwrap(),
        };
        assert!(!output.stdout.contains("Out of Memory"));
        let failure = EngineProcessFailure::from_output_with_evidence(
            PipelineEngine::Brush,
            "train",
            &output,
            &evidence.lock().unwrap(),
        );
        assert_eq!(failure.classification.kind, Some("brush_out_of_memory"));
        assert!(failure.detail.contains("wgpu error: Out of Memory"));
    }

    #[test]
    fn failure_detail_prefers_stderr_and_keeps_only_a_bounded_tail() {
        let output = ProcessOutput {
            success: false,
            exit_code: Some(1),
            termination: ProcessTermination::default(),
            stdout: "less useful stdout".into(),
            stderr: format!("{}early eof", "x".repeat(5_000)),
        };
        let detail = output.failure_detail();
        assert!(detail.ends_with("early eof"));
        assert_eq!(detail.chars().count(), 4_096);
        assert!(!detail.contains("less useful stdout"));
        let output = ProcessOutput {
            stderr: "adapterRegistryId\":98765\nregistryId=98765\nregistry_id: 98765\nfailed"
                .into(),
            ..output
        };
        assert_eq!(output.failure_detail(), "failed");
    }

    #[tokio::test]
    async fn child_environment_overrides_do_not_mutate_the_parent() {
        const KEY: &str = "OOOSPLAT_PROCESS_ENV_ISOLATION_TEST";
        let parent_value = std::env::var_os(KEY);
        let environment = vec![(OsString::from(KEY), OsString::from("child-only"))];

        #[cfg(windows)]
        let spec = ProcessSpec {
            executable: system_executable("cmd.exe"),
            args: vec!["/C".into(), format!("echo %{KEY}%").into()],
            working_directory: None,
            log_path: None,
            observer: None,
        };
        #[cfg(unix)]
        let spec = ProcessSpec {
            executable: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), format!("printf '%s' \"${KEY}\"").into()],
            working_directory: None,
            log_path: None,
            observer: None,
        };

        let output = ProcessManager::new()
            .run_with_environment(spec, &environment)
            .await
            .unwrap();
        assert!(output.success);
        assert_eq!(output.stdout.trim(), "child-only");
        assert_eq!(std::env::var_os(KEY), parent_value);
    }

    #[cfg(windows)]
    fn system_executable(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32")
            .join(name)
    }

    #[cfg(windows)]
    fn process_has_exited(process_id: u32) -> bool {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{OpenProcess, WaitForSingleObject},
        };
        // SAFETY: The process handle is opened only for synchronization, checked for null,
        // observed without blocking, and closed exactly once.
        unsafe {
            const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;
            let process = OpenProcess(SYNCHRONIZE_ACCESS, 0, process_id);
            if process.is_null() {
                return true;
            }
            let result = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
            CloseHandle(process);
            result
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn suspended_windows_process_is_resumed_after_job_assignment() {
        let output = ProcessManager::new()
            .run(ProcessSpec {
                executable: system_executable("cmd.exe"),
                args: vec!["/C".into(), "echo resumed".into()],
                working_directory: None,
                log_path: None,
                observer: None,
            })
            .await
            .unwrap();
        assert!(output.success);
        assert!(output.stdout.contains("resumed"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn short_probe_cancels_inherited_pipes_after_parent_exit() {
        let manager = ProcessManager::new();
        let probe = manager.short_probe();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let observer: ProcessObserver = Arc::new(move |update| {
            if let ProcessUpdate::Line { line, .. } = update {
                if line.contains("probe-ready") {
                    let _ = tx.send(());
                }
            }
        });
        let cmd = ProcessSpec {
            executable: system_executable("cmd.exe"),
            args: vec![
                "/D".into(),
                "/C".into(),
                "start /B ping -n 16 127.0.0.1 & echo probe-ready".into(),
            ],
            working_directory: None,
            log_path: None,
            observer: Some(observer),
        };
        let child = probe.clone();
        let run = tokio::spawn(async move { child.run(cmd).await });
        tokio::time::timeout(Duration::from_secs(4), rx.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        probe.cancel();
        let result = tokio::time::timeout(Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(SplatError::Cancelled)), "{result:?}");
        assert!(!manager.child_token().is_cancelled());
        assert!(!manager.has_active_processes());
        let (executable, args) = structured_output_command(0, false);
        let normal = manager
            .short_probe()
            .run(ProcessSpec {
                executable,
                args,
                working_directory: None,
                log_path: None,
                observer: None,
            })
            .await
            .unwrap();
        assert!(
            normal.success
                && normal.stdout.contains("0123456789")
                && normal.stderr.contains("diagnostic-tail")
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cancellation_terminates_a_windows_descendant_created_immediately() {
        let descendant_pid = Arc::new(std::sync::Mutex::new(None::<u32>));
        let observer: ProcessObserver = {
            let descendant_pid = descendant_pid.clone();
            Arc::new(move |update| {
                if let ProcessUpdate::Line { line, .. } = update {
                    if let Ok(pid) = line.parse() {
                        *descendant_pid.lock().unwrap() = Some(pid);
                    }
                }
            })
        };
        let manager = ProcessManager::new();
        let running_manager = manager.clone();
        let run = tokio::spawn(async move {
            running_manager
                .run(ProcessSpec {
                    executable: system_executable("WindowsPowerShell\\v1.0\\powershell.exe"),
                    args: vec![
                        "-NoProfile".into(),
                        "-Command".into(),
                        "$p = Start-Process -PassThru -WindowStyle Hidden ping -ArgumentList '-t','127.0.0.1'; $p.Id; Wait-Process -Id $p.Id".into(),
                    ],
                    working_directory: None,
                    log_path: None,
                    observer: Some(observer),
                })
                .await
        });
        for _ in 0..100 {
            if descendant_pid.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let process_id = descendant_pid.lock().unwrap().expect("descendant PID");
        manager.cancel();
        assert!(matches!(run.await.unwrap(), Err(SplatError::Cancelled)));
        for _ in 0..100 {
            if process_has_exited(process_id) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("descendant {process_id} escaped the Windows Job Object");
    }

    #[tokio::test]
    async fn streams_stdout_and_stderr_concurrently_and_persists_log() {
        let directory = tempfile::tempdir().unwrap();
        let log_path = directory.path().join("process.log");
        let log = Arc::new(Mutex::new(
            tokio::fs::File::create(&log_path).await.unwrap(),
        ));
        let updates = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let observer: ProcessObserver = {
            let updates = updates.clone();
            Arc::new(move |update| {
                if let ProcessUpdate::Line { line, .. } = update {
                    updates.lock().unwrap().push(line);
                }
            })
        };
        let (mut stdout_writer, stdout_reader) = tokio::io::duplex(256);
        let (mut stderr_writer, stderr_reader) = tokio::io::duplex(256);
        let stdout_task = tokio::spawn(pump_stream(
            stdout_reader,
            ProcessStream::Stdout,
            Some(observer.clone()),
            Some(log.clone()),
            None,
        ));
        let stderr_task = tokio::spawn(pump_stream(
            stderr_reader,
            ProcessStream::Stderr,
            Some(observer),
            Some(log.clone()),
            None,
        ));
        stdout_writer
            .write_all(b"frame=1\nframe=2\n")
            .await
            .unwrap();
        stderr_writer.write_all(b"warning line\n").await.unwrap();
        drop(stdout_writer);
        drop(stderr_writer);
        stdout_task.await.unwrap().unwrap();
        stderr_task.await.unwrap().unwrap();
        log.lock().await.sync_all().await.unwrap();

        let captured = updates.lock().unwrap().clone();
        assert_eq!(captured.len(), 3);
        assert!(captured.contains(&"frame=1".to_string()));
        assert!(captured.contains(&"warning line".to_string()));
        let disk = tokio::fs::read_to_string(log_path).await.unwrap();
        assert!(disk.contains("frame=2"));
        assert!(disk.contains("warning line"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_terminates_descendant_processes() {
        let descendant_pid = Arc::new(std::sync::Mutex::new(None::<u32>));
        let observer: ProcessObserver = {
            let descendant_pid = descendant_pid.clone();
            Arc::new(move |update| {
                if let ProcessUpdate::Line { line, .. } = update {
                    if let Ok(pid) = line.parse() {
                        *descendant_pid.lock().unwrap() = Some(pid);
                    }
                }
            })
        };
        let manager = ProcessManager::new();
        let running_manager = manager.clone();
        let run = tokio::spawn(async move {
            running_manager
                .run(ProcessSpec {
                    executable: PathBuf::from("/bin/sh"),
                    args: vec!["-c".into(), "sleep 30 & echo $!; wait".into()],
                    working_directory: None,
                    log_path: None,
                    observer: Some(observer),
                })
                .await
        });

        for _ in 0..50 {
            if descendant_pid.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pid = descendant_pid.lock().unwrap().expect("descendant PID");
        manager.cancel();
        assert!(matches!(run.await.unwrap(), Err(SplatError::Cancelled)));

        let mut terminated = false;
        for _ in 0..150 {
            if descendant_is_terminated(pid) {
                terminated = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            terminated,
            "descendant {pid} was still running after cancellation"
        );
    }

    /// A killed descendant is reparented to PID 1, and PID 1 does not reap in every
    /// container, so the process can linger as a zombie with its `/proc` entry intact.
    /// The entry being gone and the entry being a zombie both mean the process stopped
    /// running, which is what cancellation has to guarantee.
    #[cfg(target_os = "linux")]
    fn descendant_is_terminated(pid: u32) -> bool {
        let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
            return true;
        };
        status
            .lines()
            .find_map(|line| line.strip_prefix("State:"))
            .map(|state| state.trim_start().starts_with('Z'))
            .unwrap_or(true)
    }

    /// Unix targets without `/proc` reap orphans through PID 1, so a terminated
    /// descendant disappears outright rather than lingering as a visible zombie.
    #[cfg(all(unix, not(target_os = "linux")))]
    fn descendant_is_terminated(pid: u32) -> bool {
        // SAFETY: signal 0 only runs the existence and permission checks for the PID
        // and delivers nothing, so no process state is observed or modified.
        let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
        !alive
    }
}
