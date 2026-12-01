/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

use std::fmt;
use std::io;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::process::CommandExt;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

#[derive(Clone, Copy, Debug)]
pub enum CommandKind {
    Read,
    Validate,
    Mutate,
    Import,
}

#[derive(Debug)]
pub struct CommandOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug)]
pub enum CommandError {
    Busy,
    Timeout,
    OutputLimit,
    Io(io::Error),
    InvalidUtf8,
}

impl fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => formatter.write_str("command capacity exhausted"),
            Self::Timeout => formatter.write_str("command deadline exceeded"),
            Self::OutputLimit => {
                formatter.write_str("command output limit exceeded")
            }
            Self::Io(error) => write!(formatter, "command IO error: {error}"),
            Self::InvalidUtf8 => {
                formatter.write_str("command output is not UTF-8")
            }
        }
    }
}

impl std::error::Error for CommandError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for CommandError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone)]
struct Limits {
    deadlines: [Duration; 4],
    stdout: usize,
    stderr: usize,
    #[cfg(test)]
    cleanup_gate: Option<Arc<CleanupGate>>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            deadlines: [30, 60, 300, 3600].map(Duration::from_secs),
            stdout: 16 * 1024 * 1024,
            stderr: 1024 * 1024,
            #[cfg(test)]
            cleanup_gate: None,
        }
    }
}

impl Limits {
    fn deadline(&self, kind: CommandKind) -> Duration {
        self.deadlines[match kind {
            CommandKind::Read => 0,
            CommandKind::Validate => 1,
            CommandKind::Mutate => 2,
            CommandKind::Import => 3,
        }]
    }
}

#[derive(Clone)]
pub struct CommandRunner {
    permits: Arc<Semaphore>,
    limits: Limits,
}

impl Default for CommandRunner {
    fn default() -> Self {
        Self { permits: Arc::new(Semaphore::new(4)), limits: Limits::default() }
    }
}

impl CommandRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn run(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<Vec<u8>>,
        kind: CommandKind,
    ) -> Result<CommandOutput, CommandError> {
        let permit = Arc::clone(&self.permits)
            .try_acquire_owned()
            .map_err(|_| CommandError::Busy)?;
        let deadline = Instant::now() + self.limits.deadline(kind);
        let mut command = std::process::Command::new(program);
        command
            .args(args)
            .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        command.process_group(0);
        let mut command = Command::from(command);
        command.kill_on_drop(true);

        // Spawn while the arguments are borrowed. Nothing can cancel this future
        // between creating the child and transferring it to its supervisor.
        let child = command.spawn()?;
        let (cancel_sender, cancel_receiver) = oneshot::channel();
        let (result_sender, result_receiver) = oneshot::channel();
        let mut cancellation = Cancellation(Some(cancel_sender));
        let limits = self.limits.clone();
        tokio::spawn(async move {
            let result = supervise(
                child,
                stdin,
                limits,
                deadline,
                cancel_receiver,
                permit,
            )
            .await;
            let _ = result_sender.send(result);
        });

        let result = result_receiver.await.map_err(|_| {
            CommandError::Io(io::Error::other(
                "command supervisor stopped unexpectedly",
            ))
        })?;
        cancellation.0 = None;
        result
    }
}

struct Cancellation(Option<oneshot::Sender<()>>);

impl Drop for Cancellation {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

async fn read_bounded(
    reader: impl AsyncRead + Unpin,
    limit: usize,
) -> Result<String, CommandError> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes).await?;
    if bytes.len() > limit {
        return Err(CommandError::OutputLimit);
    }
    String::from_utf8(bytes).map_err(|_| CommandError::InvalidUtf8)
}

async fn collect_io(
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    input: Option<Vec<u8>>,
    limits: &Limits,
) -> Result<(String, String), CommandError> {
    let missing_pipe = || io::Error::other("command pipe missing");
    let stdout = stdout.ok_or_else(missing_pipe)?;
    let stderr = stderr.ok_or_else(missing_pipe)?;
    let write = async {
        if let Some(input) = input {
            let mut stdin = stdin.ok_or_else(missing_pipe)?;
            stdin.write_all(&input).await?;
            stdin.shutdown().await?;
        }
        Ok::<(), CommandError>(())
    };
    let ((), stdout, stderr) = tokio::try_join!(
        write,
        read_bounded(stdout, limits.stdout),
        read_bounded(stderr, limits.stderr)
    )?;
    Ok((stdout, stderr))
}

#[cfg(unix)]
struct ExitWaiter {
    task: tokio::task::JoinHandle<io::Result<()>>,
    observed: bool,
}

