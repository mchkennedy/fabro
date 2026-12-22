//! The Petri runtime Fabro runs its workflows on, assembled the same way at
//! create time (for `Runtime::check`) and at execution.
//!
//! Built-in sandbox factories are installed for every runtime and connect
//! only when a scope is acquired.
//!
//! The pieces are Petri's own: [`Runtime::standard`] with the Fabro frontend
//! carrying the server's settings layer, the Attractor step kinds (the real
//! ones, or the simulated registry for a dry run), the model client as the
//! `PebbleClient` capability so Petri's admission pass pins every LLM node's
//! route, the Fabro home for the skills step, and, at execution, Fabro's run
//! tools as the `HostTools` capability when the run enables them (and as the
//! `HostMcpServers` capability, for ACP agents, when the run has an MCP
//! token). Nothing
//! here knows about a run's record: the store and the run options are added
//! by the caller.

use std::path::PathBuf;
use std::sync::Arc;

use fabro_http::HttpClient;
use fabro_workflow::services::FabroRunToolServices;
use lithos_llm::Client;
use lithos_llm::catalog::{Catalog, ProviderId};
use lithos_llm::client::ClientBuildError;
use lithos_llm::credentials::CredentialProvider;
use petri_attractor_steps::acp::admission::AcpAdmissionHandle;
use petri_attractor_steps::pebble::PebbleClient;
use petri_attractor_steps::skills::FabroHome;
use petri_frontend_fabro::Fabro;
use petri_runtime::ir::{Graph, RuntimeTarget};
use petri_runtime::steps::Capabilities;
use petri_runtime::{AdmissionPass, AdmissionProblem, Runtime};
use tracing::debug;

use crate::acp_admission::AcpCheck;
use crate::providers::{self, SandboxProviderConfig};
use crate::run_mcp::RunMcp;
use crate::stage_credentials::StageCredentials;
use crate::{host_tools, run_mcp};

/// What every Petri runtime Fabro builds is configured with.
#[derive(Clone, Default)]
pub struct RuntimeSpec {
    /// Run-specific GitHub credentials applied to processes at execution.
    pub stage_credentials:      Option<StageCredentials>,
    /// Explicit provider configuration. Factories connect only at acquire.
    pub sandbox:                SandboxProviderConfig,
    /// The operator's settings layer, as `~/.fabro/settings.toml` text: the
    /// lowest of the three layers the Fabro frontend reads (`[run.model]`
    /// defaults, `[[run.hooks]]`, `[run.agent.mcps]`, `[run.environment]`
    /// and the `[environments.<id>]` catalog a bundle may name).
    pub settings_toml:          Option<String>,
    /// The server's MCP catalog, as the TOML text the Fabro frontend
    /// resolves `[run.agent.mcps.<name>] id = "..."` references against: a
    /// table keyed by catalog id, each entry in the inline
    /// `[run.agent.mcps.<name>]` shape. `None` leaves every reference
    /// refused, as the standalone runner refuses it.
    pub mcp_catalog_toml:       Option<String>,
    /// The server's ACP agent catalog, as the TOML text the Fabro frontend
    /// resolves `[run.agent.acp] id = "..."` (and a hook's `acp.id`) against:
    /// one `[agents.<id>]` table per agent, with its launch as `config =
    /// { command, args, env }` and its optional `model` and
    /// `reasoning_effort` defaults. `None` leaves every `id` refused, as the
    /// standalone runner refuses it.
    pub acp_agent_catalog_toml: Option<String>,
    /// The model client the native agent and prompt steps call, and the
    /// catalog the admission pass resolves model selectors against. `None`
    /// leaves every LLM node unpinned and every model call unconfigured.
    pub model_client:           Option<Client>,
    /// Simulate steps (Fabro's `--dry-run` handlers) in local workspaces,
    /// without acquiring the configured Docker or Daytona sandboxes.
    pub dry_run:                bool,
    /// The Fabro home the skills step reads; `None` leaves it to Petri's
    /// own lookup (`FABRO_HOME`, else `$HOME/.fabro`).
    pub fabro_home:             Option<PathBuf>,
    /// Fabro's run tools for every native agent session of the run, when
    /// the run enables them (`[run.agent] fabro_tools` and the worker
    /// token's `agent:run_tools` scope); `None` gives the sessions Pebble's
    /// tools alone. See [`crate::host_tools`].
    pub run_tools:              Option<FabroRunToolServices>,
    /// Fabro's run tools for every ACP agent node of the run, offered over
    /// MCP, under the same gate as [`Self::run_tools`] plus the run's MCP
    /// token; `None` offers ACP agents the configured MCP servers alone. See
    /// [`crate::run_mcp`].
    pub run_mcp:                Option<RunMcp>,
    /// Fabro's check before each ACP agent of the run starts; `None` starts
    /// every agent as written, as `check` and the offline validation do.
    /// See [`crate::acp_admission`].
    pub acp_check:              Option<AcpCheck>,
}

