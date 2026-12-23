//! Commands over SSH exec channels.
//!
//! Every command runs inside a small bash wrapper, the same shape as the
//! Docker driver's:
//!
//! - the program starts in its own process group (`setsid`, or bash job control
//!   where `setsid` is missing), and its pid is written to a control file;
//! - a watcher subshell waits for a *stop file*. Writing `term` to it sends
//!   SIGTERM to the whole group once and keeps watching; writing `kill` sends
//!   SIGKILL. The driver writes the stop file over a second channel, because an
//!   SSH `signal` request reaches neither a process group nor every server;
//! - the per-command environment travels on the command line (`env NAME=value
//!   ... program args`, quoted with `shlex`), never through stdin, so stdin
//!   stays the program's, untouched and binary-safe;
//! - the sandbox's own environment (`SandboxSpec::env`) lives in a `0600` file
//!   under the home directory, written at create, and every command loads it
//!   before its own variables. A handle attached later finds it there.
//!
//! A command line too long for one SSH request is written to a `0600` script
//! over SFTP and run from there; the script deletes itself.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{io, process};

use async_trait::async_trait;
use russh::{ChannelMsg, ChannelReadHalf, Sig};
use sandbox_driver::{
    BASH_ENV_VAR, Error, Exec, ExecControls, ExecResult, ExecSpec, ExecStreamingResult,
    OutputCaptureBuffer, OutputSanitization, OutputSanitizer, OutputSink, OutputStream, Result,
    SpawnSpec, StderrTail, StdioProcess, StdioProcessHandle, StopLevel, Termination, feed_stdin,
    finish_stdin_writer, run_with_stop_grace,
};
use tokio::io::{AsyncWriteExt, duplex};
use tokio::sync::{mpsc, watch};
use tokio::time;
use tokio_util::sync::CancellationToken;

use crate::fs::SftpFiles;
use crate::ssh::{LeasedChannel, SshPool, ssh_error, transport};

/// Where the wrapper keeps its control files.
pub(crate) const CONTROL_DIR: &str = "/tmp/.sandbox-driver-boat";
/// The sandbox environment file, relative to the home directory.
pub(crate) const ENV_FILE: &str = ".sandbox-driver-boat/env";
const WRAPPER_NAME: &str = "sandbox-driver-boat";
/// Command lines longer than this run from a script file. OpenSSH accepts
/// far larger requests; this leaves room for any server's packet limit.
const MAX_COMMAND_BYTES: usize = 96 * 1024;
const STOP_POLL_SLEEP_SECONDS: &str = "0.1";
const KILL_DRAIN_GRACE: Duration = Duration::from_secs(10);
const TERM_GRACE: Duration = Duration::from_secs(2);

pub(crate) fn shell_quote(value: &str) -> String {
    shlex::try_quote(value).map_or_else(
        // Only a NUL byte makes quoting fail; it cannot reach a command line.
        |_| "''".to_owned(),
        std::borrow::Cow::into_owned,
    )
}

