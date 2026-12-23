//! The state behind a project's integration panels
//! (`GET /projects/{id}/integrations`): what GitHub lets Fabro do on the
//! repository and how its events arrive, whether Slack can post to the
//! project's channel, and the server URL a coding agent signs in to.
//!
//! A GitHub or Slack call that fails is logged and shown as "not reachable",
//! not as an error, so the panels still render.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use fabro_api::types::{
    GithubDeliveryMode, GithubTriggerDelivery, ProjectGithubIntegration, ProjectIntegrations,
    ProjectMcpIntegration, ProjectSlackIntegration,
};
use fabro_github::{AppInfo, repositories};
use fabro_project::Project;
use fabro_vault::Vault;
use tracing::warn;

use super::github_triggers::{self, ServerTriggerHost};
use super::handler::system;
use super::{AppState, github_poller, slack_supervisor};
use crate::github_webhooks::WEBHOOK_ROUTE;
use crate::install::GITHUB_APP_EVENTS;

/// The repository permissions the GitHub App needs, as `(name, level)`.
const REQUIRED_PERMISSIONS: [(&str, &str); 5] = [
    ("contents", "write"),
    ("deployments", "read"),
    ("issues", "write"),
    ("metadata", "read"),
    ("pull_requests", "write"),
];

/// The GitHub calls the status makes.
#[async_trait]
pub(crate) trait GithubStatusHost: Send + Sync {
    /// The App's slug, owner and subscribed events; `None` when the server
    /// authenticates with a token.
    async fn app(&self) -> anyhow::Result<Option<AppInfo>>;
    /// What the credentials may do on `repository`: the App installation's
    /// permissions, or an empty map for a token that can read it. `None`
    /// when the repository is out of reach.
    async fn repository_permissions(
        &self,
        repository: &str,
    ) -> anyhow::Result<Option<BTreeMap<String, String>>>;
}

#[async_trait]
impl GithubStatusHost for ServerTriggerHost {
    async fn app(&self) -> anyhow::Result<Option<AppInfo>> {
        let fabro_github::GitHubCredentials::App(creds) = self.credentials() else {
            return Ok(None);
        };
        let jwt = fabro_github::sign_app_jwt(&creds.app_id, &creds.private_key_pem)?;
        let client = self.http_client()?;
        Ok(Some(
            fabro_github::get_authenticated_app(&client, &jwt, self.base_url()).await?,
        ))
    }

    async fn repository_permissions(
        &self,
        repository: &str,
    ) -> anyhow::Result<Option<BTreeMap<String, String>>> {
        let (owner, repo) = github_triggers::split(repository)?;
        let client = self.http_client()?;
        match self.credentials() {
            fabro_github::GitHubCredentials::App(creds) => {
                let jwt = fabro_github::sign_app_jwt(&creds.app_id, &creds.private_key_pem)?;
                fabro_github::repository_installation_permissions(
                    &client,
                    &jwt,
                    owner,
                    repo,
                    self.base_url(),
                )
                .await
            }
            fabro_github::GitHubCredentials::Pat(token) => {
                readable(&client, self.base_url(), token, owner, repo).await
            }
            fabro_github::GitHubCredentials::Installation(token) => {
                readable(&client, self.base_url(), token.valid_token()?, owner, repo).await
            }
        }
    }
}

async fn readable(
    client: &fabro_http::HttpClient,
    base_url: &str,
    token: &str,
    owner: &str,
    repo: &str,
) -> anyhow::Result<Option<BTreeMap<String, String>>> {
    Ok(
        repositories::repository_with_client(client, base_url, token, owner, repo)
            .await?
            .map(|_| BTreeMap::new()),
    )
}

/// The status host: a test's, or one over the server's credentials.
async fn status_host(state: &AppState) -> anyhow::Result<Option<Arc<dyn GithubStatusHost>>> {
    #[cfg(test)]
    if let Some(host) = state
        .github_status_host
        .lock()
        .expect("status host lock")
        .clone()
    {
        return Ok(Some(host));
    }
    Ok(github_triggers::server_trigger_host(state)
        .await?
        .map(|host| Arc::new(host) as Arc<dyn GithubStatusHost>))
}