impl RuntimeSpec {
    /// Assemble the runtime. The admission pass that pins models is part of
    /// the real registry, so a dry run's `check` still uses the real
    /// registry: only execution swaps in the stubs.
    #[must_use]
    pub fn runtime(&self, for_execution: bool) -> Runtime {
        let frontend = Fabro::new()
            .with_settings_toml(self.settings_toml.clone())
            .with_mcp_catalog_toml(self.mcp_catalog_toml.clone())
            .with_acp_agent_catalog_toml(self.acp_agent_catalog_toml.clone());
        let mut runtime = providers::standard_runtime(&self.sandbox).frontend(frontend);
        if let Some(client) = &self.model_client {
            runtime = runtime.capability(PebbleClient(client.clone()));
        }
        let home = self
            .fabro_home
            .clone()
            .map(FabroHome)
            .or_else(FabroHome::from_env);
        if let Some(home) = home {
            runtime = runtime.capability(home);
        }
        if let Some(services) = &self.run_tools {
            runtime = runtime.capability(host_tools::capability(services.clone()));
        }
        if let Some(run) = &self.run_mcp {
            runtime = runtime.capability(run_mcp::capability(run.clone()));
        }
        if let Some(check) = &self.acp_check {
            runtime = runtime.capability(AcpAdmissionHandle(Arc::new(check.clone())));
        }
        if self.dry_run {
            runtime = runtime.admission(LocalDryRun);
        }
        if for_execution && self.dry_run {
            petri_attractor_steps::register_stubs(runtime)
        } else {
            petri_attractor_steps::register(runtime)
        }
    }
}

/// Dry runs keep real local workspaces for checkpoint hooks, while simulated
/// stages need neither container images nor sidecars. Do this during admission
/// so Petri persists the effective scopes and re-digests nested graphs itself.
struct LocalDryRun;

impl AdmissionPass for LocalDryRun {
    fn admit(&self, graph: &mut Graph, _caps: &Capabilities) -> Vec<AdmissionProblem> {
        for scope in &mut graph.body.scopes {
            scope.runtime.target = RuntimeTarget::HostProcess;
            scope.runtime.requirements.clear();
            scope.services.clear();
        }
        Vec::new()
    }
}

/// The model client Fabro hands Petri: the server's catalog, its credential
/// provider, its HTTP client (so a test's loopback client and a server's
/// proxy policy carry over), and only the providers whose credentials are
/// ready, the same eligible set the legacy compiler pinned models against.
/// `None` when no provider is eligible, so Petri's admission pass leaves the
/// graph alone rather than refusing every model.
pub fn model_client(
    catalog: Catalog,
    credentials: Arc<dyn CredentialProvider>,
    http: Option<HttpClient>,
    eligible: &[ProviderId],
) -> Result<Option<Client>, ClientBuildError> {
    if eligible.is_empty() {
        debug!("no eligible model provider; the Petri runtime gets no model client");
        return Ok(None);
    }
    let mut builder = Client::builder()
        .catalog(catalog)
        .credentials_arc(credentials)
        .enabled_providers(eligible.iter().cloned());
    if let Some(http) = http {
        builder = builder.http(http);
    }
    let build = builder.build()?;
    for issue in &build.issues {
        debug!(provider = %issue.provider, cause = %issue.cause, "model provider unavailable");
    }
    Ok(Some(build.client))
}