#[cfg(unix)]
impl ExitWaiter {
    fn new(pid: libc::pid_t) -> Self {
        Self {
            task: tokio::task::spawn_blocking(move || loop {
                let mut info =
                    std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
                // SAFETY: info is writable storage, and pid is the owned child.
                // WNOWAIT keeps its PID reserved until group cleanup is finished.
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid as libc::id_t,
                        info.as_mut_ptr(),
                        libc::WEXITED | libc::WNOWAIT,
                    )
                };
                if result == 0 {
                    return Ok(());
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }),
            observed: false,
        }
    }

    async fn ready(&mut self) -> Result<(), CommandError> {
        let result = (&mut self.task).await;
        self.observed = true;
        result.map_err(|error| {
            io::Error::other(format!("command wait task failed: {error}"))
        })??;
        Ok(())
    }

    async fn finish(&mut self) -> Result<(), CommandError> {
        if !self.observed {
            self.ready().await?;
        }
        Ok(())
    }
}

async fn supervise(
    mut child: Child,
    input: Option<Vec<u8>>,
    limits: Limits,
    deadline: Instant,
    mut cancellation: oneshot::Receiver<()>,
    permit: OwnedSemaphorePermit,
) -> Result<CommandOutput, CommandError> {
    #[cfg(unix)]
    let pid = child.id().map(|pid| pid as libc::pid_t);
    #[cfg(unix)]
    let mut exit = ExitWaiter::new(
        pid.ok_or_else(|| io::Error::other("command PID missing"))?,
    );

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let result = {
        let job = async {
            let io = collect_io(stdin, stdout, stderr, input, &limits);
            #[cfg(unix)]
            let ((stdout, stderr), ()) = tokio::try_join!(io, exit.ready())?;
            #[cfg(not(unix))]
            let ((stdout, stderr), _) = tokio::try_join!(io, async {
                child.wait().await.map_err(CommandError::Io)
            })?;
            Ok::<_, CommandError>((stdout, stderr))
        };
        tokio::select! {
            biased;
            _ = &mut cancellation => Err(CommandError::Io(io::Error::new(
                io::ErrorKind::Interrupted, "command caller cancelled",
            ))),
            _ = tokio::time::sleep_until(deadline) => Err(CommandError::Timeout),
            result = job => result,
        }
    };

    let result = match result {
        Ok((stdout, stderr)) => child
            .wait()
            .await
            .map(|status| CommandOutput { status, stdout, stderr })
            .map_err(CommandError::Io),
        Err(error) => {
            #[cfg(unix)]
            let kill_result = kill_group(pid);
            #[cfg(not(unix))]
            let kill_result = child.start_kill();
            if kill_result.is_err() {
                // Still reap the direct child if group signalling failed.
                let _ = child.start_kill();
            }
            #[cfg(test)]
            if let Some(gate) = &limits.cleanup_gate {
                gate.entered.notify_one();
                gate.release.notified().await;
            }
            #[cfg(unix)]
            let wait_result = exit.finish().await;
            let reap_result = child.wait().await;
            kill_result?;
            #[cfg(unix)]
            wait_result?;
            reap_result?;
            Err(error)
        }
    };
    // Observing a result also guarantees that the process is reaped and its
    // admission slot is available. Caller cancellation never owns that slot.
    drop(permit);
    result
}

