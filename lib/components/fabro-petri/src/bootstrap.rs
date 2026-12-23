//! The repository's bootstrap script, run once per machine and script
//! version when a scope acquires a sandbox.
//!
//! A Boat machine starts from the same image for everyone, so the
//! repository says what to add in a script (`.fabro/sandbox/bootstrap.sh`
//! by default). Fabro runs it in the workspace, after the checkout, with
//! the sandbox's environment, and leaves a stamp named after the script's
//! SHA-256 in `~/.cache/fabro/bootstrap/`: a resume on the same machine, or
//! a machine started from a snapshot taken after bootstrapping, finds the
//! stamp and skips it; a new machine or an edited script runs it. No file
//! means nothing to run: the run goes on, with a warning in the worker's
//! log and a `run.notice` saying the sandbox was not bootstrapped, since a
//! script that was never committed otherwise looks like a script that ran.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fabro_store::platform_records::{
    PlatformRecord, PlatformRecordKind, RunNoticeRecord, SandboxBootstrapFinishedRecord,
    SandboxBootstrapOutputRecord, SandboxBootstrapStartedRecord,
};
use fabro_types::settings::run::EnvironmentBootstrapSettings;
use fabro_types::{RunId, RunNoticeCode, RunNoticeLevel};
use petri_runtime::driver::lifecycle::ScopeAcquiredError;
use petri_runtime::executor::{ExecEnv, OutputMode, ProcessSpec};
use petri_runtime::ir::LogStream;
use tokio::time;
use tracing::{info, warn};

use crate::platform_records::PlatformRecords;

/// Where the stamps live, under the sandbox user's home.
const STAMP_DIR: &str = "$HOME/.cache/fabro/bootstrap";
/// How long the probe (does the script exist, and is it stamped) may take.
const PROBE_TIMEOUT: Duration = Duration::from_mins(1);
/// The longest wait between two output records while the script runs.
const OUTPUT_INTERVAL: Duration = Duration::from_secs(1);
/// How many of the last output lines a failure carries.
const TAIL_LINES: usize = 20;

/// What to run: the script's path in the workspace and how long it may take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootstrapSpec {
    pub path:    String,
    pub timeout: Duration,
}

impl From<EnvironmentBootstrapSettings> for BootstrapSpec {
    fn from(settings: EnvironmentBootstrapSettings) -> Self {
        Self {
            path:    settings.path,
            timeout: settings.timeout.into(),
        }
    }
}

/// What the probe found.
#[derive(Debug, PartialEq, Eq)]
enum Probe {
    Absent,
    Stamped { sha: String },
    Pending { sha: String },
}

/// The probe: `absent`, or `stamped <sha>` / `pending <sha>`. The path is
/// `$1`, so it is never interpolated into the script.
fn probe_script() -> String {
    format!(
        r#"p=$1
if [ ! -f "$p" ]; then echo absent; exit 0; fi
if command -v sha256sum >/dev/null 2>&1; then
  sha=$(sha256sum -- "$p" | cut -d' ' -f1)
else
  sha=$(shasum -a 256 -- "$p" | cut -d' ' -f1)
fi
if [ -e "{STAMP_DIR}/$sha" ]; then echo "stamped $sha"; else echo "pending $sha"; fi
"#
    )
}

/// The run: the script with `bash`, then its stamp on success. The path is
/// `$1` and the stamp's name `$2`. A stamp that cannot be written only
/// means the script runs again next time.
fn run_script() -> String {
    format!(
        r#"bash -- "$1"
status=$?
if [ "$status" -eq 0 ]; then
  mkdir -p "{STAMP_DIR}" && : > "{STAMP_DIR}/$2" || true
fi
exit "$status"
"#
    )
}

fn parse_probe(stdout: &str) -> Option<Probe> {
    let line = stdout
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())?;
    let mut words = line.split_whitespace();
    let probe = match (words.next()?, words.next()) {
        ("absent", None) => Probe::Absent,
        ("stamped", Some(sha)) => Probe::Stamped {
            sha: sha.to_owned(),
        },
        ("pending", Some(sha)) => Probe::Pending {
            sha: sha.to_owned(),
        },
        _ => return None,
    };
    let valid_sha = |sha: &str| sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    match &probe {
        Probe::Stamped { sha } | Probe::Pending { sha } if !valid_sha(sha) => None,
        _ => Some(probe),
    }
}