/// Everything the integration panels of `project` show.
pub(crate) async fn project_integrations(
    state: &AppState,
    project: &Project,
    vault: &Vault,
) -> anyhow::Result<ProjectIntegrations> {
    Ok(ProjectIntegrations {
        github: github(state, project, vault).await?,
        slack:  slack(state, project, vault).await?,
        mcp:    ProjectMcpIntegration {
            server_url: state.canonical_origin().ok(),
        },
    })
}

async fn github(
    state: &AppState,
    project: &Project,
    vault: &Vault,
) -> anyhow::Result<ProjectGithubIntegration> {
    let settings = state.server_settings();
    let github_settings = &settings.server.integrations.github;
    let configured = system::github_integration_status(github_settings, vault).configured;
    let delivery_mode = github_poller::current_delivery_mode(state);
    let webhook_url = (delivery_mode == GithubDeliveryMode::Webhook)
        .then(|| {
            settings
                .server
                .api
                .url
                .clone()
                .or_else(|| state.canonical_origin().ok())
        })
        .flatten()
        .map(|origin| format!("{}{WEBHOOK_ROUTE}", origin.trim_end_matches('/')));
    let last_delivery = state
        .trigger_event_store()
        .latest(&project.id)
        .await?
        .map(|event| GithubTriggerDelivery {
            at:      event.received_at,
            event:   event.event,
            outcome: event.outcome,
            detail:  event.detail,
        });

    let mut status = ProjectGithubIntegration {
        configured,
        repository_access: false,
        install_url: None,
        missing_permissions: Vec::new(),
        delivery_mode,
        webhook_url,
        subscribed_events: Vec::new(),
        missing_events: Vec::new(),
        app_settings_url: None,
        last_delivery,
    };
    if !configured {
        return Ok(status);
    }
    let host = match status_host(state).await {
        Ok(Some(host)) => host,
        Ok(None) => return Ok(status),
        Err(err) => {
            warn!(error = %err, "Loading GitHub credentials for the project status failed");
            return Ok(status);
        }
    };

    let app = match host.app().await {
        Ok(app) => app,
        Err(err) => {
            warn!(error = %err, "Reading the GitHub App failed");
            None
        }
    };
    let slug = app
        .as_ref()
        .map(|app| app.slug.clone())
        .or_else(|| github_settings.slug.clone());
    if let Some(app) = &app {
        status.app_settings_url = Some(app.settings_url());
        status.subscribed_events.clone_from(&app.events);
        if delivery_mode != GithubDeliveryMode::Poll {
            status.missing_events = GITHUB_APP_EVENTS
                .iter()
                .filter(|event| !app.events.iter().any(|have| have == *event))
                .map(|event| (*event).to_string())
                .collect();
        }
    }

    match host
        .repository_permissions(project.repository.as_str())
        .await
    {
        Ok(Some(permissions)) => {
            status.repository_access = true;
            if app.is_some() {
                status.missing_permissions = missing_permissions(&permissions);
            }
        }
        Ok(None) => {
            status.install_url = slug.as_deref().map(repositories::app_installation_url);
        }
        Err(err) => {
            warn!(
                error = %err,
                repository = %project.repository,
                "Reading the repository's GitHub access failed"
            );
        }
    }
    Ok(status)
}

/// The required permissions `granted` lacks, as `name: level`.
fn missing_permissions(granted: &BTreeMap<String, String>) -> Vec<String> {
    REQUIRED_PERMISSIONS
        .iter()
        .filter(|(name, level)| {
            let have = granted.get(*name).map(String::as_str);
            !matches!(
                (*level, have),
                ("read", Some("read" | "write" | "admin")) | ("write", Some("write" | "admin"))
            )
        })
        .map(|(name, level)| format!("{name}: {level}"))
        .collect()
}

