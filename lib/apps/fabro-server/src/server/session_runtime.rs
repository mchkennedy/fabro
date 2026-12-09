use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fabro_acp::AcpSession;
use fabro_types::session_event::SessionNoticeCode;
use fabro_types::{SessionId, TurnId};
use pebble_coding_agent::CodingAgent;
use sandbox_driver::Sandbox;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};
use tokio::time::Instant as AsyncInstant;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct SessionRuntimeManager {
    entries: Mutex<HashMap<SessionId, Arc<SessionRuntimeEntry>>>,
}

impl SessionRuntimeManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn load_or_create_runtime(&self, session_id: SessionId) -> Arc<SessionRuntimeEntry> {
        self.entry(session_id)
    }

    pub(crate) fn reserve_turn(
        &self,
        session_id: SessionId,
        turn_id: TurnId,
    ) -> Result<SessionTurnLease, StartTurnError> {
        let entry = self.load_or_create_runtime(session_id);
        {
            let mut active = entry
                .active_turn
                .lock()
                .expect("session active turn lock poisoned");
            if let Some(active) = active.as_ref() {
                return Err(StartTurnError::ActiveTurn {
                    turn_id: active.turn_id,
                });
            }
            *active = Some(ActiveTurn {
                turn_id,
                cancel_token: None,
                interrupt_requested: false,
            });
        }
        Ok(SessionTurnLease { entry, turn_id })
    }

    pub(crate) fn request_interrupt(
        &self,
        session_id: SessionId,
        turn_id: TurnId,
    ) -> Result<PendingTurnInterrupt, InterruptTurnError> {
        let Some(entry) = self.existing_entry(session_id) else {
            return Err(InterruptTurnError::NotActive);
        };
        {
            let active = entry
                .active_turn
                .lock()
                .expect("session active turn lock poisoned");
            let Some(active) = active.as_ref() else {
                return Err(InterruptTurnError::NotActive);
            };
            if active.turn_id != turn_id {
                return Err(InterruptTurnError::NotActive);
            }
        }
        Ok(PendingTurnInterrupt { entry, turn_id })
    }

    fn entry(&self, session_id: SessionId) -> Arc<SessionRuntimeEntry> {
        let mut entries = self.entries.lock().expect("session runtime map poisoned");
        Arc::clone(
            entries
                .entry(session_id)
                .or_insert_with(|| Arc::new(SessionRuntimeEntry::new())),
        )
    }

    fn existing_entry(&self, session_id: SessionId) -> Option<Arc<SessionRuntimeEntry>> {
        self.entries
            .lock()
            .expect("session runtime map poisoned")
            .get(&session_id)
            .cloned()
    }
}

/// The live coding agent behind one Ask Fabro session, when this process has
/// one. A process that has none resumes the agent from its stored record.
///
/// A session on the ACP backend keeps its agent process in `acp` instead;
/// the two slots never both hold an agent, since a session's backend is
/// fixed at its creation.
pub(crate) struct SessionRuntimeEntry {
    agent:       AsyncMutex<Option<CodingAgent>>,
    acp:         AsyncMutex<Option<AcpSessionRuntime>>,
    active_turn: Mutex<Option<ActiveTurn>>,
}

/// An Ask Fabro session's live ACP agent: the process in the run's sandbox,
/// and what the next turn needs to know about it.
pub(crate) struct AcpSessionRuntime {
    pub(crate) session:             AcpSession,
    /// The run's sandbox, where the agent runs and where the workspace
    /// check runs.
    pub(crate) sandbox:             Arc<dyn Sandbox>,
    pub(crate) working_directory:   String,
    /// The agent's name for the transcript (`model` on its messages).
    pub(crate) agent_name:          String,
    /// Whether the agent has been given the analyst contract: false until
    /// the first turn of this process's session, unless the agent loaded
    /// a conversation that already holds it.
    pub(crate) briefed:             bool,
    /// Whether Fabro's read-only run tools were attached to the agent, for
    /// the contract's wording.
    pub(crate) run_tools:           bool,
    /// When the run tools' token is to be renewed by restarting the agent,
    /// when the tools are attached.
    pub(crate) run_tools_expire_at: Option<AsyncInstant>,
    /// Notices the next turn reports (how the session was opened).
    pub(crate) pending_notices:     Vec<(SessionNoticeCode, String)>,
    /// An earlier conversation the agent does not remember, given to it on
    /// its first turn.
    pub(crate) replay:              Option<String>,
}