/// The wrapper's bash program. Its positional arguments are the stop file,
/// the pid file, the working directory, then `env`'s arguments:
/// `NAME=value`... `program` `args`....
pub(crate) fn command_wrapper(forward_stdin: bool) -> String {
    let (save_stdin, stdin_redirect, close_stdin) = if forward_stdin {
        ("exec 3<&0\n", "<&3", "exec 3<&-\n")
    } else {
        ("", "< /dev/null", "")
    };
    format!(
        "stop_file=$1\n\
         pid_file=$2\n\
         work_dir=$3\n\
         shift 3\n\
         mkdir -p {CONTROL_DIR} 2>/dev/null\n\
         env_file=\"$HOME/{ENV_FILE}\"\n\
         if [ -r \"$env_file\" ]; then\n\
           while IFS= read -r -d '' entry; do export \"$entry\" 2>/dev/null; done < \"$env_file\"\n\
         fi\n\
         if ! cd -- \"$work_dir\" 2>/dev/null; then\n\
           echo \"{WRAPPER_NAME}: cannot enter working directory $work_dir\" >&2\n\
           exit 126\n\
         fi\n\
         {save_stdin}rm -f \"$pid_file\"\n\
         if [ -e \"$stop_file\" ]; then\n\
           mode=$(cat \"$stop_file\" 2>/dev/null)\n\
           rm -f \"$stop_file\"\n\
           if [ \"$mode\" = kill ]; then exit 137; fi\n\
           exit 143\n\
         fi\n\
         (\n\
           while [ ! -s \"$stop_file\" ]; do sleep {STOP_POLL_SLEEP_SECONDS}; done\n\
           while [ ! -s \"$pid_file\" ]; do sleep {STOP_POLL_SLEEP_SECONDS}; done\n\
           child=$(cat \"$pid_file\")\n\
           mode=$(cat \"$stop_file\" 2>/dev/null)\n\
           if [ \"$mode\" != kill ]; then\n\
             kill -TERM \"-$child\" 2>/dev/null || kill -TERM \"$child\" 2>/dev/null || true\n\
             while kill -0 \"$child\" 2>/dev/null; do\n\
               [ \"$(cat \"$stop_file\" 2>/dev/null)\" = kill ] && break\n\
               sleep {STOP_POLL_SLEEP_SECONDS}\n\
             done\n\
             kill -0 \"$child\" 2>/dev/null || exit 0\n\
           fi\n\
           kill -KILL \"-$child\" 2>/dev/null || kill -KILL \"$child\" 2>/dev/null || true\n\
         ) >/dev/null 2>&1 < /dev/null & watcher=$!\n\
         if command -v setsid >/dev/null 2>&1; then\n\
           setsid env \"$@\" {stdin_redirect} &\n\
         else\n\
           set -m\n\
           env \"$@\" {stdin_redirect} &\n\
           set +m\n\
         fi\n\
         child=$!\n\
         {close_stdin}printf '%s' \"$child\" > \"$pid_file\"\n\
         wait \"$child\" 2>/dev/null\n\
         status=$?\n\
         kill \"$watcher\" 2>/dev/null || true\n\
         wait \"$watcher\" 2>/dev/null || true\n\
         rm -f \"$stop_file\" \"$pid_file\"\n\
         exit \"$status\""
    )
}

fn stop_file_contents(level: StopLevel) -> &'static str {
    match level {
        StopLevel::Term => "term",
        StopLevel::Kill => "kill",
    }
}

/// The two control files of one command.
struct ControlFiles {
    stop: String,
    pid:  String,
}

/// The exec facet of a Boat sandbox.
pub(crate) struct BoatExec {
    ssh:         Arc<SshPool>,
    files:       Arc<SftpFiles>,
    sandbox_id:  String,
    working_dir: String,
    counter:     AtomicU64,
}

impl BoatExec {
    pub(crate) fn new(
        ssh: Arc<SshPool>,
        files: Arc<SftpFiles>,
        sandbox_id: &str,
        working_dir: &str,
    ) -> Self {
        Self {
            ssh,
            files,
            sandbox_id: sandbox_id.to_owned(),
            working_dir: working_dir.to_owned(),
            counter: AtomicU64::new(0),
        }
    }

    fn control_files(&self) -> ControlFiles {
        let count = self.counter.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let prefix = format!(
            "{CONTROL_DIR}/exec-{}-{}-{nonce}-{count}",
            sanitize(&self.sandbox_id),
            process::id()
        );
        ControlFiles {
            stop: format!("{prefix}.stop"),
            pid:  format!("{prefix}.pid"),
        }
    }

    /// Resolves a command's working directory against the sandbox's.
    fn resolve_dir(&self, dir: Option<&str>) -> String {
        match dir {
            None | Some("") => self.working_dir.clone(),
            Some(dir) if dir.starts_with('/') => dir.to_owned(),
            Some(dir) => format!("{}/{dir}", self.working_dir.trim_end_matches('/')),
        }
    }

