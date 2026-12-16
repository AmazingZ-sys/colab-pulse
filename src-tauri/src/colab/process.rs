use std::collections::HashSet;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::colab::models::ExecResult;

/// Hard upper bound per stream (2 MiB) so runaway remote output can never cause OOM.
pub const MAX_STREAM_CAPTURE_BYTES: usize = 2 * 1024 * 1024;

/// Tracks active child PIDs so every spawned subprocess (and its entire process tree)
/// is deterministically terminated on task cancel or app exit.
#[derive(Clone, Default)]
pub struct ChildProcessTracker {
    pids: Arc<Mutex<HashSet<u32>>>,
}

impl ChildProcessTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, pid: u32) {
        if let Ok(mut guard) = self.pids.lock() {
            guard.insert(pid);
        }
    }

    pub fn unregister(&self, pid: u32) {
        if let Ok(mut guard) = self.pids.lock() {
            guard.remove(&pid);
        }
    }

    pub fn list(&self) -> Vec<u32> {
        self.pids
            .lock()
            .map(|g| {
                let mut v: Vec<u32> = g.iter().copied().collect();
                v.sort_unstable();
                v
            })
            .unwrap_or_default()
    }

    pub fn kill_all(&self) {
        let pids = self.list();
        for pid in pids {
            kill_process_tree(pid);
            self.unregister(pid);
        }
    }
}

/// Configure a `tokio::process::Command` for leak-free cross-platform execution:
/// - Always `kill_on_drop(true)`
/// - Windows: hides console popup window (`CREATE_NO_WINDOW`)
/// - Unix: places child in its own process group (`setsid` when `detach_tty` is true,
///   so interactive tools like `colab drivemount` cleanly fall back from `/dev/tty` to stdin;
///   otherwise `setpgid(0, 0)` so we can kill the entire process tree via `killpg`)
pub fn configure_command(cmd: &mut Command, detach_tty: bool) {
    cmd.kill_on_drop(true);

    #[cfg(target_os = "windows")]
    {
        let _ = detach_tty;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    #[cfg(unix)]
    {
        // SAFETY: `setsid` and `setpgid` are async-signal-safe POSIX syscalls.
        unsafe {
            if detach_tty {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        // Ignore EPERM if already session leader
                        let err = std::io::Error::last_os_error();
                        if err.raw_os_error() != Some(libc::EPERM) {
                            return Err(err);
                        }
                    }
                    Ok(())
                });
            } else {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) == -1 {
                        let err = std::io::Error::last_os_error();
                        if err.raw_os_error() != Some(libc::EPERM) {
                            return Err(err);
                        }
                    }
                    Ok(())
                });
            }
        }
    }
}

