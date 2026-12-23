//! PTY process host built on `portable-pty`.
//!
//! Spawns an agent process inside a pseudo terminal, streams raw output to a
//! tokio channel while retaining the last 256 KiB in a ring buffer for
//! `run.attach`, and exposes input/resize/kill-tree controls.
//!
//! Process-tree termination:
//! - Windows: `taskkill /PID <pid> /T /F` plus a direct `TerminateProcess`
//!   fallback through `portable-pty`'s child killer. [pending verification] A
//!   Job Object would close the tiny race between spawn and assignment; the
//!   taskkill tree walk is the v0.1 strategy.
//! - Unix: the child is a session leader (`setsid` inside portable-pty) so
//!   `kill(-pid, SIGKILL)` reaches its process group. [pending verification]

use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use basaka_agent::LaunchPlan;
use basaka_core::{BasakaError, Result};
use portable_pty::{
    native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize,
};
use tokio::sync::{mpsc, oneshot};

/// Bytes kept in the replay/attach ring buffer (last 256 KiB).
pub const OUTPUT_RING_BYTES: usize = 256 * 1024;
/// Default terminal dimensions.
pub const DEFAULT_COLS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 24;

const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(15);

/// Snapshot of the output ring buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputSnapshot {
    pub bytes: Vec<u8>,
    /// True when older output was dropped because the ring overflowed.
    pub truncated: bool,
    pub total_bytes: u64,
}

/// Bounded byte ring retaining the tail of PTY output.
pub struct OutputRing {
    inner: Mutex<RingState>,
    capacity: usize,
}

struct RingState {
    buf: VecDeque<u8>,
    truncated: bool,
    total: u64,
}

impl OutputRing {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            inner: Mutex::new(RingState {
                buf: VecDeque::with_capacity(capacity.min(64 * 1024)),
                truncated: false,
                total: 0,
            }),
            capacity,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn push(&self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.total = state.total.saturating_add(data.len() as u64);
        if data.len() >= self.capacity {
            state.buf.clear();
            state.buf.extend(&data[data.len() - self.capacity..]);
            state.truncated = true;
            return;
        }
        let overflow = (state.buf.len() + data.len()).saturating_sub(self.capacity);
        if overflow > 0 {
            let keep = state.buf.len() - overflow;
            if keep == 0 {
                state.buf.clear();
            } else {
                state.buf.drain(..overflow);
            }
            state.truncated = true;
        }
        state.buf.extend(data);
    }

    pub fn snapshot(&self) -> OutputSnapshot {
        let state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        OutputSnapshot {
            bytes: state.buf.iter().copied().collect(),
            truncated: state.truncated,
            total_bytes: state.total,
        }
    }
}

/// Resolved PTY spawn inputs. Deliberately not `Debug`: `env` may carry the
/// provider token and hook token.
#[derive(Clone)]
pub struct PtySpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub env_removed: Vec<String>,
    pub cols: u16,
    pub rows: u16,
}

impl PtySpawnSpec {
    pub fn from_launch_plan(plan: &LaunchPlan) -> Self {
        Self {
            program: plan.program.clone(),
            args: plan.args.clone(),
            cwd: plan.cwd.clone(),
            env: plan.env.clone(),
            env_removed: plan.env_removed.clone(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
        }
    }
}

/// Process exit status as reported by the PTY child.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PtyExit {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

/// PTY session handle plus the output and exit receivers produced by spawn.
pub struct SpawnedPty {
    pub session: Arc<PtySession>,
    pub output_rx: mpsc::UnboundedReceiver<Vec<u8>>,
    pub exit_rx: oneshot::Receiver<PtyExit>,
}

/// Live pseudo-terminal with its child process.
pub struct PtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    _child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    pid: u32,
    ring: Arc<OutputRing>,
}

impl PtySession {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn ring(&self) -> Arc<OutputRing> {
        self.ring.clone()
    }

    pub fn output_snapshot(&self) -> OutputSnapshot {
        self.ring.snapshot()
    }

    pub fn write_input(&self, data: &[u8]) -> Result<usize> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| BasakaError::Internal("pty writer mutex poisoned".into()))?;
        writer.write_all(data)?;
        writer.flush()?;
        Ok(data.len())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        if cols == 0 || rows == 0 {
            return Err(BasakaError::Internal("pty size must be non-zero".into()));
        }
        let master = self
            .master
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| BasakaError::Internal(format!("pty resize failed: {err}")))
    }

    fn kill_direct(&self) {
        let mut killer = self
            .killer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = killer.kill();
    }

    /// Terminate the child and its descendants.
    pub fn kill_tree(&self) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let pid = self.pid.to_string();
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid, "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            self.kill_direct();
        }
        #[cfg(unix)]
        {
            let rc = unsafe { libc::kill(-(self.pid as i32), libc::SIGKILL) };
            if rc != 0 {
                self.kill_direct();
            }
        }
        #[cfg(not(any(windows, unix)))]
        {
            self.kill_direct();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        // Always clean the process group/descendants: the root may have
        // exited normally while leaving children behind.
        // [pending verification] On Windows `taskkill /T /F` cannot walk a
        // tree whose root already exited; the integration test passes, which
        // suggests ConPTY/portable-pty teardown also closes console-attached
        // descendants, but a Job Object would make that guarantee explicit.
        self.kill_tree();
    }
}

fn pty_size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.max(1),
        rows: rows.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Spawn `spec` inside a fresh PTY.