/// Prepares one sandbox for `workspace`: probes, records, runs. `Err`
/// fails the scope with the reason and the output's last lines.
pub(crate) async fn prepare(
    env: &Arc<dyn ExecEnv>,
    spec: &BootstrapSpec,
    workspace: &str,
    records: &dyn PlatformRecords,
    run_id: &RunId,
) -> Result<(), ScopeAcquiredError> {
    let probe = probe(env, &spec.path).await?;
    let sha = match &probe {
        Probe::Absent => return note_missing(spec, workspace, records, run_id).await,
        Probe::Stamped { sha } | Probe::Pending { sha } => sha.clone(),
    };
    append(
        records,
        run_id,
        PlatformRecord::SandboxBootstrapStarted(SandboxBootstrapStartedRecord {
            workspace:  workspace.to_owned(),
            path:       spec.path.clone(),
            script_sha: sha.clone(),
        }),
    )
    .await?;
    if matches!(probe, Probe::Stamped { .. }) {
        info!(run_id = %run_id, workspace, sha, "the sandbox already ran this bootstrap script");
        return append(
            records,
            run_id,
            finished(workspace, None, 0, true, false, None),
        )
        .await;
    }

    let started = Instant::now();
    let outcome = execute(env, spec, &sha, workspace, records, run_id).await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (exit_code, timed_out, failure) = match outcome {
        Ok(Ran {
            exit_code,
            timed_out,
            tail,
        }) => {
            let failure = if timed_out {
                Some(format!(
                    "the bootstrap script {} did not finish within {}s{}",
                    spec.path,
                    spec.timeout.as_secs(),
                    tail_text(&tail)
                ))
            } else if exit_code == Some(0) {
                None
            } else {
                let how = exit_code.map_or_else(
                    || "ended without an exit code".to_owned(),
                    |code| format!("exited with {code}"),
                );
                Some(format!(
                    "the bootstrap script {} {how}{}",
                    spec.path,
                    tail_text(&tail)
                ))
            };
            (exit_code, timed_out, failure)
        }
        Err(error) => (
            None,
            false,
            Some(format!(
                "the bootstrap script {} could not run: {error}",
                spec.path
            )),
        ),
    };
    if let Some(failure) = &failure {
        warn!(run_id = %run_id, workspace, duration_ms, failure, "sandbox bootstrap failed");
    } else {
        info!(run_id = %run_id, workspace, duration_ms, "sandbox bootstrapped");
    }
    append(
        records,
        run_id,
        finished(
            workspace,
            exit_code,
            duration_ms,
            false,
            timed_out,
            failure.clone(),
        ),
    )
    .await?;
    match failure {
        Some(failure) => Err(ScopeAcquiredError::new(failure)),
        None => Ok(()),
    }
}

/// What the run's notice says when the workspace has no script at `path`.
fn missing_message(path: &str) -> String {
    format!(
        "No bootstrap script at {path} in the sandbox's workspace, so the sandbox was not \
         bootstrapped. Commit the script to the repository, or set image.bootstrap.enabled = \
         false on the environment if its machines need none."
    )
}

/// Says that there was no script to run: a warning in the worker's log,
/// which the run's log shows, and one `run.notice` per run and path, so a
/// resume or a second sandbox does not repeat it.
async fn note_missing(
    spec: &BootstrapSpec,
    workspace: &str,
    records: &dyn PlatformRecords,
    run_id: &RunId,
) -> Result<(), ScopeAcquiredError> {
    warn!(
        run_id = %run_id,
        workspace,
        path = %spec.path,
        "no bootstrap script in the sandbox's workspace; the sandbox was not bootstrapped"
    );
    let code: &'static str = RunNoticeCode::SandboxBootstrapScriptMissing.into();
    let message = missing_message(&spec.path);
    let noticed = records
        .read_kind(run_id, PlatformRecordKind::RunNotice)
        .await
        .map_err(|error| {
            ScopeAcquiredError::new(format!(
                "the run's notices could not be read for the sandbox bootstrap: {error}"
            ))
        })?
        .into_iter()
        .any(|stored| {
            matches!(
                stored.record,
                PlatformRecord::RunNotice(notice) if notice.code == code && notice.message == message
            )
        });
    if noticed {
        return Ok(());
    }
    append(
        records,
        run_id,
        PlatformRecord::RunNotice(RunNoticeRecord {
            level: RunNoticeLevel::Warn,
            code: code.to_owned(),
            message,
        }),
    )
    .await
}