#[cfg(unix)]
fn kill_group(pid: Option<libc::pid_t>) -> io::Result<()> {
    let pid = pid.ok_or_else(|| io::Error::other("command PID missing"))?;
    // SAFETY: getpgrp has no preconditions; never signal our own or a special group.
    if pid <= 1 || pid == unsafe { libc::getpgrp() } {
        return Err(io::Error::other(
            "refusing to signal an unowned process group",
        ));
    }
    // SAFETY: process_group(0) made this child's PID its private process group.
    if unsafe { libc::kill(-pid, libc::SIGKILL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(error)
    }
}

#[cfg(test)]
#[derive(Default)]
struct CleanupGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("smartos-command-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn runner(
        timeout: Duration,
        stdout: usize,
        stderr: usize,
    ) -> CommandRunner {
        CommandRunner {
            permits: Arc::new(Semaphore::new(4)),
            limits: Limits {
                deadlines: [timeout; 4],
                stdout,
                stderr,
                cleanup_gate: None,
            },
        }
    }

    async fn wait_for_file(path: &Path) -> String {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(value) = std::fs::read_to_string(path) {
                    if !value.trim().is_empty() {
                        return value;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap()
    }

    async fn wait_for_slots(runner: &CommandRunner) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while runner.permits.available_permits() != 4 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    fn assert_reaped(pid: libc::pid_t) {
        let mut status = 0;
        // SAFETY: status points to writable memory; WNOHANG cannot block.
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[tokio::test]
    async fn returns_stdout_stderr_and_nonzero_status() {
        let runner = runner(Duration::from_millis(750), 1024, 1024);
        let result = runner
            .run(
                "/bin/sh",
                &["-c", "printf out; printf err >&2; exit 7"],
                None,
                CommandKind::Read,
            )
            .await
            .unwrap();
        assert_eq!(result.status.code(), Some(7));
        assert_eq!(result.stdout, "out");
        assert_eq!(result.stderr, "err");
    }

    #[tokio::test]
    async fn drains_both_pipes_while_writing_large_stdin_and_closes_it() {
        let runner = runner(Duration::from_millis(750), 512 * 1024, 512 * 1024);
        let input = vec![b'x'; 256 * 1024];
        let result = runner
            .run(
                "/bin/sh",
                &["-c", "(dd if=/dev/zero bs=1024 count=128 2>/dev/null) >&2 & cat; wait"],
                Some(input),
                CommandKind::Mutate,
            )
            .await
            .unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout.len(), 256 * 1024);
        assert!(result.stdout.bytes().all(|byte| byte == b'x'));
        assert_eq!(result.stderr.len(), 128 * 1024);
        assert!(result.stderr.bytes().all(|byte| byte == 0));
    }

    #[tokio::test]
    async fn accepts_exact_output_caps() {
        let runner = runner(Duration::from_millis(750), 3, 3);
        let result = runner
            .run(
                "/bin/sh",
                &["-c", "printf abc; printf def >&2"],
                None,
                CommandKind::Read,
            )
            .await
            .unwrap();
        assert_eq!(
            (result.stdout.as_str(), result.stderr.as_str()),
            ("abc", "def")
        );
    }

    #[tokio::test]
    async fn rejects_stdout_cap_plus_one() {
        let runner = runner(Duration::from_millis(750), 3, 3);
        let error = runner
            .run(
                "/bin/sh",
                &["-c", "printf abcd; sleep 10"],
                None,
                CommandKind::Read,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, CommandError::OutputLimit), "{error}");
    }

    #[tokio::test]
    async fn rejects_stderr_cap_plus_one() {
        let runner = runner(Duration::from_millis(750), 3, 3);
        let error = runner
            .run(
                "/bin/sh",
                &["-c", "printf abcd >&2; sleep 10"],
                None,
                CommandKind::Read,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, CommandError::OutputLimit), "{error}");
    }

    #[tokio::test]
    async fn invalid_utf8_aborts_without_waiting_for_the_deadline() {
        let runner = runner(Duration::from_millis(750), 1024, 1024);
        let error = runner
            .run("/bin/sh", &["-c", "printf '\\377'"], None, CommandKind::Read)
            .await
            .unwrap_err();
        assert!(matches!(error, CommandError::InvalidUtf8), "{error}");
    }

    #[tokio::test]
    async fn broken_stdin_aborts_and_reaps_the_child() {
        let runner = runner(Duration::from_millis(750), 1024, 1024);
        let error = runner
            .run(
                "/bin/sh",
                &["-c", "exec 0<&-; sleep 10"],
                Some(vec![b'x'; 1024 * 1024]),
                CommandKind::Validate,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, CommandError::Io(_)), "{error}");
        assert_eq!(runner.permits.available_permits(), 4);
    }

    #[tokio::test]
    async fn fifth_job_is_rejected_without_spawning() {
        let runner = runner(Duration::from_millis(750), 1024, 1024);
        let fixture = Fixture::new();
        let mut tasks = Vec::new();
        for number in 0..4 {
            let runner = runner.clone();
            let ready = fixture.path(&format!("ready-{number}"));
            tasks.push(tokio::spawn(async move {
                runner
                    .run(
                        "/bin/sh",
                        &[
                            "-c",
                            "printf ready > \"$1\"; sleep 10",
                            "fixture",
                            ready.to_str().unwrap(),
                        ],
                        None,
                        CommandKind::Read,
                    )
                    .await
            }));
        }
        for number in 0..4 {
            wait_for_file(&fixture.path(&format!("ready-{number}"))).await;
        }
        let unwanted = fixture.path("unwanted");
        let error = runner
            .run(
                "/bin/sh",
                &[
                    "-c",
                    "printf spawned > \"$1\"",
                    "fixture",
                    unwanted.to_str().unwrap(),
                ],
                None,
                CommandKind::Read,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, CommandError::Busy), "{error}");
        assert!(!unwanted.exists());
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
        wait_for_slots(&runner).await;
    }

    #[tokio::test]
    async fn timeout_cleans_up_when_direct_child_exits_before_descendant_pipes_close(
    ) {
        let runner = runner(Duration::from_millis(150), 1024, 1024);
        let fixture = Fixture::new();
        let pidfile = fixture.path("pid");
        let error = runner
            .run(
                "/bin/sh",
                &[
                    "-c",
                    "printf '%s' \"$$\" > \"$1\"; sleep 10 & exit 0",
                    "fixture",
                    pidfile.to_str().unwrap(),
                ],
                None,
                CommandKind::Import,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, CommandError::Timeout), "{error}");
        let pid = wait_for_file(&pidfile).await.trim().parse().unwrap();
        assert_reaped(pid);
        assert_eq!(runner.permits.available_permits(), 4);
    }

    #[tokio::test]
    async fn cancellation_keeps_permit_until_supervisor_reaps() {
        let mut runner = runner(Duration::from_millis(750), 1024, 1024);
        let gate = Arc::new(CleanupGate::default());
        runner.limits.cleanup_gate = Some(Arc::clone(&gate));
        let fixture = Fixture::new();
        let pidfile = fixture.path("pid");
        let task_runner = runner.clone();
        let path = pidfile.clone();
        let task = tokio::spawn(async move {
            task_runner
                .run(
                    "/bin/sh",
                    &[
                        "-c",
                        "printf '%s' \"$$\" > \"$1\"; sleep 10",
                        "fixture",
                        path.to_str().unwrap(),
                    ],
                    None,
                    CommandKind::Read,
                )
                .await
        });
        let pid = wait_for_file(&pidfile).await.trim().parse().unwrap();
        let other_permits =
            Arc::clone(&runner.permits).try_acquire_many_owned(3).unwrap();
        task.abort();
        let _ = task.await;
        tokio::time::timeout(Duration::from_secs(2), gate.entered.notified())
            .await
            .unwrap();
        let error = runner
            .run("/bin/sh", &["-c", "exit 0"], None, CommandKind::Read)
            .await
            .unwrap_err();
        assert!(matches!(error, CommandError::Busy), "{error}");
        gate.release.notify_one();
        drop(other_permits);
        wait_for_slots(&runner).await;
        assert_reaped(pid);
    }

    async fn fifo_writer(path: &Path) -> File {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(path)
                {
                    Ok(file) => return file,
                    Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(error) => panic!("FIFO open failed: {error}"),
                }
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn cancellation_terminates_descendants_separately_from_reaping_direct_child(
    ) {
        let runner = runner(Duration::from_millis(750), 1024, 1024);
        let fixture = Fixture::new();
        let fifo = fixture.path("fifo");
        let fifo_name = CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: fifo_name is a valid NUL-terminated path in our private fixture.
        assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
        let pidfile = fixture.path("pid");
        let survived = fixture.path("survived");
        let task_runner = runner.clone();
        let path = pidfile.clone();
        let fifo_path = fifo.clone();
        let survived_path = survived.clone();
        let task = tokio::spawn(async move {
            task_runner.run("/bin/sh", &[
                "-c",
                "printf '%s' \"$$\" > \"$1\"; /bin/sh -c 'exec 3<\"$1\"; read value <&3; printf survived >\"$2\"' fixture \"$2\" \"$3\" & wait",
                "fixture", path.to_str().unwrap(), fifo_path.to_str().unwrap(), survived_path.to_str().unwrap(),
            ], None, CommandKind::Read).await
        });
        let pid = wait_for_file(&pidfile).await.trim().parse().unwrap();
        let mut writer = fifo_writer(&fifo).await;
        task.abort();
        let _ = task.await;
        wait_for_slots(&runner).await;
        assert_reaped(pid);
        // Only the descendant holds this FIFO's read end. A zombie can still
        // have a PID, so kill(pid, 0) would not prove whether it was terminated.
        let error = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match writer.write(b"x") {
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                        return error
                    }
                    Ok(_) => tokio::time::sleep(Duration::from_millis(5)).await,
                    Err(error) => {
                        panic!("unexpected FIFO write error: {error}")
                    }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(!survived.exists());
    }

    #[tokio::test]
    async fn cancellation_before_supervisor_first_poll_still_cleans_up() {
        use std::future::{poll_fn, Future};
        use std::task::Poll;

        let runner = runner(Duration::from_millis(750), 1024, 1024);
        let mut future = Box::pin(runner.run(
            "/bin/sh",
            &["-c", "sleep 10"],
            None,
            CommandKind::Read,
        ));
        // On this current-thread runtime, spawning the supervisor cannot poll
        // it until we yield. Cancel immediately after run has spawned its child.
        poll_fn(|context| {
            assert!(future.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(runner.permits.available_permits(), 3);
        drop(future);
        wait_for_slots(&runner).await;
    }

    #[tokio::test]
    async fn completed_job_is_not_cancelled_when_its_caller_is_dropped() {
        let runner = runner(Duration::from_millis(750), 1024, 1024);
        for _ in 0..8 {
            let output = runner
                .run("/bin/sh", &["-c", "printf done"], None, CommandKind::Read)
                .await
                .unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, "done");
        }
        assert_eq!(runner.permits.available_permits(), 4);
    }
}
