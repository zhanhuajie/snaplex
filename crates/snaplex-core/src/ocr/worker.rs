use crate::models::{OcrOutput, ProcessMemoryStats, Result, SnaplexError};
use crate::ocr::RapidOcrModelConfig;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
fn terminate_process_by_pid(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
fn terminate_process_by_pid(_pid: u32) {}

struct RunningWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    last_used: Instant,
    #[cfg(windows)]
    _job: Option<KillOnCloseJob>,
}

/// Parent-side client managing a short-lived OCR worker child process with idle auto-termination.
pub struct OcrWorkerClient {
    worker_exe: PathBuf,
    worker_args: Vec<String>,
    idle_timeout_ms: AtomicU64,
    closed: AtomicBool,
    active_pid: AtomicU32,
    inner: Mutex<Option<RunningWorker>>,
}

impl OcrWorkerClient {
    pub fn new(worker_exe: PathBuf, worker_args: Vec<String>, idle_timeout: Duration) -> Self {
        Self {
            worker_exe,
            worker_args,
            idle_timeout_ms: AtomicU64::new((idle_timeout.as_millis() as u64).max(1000)),
            closed: AtomicBool::new(false),
            active_pid: AtomicU32::new(0),
            inner: Mutex::new(None),
        }
    }

    pub fn set_idle_timeout(&self, idle_timeout: Duration) {
        self.idle_timeout_ms
            .store((idle_timeout.as_millis() as u64).max(1000), Ordering::Release);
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

    fn ensure_started<'a>(&self, guard: &'a mut Option<RunningWorker>) -> Result<&'a mut RunningWorker> {
        if self.closed.load(Ordering::Acquire) {
            return Err(SnaplexError::Ocr("ocr worker client is closed".into()));
        }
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

            #[cfg(windows)]
            let job = KillOnCloseJob::create_and_assign(&child);

            let pid = child.id();
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| SnaplexError::Ocr("worker stdin unavailable".into()))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| SnaplexError::Ocr("worker stdout unavailable".into()))?;
            self.active_pid.store(pid, Ordering::Release);
            *guard = Some(RunningWorker {
                child,
                stdin,
                stdout: BufReader::new(stdout),
                last_used: Instant::now(),
                #[cfg(windows)]
                _job: job,
            });
        }
        Ok(guard.as_mut().unwrap())
    }

    fn terminate_worker(&self, slot: &mut Option<RunningWorker>) {
        if let Some(mut w) = slot.take() {
            drop(w.stdin);
            let _ = w.child.kill();
            let _ = w.child.wait();
        }
        self.active_pid.store(0, Ordering::Release);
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
            loop {
                match w.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    _ => {
                        let _ = w.child.kill();
                        let _ = w.child.wait();
                        break;
                    }
                }
            }
            self.active_pid.store(0, Ordering::Release);
            true
        } else {
            self.active_pid.store(0, Ordering::Release);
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
        if guard.is_some() {
            return Ok(());
        }
        let w = self.ensure_started(&mut guard)?;
        let req = WorkerRequest::Warmup { config };
        let payload = serde_json::to_string(&req).unwrap();
        if let Err(e) = writeln!(w.stdin, "{payload}").and_then(|_| w.stdin.flush()) {
            self.terminate_worker(&mut guard);
            return Err(SnaplexError::Ocr(format!("write warmup to ocr worker failed: {e}")));
        }

        let mut line = String::new();
        let n = match w.stdout.read_line(&mut line) {
            Ok(n) => n,
            Err(e) => {
                self.terminate_worker(&mut guard);
                return Err(SnaplexError::Ocr(format!("read warmup from ocr worker failed: {e}")));
            }
        };
        if n == 0 {
            self.terminate_worker(&mut guard);
            return Err(SnaplexError::Ocr("ocr worker exited during warmup".into()));
        }
        w.last_used = Instant::now();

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
            self.terminate_worker(&mut guard);
            return Err(SnaplexError::Ocr(format!("write to ocr worker failed: {e}")));
        }

        let mut line = String::new();
        let n = match w.stdout.read_line(&mut line) {
            Ok(n) => n,
            Err(e) => {
                self.terminate_worker(&mut guard);
                return Err(SnaplexError::Ocr(format!("read from ocr worker failed: {e}")));
            }
        };
        if n == 0 {
            self.terminate_worker(&mut guard);
            return Err(SnaplexError::Ocr("ocr worker exited unexpectedly".into()));
        }
        w.last_used = Instant::now();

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
        let Some(w) = guard.as_mut() else {
            return Ok(None);
        };
        let req = WorkerRequest::MemoryStats;
        let payload = serde_json::to_string(&req).unwrap();
        if writeln!(w.stdin, "{payload}")
            .and_then(|_| w.stdin.flush())
            .is_err()
        {
            self.terminate_worker(&mut guard);
            return Ok(None);
        }
        let mut line = String::new();
        let n = match w.stdout.read_line(&mut line) {
            Ok(n) => n,
            Err(_) => {
                self.terminate_worker(&mut guard);
                return Ok(None);
            }
        };
        if n == 0 {
            self.terminate_worker(&mut guard);
            return Ok(None);
        }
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
                return self.shutdown_slot(&mut guard) || killed_any;
            }
            // Another thread is holding `self.inner` inside blocking child stdio I/O.
            // Force-terminate the active child PID so `read_line` unblocks with EOF immediately.
            let pid = self.active_pid.load(Ordering::Acquire);
            if pid != 0 {
                terminate_process_by_pid(pid);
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
}