fn finished(
    workspace: &str,
    exit_code: Option<i32>,
    duration_ms: u64,
    skipped: bool,
    timed_out: bool,
    failure: Option<String>,
) -> PlatformRecord {
    PlatformRecord::SandboxBootstrapFinished(SandboxBootstrapFinishedRecord {
        workspace: workspace.to_owned(),
        exit_code,
        duration_ms,
        skipped,
        timed_out,
        failure,
    })
}

fn tail_text(tail: &VecDeque<String>) -> String {
    if tail.is_empty() {
        String::new()
    } else {
        let lines: Vec<&str> = tail.iter().map(String::as_str).collect();
        format!("; last output:\n{}", lines.join("\n"))
    }
}

async fn append(
    records: &dyn PlatformRecords,
    run_id: &RunId,
    record: PlatformRecord,
) -> Result<(), ScopeAcquiredError> {
    records
        .append(run_id, &record, None)
        .await
        .map(|_| ())
        .map_err(|error| {
            ScopeAcquiredError::new(format!(
                "the sandbox bootstrap could not be recorded: {error}"
            ))
        })
}

async fn probe(env: &Arc<dyn ExecEnv>, path: &str) -> Result<Probe, ScopeAcquiredError> {
    let script = probe_script();
    let spec = ProcessSpec::new("bash", &["-c", &script, "fabro-bootstrap-probe", path])
        .with_output(OutputMode::Lines)
        .with_timeout(Some(PROBE_TIMEOUT));
    let failed = |detail: String| {
        ScopeAcquiredError::new(format!(
            "could not look for the bootstrap script {path}: {detail}"
        ))
    };
    let mut handle = env
        .spawn(spec)
        .await
        .map_err(|error| failed(error.to_string()))?;
    let mut stdout = String::new();
    if let Some(mut lines) = handle.lines() {
        while let Some(line) = lines.recv().await {
            if matches!(line.stream, LogStream::Stdout) {
                stdout.push_str(&line.line);
                stdout.push('\n');
            }
        }
    }
    let status = handle
        .wait()
        .await
        .map_err(|error| failed(error.to_string()))?;
    if !status.is_success() {
        return Err(failed(format!("the probe ended with {status:?}")));
    }
    parse_probe(&stdout).ok_or_else(|| failed(format!("unexpected answer {stdout:?}")))
}

struct Ran {
    exit_code: Option<i32>,
    timed_out: bool,
    tail:      VecDeque<String>,
}

/// The bootstrap process: the script with its path and SHA, and no
/// environment of its own. It runs before any agent starts and is given
/// nothing but the sandbox's environment: never a user's ACP credentials,
/// which reach only the agent's own process.
fn run_process(spec: &BootstrapSpec, sha: &str) -> ProcessSpec {
    let script = run_script();
    ProcessSpec::new("bash", &["-c", &script, "fabro-bootstrap", &spec.path, sha])
        .with_output(OutputMode::Lines)
        .with_timeout(Some(spec.timeout))
}

