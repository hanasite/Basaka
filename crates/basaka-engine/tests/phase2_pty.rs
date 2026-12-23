//! Direct PTY tests against the fixture agent binary.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use basaka_engine::pty::{spawn_pty, PtySpawnSpec, DEFAULT_COLS, DEFAULT_ROWS, OUTPUT_RING_BYTES};

const FIXTURE_AGENT: &str = env!("CARGO_BIN_EXE_basaka-fixture-agent");

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "basaka-pty-test-{name}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn spec(temp: &TempDir, env: &[(&str, &str)]) -> PtySpawnSpec {
    let mut map = BTreeMap::new();
    for (key, value) in env {
        map.insert((*key).to_string(), (*value).to_string());
    }
    PtySpawnSpec {
        program: PathBuf::from(FIXTURE_AGENT),
        args: vec![
            "--session-id".into(),
            "00000000-0000-0000-0000-000000000001".into(),
        ],
        cwd: temp.path().to_path_buf(),
        env: map,
        env_removed: vec!["CLAUDECODE".into(), "BASAKA_HOOK_TOKEN".into()],
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
    }
}

async fn wait_for_output(
    session: &basaka_engine::pty::PtySession,
    needle: &str,
    timeout: Duration,
) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let snap = session.output_snapshot();
        let text = String::from_utf8_lossy(&snap.bytes).into_owned();
        if text.contains(needle) {
            return text;
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for {needle:?}; output tail: {text:?}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_file(path: &Path, timeout: Duration) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.trim().is_empty() {
                return text;
            }
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for file {}", path.display());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn pty_spawn_io_resize_exit() {
    let temp = TempDir::new("io");
    let spawned = spawn_pty(&spec(&temp, &[("FAKE_AGENT_MODE", "interactive")])).unwrap();
    let session = spawned.session.clone();
    assert!(session.pid() > 0);
    let mut exit_rx = spawned.exit_rx;
    let _output_rx = spawned.output_rx;

    wait_for_output(&session, "FAKE-AGENT-READY", Duration::from_secs(10)).await;
    assert_eq!(session.write_input(b"ping\r").unwrap(), 5);
    wait_for_output(&session, "PONG", Duration::from_secs(5)).await;

    session.resize(120, 40).unwrap();
    assert!(session.resize(0, 40).is_err());
    let snap = session.output_snapshot();
    assert!(!snap.truncated);

    assert_eq!(session.write_input(b"exit 7\r").unwrap(), 7);
    let exit = tokio::time::timeout(Duration::from_secs(10), &mut exit_rx)
        .await
        .expect("child exit timeout")
        .unwrap();
    assert_eq!(exit.exit_code, Some(7));
    assert_eq!(exit.signal, None);
}

#[tokio::test]
async fn pty_passes_args_and_env_and_honors_env_removed() {
    let temp = TempDir::new("env");
    let env_dir = temp.path().join("env");
    let args_file = temp.path().join("args.txt");
    let env_dir_str = env_dir.to_string_lossy().into_owned();
    let args_file_str = args_file.to_string_lossy().into_owned();
    let spawned = spawn_pty(&spec(
        &temp,
        &[
            ("FAKE_AGENT_MODE", "interactive"),
            ("FAKE_AGENT_ENV_DIR", &env_dir_str),
            ("FAKE_AGENT_ARGS_FILE", &args_file_str),
            ("ANTHROPIC_AUTH_TOKEN", "placeholder-provider-token"),
            ("BASAKA_HOOK_TOKEN", "removed-before-spawn"),
        ],
    ))
    .unwrap();
    let session = spawned.session.clone();
    wait_for_output(&session, "FAKE-AGENT-READY", Duration::from_secs(10)).await;

    let env_text = wait_for_file(&env_dir.join("env.txt"), Duration::from_secs(5)).await;
    assert!(env_text.contains("ANTHROPIC_AUTH_TOKEN=placeholder-provider-token"));
    assert!(!env_text.contains("BASAKA_HOOK_TOKEN"));
    assert!(!env_text.contains("removed-before-spawn"));
    let args_text = std::fs::read_to_string(&args_file).unwrap();
    assert!(args_text.contains("--session-id"));
    assert!(args_text.contains("00000000-0000-0000-0000-000000000001"));

    session.write_input(b"quit\r").unwrap();
    let exit = tokio::time::timeout(Duration::from_secs(10), spawned.exit_rx)
        .await
        .expect("child exit timeout")
        .unwrap();
    assert_eq!(exit.exit_code, Some(0));
}

