#![cfg(test)]
//! A forced command exit releases only its own processes and temporary files.
#![cfg(feature = "command")]
#![cfg(unix)]
use crate::support;

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use support::process::alive;

#[test]
fn second_signal_removes_owned_children_locks_and_spooled_input() {
    for signal in ["-INT", "-TERM", "-HUP"] {
        forced_cleanup(signal);
    }
}

#[test]
fn forced_exit_with_blocked_stderr_exits_130_and_removes_children() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let payload = root.join("payload.jsonl");
    fs::write(&payload, format!("\"{}\"\n", "a".repeat(4 * 1024 * 1024))).unwrap();
    let step = |pids: &std::path::Path| {
        serde_json::json!({
            "shell": [
                "/bin/sh",
                "-c",
                "sleep 300 & child=$!; printf '%s %s\\n' \"$$\" \"$child\" > \"$2.tmp\" && mv \"$2.tmp\" \"$2\"; /bin/cat \"$1\"; wait \"$child\"",
                "held-row",
                payload,
                pids,
            ]
        })
    };
    let pid_files = [root.join("step0.pids"), root.join("step1.pids")];
    let toolbox = root.join("run.json");
    fs::write(
        &toolbox,
        serde_json::json!({"run": [step(&pid_files[0]), step(&pid_files[1])]}).to_string(),
    )
    .unwrap();
    let (stderr_reader, mut stderr_writer) = UnixStream::pair().unwrap();
    let child_stderr = stderr_writer.try_clone().unwrap();
    let mut run = support::command()
        .args([
            "run",
            "--allow-shell",
            toolbox.to_str().unwrap(),
            "--backend",
            "stub",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(OwnedFd::from(child_stderr)))
        .spawn()
        .unwrap();
    let _deadline = support::deadline(run.id());
    let mut children = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    for pid_file in &pid_files {
        while !pid_file.exists() {
            assert!(Instant::now() < deadline, "step did not publish its pids");
            std::thread::yield_now();
        }
        let line = fs::read_to_string(pid_file).unwrap();
        let group: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
        assert_eq!(group.len(), 2);
        children.extend(group);
    }
    let mut output = run.stdout.take().unwrap();
    let mut first_byte = [0];
    output.read_exact(&mut first_byte).unwrap();
    assert_eq!(first_byte, [b'"']);
    let mut notice = BufReader::new(stderr_reader);
    interrupt(run.id(), "-INT");
    let mut line = String::new();
    notice.read_line(&mut line).unwrap();
    assert_eq!(line, "thinkthen: cancelling; press Ctrl-C again to exit\n");
    assert!(
        children.iter().all(|pid| alive(pid)),
        "ordinary cleanup ran before the second interrupt"
    );
    fill(&mut stderr_writer);
    interrupt(run.id(), "-INT");
    let status = wait_bounded(&mut run, Duration::from_secs(5));
    drop(output);
    let live: Vec<_> = children.iter().filter(|pid| alive(pid)).collect();
    let evidence = if live.is_empty() {
        String::new()
    } else {
        support::process::evidence(&children.iter().map(String::as_str).collect::<Vec<_>>())
    };
    for pid in &live {
        let _ = Command::new("kill").args(["-KILL", pid]).status();
    }
    assert_eq!(
        status.and_then(|status| status.code()),
        Some(130),
        "saved run forced exit with blocked stderr did not exit 130 within limit"
    );
    assert!(
        live.is_empty(),
        "saved run left live processes after forced exit with blocked stderr:\n{evidence}"
    );
}