pub fn spawn_pty(spec: &PtySpawnSpec) -> Result<SpawnedPty> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(pty_size(spec.cols, spec.rows))
        .map_err(|err| BasakaError::Internal(format!("openpty failed: {err}")))?;
    let PtyPair { slave, master } = pair;

    let mut cmd = CommandBuilder::new(&spec.program);
    cmd.args(&spec.args);
    cmd.cwd(&spec.cwd);
    for (key, value) in &spec.env {
        cmd.env(key, value);
    }
    for key in &spec.env_removed {
        cmd.env_remove(key);
    }

    let mut child = slave
        .spawn_command(cmd)
        .map_err(|err| BasakaError::Internal(format!("pty spawn failed: {err}")))?;
    drop(slave);
    let pid = match child.process_id() {
        Some(pid) => pid,
        None => {
            let _ = child.kill();
            return Err(BasakaError::Internal("spawned child has no pid".into()));
        }
    };
    let killer = child.clone_killer();
    let reader = match master.try_clone_reader() {
        Ok(reader) => reader,
        Err(err) => {
            let _ = child.kill();
            return Err(BasakaError::Internal(format!(
                "pty reader setup failed: {err}"
            )));
        }
    };
    let writer = match master.take_writer() {
        Ok(writer) => writer,
        Err(err) => {
            let _ = child.kill();
            return Err(BasakaError::Internal(format!(
                "pty writer setup failed: {err}"
            )));
        }
    };

    let ring = Arc::new(OutputRing::new(OUTPUT_RING_BYTES));
    let (output_tx, output_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (exit_tx, exit_rx) = oneshot::channel::<PtyExit>();

    let writer = Arc::new(Mutex::new(writer));

    // Reader thread: drains the PTY master into the ring and output channel.
    // ConPTY emits a cursor-position request (ESC [ 6 n) at startup and waits
    // for a reply before painting child output; headless hosts must answer.
    let reader_ring = ring.clone();
    let reader_writer = writer.clone();
    let reader_thread = thread::Builder::new()
        .name("basaka-pty-reader".into())
        .spawn(move || {
            let mut reader = reader;
            let mut buf = [0u8; 8192];
            let mut tail: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        reader_ring.push(&buf[..n]);
                        let _ = output_tx.send(buf[..n].to_vec());
                        tail.extend_from_slice(&buf[..n]);
                        while let Some(pos) = tail.windows(4).position(|w| w == b"\x1b[6n") {
                            if let Ok(mut writer) = reader_writer.lock() {
                                let _ = writer.write_all(b"\x1b[1;1R");
                                let _ = writer.flush();
                            }
                            tail.drain(..pos + 4);
                        }
                        if tail.len() > 8 {
                            let keep = tail.len() - 8;
                            tail.drain(..keep);
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
        .map_err(BasakaError::Io)?;

    // Waiter thread: polls try_wait so the child killer stays accessible.
    let child = Arc::new(Mutex::new(child));
    let wait_child = child.clone();
    let waiter_thread = thread::Builder::new()
        .name("basaka-pty-waiter".into())
        .spawn(move || {
            let mut reported = PtyExit::default();
            loop {
                let status = {
                    let mut guard = wait_child
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.try_wait()
                };
                match status {
                    Ok(Some(status)) => {
                        reported = PtyExit {
                            exit_code: status
                                .signal()
                                .is_none()
                                .then(|| i32::try_from(status.exit_code()).ok())
                                .flatten(),
                            signal: status.signal().map(str::to_string),
                        };
                        break;
                    }
                    Ok(None) => thread::sleep(CHILD_POLL_INTERVAL),
                    Err(_) => break,
                }
            }
            let _ = exit_tx.send(reported);
        })
        .map_err(BasakaError::Io)?;
    // Threads are detached; they exit on PTY EOF / child exit.
    drop(reader_thread);
    drop(waiter_thread);

    let session = Arc::new(PtySession {
        master: Mutex::new(master),
        writer,
        killer: Mutex::new(killer),
        _child: child,
        pid,
        ring,
    });
    Ok(SpawnedPty {
        session,
        output_rx,
        exit_rx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_ring_keeps_last_bytes_and_marks_truncation() {
        let ring = OutputRing::new(16);
        ring.push(b"0123456789");
        let snap = ring.snapshot();
        assert_eq!(snap.bytes, b"0123456789");
        assert!(!snap.truncated);
        assert_eq!(snap.total_bytes, 10);

        ring.push(b"abcdef");
        let snap = ring.snapshot();
        assert_eq!(snap.bytes, b"0123456789abcdef");
        assert!(!snap.truncated);
        assert_eq!(snap.total_bytes, 16);

        ring.push(b"gh");
        let snap = ring.snapshot();
        assert_eq!(snap.bytes, b"23456789abcdefgh");
        assert!(snap.truncated);
        assert_eq!(snap.total_bytes, 18);

        ring.push(b"0123456789abcdefghij");
        let snap = ring.snapshot();
        assert_eq!(snap.bytes, b"456789abcdefghij");
        assert!(snap.truncated);
        assert_eq!(snap.total_bytes, 38);
    }

    #[test]
    fn output_ring_handles_chunks_larger_than_capacity() {
        let ring = OutputRing::new(8);
        ring.push(b"hello");
        ring.push(b"0123456789ABCDEF");
        let snap = ring.snapshot();
        assert_eq!(snap.bytes, b"89ABCDEF");
        assert!(snap.truncated);
    }
}
