//! Idle auto-stop for the retained sandboxes the server started.
//!
//! A run's sandbox is stopped when the run ends, unless its environment says
//! otherwise, and a person may start it again to look around. Nothing in
//! Petri owns the sandbox by then, so the server stops it itself once nobody
//! has used it for [`IDLE_STOP_AFTER`]. A timer belongs to one run and lives
//! in this process; a server that restarted finds the sandbox again the next
//! time it is used or looked at ([`note_use`], [`note_seen`]).
//!
//! Only a terminal run's sandbox is ever stopped here: while a run is active
//! its sandbox is the worker's.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use anyhow::Context as _;
use chrono::Utc;
use fabro_store::{KeyedMutex, KeyedMutexGuard, RunProjection};
use fabro_types::{RunId, RunSandbox, SandboxProviderKind, SessionId};
use sandbox_driver::SandboxState;
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;

use super::{AppState, run_records};
use crate::sandbox_access;

/// How long a started sandbox may go unused before it is stopped again.
pub(crate) const IDLE_STOP_AFTER: Duration = Duration::from_mins(20);

/// How long an Ask Fabro agent may take to be let go before its sandbox is
/// stopped. An agent that cannot be is in the middle of a turn.
const SESSION_RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

/// The idle timers of the sandboxes this server started, one per run.
#[derive(Default)]
pub(crate) struct SandboxIdleTimers {
    timers:    Mutex<HashMap<RunId, IdleTimer>>,
    /// Held while a run's sandbox is started or stopped, so a start never
    /// finds a sandbox running that the idle stop is about to take away.
    lifecycle: KeyedMutex<RunId>,
}

struct IdleTimer {
    deadline: Instant,
    cancel:   CancellationToken,
}

impl SandboxIdleTimers {
    pub(crate) async fn lock_lifecycle(&self, run_id: RunId) -> KeyedMutexGuard<'_, RunId> {
        self.lifecycle.lock(run_id).await
    }

    /// Keep an armed sandbox for at least `keep` longer. No effect on a run
    /// without a timer.
    pub(crate) fn extend(&self, run_id: RunId, keep: Duration) {
        if let Some(timer) = self.timers().get_mut(&run_id) {
            timer.deadline = timer.deadline.max(Instant::now() + keep);
        }
    }

    /// Forget the run's timer: its sandbox was stopped or deleted.
    pub(crate) fn cancel(&self, run_id: RunId) {
        if let Some(timer) = self.timers().remove(&run_id) {
            timer.cancel.cancel();
        }
    }

    #[cfg(test)]
    pub(crate) fn is_armed(&self, run_id: RunId) -> bool {
        self.timers().contains_key(&run_id)
    }

    fn deadline(&self, run_id: RunId) -> Option<Instant> {
        self.timers().get(&run_id).map(|timer| timer.deadline)
    }

    fn expired(&self, run_id: RunId) -> bool {
        self.deadline(run_id)
            .is_some_and(|deadline| deadline <= Instant::now())
    }

    fn timers(&self) -> MutexGuard<'_, HashMap<RunId, IdleTimer>> {
        self.timers.lock().expect("sandbox idle timers poisoned")
    }
}

/// Stop the run's sandbox once it has gone unused for `keep`, starting now.
/// A timer already running is extended.
pub(crate) fn arm(state: &Arc<AppState>, run_id: RunId, keep: Duration) {
    let deadline = Instant::now() + keep;
    let cancel = match state.sandbox_idle.timers().entry(run_id) {
        Entry::Occupied(mut timer) => {
            let timer = timer.get_mut();
            timer.deadline = timer.deadline.max(deadline);
            return;
        }
        Entry::Vacant(vacant) => {
            let cancel = state.shutdown_token().child_token();
            vacant.insert(IdleTimer {
                deadline,
                cancel: cancel.clone(),
            });
            cancel
        }
    };
    tokio::spawn(watch(Arc::downgrade(state), run_id, cancel));
}

/// Record that the run's running sandbox was used and must stay up for `keep`.
pub(crate) fn note_use(state: &Arc<AppState>, projection: &RunProjection, keep: Duration) {
    if stops_when_idle(projection) {
        arm(state, projection.spec.run_id, keep);
    } else {
        state.sandbox_idle.extend(projection.spec.run_id, keep);
    }
}

/// Record that the run's sandbox was seen running. Looking at it is not using
/// it: a timer already running keeps its deadline.
pub(crate) fn note_seen(state: &Arc<AppState>, projection: &RunProjection) {
    let run_id = projection.spec.run_id;
    if stops_when_idle(projection) && state.sandbox_idle.deadline(run_id).is_none() {
        arm(state, run_id, IDLE_STOP_AFTER);
    }
}

