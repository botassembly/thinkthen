#![cfg(test)]
//! Kill-failure and missing-exit stop behavior cannot be forced deterministically
//! through OS process APIs, so these drive the stop seam directly.

use super::children::{ManagedChild, Stoppable, stop_managed, stop_with};
use std::collections::VecDeque;
use std::io;
use std::process::ExitStatus;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct StubChild {
    group_results: VecDeque<io::Result<()>>,
    leader_kill: Option<io::ErrorKind>,
    polls_until_exit: Option<usize>,
    group_kills: usize,
    leader_kills: usize,
    wait_calls: usize,
}

impl StubChild {
    fn new(
        group_results: Vec<io::Result<()>>,
        leader_kill: Option<io::ErrorKind>,
        polls_until_exit: Option<usize>,
    ) -> Self {
        Self {
            group_results: group_results.into(),
            leader_kill,
            polls_until_exit,
            group_kills: 0,
            leader_kills: 0,
            wait_calls: 0,
        }
    }
}

impl Stoppable for StubChild {
    fn kill_group(&mut self) -> io::Result<()> {
        self.group_kills += 1;
        self.group_results.pop_front().unwrap_or(Ok(()))
    }

    fn kill_leader(&mut self) -> io::Result<()> {
        self.leader_kills += 1;
        match self.leader_kill {
            None => Ok(()),
            Some(kind) => Err(io::Error::new(kind, "leader kill failed")),
        }
    }

    fn try_wait_leader(&mut self) -> io::Result<Option<ExitStatus>> {
        self.wait_calls += 1;
        match self.polls_until_exit {
            Some(polls) if self.wait_calls >= polls => Ok(Some(exited())),
            _ => Ok(None),
        }
    }
}

fn exited() -> ExitStatus {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::from_raw(0)
    }
    #[cfg(windows)]
    {
        std::os::windows::process::ExitStatusExt::from_raw(0)
    }
}

fn group_err(kind: io::ErrorKind) -> io::Result<()> {
    Err(io::Error::new(kind, "group kill failed"))
}

#[test]
fn group_kill_failure_kills_leader_reaps_it_and_returns_error() {
    let mut child = StubChild::new(
        vec![
            group_err(io::ErrorKind::PermissionDenied),
            group_err(io::ErrorKind::PermissionDenied),
        ],
        None,
        Some(1),
    );
    let started = Instant::now();
    let error = stop_with(&mut child, Duration::from_secs(1)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(child.group_kills, 2);
    assert_eq!(child.leader_kills, 1);
    assert_eq!(child.wait_calls, 1);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn group_kill_failure_with_stuck_leader_returns_within_limit() {
    let mut child = StubChild::new(
        vec![group_err(io::ErrorKind::PermissionDenied)],
        Some(io::ErrorKind::Other),
        None,
    );
    let started = Instant::now();
    let error = stop_with(&mut child, Duration::from_millis(40)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(child.group_kills, 1);
    assert_eq!(child.leader_kills, 1);
    assert!(child.wait_calls >= 2);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn group_kill_retry_after_reaping_leader_succeeds_when_group_is_killed() {
    let mut child = StubChild::new(
        vec![
            group_err(io::ErrorKind::PermissionDenied),
            Ok(()),
            Err(io::Error::from_raw_os_error(3)),
        ],
        None,
        Some(1),
    );
    stop_with(&mut child, Duration::from_secs(1)).unwrap();
    assert_eq!(
        child.group_kills,
        if cfg!(target_os = "macos") { 3 } else { 2 }
    );
    assert_eq!(child.leader_kills, 1);
    assert_eq!(child.wait_calls, 1);
}

#[cfg(unix)]
#[test]
fn group_kill_retry_after_reaping_leader_succeeds_when_group_is_gone() {
    let mut child = StubChild::new(
        vec![
            group_err(io::ErrorKind::PermissionDenied),
            Err(io::Error::from_raw_os_error(3)),
        ],
        None,
        Some(1),
    );
    stop_with(&mut child, Duration::from_secs(1)).unwrap();
    assert_eq!(child.group_kills, 2);
    assert_eq!(child.leader_kills, 1);
    assert_eq!(child.wait_calls, 1);
}

#[test]
fn missing_exit_returns_timeout_within_limit() {
    let mut child = StubChild::new(vec![Ok(())], None, None);
    let started = Instant::now();
    let error = stop_with(&mut child, Duration::from_millis(40)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(child.group_kills, 1);
    assert_eq!(child.leader_kills, 0);
    assert!(child.wait_calls >= 2);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn exit_after_polling_succeeds_and_second_stop_does_not_rekill() {
    let child = Mutex::new(ManagedChild::new(StubChild::new(
        vec![Ok(()), Err(io::Error::from_raw_os_error(3))],
        None,
        Some(3),
    )));
    stop_managed(&child, Duration::from_secs(1)).unwrap();
    stop_managed(&child, Duration::from_secs(1)).unwrap();
    let state = child.lock().unwrap();
    assert_eq!(
        state.child.group_kills,
        if cfg!(target_os = "macos") { 2 } else { 1 }
    );
    assert_eq!(state.child.leader_kills, 0);
    assert_eq!(state.child.wait_calls, 3);
}

#[cfg(target_os = "macos")]
#[test]
fn group_kill_retries_until_exited_descendants_are_reaped() {
    let mut child = StubChild::new(
        vec![
            Ok(()),
            Err(io::Error::from_raw_os_error(1)), // EPERM
            Err(io::Error::from_raw_os_error(1)),
            Err(io::Error::from_raw_os_error(3)), // ESRCH
        ],
        None,
        Some(1),
    );
    assert_eq!(
        stop_with(&mut child, Duration::from_secs(1)).unwrap(),
        exited()
    );
    assert_eq!(child.group_kills, 4);
    assert_eq!(child.leader_kills, 0);
    assert_eq!(child.wait_calls, 1);
}

#[cfg(target_os = "macos")]
#[test]
fn persistent_group_after_leader_exit_times_out() {
    // The stub keeps accepting group kills without ever reporting ESRCH.
    let mut child = StubChild::new(vec![], None, Some(1));
    let error = stop_with(&mut child, Duration::ZERO).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(child.group_kills, 2);
    assert_eq!(child.wait_calls, 1);
}

fn exited_command() -> std::process::Command {
    #[cfg(unix)]
    {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", ":"]);
        command
    }
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "exit", "0"]);
        command
    }
}

#[test]
fn stopping_an_already_exited_command_succeeds() {
    use command_group::CommandGroup;

    let mut command = exited_command();
    let mut child = command.group().spawn().unwrap();
    let status = child.inner().wait().unwrap();
    assert!(status.success());
    let stopped = stop_with(&mut child, Duration::from_secs(1)).unwrap();
    assert_eq!(stopped, status);
}

#[test]
fn stopping_an_unreaped_exited_command_succeeds() {
    use command_group::CommandGroup;
    use std::io::Read;
    use std::process::Stdio;

    let mut command = exited_command();
    command.stdout(Stdio::piped());
    let mut child = command.group().spawn().unwrap();
    let mut stdout = child.inner().stdout.take().unwrap();
    let mut output = Vec::new();
    stdout.read_to_end(&mut output).unwrap();
    let stopped = stop_with(&mut child, Duration::from_secs(1)).unwrap();
    assert!(stopped.success());
}