async fn slack(
    state: &AppState,
    project: &Project,
    vault: &Vault,
) -> anyhow::Result<ProjectSlackIntegration> {
    let settings = slack_supervisor::effective_settings(state).await?;
    let workspace = system::slack_integration_status(state, vault, &settings);
    let channel_id = project.settings.slack.channel_id.clone();
    let mut status = ProjectSlackIntegration {
        status:            workspace.status,
        team:              None,
        channel_id:        channel_id.clone(),
        channel_name:      None,
        channel_reachable: None,
    };
    let Some(service) = state.slack_service() else {
        return Ok(status);
    };
    match service.client.auth_test().await {
        Ok(auth) => status.team = Some(auth.team),
        Err(err) => warn!(error = %err, "Reading the Slack workspace failed"),
    }
    if let Some(channel_id) = channel_id {
        match service.client.member_channels().await {
            Ok(channels) => {
                let channel = channels
                    .into_iter()
                    .find(|channel| channel.id == channel_id);
                status.channel_reachable = Some(channel.is_some());
                status.channel_name = channel.map(|channel| channel.name);
            }
            Err(err) => warn!(error = %err, "Listing the Slack bot's channels failed"),
        }
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use chrono::Utc;
    use fabro_config::{RunLayer, ServerSettingsBuilder};
    use fabro_project::{ProjectDraft, TriggerOutcome};
    use fabro_static::EnvVars;
    use fabro_types::{IntegrationStatus, Principal, SystemActorKind};
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;
    use crate::test_support::{TestAppStateBuilder, build_test_router};

    #[derive(Default)]
    struct FakeStatusHost {
        app:         Option<AppInfo>,
        permissions: Option<BTreeMap<String, String>>,
        asked:       Mutex<Vec<String>>,
    }

    #[async_trait]
    impl GithubStatusHost for FakeStatusHost {
        async fn app(&self) -> anyhow::Result<Option<AppInfo>> {
            Ok(self.app.clone())
        }

        async fn repository_permissions(
            &self,
            repository: &str,
        ) -> anyhow::Result<Option<BTreeMap<String, String>>> {
            self.asked.lock().unwrap().push(repository.to_string());
            Ok(self.permissions.clone())
        }
    }

    fn app(events: &[&str]) -> AppInfo {
        serde_json::from_value(serde_json::json!({
            "slug": "fabro-acme",
            "owner": { "login": "acme", "type": "Organization" },
            "events": events,
        }))
        .unwrap()
    }

    fn grants(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(name, level)| ((*name).to_string(), (*level).to_string()))
            .collect()
    }

    struct Fixture {
        state:   Arc<AppState>,
        project: Project,
        _dir:    tempfile::TempDir,
    }

    async fn fixture(host: FakeStatusHost) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let settings = ServerSettingsBuilder::from_toml(
            r#"
_version = 1

[server.auth]
methods = ["dev-token"]

[server.integrations.github]
enabled = true
strategy = "token"
"#,
        )
        .unwrap();
        let state = TestAppStateBuilder::new()
            .runtime_settings(settings, RunLayer::default())
            .active_config_path(dir.path().join("settings.toml"))
            .vault_path(dir.path().join("secrets.json"))
            .vault_entries([(EnvVars::GITHUB_TOKEN, "test-github-token")])
            .build();
        *state.github_status_host.lock().unwrap() = Some(Arc::new(host));
        let project = state
            .project_store()
            .create(
                ProjectDraft {
                    id:             None,
                    name:           None,
                    repository:     "acme/app".to_string(),
                    default_branch: "main".to_string(),
                    environment_id: "default".to_string(),
                    settings:       None,
                },
                Principal::System {
                    system_kind: SystemActorKind::Engine,
                },
                Utc::now(),
            )
            .await
            .unwrap();
        Fixture {
            state,
            project,
            _dir: dir,
        }
    }

    impl Fixture {
        async fn integrations(&self) -> ProjectIntegrations {
            let vault = self.state.stores.vault.snapshot().await.unwrap();
            project_integrations(&self.state, &self.project, &vault)
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn github_reports_missing_permissions_and_events_with_the_last_delivery() {
        let fixture = fixture(FakeStatusHost {
            app: Some(app(&["issues", "push"])),
            permissions: Some(grants(&[
                ("contents", "write"),
                ("issues", "read"),
                ("metadata", "read"),
                ("pull_requests", "write"),
            ])),
            ..FakeStatusHost::default()
        })
        .await;
        let store = fixture.state.trigger_event_store();
        assert!(
            store
                .claim(
                    "comment:1",
                    &fixture.project.id,
                    "issue_comment",
                    Utc::now()
                )
                .await
                .unwrap()
        );
        store
            .finish(
                "comment:1",
                TriggerOutcome::Refused,
                Some("ada may not start runs"),
            )
            .await
            .unwrap();

        let github = fixture.integrations().await.github;

        assert!(github.configured);
        assert!(github.repository_access);
        assert_eq!(github.install_url, None);
        assert_eq!(github.missing_permissions, vec![
            "deployments: read".to_string(),
            "issues: write".to_string()
        ]);
        assert_eq!(github.subscribed_events, vec!["issues", "push"]);
        assert_eq!(
            github.app_settings_url.as_deref(),
            Some("https://github.com/organizations/acme/settings/apps/fabro-acme")
        );
        let last = github.last_delivery.unwrap();
        assert_eq!(last.event, "issue_comment");
        assert_eq!(last.outcome, TriggerOutcome::Refused);
        assert_eq!(last.detail.as_deref(), Some("ada may not start runs"));
        // The test server has no HTTPS origin, so it polls, and polling
        // needs no subscribed events.
        assert_eq!(github.delivery_mode, GithubDeliveryMode::Poll);
        assert!(github.missing_events.is_empty());
        assert_eq!(github.webhook_url, None);
    }

    #[tokio::test]
    async fn github_links_the_app_installation_when_the_repository_is_out_of_reach() {
        let fixture = fixture(FakeStatusHost {
            app: Some(app(&["issue_comment", "issues", "push"])),
            permissions: None,
            ..FakeStatusHost::default()
        })
        .await;

        let github = fixture.integrations().await.github;

        assert!(!github.repository_access);
        assert_eq!(
            github.install_url.as_deref(),
            Some("https://github.com/apps/fabro-acme/installations/new")
        );
        assert!(github.missing_permissions.is_empty());
        assert!(github.last_delivery.is_none());
    }

    #[tokio::test]
    async fn slack_without_a_running_service_reports_the_channel_alone() {
        let fixture = fixture(FakeStatusHost::default()).await;
        let mut settings = fixture.project.settings.clone();
        settings.slack.channel_id = Some("C0123ABCD".to_string());
        fixture
            .state
            .project_store()
            .replace(
                &fixture.project.id,
                &fixture.project.revision,
                fabro_project::ProjectReplace {
                    name: fixture.project.name.clone(),
                    default_branch: fixture.project.default_branch.clone(),
                    environment_id: fixture.project.environment_id.clone(),
                    settings,
                },
                None,
                Utc::now(),
            )
            .await
            .unwrap();
        let project = fixture
            .state
            .project_store()
            .get(&fixture.project.id)
            .await
            .unwrap()
            .unwrap();
        let vault = fixture.state.stores.vault.snapshot().await.unwrap();

        let integrations = project_integrations(&fixture.state, &project, &vault)
            .await
            .unwrap();

        assert_eq!(integrations.slack.status, IntegrationStatus::Disabled);
        assert_eq!(integrations.slack.channel_id.as_deref(), Some("C0123ABCD"));
        assert_eq!(integrations.slack.channel_reachable, None);
        assert_eq!(integrations.slack.team, None);
    }

    #[tokio::test]
    async fn the_route_serves_the_status_and_refuses_an_unknown_project() {
        let fixture = fixture(FakeStatusHost {
            permissions: Some(BTreeMap::new()),
            ..FakeStatusHost::default()
        })
        .await;
        let router = build_test_router(Arc::clone(&fixture.state));

        let get = |path: String| {
            let router = router.clone();
            async move {
                let response = router
                    .oneshot(Request::get(path).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                let status = response.status().as_u16();
                let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (
                    status,
                    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
                )
            }
        };

        let (status, body) = get(format!(
            "/api/v1/projects/{}/integrations",
            fixture.project.id
        ))
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["github"]["repository_access"], true);
        assert_eq!(body["github"]["delivery_mode"], "poll");
        assert!(body["mcp"].get("server_url").is_some());
        assert!(!body.to_string().contains("test-github-token"));

        let (status, _) = get("/api/v1/projects/missing/integrations".to_string()).await;
        assert_eq!(status, 404);
    }

    #[test]
    fn missing_permissions_accepts_higher_grants() {
        let granted: BTreeMap<String, String> = [
            ("contents", "write"),
            ("issues", "read"),
            ("metadata", "read"),
        ]
        .into_iter()
        .map(|(name, level)| (name.to_string(), level.to_string()))
        .collect();
        assert_eq!(missing_permissions(&granted), vec![
            "deployments: read".to_string(),
            "issues: write".to_string(),
            "pull_requests: write".to_string(),
        ]);
        let full: BTreeMap<String, String> = REQUIRED_PERMISSIONS
            .iter()
            .map(|(name, _)| ((*name).to_string(), "write".to_string()))
            .collect();
        assert!(missing_permissions(&full).is_empty());
    }
}