#[test]
fn forced_exit_cleanup_error_with_blocked_stderr_exits_130() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let input = root.join("input.csv");
    assert!(
        Command::new("mkfifo")
            .arg(&input)
            .status()
            .unwrap()
            .success()
    );
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let (stderr_reader, mut stderr_writer) = UnixStream::pair().unwrap();
    let child_stderr = stderr_writer.try_clone().unwrap();
    let mut table = support::command()
        .args([
            "decide",
            "Ready?",
            "--from",
            "csv",
            input.to_str().unwrap(),
            "--column",
            "evidence",
            "--into",
            "ready",
            "--in-place",
            "--backend",
            "stub",
        ])
        .env("TMPDIR", &scratch)
        .stdout(Stdio::null())
        .stderr(Stdio::from(OwnedFd::from(child_stderr)))
        .spawn()
        .unwrap();
    let _deadline = support::deadline(table.id());
    let mut writer = OpenOptions::new().write(true).open(&input).unwrap();
    let written = b"evidence\nwaiting\n";
    writer.write_all(written).unwrap();
    let lock = root.join(".input.csv.thinkthen.lock");
    assert!(lock.exists());
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fs::read_dir(&scratch)
        .unwrap()
        .any(|entry| entry.unwrap().metadata().unwrap().len() == written.len() as u64)
    {
        assert!(
            Instant::now() < deadline,
            "the snapshot never held the written rows"
        );
        std::thread::yield_now();
    }
    // Replace the lock file with a directory so forced file cleanup returns an error to report.
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    let mut notice = BufReader::new(stderr_reader);
    interrupt(table.id(), "-INT");
    let mut line = String::new();
    notice.read_line(&mut line).unwrap();
    assert_eq!(line, "thinkthen: cancelling; press Ctrl-C again to exit\n");
    let table_pid = table.id().to_string();
    assert!(
        alive(&table_pid),
        "the spreadsheet did not reach forced cleanup"
    );
    fill(&mut stderr_writer);
    interrupt(table.id(), "-INT");
    let status = wait_bounded(&mut table, Duration::from_secs(5));
    drop(writer);
    assert_eq!(
        status.and_then(|status| status.code()),
        Some(130),
        "forced exit blocked while reporting a cleanup error to a full stderr"
    );
    assert_eq!(
        fs::read_dir(&scratch).unwrap().count(),
        0,
        "spooled input survived forced exit"
    );
}

#[test]
fn forced_exit_with_buffered_stdout_exits_130() {
    let directory = tempfile::tempdir().unwrap();
    let toolbox = directory.path().join("run.json");
    let step = serde_json::json!({
        "shell": ["/bin/sh", "-c", "printf 'tail'"]
    });
    fs::write(&toolbox, serde_json::json!({"run": [step]}).to_string()).unwrap();
    let (stdout_reader, mut stdout_writer) = UnixStream::pair().unwrap();
    fill(&mut stdout_writer);
    let child_stdout = stdout_writer.try_clone().unwrap();
    let mut run = support::command()
        .args([
            "run",
            "--allow-shell",
            toolbox.to_str().unwrap(),
            "--backend",
            "stub",
            "--usage",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(child_stdout)))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _deadline = support::deadline(run.id());
    let mut stderr = BufReader::new(run.stderr.take().unwrap());
    let mut summary = String::new();
    stderr.read_line(&mut summary).unwrap();
    assert!(
        summary.contains("\"kind\":\"thinkthen.usage/1\""),
        "expected usage summary before exit flush, got {summary:?}"
    );
    interrupt(run.id(), "-INT");
    let mut notice = String::new();
    stderr.read_line(&mut notice).unwrap();
    assert_eq!(
        notice,
        "thinkthen: cancelling; press Ctrl-C again to exit\n"
    );
    interrupt(run.id(), "-INT");
    let status = wait_bounded(&mut run, Duration::from_secs(5));
    drop((stdout_writer, stdout_reader));
    assert_eq!(
        status.and_then(|status| status.code()),
        Some(130),
        "forced exit with buffered no-newline stdout did not exit 130 within limit"
    );
}

#[test]
fn forced_exit_with_buffered_stdout_before_flush_exits_130() {
    let directory = tempfile::tempdir().unwrap();
    let toolbox = directory.path().join("run.json");
    let step = serde_json::json!({
        "shell": [
            "/bin/sh",
            "-c",
            "printf 'tail'; exec >&-; printf '%s\\n' \"$$\" >&2; exec sleep 300",
        ]
    });
    fs::write(&toolbox, serde_json::json!({"run": [step]}).to_string()).unwrap();
    let (stdout_reader, mut stdout_writer) = UnixStream::pair().unwrap();
    fill(&mut stdout_writer);
    let child_stdout = stdout_writer.try_clone().unwrap();
    let mut run = support::command()
        .args([
            "run",
            "--allow-shell",
            toolbox.to_str().unwrap(),
            "--backend",
            "stub",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(child_stdout)))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _deadline = support::deadline(run.id());
    let mut stderr = BufReader::new(run.stderr.take().unwrap());
    let mut pid_line = String::new();
    stderr.read_line(&mut pid_line).unwrap();
    let step_pid = pid_line.trim().to_owned();
    assert!(
        !step_pid.is_empty() && alive(&step_pid),
        "step did not stay alive after closing stdout: {pid_line:?}"
    );
    interrupt(run.id(), "-INT");
    let mut notice = String::new();
    stderr.read_line(&mut notice).unwrap();
    assert_eq!(
        notice,
        "thinkthen: cancelling; press Ctrl-C again to exit\n"
    );
    interrupt(run.id(), "-INT");
    let status = wait_bounded(&mut run, Duration::from_secs(5));
    drop((stdout_writer, stdout_reader));
    let still_alive = alive(&step_pid);
    if still_alive {
        let _ = Command::new("kill").args(["-KILL", &step_pid]).status();
    }
    assert_eq!(
        status.and_then(|status| status.code()),
        Some(130),
        "forced exit with buffered stdout before main flush did not exit 130 within limit"
    );
    assert!(
        !still_alive,
        "step process {step_pid} survived forced exit with buffered stdout"
    );
}

