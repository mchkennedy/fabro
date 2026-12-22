//! The Slack service's supervisor: it owns the running service and can stop
//! it and start another, so Slack tokens and settings changed from the web UI
//! take effect without restarting the server.
//!
//! The server builds its first service from `settings.toml` and the vault.
//! When the router starts, the supervisor checks the stored runtime settings
//! (`integration_settings`): with a row, the service is rebuilt from it;
//! without one, the first service starts as it is.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fabro_slack::client::SlackClient;
use fabro_slack::commands::SlackCommand;
use fabro_slack::config::{
    SlackCredentialResolution, SlackCredentials, resolve_credentials_status_with_lookup,
};
use fabro_slack::connection::{self as slack_connection, SlackHandlers};
use fabro_slack::payload::SlackAnswerSubmission;
use fabro_slack::threads::ThreadRegistry;
use fabro_static::EnvVars;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use super::{AppState, SlackService, slack_commands};
use crate::integration_settings::SlackRuntimeSettings;

/// A running service and the token that stops it.
struct Running {
    service: Arc<SlackService>,
    cancel:  CancellationToken,
}

pub(crate) struct SlackSupervisor {
    /// The service built at startup, until the router starts it.
    initial: Mutex<Option<Arc<SlackService>>>,
    running: Mutex<Option<Running>>,
    started: AtomicBool,
    /// Serializes restarts, so two saves cannot leave two connections.
    restart: AsyncMutex<()>,
}

impl SlackSupervisor {
    pub(crate) fn new(initial: Option<Arc<SlackService>>) -> Self {
        Self {
            initial: Mutex::new(initial),
            running: Mutex::new(None),
            started: AtomicBool::new(false),
            restart: AsyncMutex::new(()),
        }
    }

    /// Have Slack without its connection: only posting works.
    #[cfg(test)]
    pub(crate) fn set_test_service(&self, client: SlackClient) {
        *self.initial.lock().expect("slack initial lock") = Some(Arc::new(
            SlackService::with_client(client, "xapp-test".to_string(), None),
        ));
    }

    pub(crate) fn is_started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    /// The current service: the running one, or the one built at startup.
    pub(crate) fn service(&self) -> Option<Arc<SlackService>> {
        if let Some(running) = self.running.lock().expect("slack running lock").as_ref() {
            return Some(Arc::clone(&running.service));
        }
        self.initial.lock().expect("slack initial lock").clone()
    }

    /// Start Slack once, when the router is built: from the stored runtime
    /// settings when there are any, else the service built at startup.
    pub(crate) fn start(state: &Arc<AppState>) {
        if state.slack.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = Arc::clone(state);
        tokio::spawn(async move {
            match state.integration_settings_store().slack().await {
                Ok(Some(settings)) => {
                    if let Err(err) = Self::apply(&state, &settings).await {
                        warn!(error = %err, "Starting Slack from its stored settings failed");
                    }
                }
                Ok(None) => {
                    let _guard = state.slack.restart.lock().await;
                    let initial = state
                        .slack
                        .initial
                        .lock()
                        .expect("slack initial lock")
                        .take();
                    if let Some(service) = initial {
                        Self::run(&state, service);
                    }
                }
                Err(err) => {
                    error!(error = %err, "Reading Slack's stored settings failed; Slack is off");
                }
            }
        });
    }

    /// Stop the running service and start one for `settings` with the
    /// vault's tokens. Without tokens, or with Slack off, none runs.
    pub(crate) async fn apply(
        state: &Arc<AppState>,
        settings: &SlackRuntimeSettings,
    ) -> anyhow::Result<()> {
        let _guard = state.slack.restart.lock().await;
        state.slack.stop();
        if !settings.enabled {
            info!("Slack integration disabled");
            return Ok(());
        }
        let Some(credentials) = vault_credentials(state).await? else {
            info!("Slack integration enabled but its tokens are missing");
            return Ok(());
        };
        let service = Arc::new(SlackService::with_client(
            state.slack_client(credentials.bot_token),
            credentials.app_token,
            settings.default_channel_id.clone(),
        ));
        info!(
            default_channel_configured = settings.default_channel_id.is_some(),
            "Slack integration restarted"
        );
        Self::run(state, service);
        Ok(())
    }

    fn stop(&self) {
        self.initial.lock().expect("slack initial lock").take();
        if let Some(running) = self.running.lock().expect("slack running lock").take() {
            running.cancel.cancel();
        }
    }