    fn command_line(
        &self,
        control: &ControlFiles,
        program: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        working_dir: Option<&str>,
        forward_stdin: bool,
    ) -> String {
        let mut words: Vec<String> = vec![
            "exec".to_owned(),
            "bash".to_owned(),
            "--noprofile".to_owned(),
            "--norc".to_owned(),
            "-c".to_owned(),
            command_wrapper(forward_stdin),
            WRAPPER_NAME.to_owned(),
            control.stop.clone(),
            control.pid.clone(),
            self.resolve_dir(working_dir),
        ];
        words.extend(env_entries(env));
        words.push(program.to_owned());
        words.extend(args.iter().cloned());
        words
            .iter()
            .map(|word| shell_quote(word))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Opens a channel and starts `command` on it. A command line too long
    /// for one request is written to a script that deletes itself.
    async fn start(&self, command: String) -> Result<LeasedChannel> {
        let command = if command.len() > MAX_COMMAND_BYTES {
            let script = format!("{CONTROL_DIR}/cmd-{}.sh", self.control_files_nonce());
            let body = format!("rm -f -- \"$0\"\n{command}\n");
            self.files.write_private(&script, body.as_bytes()).await?;
            format!("exec bash --noprofile --norc {}", shell_quote(&script))
        } else {
            command
        };
        let leased = self.ssh.channel().await?;
        leased
            .channel
            .exec(true, command.into_bytes())
            .await
            .map_err(|error| ssh_error("starting a command over SSH", error))?;
        Ok(leased)
    }

    fn control_files_nonce(&self) -> String {
        let count = self.counter.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        format!(
            "{}-{}-{nonce}-{count}",
            sanitize(&self.sandbox_id),
            process::id()
        )
    }

    /// Runs a short command to completion and returns its exit code and
    /// stdout. Used for control requests and probes.
    pub(crate) async fn run_control(&self, script: &str) -> Result<(Option<i32>, Vec<u8>)> {
        let command = format!("exec bash --noprofile --norc -c {}", shell_quote(script));
        let leased = self.start(command).await?;
        let LeasedChannel { channel, lease } = leased;
        let (mut read, write) = channel.split();
        let _ = write.eof().await;
        let mut stdout = Vec::new();
        let mut exit_code = None;
        while let Some(message) = read.wait().await {
            match message {
                ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => {
                    exit_code = i32::try_from(exit_status).ok();
                }
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    exit_code = Some(128 + signal_number(&signal_name));
                }
                ChannelMsg::Failure => {
                    return Err(transport("the sandbox refused a control command"));
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        drop(lease);
        Ok((exit_code, stdout))
    }

    async fn request_stop(&self, stop_file: &str, level: StopLevel) -> Result<()> {
        let script = format!(
            "mkdir -p {CONTROL_DIR} && printf '%s' {} > {}",
            shell_quote(stop_file_contents(level)),
            shell_quote(stop_file)
        );
        match self.run_control(&script).await? {
            (None | Some(0), _) => Ok(()),
            (Some(code), _) => Err(Error::io(
                "requesting exec stop",
                io::Error::other(format!("stop request exited {code}")),
            )),
        }
    }

    async fn run_signals(
        &self,
        spec: &ExecSpec,
        controls: ExecControls,
    ) -> Result<ExecStreamingResult> {
        let started = Instant::now();
        let control = self.control_files();
        let stdin_reader = controls.stdin_reader(spec);
        let command = self.command_line(
            &control,
            &spec.program,
            &spec.args,
            &spec.launch_env(),
            spec.working_dir.as_deref(),
            stdin_reader.is_some(),
        );
        let LeasedChannel { channel, lease } = self.start(command).await?;
        let (mut read, write) = channel.split();
        let stdin_task = if let Some(reader) = stdin_reader {
            Some(tokio::spawn(feed_stdin(write.make_writer(), reader)))
        } else {
            let _ = write.eof().await;
            None
        };

        let mut captured =
            StreamOutput::new(spec.output_sanitization, controls.retained_output_limit);
        let sink_failed = CancellationToken::new();
        let timeout = spec
            .timeout
            .map(|timeout| timeout.saturating_sub(started.elapsed()));
        let outcome = {
            let mut drain = pin!(captured.drain(&mut read, controls.sink.as_ref(), &sink_failed));
            sandbox_driver::drain_with_stops(
                drain.as_mut(),
                &sink_failed,
                &controls,
                timeout,
                KILL_DRAIN_GRACE,
                |level| self.request_stop(&control.stop, level),
            )
            .await?
        };
        let termination = outcome.termination;
        let drained = outcome.drained;
        if let Some(stdin_task) = stdin_task {
            finish_stdin_writer(stdin_task).await?;
        }
        drop(write);
        drop(lease);
        let (exit_code, truncated) = match drained {
            Some(Ok(code)) => (code, false),
            Some(Err(error)) => return Err(error),
            None => (None, true),
        };
        Ok(captured.into_result(termination, exit_code, started.elapsed(), truncated))
    }
}

#[async_trait]
impl Exec for BoatExec {
    async fn run(&self, spec: &ExecSpec) -> Result<ExecResult> {
        let streaming = self.run_streaming(spec, ExecControls::buffered()).await?;
        streaming.into_complete()
    }

    #[tracing::instrument(
        skip_all,
        fields(provider_kind = "boat", sandbox_id = %self.sandbox_id, has_stdin = spec.stdin.is_some()),
        err
    )]
    async fn run_streaming(
        &self,
        spec: &ExecSpec,
        controls: ExecControls,
    ) -> Result<ExecStreamingResult> {
        run_with_stop_grace(spec, controls, |spec, controls| async move {
            self.run_signals(&spec, controls).await
        })
        .await
    }

    #[tracing::instrument(skip_all, fields(provider_kind = "boat", sandbox_id = %self.sandbox_id), err)]
    async fn spawn_stdio(&self, spec: &SpawnSpec) -> Result<StdioProcess> {
        let control = self.control_files();
        let command = self.command_line(
            &control,
            &spec.program,
            &spec.args,
            &spec.launch_env(),
            spec.working_dir.as_deref(),
            true,
        );
        let LeasedChannel { channel, lease } = self.start(command).await?;
        let (mut read, write) = channel.split();
        let stdin = write.make_writer();

        let (stdout_writer, stdout_reader) = duplex(64 * 1024);
        let stderr_tail = StderrTail::default();
        let tail = stderr_tail.clone();
        let (exit_tx, exit_rx) = watch::channel(ProcessExit::Running);
        let sandbox_id = self.sandbox_id.clone();
        // SSH channels share a connection, and the connection stalls when a
        // channel's messages are not taken; the pump takes them promptly and
        // parks stdout in an unbounded queue in front of the pipe.
        let (queue_tx, mut queue_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let mut stdout_writer = stdout_writer;
            while let Some(chunk) = queue_rx.recv().await {
                if stdout_writer.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = stdout_writer.shutdown().await;
        });
        tokio::spawn(async move {
            let _lease = lease;
            let _write = write;
            let mut exit_code = None;
            let mut stdout_open = true;
            while let Some(message) = read.wait().await {
                match message {
                    ChannelMsg::Data { data }
                        if stdout_open && queue_tx.send(data.to_vec()).is_err() =>
                    {
                        stdout_open = false;
                    }
                    ChannelMsg::ExtendedData { data, ext: 1 } => tail.push(&data),
                    ChannelMsg::ExitStatus { exit_status } => {
                        exit_code = i32::try_from(exit_status).ok();
                    }
                    ChannelMsg::ExitSignal { signal_name, .. } => {
                        exit_code = Some(128 + signal_number(&signal_name));
                    }
                    ChannelMsg::Failure => {
                        tail.push(b"sandbox-driver-boat: the sandbox refused the command\n");
                        break;
                    }
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            tracing::debug!(provider_kind = "boat", %sandbox_id, ?exit_code, "stdio process ended");
            drop(queue_tx);
            let _ = exit_tx.send(ProcessExit::Exited(exit_code));
        });

        let handle = BoatStdioHandle {
            exec:           Arc::new(StopRequester {
                exec_ssh: Arc::clone(&self.ssh),
                files:    Arc::clone(&self.files),
                sandbox:  self.sandbox_id.clone(),
                workdir:  self.working_dir.clone(),
            }),
            stop_file:      control.stop,
            stop_requested: AtomicBool::new(false),
            exit:           exit_rx,
        };
        Ok(StdioProcess {
            stdin: Box::pin(stdin),
            stdout: Box::pin(stdout_reader),
            stderr_tail,
            handle: Box::new(handle),
        })
    }
}

/// What a stdio handle needs to send stop requests after the facet that made
/// it is gone.
struct StopRequester {
    exec_ssh: Arc<SshPool>,
    files:    Arc<SftpFiles>,
    sandbox:  String,
    workdir:  String,
}

impl StopRequester {
    async fn request(&self, stop_file: &str, level: StopLevel) -> Result<()> {
        let exec = BoatExec::new(
            Arc::clone(&self.exec_ssh),
            Arc::clone(&self.files),
            &self.sandbox,
            &self.workdir,
        );
        exec.request_stop(stop_file, level).await
    }
}

/// A stdio process's state, as its pump task reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcessExit {
    Running,
    /// Ended, with the exit code when the sandbox reported one.
    Exited(Option<i32>),
}

struct BoatStdioHandle {
    exec:           Arc<StopRequester>,
    stop_file:      String,
    stop_requested: AtomicBool,
    exit:           watch::Receiver<ProcessExit>,
}

impl BoatStdioHandle {
    fn exited(&self) -> bool {
        *self.exit.borrow() != ProcessExit::Running
    }
}

#[async_trait]
impl StdioProcessHandle for BoatStdioHandle {
    async fn terminate(&self) {
        if self.stop_requested.swap(true, Ordering::SeqCst) || self.exited() {
            return;
        }
        if let Err(error) = self.exec.request(&self.stop_file, StopLevel::Term).await {
            tracing::warn!(provider_kind = "boat", error = %error, "stdio stop request failed");
            return;
        }
        let mut exit = self.exit.clone();
        let ended = time::timeout(TERM_GRACE, async {
            exit.wait_for(|exit| *exit != ProcessExit::Running)
                .await
                .is_ok()
        })
        .await
        .unwrap_or(false);
        if ended {
            return;
        }
        if let Err(error) = self.exec.request(&self.stop_file, StopLevel::Kill).await {
            tracing::warn!(provider_kind = "boat", error = %error, "stdio kill request failed");
        }
    }

    async fn wait(&self) -> (Termination, Option<i32>) {
        let mut exit = self.exit.clone();
        let code = exit
            .wait_for(|exit| *exit != ProcessExit::Running)
            .await
            .map(|code| *code);
        match code {
            Ok(ProcessExit::Exited(Some(code))) => (Termination::Exited, Some(code)),
            Ok(_) | Err(_) => (Termination::Unknown, None),
        }
    }
}

/// `NAME=value` arguments for `env`. `BASH_ENV` is always blanked first, as
/// the other drivers do, and the caller's value (if any) follows.
fn env_entries(env: &BTreeMap<String, String>) -> Vec<String> {
    let mut entries = vec![format!("{BASH_ENV_VAR}=")];
    entries.extend(
        env.iter()
            .filter(|(key, _)| !key.is_empty() && !key.contains('='))
            .map(|(key, value)| format!("{key}={value}")),
    );
    entries
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

pub(crate) fn signal_number(signal: &Sig) -> i32 {
    match signal {
        Sig::HUP => 1,
        Sig::INT => 2,
        Sig::QUIT => 3,
        Sig::ILL => 4,
        Sig::ABRT => 6,
        Sig::FPE => 8,
        Sig::KILL => 9,
        Sig::USR1 => 10,
        Sig::SEGV => 11,
        Sig::PIPE => 13,
        Sig::ALRM => 14,
        Sig::TERM | Sig::Custom(_) => 15,
    }
}

/// Captured output of one command, split by stream.
struct StreamOutput {
    streams: [(OutputStream, OutputSanitizer, OutputCaptureBuffer); 2],
}

impl StreamOutput {
    fn new(policy: OutputSanitization, limit: Option<usize>) -> Self {
        Self {
            streams: [OutputStream::Stdout, OutputStream::Stderr].map(|stream| {
                (
                    stream,
                    OutputSanitizer::new(policy),
                    OutputCaptureBuffer::new(limit),
                )
            }),
        }
    }

    /// Reads the channel until it closes and returns the exit code.
    async fn drain(
        &mut self,
        read: &mut ChannelReadHalf,
        sink: Option<&OutputSink>,
        sink_failed: &CancellationToken,
    ) -> std::result::Result<Option<i32>, Error> {
        let mut exit_code = None;
        while let Some(message) = read.wait().await {
            let (index, bytes) = match message {
                ChannelMsg::Data { data } => (0, data),
                ChannelMsg::ExtendedData { data, ext: 1 } => (1, data),
                ChannelMsg::ExitStatus { exit_status } => {
                    exit_code = i32::try_from(exit_status).ok();
                    continue;
                }
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    exit_code = Some(128 + signal_number(&signal_name));
                    continue;
                }
                ChannelMsg::Failure => {
                    return Err(transport("the sandbox refused the command"));
                }
                ChannelMsg::Close => break,
                _ => continue,
            };
            let (stream, sanitizer, capture) = &mut self.streams[index];
            let bytes = sanitizer.push(&bytes);
            capture.push(&bytes);
            Self::emit(sink, *stream, bytes, sink_failed).await;
        }
        for (stream, sanitizer, capture) in &mut self.streams {
            let bytes = sanitizer.finish();
            capture.push(&bytes);
            Self::emit(sink, *stream, bytes, sink_failed).await;
        }
        Ok(exit_code)
    }

    async fn emit(
        sink: Option<&OutputSink>,
        stream: OutputStream,
        bytes: Vec<u8>,
        sink_failed: &CancellationToken,
    ) {
        if !bytes.is_empty() && !sink_failed.is_cancelled() {
            if let Some(sink) = sink {
                if sink(stream, bytes).await.is_err() {
                    sink_failed.cancel();
                }
            }
        }
    }

    fn into_result(
        self,
        termination: Termination,
        exit_code: Option<i32>,
        duration: Duration,
        truncated: bool,
    ) -> ExecStreamingResult {
        let [(_, _, stdout), (_, _, stderr)] = self.streams;
        let (stdout, mut stdout_stats) = stdout.into_parts();
        let (stderr, mut stderr_stats) = stderr.into_parts();
        stdout_stats.truncated = truncated;
        stderr_stats.truncated = truncated;
        let mut result = ExecResult::from_shell_status(termination, exit_code, duration);
        result.stdout = stdout;
        result.stderr = stderr;
        let mut streaming = ExecStreamingResult::new(result);
        streaming.streams_separated = true;
        streaming.live_streaming = true;
        streaming.stdout_capture = stdout_stats;
        streaming.stderr_capture = stderr_stats;
        streaming
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_entries_blank_bash_env_and_keep_values_literal() {
        let mut env = BTreeMap::new();
        env.insert("TOKEN".to_owned(), "a b $HOME 'q'".to_owned());
        env.insert("bad=key".to_owned(), "x".to_owned());
        assert_eq!(env_entries(&env), ["BASH_ENV=", "TOKEN=a b $HOME 'q'"]);
    }

    #[test]
    fn quoting_keeps_shell_metacharacters_literal() {
        assert_eq!(shell_quote("plain"), "plain");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("$(rm -rf /)"), "'$(rm -rf /)'");
    }
}