impl SessionRuntimeEntry {
    fn new() -> Self {
        Self {
            agent:       AsyncMutex::new(None),
            acp:         AsyncMutex::new(None),
            active_turn: Mutex::new(None),
        }
    }

    pub(crate) async fn lock_acp(&self) -> AsyncMutexGuard<'_, Option<AcpSessionRuntime>> {
        self.acp.lock().await
    }

    /// Stop the live ACP agent, so the next turn starts (and tries to load)
    /// a new one.
    pub(crate) async fn clear_acp(&self) {
        let mut slot = self.acp.lock().await;
        if let Some(mut runtime) = slot.take() {
            runtime.session.shutdown().await;
        }
    }

    pub(crate) async fn lock_agent(&self) -> AsyncMutexGuard<'_, Option<CodingAgent>> {
        self.agent.lock().await
    }

    /// Drop the live agent so the next turn resumes from the stored record.
    pub(crate) async fn clear_agent(&self) {
        let mut slot = self.agent.lock().await;
        if let Some(mut agent) = slot.take() {
            let _ = agent
                .shutdown(pebble_coding_agent::ShutdownReason::Error)
                .await;
        }
    }
}

struct ActiveTurn {
    turn_id:             TurnId,
    cancel_token:        Option<CancellationToken>,
    interrupt_requested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartTurnError {
    ActiveTurn { turn_id: TurnId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterruptTurnError {
    NotActive,
}

pub(crate) struct SessionTurnLease {
    entry:   Arc<SessionRuntimeEntry>,
    turn_id: TurnId,
}

pub(crate) struct PendingTurnInterrupt {
    entry:   Arc<SessionRuntimeEntry>,
    turn_id: TurnId,
}

impl PendingTurnInterrupt {
    pub(crate) fn cancel(self) {
        let cancel_token = {
            let mut active = self
                .entry
                .active_turn
                .lock()
                .expect("session active turn lock poisoned");
            let Some(active) = active
                .as_mut()
                .filter(|active| active.turn_id == self.turn_id)
            else {
                return;
            };
            active.interrupt_requested = true;
            active.cancel_token.clone()
        };
        if let Some(cancel_token) = cancel_token {
            cancel_token.cancel();
        }
    }
}

impl SessionTurnLease {
    pub(crate) fn entry(&self) -> Arc<SessionRuntimeEntry> {
        Arc::clone(&self.entry)
    }

    pub(crate) fn attach_cancel_token(&self, cancel_token: &CancellationToken) -> bool {
        let mut active = self
            .entry
            .active_turn
            .lock()
            .expect("session active turn lock poisoned");
        let Some(active) = active
            .as_mut()
            .filter(|active| active.turn_id == self.turn_id)
        else {
            return false;
        };
        active.cancel_token = Some(cancel_token.clone());
        if active.interrupt_requested {
            cancel_token.cancel();
            true
        } else {
            false
        }
    }

    pub(crate) fn interrupt_requested(&self) -> bool {
        self.entry
            .active_turn
            .lock()
            .expect("session active turn lock poisoned")
            .as_ref()
            .is_some_and(|active| active.turn_id == self.turn_id && active.interrupt_requested)
    }
}

impl Drop for SessionTurnLease {
    fn drop(&mut self) {
        let mut active = self
            .entry
            .active_turn
            .lock()
            .expect("session active turn lock poisoned");
        if active
            .as_ref()
            .is_some_and(|active| active.turn_id == self.turn_id)
        {
            *active = None;
        }
    }
}