    /// Run `service`: its event observer and its Socket Mode connection,
    /// both stopped by the same token.
    fn run(state: &Arc<AppState>, service: Arc<SlackService>) {
        let cancel = state.shutdown_token().child_token();
        *state.slack.running.lock().expect("slack running lock") = Some(Running {
            service: Arc::clone(&service),
            cancel:  cancel.clone(),
        });

        let event_state = Arc::clone(state);
        let event_service = Arc::clone(&service);
        let event_cancel = cancel.clone();
        tokio::spawn(async move {
            let mut rx = event_state.global_event_tx.subscribe();
            loop {
                let received = tokio::select! {
                    () = event_cancel.cancelled() => break,
                    received = rx.recv() => received,
                };
                match received {
                    Ok(item) => {
                        event_service
                            .observe(
                                event_state.as_ref(),
                                item.run_id,
                                std::slice::from_ref(&item),
                            )
                            .await;
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });

        let socket_state = Arc::clone(state);
        tokio::spawn(async move {
            // Freeform replies to questions asked before a restart still
            // reach their run.
            load_open_questions(&socket_state, &service.thread_registry).await;
            let submit_state = Arc::clone(&socket_state);
            let submit_service = Arc::clone(&service);
            let on_submit: Arc<dyn Fn(SlackAnswerSubmission) + Send + Sync> =
                Arc::new(move |submission| {
                    let state = Arc::clone(&submit_state);
                    let service = Arc::clone(&submit_service);
                    tokio::spawn(async move {
                        service.submit_answer(state, submission).await;
                    });
                });
            let command_state = Arc::clone(&socket_state);
            let command_service = Arc::clone(&service);
            let on_command: Arc<dyn Fn(SlackCommand) + Send + Sync> = Arc::new(move |command| {
                let state = Arc::clone(&command_state);
                let service = Arc::clone(&command_service);
                tokio::spawn(slack_commands::handle(state, service, command));
            });
            slack_connection::run_with_status(
                &service.client,
                &service.app_token,
                &service.thread_registry,
                SlackHandlers {
                    on_submit,
                    on_command,
                },
                service.status_sink(),
                cancel,
            )
            .await;
        });
    }
}

/// Register the open question threads stored in `slack_threads`, so
/// replies to questions asked before a restart reach their run.
pub(crate) async fn load_open_questions(state: &AppState, registry: &ThreadRegistry) {
    match state.slack_thread_store().open_questions().await {
        Ok(questions) => {
            for question in questions {
                if let Some(qid) = question.question_id {
                    registry.register(&question.thread_ts, &question.run_id, &qid);
                }
            }
        }
        Err(err) => warn!(error = %err, "Loading open Slack questions failed"),
    }
}

/// Slack's effective runtime settings: the stored row, else `settings.toml`.
pub(crate) async fn effective_settings(state: &AppState) -> anyhow::Result<SlackRuntimeSettings> {
    if let Some(stored) = state.integration_settings_store().slack().await? {
        return Ok(stored);
    }
    let settings = state.server_settings();
    let slack = &settings.server.integrations.slack;
    Ok(SlackRuntimeSettings {
        enabled:            slack.enabled,
        default_channel_id: slack.default_channel.clone(),
    })
}

/// The Slack tokens in the vault, if both are set.
pub(crate) async fn vault_credentials(
    state: &AppState,
) -> anyhow::Result<Option<SlackCredentials>> {
    let bot = state.vault_secret(EnvVars::FABRO_SLACK_BOT_TOKEN).await?;
    let app = state.vault_secret(EnvVars::FABRO_SLACK_APP_TOKEN).await?;
    let lookup = |name: &str| {
        if name == EnvVars::FABRO_SLACK_BOT_TOKEN {
            bot.clone()
        } else if name == EnvVars::FABRO_SLACK_APP_TOKEN {
            app.clone()
        } else {
            None
        }
    };
    Ok(match resolve_credentials_status_with_lookup(lookup) {
        SlackCredentialResolution::Configured(credentials) => Some(credentials),
        SlackCredentialResolution::Missing { .. } => None,
    })
}

impl AppState {
    /// A Slack client for `bot_token` over the server's HTTP client and Slack
    /// API base.
    pub(crate) fn slack_client(&self, bot_token: String) -> SlackClient {
        match self.http_client() {
            Ok(http) => SlackClient::with_api_base_and_http(bot_token, self.slack_api_base(), http),
            Err(_) => SlackClient::new(bot_token),
        }
    }
}
