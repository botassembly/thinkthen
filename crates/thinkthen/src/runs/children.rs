//! Process-wide ownership of declared child groups, including forced exit.

use command_group::{CommandGroup, GroupChild};
use std::io;
use std::process::{ChildStdin, ChildStdout, Command, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

const STOP_LIMIT: Duration = Duration::from_secs(3);
const STOP_POLL: Duration = Duration::from_millis(10);
#[cfg(target_os = "macos")]
const EPERM: i32 = 1;
#[cfg(unix)]
const ESRCH: i32 = 3;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

struct Groups {
    stopped: bool,
    children: Vec<Weak<Mutex<ManagedChild>>>,
}
static GROUPS: Mutex<Groups> = Mutex::new(Groups {
    stopped: false,
    children: Vec::new(),
});

pub(super) struct ManagedChild<C = GroupChild> {
    pub(super) child: C,
    stopped: bool,
}

impl<C> ManagedChild<C> {
    pub(super) fn new(child: C) -> Self {
        Self {
            child,
            stopped: false,
        }
    }
}

pub(super) trait Stoppable {
    fn kill_group(&mut self) -> io::Result<()>;
    fn kill_leader(&mut self) -> io::Result<()>;
    fn try_wait_leader(&mut self) -> io::Result<Option<ExitStatus>>;
}

impl Stoppable for GroupChild {
    fn kill_group(&mut self) -> io::Result<()> {
        self.kill()
    }

    fn kill_leader(&mut self) -> io::Result<()> {
        self.inner().kill()
    }

    fn try_wait_leader(&mut self) -> io::Result<Option<ExitStatus>> {
        self.inner().try_wait()
    }
}

/// Kill and reap every declared command group before a forced process exit.
///
/// This is terminal: subsequent command launches fail. Unrelated processes are
/// never selected or signalled.
///
/// # Errors
/// Returns the first stop error after attempting every owned group.
#[cfg(feature = "command")]
pub(crate) fn force_cleanup() -> Result<(), crate::Error> {
    let children: Vec<_> = {
        let mut groups = lock(&GROUPS);
        groups.stopped = true;
        std::mem::take(&mut groups.children)
            .into_iter()
            .filter_map(|child| child.upgrade())
            .collect()
    };
    let mut failure = None;
    for child in children {
        if let Err(error) = stop_managed(&child, STOP_LIMIT) {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), |error| {
        Err(crate::Error::new(
            crate::ErrorKind::Io,
            format!("the declared command could not be stopped: {error}"),
        ))
    })
}

/// A declared command's group, killed and reaped when this value drops.
///
/// A command owns its descendants even when its leader has exited, so the group
/// is stopped on every path.
pub(crate) struct OwnedChild(Arc<Mutex<ManagedChild>>);
impl OwnedChild {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut groups = lock(&GROUPS);
        if groups.stopped {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "run interrupted",
            ));
        }
        let mut group = command.group();
        #[cfg(windows)]
        group
            .kill_on_drop(true)
            .creation_flags(CREATE_NEW_PROCESS_GROUP);
        let child = Arc::new(Mutex::new(ManagedChild::new(group.spawn()?)));
        groups.children.retain(|child| child.strong_count() != 0);
        groups.children.push(Arc::downgrade(&child));
        Ok(Self(child))
    }

    pub(crate) fn pipes(&self) -> (Option<ChildStdin>, Option<ChildStdout>) {
        let mut state = lock(&self.0);
        (
            state.child.inner().stdin.take(),
            state.child.inner().stdout.take(),
        )
    }

    pub(crate) fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        lock(&self.0).child.inner().try_wait()
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = stop_managed(&self.0, STOP_LIMIT);
    }
}

pub(super) fn stop_managed<C: Stoppable>(
    child: &Mutex<ManagedChild<C>>,
    limit: Duration,
) -> io::Result<()> {
    let mut state = lock(child);
    if state.stopped {
        return Ok(());
    }
    stop_with(&mut state.child, limit)?;
    state.stopped = true;
    Ok(())
}

pub(super) fn stop_with(child: &mut impl Stoppable, limit: Duration) -> io::Result<ExitStatus> {
    let first = child.kill_group();
    if first.is_err() {
        let _ = child.kill_leader();
    }
    let deadline = Instant::now() + limit;
    let wait = wait_with_limit(child, deadline);
    let status = match first {
        Err(error) if is_no_such_process(&error) => return wait,
        Err(error) => wait.map_err(|_| error)?,
        Ok(()) if !cfg!(target_os = "macos") => return wait,
        Ok(()) => wait?,
    };

    // On macOS a fork can join the group after a successful group kill.
    // Once the leader is gone, stop any late arrivals until the group is
    // empty. A descendant can itself be forking, so share the stop deadline.
    loop {
        match child.kill_group() {
            Err(error) if is_no_such_process(&error) => return Ok(status),
            // macOS can report EPERM while only unreaped descendants remain.
            #[cfg(target_os = "macos")]
            Err(error) if error.raw_os_error() == Some(EPERM) => wait_for_poll(deadline)?,
            Err(error) => return Err(error),
            Ok(()) if !cfg!(target_os = "macos") => return Ok(status),
            Ok(()) => wait_for_poll(deadline)?,
        }
    }
}

#[cfg(unix)]
fn is_no_such_process(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ESRCH)
}

#[cfg(not(unix))]
fn is_no_such_process(_error: &io::Error) -> bool {
    false
}

fn wait_with_limit(child: &mut impl Stoppable, deadline: Instant) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait_leader()? {
            return Ok(status);
        }
        wait_for_poll(deadline)?;
    }
}

fn wait_for_poll(deadline: Instant) -> io::Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out waiting for declared command to exit",
        ));
    }
    std::thread::park_timeout(remaining.min(STOP_POLL));
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
