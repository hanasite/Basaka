mod common;

use std::time::Duration;

use basaka_git::GitCmd;

use common::TestRepo;

#[test]
fn run_captures_stdout_code_and_stderr() {
    let t = TestRepo::new();
    let cmd = GitCmd::new(t.path());

    let ok = cmd.run(&["rev-parse", "--is-inside-work-tree"]).unwrap();
    assert_eq!(ok.code, 0);
    assert_eq!(ok.stdout_lossy().trim(), "true");
    assert!(ok.stderr.is_empty());

    let missing = cmd.run(&["rev-parse", "--verify", "no-such-ref"]).unwrap();
    assert_ne!(missing.code, 0);
    assert!(!missing.stderr.is_empty());
}

#[test]
fn run_checked_maps_nonzero_exit_to_command_failed() {
    let t = TestRepo::new();
    let cmd = GitCmd::new(t.path());

    let err = cmd
        .run_checked(&["rev-parse", "--verify", "no-such-ref"])
        .expect_err("non-zero exit must fail");
    assert_eq!(err.code(), "COMMAND_FAILED");
    match err {
        basaka_core::BasakaError::CommandFailed { code, stderr } => {
            assert_ne!(code, 0);
            assert!(!stderr.is_empty());
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let ok = cmd
        .run_checked(&["rev-parse", "--is-inside-work-tree"])
        .unwrap();
    assert_eq!(ok.code, 0);
}

#[test]
fn timeout_kills_command_and_returns_timeout() {
    let t = TestRepo::new();
    let result = GitCmd::new(t.path())
        .with_timeout(Duration::from_millis(200))
        .run(&["-c", "alias.wait=!sleep 2", "wait"]);
    let err = result.expect_err("slow command must time out");
    assert_eq!(err.code(), "TIMEOUT");
}

#[test]
fn missing_cwd_maps_to_io_not_git_not_found() {
    let t = TestRepo::uninitialized();
    let missing = t.sibling("no-such-dir");
    let err = GitCmd::new(&missing).run(&["status"]).err().unwrap();
    assert_eq!(err.code(), "IO");
}

#[test]
fn run_with_input_pipes_stdin() {
    let t = TestRepo::new();
    let out = GitCmd::new(t.path())
        .run_with_input(&["hash-object", "--stdin"], b"hello\n")
        .unwrap();
    assert_eq!(out.code, 0);
    assert_eq!(
        out.stdout_lossy().trim(),
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );
}

#[test]
fn run_with_input_reports_nonzero_exit() {
    let t = TestRepo::uninitialized();
    let out = GitCmd::new(t.path())
        .run_with_input(&["not-a-git-command"], b"x\n")
        .unwrap();
    assert_ne!(out.code, 0);
}