/// Kill a process and all its descendants cleanly across macOS, Linux, and Windows.
pub fn kill_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }

    #[cfg(unix)]
    {
        let pgid = -(pid as libc::pid_t);
        unsafe {
            // Try SIGTERM on process group first, then SIGKILL.
            libc::kill(pgid, libc::SIGTERM);
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        std::thread::sleep(Duration::from_millis(80));
        unsafe {
            libc::kill(pgid, libc::SIGKILL);
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

/// Read an async stream up to `limit` bytes, draining any excess bytes so the child
/// process never deadlocks on a full pipe buffer, while keeping RAM strictly bounded.
pub async fn read_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> (Vec<u8>, bool) {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 8192];
    let mut truncated = false;

    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let take = (limit - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }

    (buf, truncated)
}

/// Run a command with optional stdin, hard timeout, optional cancellation token,
/// strict memory cap on stdout/stderr, and guaranteed process-tree cleanup.
pub async fn run_bounded_command(
    mut cmd: Command,
    stdin_payload: Option<&[u8]>,
    timeout: Duration,
    cancel: Option<CancellationToken>,
    tracker: &ChildProcessTracker,
) -> Result<ExecResult, String> {
    configure_command(&mut cmd, false);
    cmd.stdin(if stdin_payload.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let started = Instant::now();
    let mut child: Child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn process: {e}"))?;

    let pid = child.id().unwrap_or(0);
    if pid > 0 {
        tracker.register(pid);
    }

    // Write stdin in background or immediately then close EOF so CLI never hangs waiting for stdin.
    if let Some(payload) = stdin_payload {
        if let Some(mut stdin) = child.stdin.take() {
            let data = payload.to_vec();
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
                let _ = stdin.shutdown().await;
            });
        }
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_task = tokio::spawn(async move {
        if let Some(out) = stdout_pipe {
            read_bounded(out, MAX_STREAM_CAPTURE_BYTES).await
        } else {
            (Vec::new(), false)
        }
    });

    let stderr_task = tokio::spawn(async move {
        if let Some(err) = stderr_pipe {
            read_bounded(err, MAX_STREAM_CAPTURE_BYTES).await
        } else {
            (Vec::new(), false)
        }
    });

    let wait_res = async {
        match cancel {
            Some(token) => {
                tokio::select! {
                    biased;
                    _ = token.cancelled() => Err("Cancelled".to_string()),
                    res = tokio::time::timeout(timeout, child.wait()) => {
                        match res {
                            Ok(Ok(status)) => Ok(status),
                            Ok(Err(e)) => Err(format!("Process wait error: {e}")),
                            Err(_) => Err(format!("Command timed out after {}s", timeout.as_secs())),
                        }
                    }
                }
            }
            None => match tokio::time::timeout(timeout, child.wait()).await {
                Ok(Ok(status)) => Ok(status),
                Ok(Err(e)) => Err(format!("Process wait error: {e}")),
                Err(_) => Err(format!("Command timed out after {}s", timeout.as_secs())),
            },
        }
    }
    .await;

    let result = match wait_res {
        Ok(status) => {
            let (out_bytes, out_trunc) = stdout_task.await.unwrap_or_default();
            let (err_bytes, err_trunc) = stderr_task.await.unwrap_or_default();
            Ok(ExecResult {
                exit_code: status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&out_bytes).into_owned(),
                stderr: String::from_utf8_lossy(&err_bytes).into_owned(),
                duration_ms: started.elapsed().as_millis() as u64,
                truncated: out_trunc || err_trunc,
            })
        }
        Err(err_msg) => {
            if pid > 0 {
                kill_process_tree(pid);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            Err(err_msg)
        }
    };

    if pid > 0 {
        tracker.unregister(pid);
    }

    result
}

/// Run a command like `run_bounded_command`, while streaming every stdout/stderr line in real time
/// via `on_line(is_stderr, line)` so users can watch live boot/restore/backup script logs.
pub async fn run_streaming_command<F>(
    mut cmd: Command,
    stdin_payload: Option<&[u8]>,
    timeout: Duration,
    cancel: Option<CancellationToken>,
    tracker: &ChildProcessTracker,
    mut on_line: F,
) -> Result<ExecResult, String>
where
    F: FnMut(bool, &str) + Send,
{
    configure_command(&mut cmd, false);
    cmd.stdin(if stdin_payload.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let started = Instant::now();
    let mut child: Child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn process: {e}"))?;

    let pid = child.id().unwrap_or(0);
    if pid > 0 {
        tracker.register(pid);
    }

    if let Some(payload) = stdin_payload {
        if let Some(mut stdin) = child.stdin.take() {
            let data = payload.to_vec();
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
                let _ = stdin.shutdown().await;
            });
        }
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (line_tx, mut line_rx) = mpsc::channel::<(bool, String)>(256);

    let out_tx = line_tx.clone();
    let stdout_task = tokio::spawn(async move {
        let mut buf = String::new();
        let mut truncated = false;
        if let Some(out) = stdout_pipe {
            let mut reader = BufReader::new(out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if buf.len() + line.len() + 1 <= MAX_STREAM_CAPTURE_BYTES {
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(&line);
                } else {
                    truncated = true;
                }
                if out_tx.send((false, line)).await.is_err() {
                    break;
                }
            }
        }
        (buf, truncated)
    });

    let err_tx = line_tx.clone();
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        let mut truncated = false;
        if let Some(err) = stderr_pipe {
            let mut reader = BufReader::new(err).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if buf.len() + line.len() + 1 <= MAX_STREAM_CAPTURE_BYTES {
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(&line);
                } else {
                    truncated = true;
                }
                if err_tx.send((true, line)).await.is_err() {
                    break;
                }
            }
        }
        (buf, truncated)
    });
    drop(line_tx);

    let deadline = tokio::time::Instant::now() + timeout;
    let mut aborted_err: Option<String> = None;

    loop {
        if let Some(ref tok) = cancel {
            tokio::select! {
                biased;
                _ = tok.cancelled() => {
                    aborted_err = Some("Cancelled".to_string());
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => {
                    aborted_err = Some(format!("Command timed out after {}s", timeout.as_secs()));
                    break;
                }
                msg = line_rx.recv() => {
                    match msg {
                        Some((is_err, line)) => on_line(is_err, &line),
                        None => break,
                    }
                }
            }
        } else {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    aborted_err = Some(format!("Command timed out after {}s", timeout.as_secs()));
                    break;
                }
                msg = line_rx.recv() => {
                    match msg {
                        Some((is_err, line)) => on_line(is_err, &line),
                        None => break,
                    }
                }
            }
        }
    }

    let result = if let Some(err_msg) = aborted_err {
        if pid > 0 {
            kill_process_tree(pid);
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        stdout_task.abort();
        stderr_task.abort();
        Err(err_msg)
    } else {
        let status_res = tokio::time::timeout(Duration::from_secs(15), child.wait()).await;
        let (stdout, out_trunc) = stdout_task.await.unwrap_or_default();
        let (stderr, err_trunc) = stderr_task.await.unwrap_or_default();
        match status_res {
            Ok(Ok(status)) => Ok(ExecResult {
                exit_code: status.code().unwrap_or(-1),
                stdout,
                stderr,
                duration_ms: started.elapsed().as_millis() as u64,
                truncated: out_trunc || err_trunc,
            }),
            Ok(Err(e)) => Err(format!("Process wait error: {e}")),
            Err(_) => {
                if pid > 0 {
                    kill_process_tree(pid);
                }
                let _ = child.kill().await;
                Err(format!("Command timed out after {}s", timeout.as_secs()))
            }
        }
    };

    if pid > 0 {
        tracker.unregister(pid);
    }

    result
}