#[test]
fn broken_stdout_on_final_flush_exits_silently_with_141() {
    let directory = tempfile::tempdir().unwrap();
    let toolbox = directory.path().join("run.json");
    let step = serde_json::json!({
        "shell": ["/bin/sh", "-c", "printf 'tail'"]
    });
    fs::write(&toolbox, serde_json::json!({"run": [step]}).to_string()).unwrap();
    let (output, reader) = support::closed_output();
    let result = support::command()
        .args([
            "run",
            "--allow-shell",
            toolbox.to_str().unwrap(),
            "--backend",
            "stub",
        ])
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    drop(reader);
    assert_eq!(result.status.code(), Some(141));
    assert!(result.stderr.is_empty());
}

fn fill(writer: &mut UnixStream) {
    writer.set_nonblocking(true).unwrap();
    loop {
        match writer.write(&[0; 8192]) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => panic!("could not fill stderr: {error}"),
        }
    }
    writer.set_nonblocking(false).unwrap();
}

fn wait_bounded(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::park_timeout(Duration::from_millis(20));
    }
}

fn forced_cleanup(signal: &str) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let unrelated = root.join("keep.csv");
    fs::write(&unrelated, "evidence\nkeep\n").unwrap();
    let toolbox = root.join("run.json");
    let payload = root.join("payload.jsonl");
    // One row exceeds the supported systems' pipe capacity. A caller that stops
    // reading partway through it holds the command inside its output write.
    fs::write(&payload, format!("\"{}\"\n", "a".repeat(4 * 1024 * 1024))).unwrap();
    let step = serde_json::json!({"shell":["/bin/sh","-c", "sleep 300 & child=$!; printf '%s %s\\n' \"$$\" \"$child\" >&2; /bin/cat \"$1\"; wait \"$child\"", "held-row", payload]});
    fs::write(
        &toolbox,
        serde_json::json!({"run":[step.clone(), step]}).to_string(),
    )
    .unwrap();
    let mut unrelated_process = Command::new("sleep").arg("300").spawn().unwrap();
    let mut run = support::command()
        .args([
            "run",
            "--allow-shell",
            toolbox.to_str().unwrap(),
            "--backend",
            "stub",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut notice = BufReader::new(run.stderr.take().unwrap());
    let mut children = Vec::new();
    for _ in 0..2 {
        let mut line = String::new();
        notice.read_line(&mut line).unwrap();
        let group: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
        assert_eq!(group.len(), 2);
        children.extend(group);
    }
    let mut output = run.stdout.take().unwrap();
    let mut first_byte = [0];
    output.read_exact(&mut first_byte).unwrap();
    assert_eq!(first_byte, [b'"']);
    // Do not drain output: the coordinator cannot finish its row and enter
    // ordinary cancellation cleanup, regardless of how the test is scheduled.
    twice(&mut run, &mut notice, signal, || {
        assert!(
            children.iter().all(|pid| alive(pid)),
            "ordinary cleanup ran before the second interrupt"
        );
    });
    drop(output);
    let live: Vec<_> = children.iter().filter(|pid| alive(pid)).collect();
    let evidence = if live.is_empty() {
        String::new()
    } else {
        support::process::evidence(&children.iter().map(String::as_str).collect::<Vec<_>>())
    };
    // Clean up the red case before reporting its failure.
    for pid in &live {
        let _ = Command::new("kill").args(["-KILL", pid]).status();
    }

    let input = root.join("input.csv");
    assert!(
        Command::new("mkfifo")
            .arg(&input)
            .status()
            .unwrap()
            .success()
    );
    let scratch = root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let mut table = support::command()
        .args([
            "decide",
            "Ready?",
            "--from",
            "csv",
            input.to_str().unwrap(),
            "--column",
            "evidence",
            "--into",
            "ready",
            "--in-place",
            "--backend",
            "stub",
        ])
        .env("TMPDIR", &scratch)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Opening the writer waits for snapshot copying to begin, after lock creation.
    let mut writer = OpenOptions::new().write(true).open(&input).unwrap();
    let written = b"evidence\nwaiting\n";
    writer.write_all(written).unwrap();
    let lock = root.join(".input.csv.thinkthen.lock");
    assert!(lock.exists());
    // The copy checks for cancellation after every read, so an interrupt sent
    // while these bytes still sit in the pipe lets ordinary cleanup run and
    // remove the lock. Wait until the snapshot holds them all: the copy is
    // then waiting for more input and only forced cleanup can end the run.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fs::read_dir(&scratch)
        .unwrap()
        .any(|entry| entry.unwrap().metadata().unwrap().len() == written.len() as u64)
    {
        assert!(
            Instant::now() < deadline,
            "the snapshot never held the written rows"
        );
        std::thread::yield_now();
    }
    let mut notice = BufReader::new(table.stderr.take().unwrap());
    let table_pid = table.id().to_string();
    twice(&mut table, &mut notice, signal, || {
        assert!(
            alive(&table_pid),
            "the spreadsheet did not reach forced cleanup"
        );
        assert!(lock.exists(), "ordinary cleanup removed the source lock");
    });
    drop(writer);
    let unrelated_alive = unrelated_process.try_wait().unwrap().is_none();
    unrelated_process.kill().unwrap();
    unrelated_process.wait().unwrap();
    assert!(unrelated_alive, "an unrelated process was killed");
    assert_eq!(
        (live, lock.exists(), fs::read_dir(&scratch).unwrap().count()),
        (Vec::<&String>::new(), false, 0),
        "owned processes, source lock, or spooled input survived forced exit; process states:\n{evidence}"
    );
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "evidence\nkeep\n");
    assert_eq!(
        fs::read_dir(root).unwrap().count(),
        5,
        "an output or backup was published"
    );
}