#[tokio::test]
async fn pty_output_ring_keeps_last_256k() {
    let temp = TempDir::new("ring");
    let spawned = spawn_pty(&spec(&temp, &[("FAKE_AGENT_MODE", "big:300000")])).unwrap();
    let session = spawned.session.clone();
    let _keep_rx = spawned.output_rx;
    let mut exit_rx = spawned.exit_rx;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let snap = session.output_snapshot();
        if snap.truncated && snap.total_bytes >= 300_000 {
            assert_eq!(snap.bytes.len(), OUTPUT_RING_BYTES);
            if snap.bytes.ends_with(b"BIG-DONE\n") || snap.bytes.ends_with(b"BIG-DONE\r\n") {
                break;
            }
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "ring did not overflow: total={} len={}",
                snap.total_bytes,
                snap.bytes.len()
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    session.kill_tree();
    let _ = tokio::time::timeout(Duration::from_secs(10), &mut exit_rx).await;
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit: i32, process_id: u32) -> *mut c_void;
        fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    unsafe { kill(pid as i32, 0) == 0 }
}

#[cfg(not(any(windows, unix)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[tokio::test]
async fn pty_kill_tree_terminates_child_processes() {
    let temp = TempDir::new("kill");
    let pid_file = temp.path().join("child.pid");
    let pid_file_str = pid_file.to_string_lossy().into_owned();
    let spawned = spawn_pty(&spec(
        &temp,
        &[
            ("FAKE_AGENT_MODE", "spawn-child"),
            ("FAKE_AGENT_CHILD_PID_FILE", &pid_file_str),
        ],
    ))
    .unwrap();
    let session = spawned.session.clone();
    let _keep_rx = spawned.output_rx;
    let mut exit_rx = spawned.exit_rx;

    wait_for_output(&session, "FAKE-AGENT-READY", Duration::from_secs(10)).await;
    let child_pid: u32 = wait_for_file(&pid_file, Duration::from_secs(5))
        .await
        .trim()
        .parse()
        .expect("child pid");
    assert!(pid_alive(child_pid), "helper child should be alive");

    session.kill_tree();
    let exit = tokio::time::timeout(Duration::from_secs(10), &mut exit_rx)
        .await
        .expect("root exit timeout")
        .unwrap();
    let _ = exit;

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while pid_alive(child_pid) {
        if std::time::Instant::now() >= deadline {
            panic!("child process {child_pid} survived kill_tree");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn pty_drop_cleans_descendants_after_root_exit() {
    let temp = TempDir::new("orphan");
    let pid_file = temp.path().join("child.pid");
    let pid_file_str = pid_file.to_string_lossy().into_owned();
    let spawned = spawn_pty(&spec(
        &temp,
        &[
            ("FAKE_AGENT_MODE", "spawn-child-exit"),
            ("FAKE_AGENT_CHILD_PID_FILE", &pid_file_str),
        ],
    ))
    .unwrap();
    let basaka_engine::pty::SpawnedPty {
        session,
        output_rx: _keep_rx,
        exit_rx,
    } = spawned;
    let exit = tokio::time::timeout(Duration::from_secs(10), exit_rx)
        .await
        .expect("root exit timeout")
        .unwrap();
    assert_eq!(exit.exit_code, Some(0));
    let child_pid: u32 = wait_for_file(&pid_file, Duration::from_secs(5))
        .await
        .trim()
        .parse()
        .expect("child pid");
    assert!(pid_alive(child_pid), "helper child should outlive root");

    drop(session);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while pid_alive(child_pid) {
        if std::time::Instant::now() >= deadline {
            panic!("descendant process {child_pid} survived session drop");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