/// Whether the run's sandbox is one that should not be running by now, had
/// nobody started it: the run ended, and its environment stops sandboxes
/// then.
fn stops_when_idle(projection: &RunProjection) -> bool {
    projection.status.is_terminal()
        && sandbox_access::stops_on_terminal(&projection.spec.settings.run.environment)
}

async fn watch(state: Weak<AppState>, run_id: RunId, cancel: CancellationToken) {
    loop {
        let Some(deadline) = state
            .upgrade()
            .and_then(|state| state.sandbox_idle.deadline(run_id))
        else {
            return;
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            () = time::sleep_until(deadline) => {}
        }
        let Some(state) = state.upgrade() else {
            return;
        };
        let _lifecycle = state.sandbox_idle.lock_lifecycle(run_id).await;
        if !state.sandbox_idle.expired(run_id) {
            continue;
        }
        let keep = match stop_idle_sandbox(&state, run_id).await {
            Ok(IdleOutcome::Done) => None,
            Ok(IdleOutcome::InUse { keep }) => Some(keep),
            Err(error) => {
                tracing::warn!(
                    run_id = %run_id,
                    error = %format!("{error:#}"),
                    "Failed to stop an idle run sandbox"
                );
                Some(IDLE_STOP_AFTER)
            }
        };
        let mut timers = state.sandbox_idle.timers();
        // Cancelled meanwhile: a timer in the map now is another task's.
        if cancel.is_cancelled() {
            return;
        }
        match keep {
            None => {
                timers.remove(&run_id);
                return;
            }
            Some(keep) => {
                if let Some(timer) = timers.get_mut(&run_id) {
                    timer.deadline = timer.deadline.max(Instant::now() + keep);
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum IdleOutcome {
    /// Stopped, or no longer the server's to stop.
    Done,
    /// Someone still uses it.
    InUse { keep: Duration },
}

async fn stop_idle_sandbox(state: &Arc<AppState>, run_id: RunId) -> anyhow::Result<IdleOutcome> {
    let Some(projection) = run_records::projection(state, run_id).await? else {
        return Ok(IdleOutcome::Done);
    };
    let Some(record) = projection.sandbox.as_ref().and_then(RunSandbox::instance) else {
        return Ok(IdleOutcome::Done);
    };
    if !projection.status.is_terminal() || record.provider == SandboxProviderKind::LOCAL {
        return Ok(IdleOutcome::Done);
    }
    let sandbox = state.attach_run_sandbox(record, run_id).await?;
    let status = sandbox
        .describe()
        .await
        .context("Failed to describe the idle sandbox")?;
    if status.state != SandboxState::Running {
        return Ok(IdleOutcome::Done);
    }
    if let Some(keep) = release_sessions(state, run_id).await? {
        return Ok(IdleOutcome::InUse { keep });
    }
    sandbox
        .stop()
        .await
        .context("Failed to stop the idle sandbox")?;
    tracing::info!(
        run_id = %run_id,
        provider = %record.provider,
        "Stopped an idle run sandbox"
    );
    Ok(IdleOutcome::Done)
}

/// Let go of the run's idle Ask Fabro agents, which hold the sandbox: their
/// next turn attaches to it afresh. `Some` when a conversation is still
/// going, with how long the sandbox must stay up for it.
async fn release_sessions(
    state: &Arc<AppState>,
    run_id: RunId,
) -> anyhow::Result<Option<Duration>> {
    let events = state
        .stores
        .session_events
        .list_for_run(run_id)
        .await
        .context("Failed to read the run's Ask Fabro sessions")?;
    let Some(last) = events.iter().map(|event| event.ts).max() else {
        return Ok(None);
    };
    let quiet_for = (Utc::now() - last).to_std().unwrap_or_default();
    if let Some(keep) = IDLE_STOP_AFTER
        .checked_sub(quiet_for)
        .filter(|keep| !keep.is_zero())
    {
        return Ok(Some(keep));
    }
    // Listed session by session, so equal ids are neighbours.
    let mut sessions: Vec<SessionId> = events.iter().map(|event| event.session_id).collect();
    sessions.dedup();
    for session_id in sessions {
        let entry = state.session_runtimes().load_or_create_runtime(session_id);
        let released = time::timeout(SESSION_RELEASE_TIMEOUT, async {
            entry.clear_agent().await;
            entry.clear_acp().await;
        })
        .await;
        if released.is_err() {
            return Ok(Some(IDLE_STOP_AFTER));
        }
    }
    Ok(None)
}
