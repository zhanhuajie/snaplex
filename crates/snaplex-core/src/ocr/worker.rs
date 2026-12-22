use crate::models::{OcrOutput, ProcessMemoryStats, Result, SnaplexError};
use crate::ocr::RapidOcrModelConfig;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
const MIN_REQUEST_TIMEOUT_MS: u64 = 50;
const MEMORY_STATS_MAX_TIMEOUT: Duration = Duration::from_secs(5);
const READ_POLL_SLICE: Duration = Duration::from_millis(50);
const MAX_WORKER_LINE_BYTES: usize = 16 * 1024 * 1024;
const STDOUT_CHANNEL_CAPACITY: usize = 16;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum WorkerRequest {
    RecognizeFile {
        image_path: PathBuf,
        config: RapidOcrModelConfig,
    },
    Warmup {
        config: RapidOcrModelConfig,
    },
    MemoryStats,
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorkerResponse {
    Ok { output: OcrOutput },
    WarmedUp,
    Memory { stats: ProcessMemoryStats },
    ShutdownAck,
    Err { message: String },
}

/// Entrypoint for short-lived `--ocr-worker` subprocess mode.
/// Keeps all ONNX Runtime allocations completely isolated from the main tray process;
/// when idle timeout expires or `Shutdown` is sent, process exit returns 100% of memory to the OS.
#[cfg(feature = "ocr-rapidocr")]
pub fn run_ocr_worker_stdio() -> Result<()> {
    use crate::ocr::{current_process_memory_stats, RapidOcrManager};

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut manager: Option<(RapidOcrModelConfig, RapidOcrManager)> = None;

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        let req: WorkerRequest = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(e) => {
                let resp = WorkerResponse::Err {
                    message: format!("invalid request json: {e}"),
                };
                writeln!(stdout, "{}", serde_json::to_string(&resp).unwrap())?;
                stdout.flush()?;
                continue;
            }
        };

        let resp = match req {
            WorkerRequest::RecognizeFile { image_path, config } => {
                let needs_reload = manager
                    .as_ref()
                    .map(|(cur_cfg, _)| cur_cfg != &config)
                    .unwrap_or(true);
                if needs_reload {
                    manager = Some((config.clone(), RapidOcrManager::new(config)));
                }
                let (_, mgr) = manager.as_ref().unwrap();
                match mgr.recognize_file(&image_path) {
                    Ok(output) => WorkerResponse::Ok { output },
                    Err(e) => WorkerResponse::Err {
                        message: e.to_string(),
                    },
                }
            }
            WorkerRequest::Warmup { config } => {
                let needs_reload = manager
                    .as_ref()
                    .map(|(cur_cfg, _)| cur_cfg != &config)
                    .unwrap_or(true);
                if needs_reload {
                    manager = Some((config.clone(), RapidOcrManager::new(config)));
                }
                let (_, mgr) = manager.as_ref().unwrap();
                match mgr.ensure_loaded() {
                    Ok(()) => WorkerResponse::WarmedUp,
                    Err(e) => WorkerResponse::Err {
                        message: e.to_string(),
                    },
                }
            }
            WorkerRequest::MemoryStats => WorkerResponse::Memory {
                stats: current_process_memory_stats(),
            },
            WorkerRequest::Shutdown => {
                let resp = WorkerResponse::ShutdownAck;
                writeln!(stdout, "{}", serde_json::to_string(&resp).unwrap())?;
                stdout.flush()?;
                break;
            }
        };

        writeln!(stdout, "{}", serde_json::to_string(&resp).unwrap())?;
        stdout.flush()?;
    }

    Ok(())
}

#[cfg(windows)]
struct KillOnCloseJob {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for KillOnCloseJob {}

#[cfg(windows)]
impl KillOnCloseJob {
    fn create_and_assign(child: &Child) -> Option<Self> {
        use std::mem::size_of;
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set_ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_ok();
            if !set_ok {
                let _ = CloseHandle(job);
                return None;
            }
            let child_handle = HANDLE(child.as_raw_handle());
            if AssignProcessToJobObject(job, child_handle).is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Self { handle: job })
        }
    }
}