async fn execute(
    env: &Arc<dyn ExecEnv>,
    spec: &BootstrapSpec,
    sha: &str,
    workspace: &str,
    records: &dyn PlatformRecords,
    run_id: &RunId,
) -> Result<Ran, String> {
    let mut handle = env
        .spawn(run_process(spec, sha))
        .await
        .map_err(|error| error.to_string())?;
    let mut tail = VecDeque::with_capacity(TAIL_LINES);
    let mut pending = String::new();
    if let Some(mut lines) = handle.lines() {
        let mut flush = time::interval(OUTPUT_INTERVAL);
        flush.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                line = lines.recv() => {
                    let Some(line) = line else { break };
                    if tail.len() == TAIL_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(line.line.clone());
                    pending.push_str(&line.line);
                    if line.terminated {
                        pending.push('\n');
                    }
                }
                _ = flush.tick() => {
                    flush_output(records, run_id, workspace, &mut pending).await?;
                }
            }
        }
    }
    flush_output(records, run_id, workspace, &mut pending).await?;
    let status = handle.wait().await.map_err(|error| error.to_string())?;
    Ok(Ran {
        exit_code: status.code,
        timed_out: status.timed_out,
        tail,
    })
}

async fn flush_output(
    records: &dyn PlatformRecords,
    run_id: &RunId,
    workspace: &str,
    pending: &mut String,
) -> Result<(), String> {
    if pending.is_empty() {
        return Ok(());
    }
    let chunk = std::mem::take(pending);
    records
        .append(
            run_id,
            &PlatformRecord::SandboxBootstrapOutput(SandboxBootstrapOutputRecord {
                workspace: workspace.to_owned(),
                chunk,
            }),
            None,
        )
        .await
        .map(|_| ())
        .map_err(|error| format!("its output could not be recorded: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn the_probe_answer_is_parsed_and_checked() {
        assert_eq!(parse_probe("absent\n"), Some(Probe::Absent));
        assert_eq!(
            parse_probe(&format!("stamped {SHA}\n")),
            Some(Probe::Stamped { sha: SHA.into() })
        );
        assert_eq!(
            parse_probe(&format!("motd noise\npending {SHA}\n")),
            Some(Probe::Pending { sha: SHA.into() })
        );
        assert_eq!(parse_probe("pending ../../etc\n"), None);
        assert_eq!(parse_probe(""), None);
    }

    #[tokio::test]
    async fn a_missing_script_is_noticed_once_per_run_and_path() {
        use crate::test_support::MemoryPlatformRecords;

        let records = MemoryPlatformRecords::new();
        let run_id = RunId::new();
        let spec = BootstrapSpec {
            path:    ".fabro/sandbox/bootstrap.sh".to_owned(),
            timeout: Duration::from_mins(1),
        };
        // A resume, or a second sandbox of the run, finds the first notice.
        for workspace in ["workspace", "workspace", "other"] {
            note_missing(&spec, workspace, &records, &run_id)
                .await
                .expect("the notice is recorded");
        }
        let stored = records.records(&run_id);
        let [stored] = stored.as_slice() else {
            panic!("one notice: {stored:?}");
        };
        let PlatformRecord::RunNotice(notice) = &stored.record else {
            panic!("a notice: {stored:?}");
        };
        assert_eq!(notice.level, RunNoticeLevel::Warn);
        assert_eq!(notice.code, "sandbox_bootstrap_script_missing");
        assert_eq!(notice.message, missing_message(&spec.path));

        let moved = BootstrapSpec {
            path: "ci/boat.sh".to_owned(),
            ..spec
        };
        note_missing(&moved, "workspace", &records, &run_id)
            .await
            .expect("the notice is recorded");
        assert_eq!(records.records(&run_id).len(), 2);
    }

    #[test]
    fn the_scripts_take_the_path_as_an_argument() {
        assert!(probe_script().contains("p=$1"));
        assert!(run_script().contains(r#"bash -- "$1""#));
        assert!(!run_script().contains("bootstrap.sh"));
    }

    #[test]
    fn the_bootstrap_process_carries_no_environment_of_its_own() {
        let spec = BootstrapSpec {
            path:    ".fabro/sandbox/bootstrap.sh".to_owned(),
            timeout: Duration::from_mins(10),
        };
        let process = run_process(&spec, SHA);
        assert!(process.env.is_empty(), "{:?}", process.env);
        assert_eq!(process.args[3], ".fabro/sandbox/bootstrap.sh");
        assert_eq!(process.args[4], SHA);
    }
}