fn twice(child: &mut Child, notice: &mut impl BufRead, signal: &str, after_first: impl FnOnce()) {
    first_interrupt(child, notice, signal);
    after_first();
    interrupt(child.id(), signal);
    assert_eq!(child.wait().unwrap().code(), Some(130));
}

fn first_interrupt(child: &Child, notice: &mut impl BufRead, signal: &str) {
    interrupt(child.id(), signal);
    let mut line = String::new();
    notice.read_line(&mut line).unwrap();
    assert_eq!(line, "thinkthen: cancelling; press Ctrl-C again to exit\n");
}

fn interrupt(pid: u32, signal: &str) {
    assert!(
        Command::new("kill")
            .args([signal, &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn interrupt_while_forking_stops_the_whole_group() {
    let directory = tempfile::tempdir().unwrap();
    let toolbox = directory.path().join("run.json");
    // Keep any survivor from holding the run's output reader open. Each
    // descendant inherits the stderr socket until it exits.
    let script = "exec >/dev/null; echo $$ >&2; i=0; while [ $i -lt 150 ]; do sleep 60 & i=$((i+1)); done; wait";
    fs::write(
        &toolbox,
        serde_json::json!({"run": [{"shell": ["/bin/sh", "-c", script]}]}).to_string(),
    )
    .unwrap();

    for signals in [1, 2] {
        for _ in 0..20 {
            let (reader, writer) = UnixStream::pair().unwrap();
            reader
                .set_read_timeout(Some(Duration::from_secs(15)))
                .unwrap();
            let mut run = support::command()
                .args(["run", "--allow-shell"])
                .arg(&toolbox)
                .args(["--backend", "stub"])
                .stdin(Stdio::null())
                .stderr(Stdio::from(OwnedFd::from(writer)))
                .spawn()
                .unwrap();
            let _deadline = support::deadline(run.id());
            let mut notice = BufReader::new(reader);
            let mut line = String::new();
            notice.read_line(&mut line).unwrap();
            let group = line.trim().parse::<u32>().unwrap();
            if signals == 2 {
                twice(&mut run, &mut notice, "-INT", || {});
            } else {
                first_interrupt(&run, &mut notice, "-INT");
                assert_eq!(run.wait().unwrap().code(), Some(130));
            }
            let mut trailing = Vec::new();
            if let Err(error) = notice.read_to_end(&mut trailing) {
                let _ = Command::new("/bin/sh")
                    .args(["-c", "kill -KILL -- -$1", "cleanup", &group.to_string()])
                    .status();
                panic!("group {group} held stderr after {signals} interrupt(s): {error}");
            }
            assert!(
                trailing.is_empty(),
                "{}",
                String::from_utf8_lossy(&trailing)
            );
        }
    }
}