#[cfg(windows)]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(windows)]
struct OwnedProcessHandle(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for OwnedProcessHandle {}

#[cfg(windows)]
impl OwnedProcessHandle {
    fn duplicate_from_child(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{DuplicateHandle, DUPLICATE_HANDLE_OPTIONS, HANDLE};
        use windows::Win32::System::Threading::{GetCurrentProcess, PROCESS_TERMINATE};

        unsafe {
            let current = GetCurrentProcess();
            let src = HANDLE(child.as_raw_handle());
            let mut dup = HANDLE::default();
            DuplicateHandle(
                current,
                src,
                current,
                &mut dup,
                PROCESS_TERMINATE.0,
                false,
                DUPLICATE_HANDLE_OPTIONS(0),
            )
            .ok()?;
            Some(Self(dup))
        }
    }

    fn terminate(&self) {
        use windows::Win32::System::Threading::TerminateProcess;
        unsafe {
            let _ = TerminateProcess(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for OwnedProcessHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
struct ActiveProcessKiller {
    job: Option<KillOnCloseJob>,
    proc_handle: Option<OwnedProcessHandle>,
}

#[cfg(windows)]
impl ActiveProcessKiller {
    fn from_child(child: &Child) -> Self {
        Self {
            job: KillOnCloseJob::create_and_assign(child),
            proc_handle: OwnedProcessHandle::duplicate_from_child(child),
        }
    }

    fn terminate_now(self) {
        // Drop the job handle first so the entire process tree (including grandchildren)
        // terminates atomically without relying on numeric PID lookup.
        drop(self.job);
        if let Some(handle) = self.proc_handle {
            handle.terminate();
            drop(handle);
        }
    }
}

#[cfg(unix)]
struct ActiveProcessKiller {
    pid: libc::pid_t,
}

#[cfg(unix)]
impl ActiveProcessKiller {
    fn from_child(child: &Child) -> Self {
        Self {
            pid: child.id() as libc::pid_t,
        }
    }

    fn terminate_now(self) {
        if self.pid > 0 {
            unsafe {
                let _ = libc::kill(self.pid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(not(any(windows, unix)))]
struct ActiveProcessKiller;

#[cfg(not(any(windows, unix)))]
impl ActiveProcessKiller {
    fn from_child(_child: &Child) -> Self {
        Self
    }

    fn terminate_now(self) {}
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            let s = String::from_utf8(buf).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("ocr worker stdout invalid utf-8: {e}"),
                )
            })?;
            return Ok(Some(s));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len().saturating_add(take) > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("ocr worker stdout line exceeded {max_bytes} bytes"),
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            let s = String::from_utf8(buf).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("ocr worker stdout invalid utf-8: {e}"),
                )
            })?;
            return Ok(Some(s));
        }
        let len = available.len();
        if buf.len().saturating_add(len) > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("ocr worker stdout line exceeded {max_bytes} bytes"),
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

struct RunningWorker {
    child: Child,
    stdin: ChildStdin,
    stdout_rx: mpsc::Receiver<std::io::Result<Option<String>>>,
    last_used: Instant,
}

enum ReadLineOutcome {
    Line(String),
    Eof,
    IoError(std::io::Error),
    Timeout,
    Closed,
}

fn clamp_timeout_ms(timeout: Duration, min_ms: u64) -> u64 {
    timeout
        .as_millis()
        .clamp(min_ms as u128, u64::MAX as u128) as u64
}

/// Parent-side client managing a short-lived OCR worker child process with idle auto-termination
/// and per-request timeout protection.
pub struct OcrWorkerClient {
    worker_exe: PathBuf,
    worker_args: Vec<String>,
    idle_timeout_ms: AtomicU64,
    request_timeout_ms: AtomicU64,
    closed: AtomicBool,
    terminated_on_close: AtomicBool,
    active_pid: AtomicU32,
    /// Owned process/job termination handle for the currently running worker.
    /// Lock ordering: always `inner` -> `active_killer` (or `active_killer` alone in `close()`).
    active_killer: Mutex<Option<ActiveProcessKiller>>,
    inner: Mutex<Option<RunningWorker>>,
}

impl OcrWorkerClient {
    pub fn new(worker_exe: PathBuf, worker_args: Vec<String>, idle_timeout: Duration) -> Self {
        Self {
            worker_exe,
            worker_args,
            idle_timeout_ms: AtomicU64::new(clamp_timeout_ms(idle_timeout, 1000)),
            request_timeout_ms: AtomicU64::new(DEFAULT_REQUEST_TIMEOUT_MS),
            closed: AtomicBool::new(false),
            terminated_on_close: AtomicBool::new(false),
            active_pid: AtomicU32::new(0),
            active_killer: Mutex::new(None),
            inner: Mutex::new(None),
        }
    }

    pub fn with_request_timeout(self, timeout: Duration) -> Self {
        self.set_request_timeout(timeout);
        self
    }

    pub fn set_request_timeout(&self, timeout: Duration) {
        self.request_timeout_ms.store(
            clamp_timeout_ms(timeout, MIN_REQUEST_TIMEOUT_MS),
            Ordering::Release,
        );
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms.load(Ordering::Acquire))
    }

    fn memory_stats_timeout(&self) -> Duration {
        self.request_timeout().min(MEMORY_STATS_MAX_TIMEOUT)
    }

    pub fn set_idle_timeout(&self, idle_timeout: Duration) {
        self.idle_timeout_ms
            .store(clamp_timeout_ms(idle_timeout, 1000), Ordering::Release);
    }

    pub fn is_running(&self) -> bool {
        self.active_pid.load(Ordering::Acquire) != 0
    }

    pub fn active_pid(&self) -> Option<u32> {
        let pid = self.active_pid.load(Ordering::Acquire);
        (pid != 0).then_some(pid)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn terminate_active_killer(&self) -> bool {
        let killer = self.active_killer.lock().take();
        if let Some(killer) = killer {
            killer.terminate_now();
            true
        } else {
            false
        }
    }

    fn clear_active_killer(&self) {
        let killer = self.active_killer.lock().take();
        drop(killer);
    }

    /// Check if an existing worker exited while idle or buffered unsolicited stdout lines.
    /// Returns `true` if the worker is healthy and ready for a new request, or `false` if
    /// there is no live worker (cleaning up any dead slot).
    fn prepare_existing_worker(&self, slot: &mut Option<RunningWorker>) -> bool {
        let dead = match slot.as_mut() {
            Some(w) => {
                if !matches!(w.child.try_wait(), Ok(None)) {
                    true
                } else {
                    let mut broken = false;
                    loop {
                        match w.stdout_rx.try_recv() {
                            Ok(Ok(Some(_stale_line))) => continue,
                            Ok(Ok(None))
                            | Ok(Err(_))
                            | Err(mpsc::TryRecvError::Disconnected) => {
                                broken = true;
                                break;
                            }
                            Err(mpsc::TryRecvError::Empty) => break,
                        }
                    }
                    broken
                }
            }
            None => return false,
        };
        if dead {
            self.terminate_worker(slot);
            false
        } else {
            true
        }
    }

    fn ensure_started<'a>(&self, guard: &'a mut Option<RunningWorker>) -> Result<&'a mut RunningWorker> {
        if self.closed.load(Ordering::Acquire) {
            return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
        }
        let _ = self.prepare_existing_worker(guard);
        if guard.is_none() {
            let mut cmd = Command::new(&self.worker_exe);
            cmd.args(&self.worker_args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());

            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }

            let mut child = cmd
                .spawn()
                .map_err(|e| SnaplexError::Ocr(format!("spawn ocr worker failed: {e}")))?;

            if self.closed.load(Ordering::Acquire) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
            }

            let killer = ActiveProcessKiller::from_child(&child);
            let pid = child.id();
            let Some(stdin) = child.stdin.take() else {
                killer.terminate_now();
                let _ = child.kill();
                let _ = child.wait();
                return Err(SnaplexError::Ocr("worker stdin unavailable".into()));
            };
            let Some(stdout) = child.stdout.take() else {
                drop(stdin);
                killer.terminate_now();
                let _ = child.kill();
                let _ = child.wait();
                return Err(SnaplexError::Ocr("worker stdout unavailable".into()));
            };

            let (stdout_tx, stdout_rx) = mpsc::sync_channel(STDOUT_CHANNEL_CAPACITY);
            let spawn_reader = std::thread::Builder::new()
                .name("snaplex-ocr-stdout".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stdout);
                    loop {
                        match read_bounded_line(&mut reader, MAX_WORKER_LINE_BYTES) {
                            Ok(None) => {
                                let _ = stdout_tx.send(Ok(None));
                                break;
                            }
                            Ok(Some(line)) => {
                                if stdout_tx.send(Ok(Some(line))).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = stdout_tx.send(Err(e));
                                break;
                            }
                        }
                    }
                });
            if let Err(e) = spawn_reader {
                drop(stdin);
                killer.terminate_now();
                let _ = child.kill();
                let _ = child.wait();
                return Err(SnaplexError::Ocr(format!(
                    "spawn ocr stdout reader failed: {e}"
                )));
            }

            if self.closed.load(Ordering::Acquire) {
                drop(stdin);
                drop(stdout_rx);
                killer.terminate_now();
                let _ = child.kill();
                let _ = child.wait();
                return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
            }

            *self.active_killer.lock() = Some(killer);
            self.active_pid.store(pid, Ordering::Release);
            *guard = Some(RunningWorker {
                child,
                stdin,
                stdout_rx,
                last_used: Instant::now(),
            });
        }
        Ok(guard.as_mut().unwrap())
    }

    fn terminate_worker(&self, slot: &mut Option<RunningWorker>) {
        // Clear active_pid BEFORE terminating/dropping child handle so readers never observe a freed PID.
        self.active_pid.store(0, Ordering::Release);
        let _ = self.terminate_active_killer();
        if let Some(mut w) = slot.take() {
            drop(w.stdin);
            let _ = w.child.kill();
            let _ = w.child.wait();
        }
    }

    fn read_response_line(
        &self,
        slot: &mut Option<RunningWorker>,
        timeout: Duration,
    ) -> ReadLineOutcome {
        let deadline = Instant::now().checked_add(timeout);

        loop {
            if self.closed.load(Ordering::Acquire) {
                self.terminate_worker(slot);
                self.terminated_on_close.store(true, Ordering::Release);
                return ReadLineOutcome::Closed;
            }

            let slice = match deadline {
                Some(dl) => match dl.checked_duration_since(Instant::now()) {
                    Some(remaining) => remaining.min(READ_POLL_SLICE),
                    None => {
                        self.terminate_worker(slot);
                        return ReadLineOutcome::Timeout;
                    }
                },
                None => READ_POLL_SLICE,
            };

            let recv_res = {
                let Some(w) = slot.as_ref() else {
                    return ReadLineOutcome::Eof;
                };
                w.stdout_rx.recv_timeout(slice)
            };

            match recv_res {
                Ok(Ok(Some(line))) => return ReadLineOutcome::Line(line),
                Ok(Ok(None)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let was_closed = self.closed.load(Ordering::Acquire);
                    self.terminate_worker(slot);
                    if was_closed {
                        self.terminated_on_close.store(true, Ordering::Release);
                        return ReadLineOutcome::Closed;
                    }
                    return ReadLineOutcome::Eof;
                }
                Ok(Err(e)) => {
                    let was_closed = self.closed.load(Ordering::Acquire);
                    self.terminate_worker(slot);
                    if was_closed {
                        self.terminated_on_close.store(true, Ordering::Release);
                        return ReadLineOutcome::Closed;
                    }
                    return ReadLineOutcome::IoError(e);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.closed.load(Ordering::Acquire) {
                        self.terminate_worker(slot);
                        self.terminated_on_close.store(true, Ordering::Release);
                        return ReadLineOutcome::Closed;
                    }
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        self.terminate_worker(slot);
                        return ReadLineOutcome::Timeout;
                    }
                }
            }
        }
    }

    fn shutdown_slot(&self, slot: &mut Option<RunningWorker>) -> bool {
        if let Some(mut w) = slot.take() {
            let _ = writeln!(
                w.stdin,
                "{}",
                serde_json::to_string(&WorkerRequest::Shutdown).unwrap()
            );
            let _ = w.stdin.flush();
            // Drop stdin immediately so the worker also observes EOF if Shutdown was missed.
            drop(w.stdin);
            let deadline = Instant::now() + Duration::from_millis(500);
            let mut exited_cleanly = false;
            loop {
                match w.child.try_wait() {
                    Ok(Some(_)) => {
                        exited_cleanly = true;
                        break;
                    }
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    _ => break,
                }
            }
            self.active_pid.store(0, Ordering::Release);
            if exited_cleanly {
                self.clear_active_killer();
            } else {
                let _ = self.terminate_active_killer();
                let _ = w.child.kill();
                let _ = w.child.wait();
            }
            true
        } else {
            self.active_pid.store(0, Ordering::Release);
            self.clear_active_killer();
            false
        }
    }

    /// Pre-spawn the worker subprocess and eagerly load RapidOCR ONNX models if not already running.
    /// Non-blocking when another OCR request is in flight (`try_lock`) or the worker is already warm.
    pub fn warmup(&self, config: RapidOcrModelConfig) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
        }
        let Some(mut guard) = self.inner.try_lock() else {
            return Ok(());
        };
        if self.prepare_existing_worker(&mut guard) {
            return Ok(());
        }
        let w = self.ensure_started(&mut guard)?;
        let req = WorkerRequest::Warmup { config };
        let payload = serde_json::to_string(&req).unwrap();
        if let Err(e) = writeln!(w.stdin, "{payload}").and_then(|_| w.stdin.flush()) {
            let was_closed = self.closed.load(Ordering::Acquire);
            self.terminate_worker(&mut guard);
            if was_closed {
                self.terminated_on_close.store(true, Ordering::Release);
                return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
            }
            return Err(SnaplexError::Ocr(format!("write warmup to ocr worker failed: {e}")));
        }

        let timeout = self.request_timeout();
        let line = match self.read_response_line(&mut guard, timeout) {
            ReadLineOutcome::Line(line) => line,
            ReadLineOutcome::Timeout => {
                return Err(SnaplexError::Ocr(format!(
                    "ocr worker warmup timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            ReadLineOutcome::Closed => {
                return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
            }
            ReadLineOutcome::Eof => {
                return Err(SnaplexError::Ocr("ocr worker exited during warmup".into()));
            }
            ReadLineOutcome::IoError(e) => {
                return Err(SnaplexError::Ocr(format!(
                    "read warmup from ocr worker failed: {e}"
                )));
            }
        };
        if let Some(w) = guard.as_mut() {
            w.last_used = Instant::now();
        }

        match serde_json::from_str::<WorkerResponse>(&line)
            .map_err(|e| SnaplexError::Ocr(format!("parse worker warmup response: {e}")))?
        {
            WorkerResponse::WarmedUp => Ok(()),
            WorkerResponse::Err { message } => Err(SnaplexError::Ocr(message)),
            _ => Err(SnaplexError::Ocr("unexpected worker warmup response".into())),
        }
    }

    pub fn recognize_file(
        &self,
        image_path: PathBuf,
        config: RapidOcrModelConfig,
    ) -> Result<OcrOutput> {
        let mut guard = self.inner.lock();
        let w = self.ensure_started(&mut guard)?;
        let req = WorkerRequest::RecognizeFile { image_path, config };
        let payload = serde_json::to_string(&req).unwrap();
        if let Err(e) = writeln!(w.stdin, "{payload}").and_then(|_| w.stdin.flush()) {
            let was_closed = self.closed.load(Ordering::Acquire);
            self.terminate_worker(&mut guard);
            if was_closed {
                self.terminated_on_close.store(true, Ordering::Release);
                return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
            }
            return Err(SnaplexError::Ocr(format!("write to ocr worker failed: {e}")));
        }

        let timeout = self.request_timeout();
        let line = match self.read_response_line(&mut guard, timeout) {
            ReadLineOutcome::Line(line) => line,
            ReadLineOutcome::Timeout => {
                return Err(SnaplexError::Ocr(format!(
                    "ocr worker request timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            ReadLineOutcome::Closed => {
                return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
            }
            ReadLineOutcome::Eof => {
                return Err(SnaplexError::Ocr("ocr worker exited unexpectedly".into()));
            }
            ReadLineOutcome::IoError(e) => {
                return Err(SnaplexError::Ocr(format!(
                    "read from ocr worker failed: {e}"
                )));
            }
        };
        if let Some(w) = guard.as_mut() {
            w.last_used = Instant::now();
        }

        match serde_json::from_str::<WorkerResponse>(&line)
            .map_err(|e| SnaplexError::Ocr(format!("parse worker response: {e}")))?
        {
            WorkerResponse::Ok { output } => Ok(output),
            WorkerResponse::Err { message } => Err(SnaplexError::Ocr(message)),
            _ => Err(SnaplexError::Ocr("unexpected worker response".into())),
        }
    }

    pub fn worker_memory_stats(&self) -> Result<Option<ProcessMemoryStats>> {
        let mut guard = self.inner.lock();
        if !self.prepare_existing_worker(&mut guard) {
            return Ok(None);
        }
        let w = guard.as_mut().unwrap();
        let req = WorkerRequest::MemoryStats;
        let payload = serde_json::to_string(&req).unwrap();
        if writeln!(w.stdin, "{payload}")
            .and_then(|_| w.stdin.flush())
            .is_err()
        {
            self.terminate_worker(&mut guard);
            return Ok(None);
        }

        let timeout = self.memory_stats_timeout();
        let line = match self.read_response_line(&mut guard, timeout) {
            ReadLineOutcome::Line(line) => line,
            ReadLineOutcome::Timeout => {
                return Err(SnaplexError::Ocr(format!(
                    "ocr worker memory stats timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            ReadLineOutcome::Closed | ReadLineOutcome::Eof | ReadLineOutcome::IoError(_) => {
                return Ok(None);
            }
        };
        match serde_json::from_str::<WorkerResponse>(&line)
            .map_err(|e| SnaplexError::Ocr(format!("parse worker memory response: {e}")))?
        {
            WorkerResponse::Memory { stats } => Ok(Some(stats)),
            _ => Ok(None),
        }
    }

    /// Terminate worker if idle past `idle_timeout`. Returns `true` if a running worker was shut down.
    /// Does not permanently close the client, so future OCR requests can respawn on demand.
    pub fn shutdown_if_idle(&self) -> bool {
        let Some(mut guard) = self.inner.try_lock() else {
            // An OCR request is actively using the worker right now; definitely not idle.
            return false;
        };
        let idle_timeout = Duration::from_millis(self.idle_timeout_ms.load(Ordering::Acquire));
        let should_stop = guard
            .as_ref()
            .map(|w| w.last_used.elapsed() >= idle_timeout)
            .unwrap_or(false);
        if should_stop {
            self.shutdown_slot(&mut guard)
        } else {
            false
        }
    }

    /// Gracefully shut down the currently running worker (if any) without closing the client.
    pub fn shutdown(&self) -> bool {
        let mut guard = self.inner.lock();
        self.shutdown_slot(&mut guard)
    }

    /// Permanently close the client (for application exit):
    /// - Blocks any future `recognize_file` call from spawning a new `--ocr-worker` subprocess.
    /// - Shuts down an idle worker gracefully, OR force-terminates an in-flight/hung worker
    ///   without deadlocking on `self.inner`.
    pub fn close(&self) -> bool {
        self.closed.store(true, Ordering::SeqCst);
        let mut killed_any = false;
        loop {
            if let Some(mut guard) = self.inner.try_lock_for(Duration::from_millis(50)) {
                let shutdown_any = self.shutdown_slot(&mut guard);
                let aborted_any = self.terminated_on_close.swap(false, Ordering::AcqRel);
                return shutdown_any || killed_any || aborted_any;
            }
            // Another thread is holding `self.inner` inside blocking child stdio I/O.
            // Terminate the active worker process tree via owned kernel handles (zero PID-reuse risk).
            if self.terminate_active_killer() {
                killed_any = true;
            }
        }
    }
}

impl Drop for OcrWorkerClient {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn is_process_alive(pid: u32) -> bool {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        if pid == 0 {
            return false;
        }
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code).is_ok();
            let _ = CloseHandle(handle);
            ok && code == STILL_ACTIVE.0 as u32
        }
    }

    #[test]
    fn close_unblocks_inflight_hung_worker_and_blocks_respawn() {
        // Spawn a real long-running Windows child that never writes to stdout until stdin closes/killed
        let client = Arc::new(OcrWorkerClient::new(
            PathBuf::from("cmd.exe"),
            vec!["/C".into(), "more".into()],
            Duration::from_secs(60),
        ));

        let client_bg = client.clone();
        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        let cfg_bg = cfg.clone();
        let req_handle = std::thread::spawn(move || {
            client_bg.recognize_file(PathBuf::from("dummy.png"), cfg_bg)
        });

        // Wait until the worker subprocess is actually spawned and blocking on stdout
        let wait_deadline = Instant::now() + Duration::from_secs(3);
        let mut spawned_pid = None;
        while Instant::now() < wait_deadline {
            if let Some(pid) = client.active_pid() {
                spawned_pid = Some(pid);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid = spawned_pid.expect("worker subprocess should have spawned");
        assert!(client.is_running());

        // Closing while `recognize_file` holds the mutex must NOT deadlock and must kill the child
        let t0 = Instant::now();
        let closed_any = client.close();
        let close_elapsed = t0.elapsed();
        assert!(closed_any, "close() should report terminating active worker");
        assert!(
            close_elapsed < Duration::from_secs(2),
            "close() must not hang on in-flight worker (took {:?})",
            close_elapsed
        );
        assert!(client.is_closed());
        assert!(!client.is_running());

        let req_res = req_handle.join().expect("request thread join");
        assert!(req_res.is_err(), "in-flight request should return Err after close()");
        assert!(!is_process_alive(pid), "terminated worker PID {pid} must not remain alive");

        // Any subsequent request after close() must fail immediately and never respawn
        let after = client.recognize_file(PathBuf::from("dummy.png"), cfg.clone());
        assert!(after.is_err());
        assert!(!client.is_running());

        // Warmup after close() must also fail immediately without spawning
        let after_warmup = client.warmup(cfg);
        assert!(after_warmup.is_err());
        assert!(!client.is_running());
    }

    #[test]
    fn warmup_request_and_response_serde_roundtrip() {
        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        let req_json = serde_json::to_string(&WorkerRequest::Warmup { config: cfg.clone() }).unwrap();
        let req: WorkerRequest = serde_json::from_str(&req_json).unwrap();
        match req {
            WorkerRequest::Warmup { config } => assert_eq!(config, cfg),
            _ => panic!("expected Warmup variant"),
        }

        let resp_json = serde_json::to_string(&WorkerResponse::WarmedUp).unwrap();
        let resp: WorkerResponse = serde_json::from_str(&resp_json).unwrap();
        assert!(matches!(resp, WorkerResponse::WarmedUp));
    }

    struct TempFileGuard(Vec<PathBuf>);

    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            for path in &self.0 {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn unique_temp_path(prefix: &str, ext: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "snaplex_test_{prefix}_{}_{n}.{ext}",
            std::process::id()
        ))
    }

    #[test]
    fn recognize_file_timeout_kills_hung_worker_releases_lock_and_preserves_respawned_worker() {
        let script_path = unique_temp_path("ocr_timeout_recover", "cmd");
        let marker_path = unique_temp_path("ocr_timeout_marker", "flag");
        let _cleanup = TempFileGuard(vec![script_path.clone(), marker_path.clone()]);

        let ok_json = serde_json::to_string(&WorkerResponse::Ok {
            output: OcrOutput {
                raw_text: "recovered".into(),
                merged_text: "recovered".into(),
                blocks: Vec::new(),
                elapsed_ms: 5,
                engine: "mock-worker".into(),
            },
        })
        .unwrap();
        let mem_json = serde_json::to_string(&WorkerResponse::Memory {
            stats: ProcessMemoryStats {
                working_set_bytes: 4096,
                private_usage_bytes: 2048,
            },
        })
        .unwrap();

        let script = format!(
            "@echo off\r\n\
             if exist \"{marker}\" goto respond\r\n\
             type nul > \"{marker}\"\r\n\
             ping -n 30 127.0.0.1 >nul\r\n\
             exit /b 0\r\n\
             :respond\r\n\
             set /p req1=\r\n\
             echo {ok_json}\r\n\
             set /p req2=\r\n\
             echo {mem_json}\r\n\
             ping -n 30 127.0.0.1 >nul\r\n",
            marker = marker_path.display(),
        );
        std::fs::write(&script_path, script).expect("write mock worker script");

        let client = Arc::new(
            OcrWorkerClient::new(
                PathBuf::from("cmd.exe"),
                vec!["/C".into(), script_path.to_string_lossy().into_owned()],
                Duration::from_secs(60),
            )
            .with_request_timeout(Duration::from_millis(250)),
        );

        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        let client_bg = client.clone();
        let cfg_bg = cfg.clone();
        let t0 = Instant::now();
        let handle = std::thread::spawn(move || {
            client_bg.recognize_file(PathBuf::from("dummy.png"), cfg_bg)
        });

        // Observe the PID of the first (hung) worker while the request is in flight.
        let mut first_pid = None;
        let observe_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < observe_deadline {
            if let Some(pid) = client.active_pid() {
                first_pid = Some(pid);
                break;
            }
            if handle.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        let res1 = handle.join().expect("first request thread join");
        let elapsed1 = t0.elapsed();
        let err_msg = res1.expect_err("hung worker must time out").to_string();
        assert!(
            err_msg.contains("timed out"),
            "expected timeout error, got: {err_msg}"
        );
        assert!(
            elapsed1 < Duration::from_secs(2),
            "timed-out recognize_file should unblock promptly (took {:?})",
            elapsed1
        );
        assert!(
            !client.is_running(),
            "client must clear running worker after timeout"
        );
        if let Some(pid1) = first_pid {
            assert!(
                !is_process_alive(pid1),
                "timed-out worker PID {pid1} must be terminated"
            );
        }

        // Next request must acquire the released lock, respawn a fresh worker, and succeed.
        let out = client
            .recognize_file(PathBuf::from("dummy.png"), cfg)
            .expect("second request should recover on fresh worker");
        assert_eq!(out.merged_text, "recovered");
        let pid2 = client
            .active_pid()
            .expect("recovered worker should remain running");
        if let Some(pid1) = first_pid {
            assert_ne!(pid2, pid1, "recovered worker must be a fresh process");
        }
        assert!(is_process_alive(pid2), "fresh worker should be alive");

        // Wait past another timeout window to ensure no delayed cleanup kills the new worker.
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            is_process_alive(pid2),
            "fresh worker PID {pid2} must not be killed by previous request timeout"
        );

        let stats = client
            .worker_memory_stats()
            .expect("memory stats on healthy respawned worker")
            .expect("stats should be Some while worker is alive");
        assert_eq!(stats.working_set_bytes, 4096);
        assert_eq!(stats.private_usage_bytes, 2048);

        assert!(client.close());
        assert!(!is_process_alive(pid2));
    }

    #[test]
    fn warmup_timeout_terminates_hung_worker_and_releases_lock() {
        let client = Arc::new(
            OcrWorkerClient::new(
                PathBuf::from("cmd.exe"),
                vec!["/C".into(), "ping -n 30 127.0.0.1 >nul".into()],
                Duration::from_secs(60),
            )
            .with_request_timeout(Duration::from_millis(200)),
        );

        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        let client_bg = client.clone();
        let t0 = Instant::now();
        let handle = std::thread::spawn(move || client_bg.warmup(cfg));

        let mut pid = None;
        let observe_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < observe_deadline {
            if let Some(p) = client.active_pid() {
                pid = Some(p);
                break;
            }
            if handle.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        let err = handle
            .join()
            .expect("warmup thread join")
            .expect_err("hung warmup must time out");
        assert!(
            err.to_string().contains("timed out"),
            "expected timeout error, got: {err}"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "warmup timeout took too long: {:?}",
            t0.elapsed()
        );
        assert!(!client.is_running());
        if let Some(p) = pid {
            assert!(!is_process_alive(p), "hung warmup PID {p} must be killed");
        }
        // Mutex must be released after timeout.
        assert!(!client.shutdown());
    }

    #[test]
    fn worker_memory_stats_timeout_terminates_hung_worker_and_releases_lock() {
        let script_path = unique_temp_path("ocr_mem_timeout", "cmd");
        let _cleanup = TempFileGuard(vec![script_path.clone()]);

        let warmed_json = serde_json::to_string(&WorkerResponse::WarmedUp).unwrap();
        let script = format!(
            "@echo off\r\n\
             set /p req1=\r\n\
             echo {warmed_json}\r\n\
             ping -n 30 127.0.0.1 >nul\r\n"
        );
        std::fs::write(&script_path, script).expect("write mock mem-timeout script");

        let client = OcrWorkerClient::new(
            PathBuf::from("cmd.exe"),
            vec!["/C".into(), script_path.to_string_lossy().into_owned()],
            Duration::from_secs(60),
        )
        .with_request_timeout(Duration::from_millis(200));

        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        client.warmup(cfg).expect("initial warmup should succeed");
        let pid = client.active_pid().expect("worker should be running after warmup");
        assert!(is_process_alive(pid));

        let t0 = Instant::now();
        let err = client
            .worker_memory_stats()
            .expect_err("hung memory stats request must time out");
        assert!(
            err.to_string().contains("timed out"),
            "expected timeout error, got: {err}"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "memory stats timeout took too long: {:?}",
            t0.elapsed()
        );
        assert!(!client.is_running());
        assert!(!is_process_alive(pid), "hung worker PID {pid} must be killed");
        // Mutex must be released after timeout.
        assert!(!client.shutdown());
    }

    #[test]
    fn close_unblocks_truly_silent_inflight_hung_worker() {
        let client = Arc::new(
            OcrWorkerClient::new(
                PathBuf::from("cmd.exe"),
                vec!["/C".into(), "ping -n 30 127.0.0.1 >nul".into()],
                Duration::from_secs(60),
            )
            .with_request_timeout(Duration::from_secs(30)),
        );

        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        let client_bg = client.clone();
        let req_handle = std::thread::spawn(move || {
            client_bg.recognize_file(PathBuf::from("dummy.png"), cfg)
        });

        let wait_deadline = Instant::now() + Duration::from_secs(3);
        let mut spawned_pid = None;
        while Instant::now() < wait_deadline {
            if let Some(pid) = client.active_pid() {
                spawned_pid = Some(pid);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid = spawned_pid.expect("silent hung worker should have spawned");
        assert!(client.is_running());

        let t0 = Instant::now();
        let closed_any = client.close();
        let close_elapsed = t0.elapsed();
        assert!(closed_any, "close() must report terminating the hung worker");
        assert!(
            close_elapsed < Duration::from_secs(2),
            "close() must unblock silent hung worker promptly (took {:?})",
            close_elapsed
        );
        assert!(req_handle.join().expect("request join").is_err());
        assert!(!client.is_running());
        assert!(!is_process_alive(pid), "hung worker PID {pid} must be dead");
        // Calling close() a second time should report false.
        assert!(!client.close());
    }

    #[test]
    fn concurrent_caller_succeeds_immediately_after_previous_request_times_out() {
        let script_path = unique_temp_path("ocr_concurrent_timeout", "cmd");
        let marker_path = unique_temp_path("ocr_concurrent_marker", "flag");
        let _cleanup = TempFileGuard(vec![script_path.clone(), marker_path.clone()]);

        let ok_json = serde_json::to_string(&WorkerResponse::Ok {
            output: OcrOutput {
                raw_text: "concurrent-ok".into(),
                merged_text: "concurrent-ok".into(),
                blocks: Vec::new(),
                elapsed_ms: 3,
                engine: "mock-worker".into(),
            },
        })
        .unwrap();

        let script = format!(
            "@echo off\r\n\
             if exist \"{marker}\" goto respond\r\n\
             type nul > \"{marker}\"\r\n\
             ping -n 30 127.0.0.1 >nul\r\n\
             exit /b 0\r\n\
             :respond\r\n\
             set /p req1=\r\n\
             echo {ok_json}\r\n\
             ping -n 30 127.0.0.1 >nul\r\n",
            marker = marker_path.display(),
        );
        std::fs::write(&script_path, script).expect("write concurrent timeout script");

        let client = Arc::new(
            OcrWorkerClient::new(
                PathBuf::from("cmd.exe"),
                vec!["/C".into(), script_path.to_string_lossy().into_owned()],
                Duration::from_secs(60),
            )
            .with_request_timeout(Duration::from_millis(250)),
        );

        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        let c1 = client.clone();
        let cfg1 = cfg.clone();
        let h1 = std::thread::spawn(move || c1.recognize_file(PathBuf::from("a.png"), cfg1));

        // Wait until worker #1 is live and holding `self.inner`.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut pid1 = None;
        while Instant::now() < deadline {
            if let Some(p) = client.active_pid() {
                pid1 = Some(p);
                break;
            }
            if h1.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // Launch caller #2 while caller #1 is still blocked on the hung worker.
        let c2 = client.clone();
        let cfg2 = cfg.clone();
        let h2 = std::thread::spawn(move || c2.recognize_file(PathBuf::from("b.png"), cfg2));

        let res1 = h1.join().expect("caller 1 join");
        assert!(
            res1.expect_err("caller 1 must time out")
                .to_string()
                .contains("timed out")
        );

        let out2 = h2
            .join()
            .expect("caller 2 join")
            .expect("contending caller 2 must succeed on respawned worker");
        assert_eq!(out2.merged_text, "concurrent-ok");

        let pid2 = client.active_pid().expect("respawned worker should be live");
        if let Some(p1) = pid1 {
            assert!(!is_process_alive(p1), "hung worker PID {p1} must be dead");
            assert_ne!(pid2, p1, "caller 2 must run on a fresh worker");
        }
        assert!(is_process_alive(pid2));
        std::thread::sleep(Duration::from_millis(350));
        assert!(
            is_process_alive(pid2),
            "caller 2 worker PID {pid2} must not be killed by caller 1 cleanup"
        );
        assert!(client.close());
        assert!(!is_process_alive(pid2));
    }

    #[test]
    fn idle_exited_worker_is_transparently_respawned_on_next_request() {
        let script_path = unique_temp_path("ocr_idle_crash", "cmd");
        let marker_path = unique_temp_path("ocr_idle_crash_marker", "flag");
        let _cleanup = TempFileGuard(vec![script_path.clone(), marker_path.clone()]);

        let warmed_json = serde_json::to_string(&WorkerResponse::WarmedUp).unwrap();
        let ok_json = serde_json::to_string(&WorkerResponse::Ok {
            output: OcrOutput {
                raw_text: "respawned-after-idle-exit".into(),
                merged_text: "respawned-after-idle-exit".into(),
                blocks: Vec::new(),
                elapsed_ms: 4,
                engine: "mock-worker".into(),
            },
        })
        .unwrap();

        let script = format!(
            "@echo off\r\n\
             if exist \"{marker}\" goto healthy\r\n\
             type nul > \"{marker}\"\r\n\
             set /p req1=\r\n\
             echo {warmed_json}\r\n\
             exit /b 0\r\n\
             :healthy\r\n\
             set /p req1=\r\n\
             echo {ok_json}\r\n\
             ping -n 30 127.0.0.1 >nul\r\n",
            marker = marker_path.display(),
        );
        std::fs::write(&script_path, script).expect("write idle-crash script");

        let client = OcrWorkerClient::new(
            PathBuf::from("cmd.exe"),
            vec!["/C".into(), script_path.to_string_lossy().into_owned()],
            Duration::from_secs(60),
        )
        .with_request_timeout(Duration::from_secs(3));

        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        client.warmup(cfg.clone()).expect("initial warmup succeeds");
        let pid1 = client.active_pid().expect("first worker had a PID");

        // Wait until first worker finishes exiting on its own while idle.
        let exit_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < exit_deadline && is_process_alive(pid1) {
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(!is_process_alive(pid1), "first worker should have exited while idle");

        // Next recognize_file must transparently detect the dead worker, respawn, and succeed.
        let out = client
            .recognize_file(PathBuf::from("c.png"), cfg)
            .expect("recognize_file should transparently respawn dead idle worker");
        assert_eq!(out.merged_text, "respawned-after-idle-exit");
        let pid2 = client.active_pid().expect("respawned worker must be live");
        assert_ne!(pid2, pid1);
        assert!(is_process_alive(pid2));
        assert!(client.close());
        assert!(!is_process_alive(pid2));
    }

    #[test]
    fn read_bounded_line_rejects_oversized_lines_and_handles_valid_lines() {
        let mut cursor = std::io::Cursor::new(b"hello\nworld".to_vec());
        assert_eq!(
            read_bounded_line(&mut cursor, 16).unwrap().as_deref(),
            Some("hello\n")
        );
        assert_eq!(
            read_bounded_line(&mut cursor, 16).unwrap().as_deref(),
            Some("world")
        );
        assert_eq!(read_bounded_line(&mut cursor, 16).unwrap(), None);

        let mut oversized_nl = std::io::Cursor::new(b"0123456789abcdef\n".to_vec());
        let err = read_bounded_line(&mut oversized_nl, 8).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        let mut oversized_no_nl = std::io::Cursor::new(b"0123456789abcdef".to_vec());
        let err2 = read_bounded_line(&mut oversized_no_nl, 8).unwrap_err();
        assert_eq!(err2.kind(), std::io::ErrorKind::InvalidData);
    }
}
