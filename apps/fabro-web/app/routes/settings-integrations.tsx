import type { SystemIntegrationStatus } from "@qltysh/fabro-api-client";
import { useSystemIntegrations } from "../lib/queries";
import {
  Panel,
  PanelSkeleton,
  SettingsPageIntro,
} from "../components/settings-panel";
import { Link } from "react-router";
import { IntegrationRow, IntegrationValue } from "../components/integration-status";
import { SlackWorkspaceForm } from "../components/slack-workspace-form";

export function meta() {
  return [{ title: "Integrations — Fabro" }];
}

const DESCRIPTION = (
  <>
    External services connected to this server, computed from runtime
    configuration, vault credentials, and live connection state.
  </>
);

export default function SettingsIntegrations() {
  const integrationsQuery = useSystemIntegrations();
  const integrations = integrationsQuery.data?.data;
  const github = integrations?.find((status) => status.provider === "github");
  const slack = integrations?.find((status) => status.provider === "slack");

  return (
    <div className="space-y-6">
      <SettingsPageIntro description={DESCRIPTION} />
      {github && slack ? (
        <>
          <GithubPanel status={github} />
          <SlackPanel status={slack} />
        </>
      ) : (
        <>
          <PanelSkeleton />
          <PanelSkeleton />
        </>
      )}
      <ProjectManagementPanel />
    </div>
  );
}

function ProjectManagementPanel() {
  return (
    <Panel title="Project Management">
      <IntegrationRow
        slug="linear"
        name="Linear"
        help="Sync runs with Linear issues and projects."
      >
        <span className="text-sm text-fg-muted">Coming Soon</span>
      </IntegrationRow>
      <IntegrationRow
        slug="jira"
        name="Jira"
        help="Sync runs with Jira issues and projects."
      >
        <span className="text-sm text-fg-muted">Coming Soon</span>
      </IntegrationRow>
    </Panel>
  );
}

function GithubPanel({ status }: { status: SystemIntegrationStatus }) {
  return (
    <Panel title="Version Control">
      <IntegrationRow
        slug="github"
        name="GitHub"
        help="App for repo access, checks, and PR automation."
      >
        <IntegrationValue status={status} detail={githubDetail(status)} />
      </IntegrationRow>
      {status.configured ? (
        <div className="px-4 py-3 text-sm text-fg-3">
          Add Fabro's workflows to one of your repositories:{" "}
          <a href="/repositories/setup" className="text-teal-300 hover:text-teal-500">
            Set up a repository
          </a>
        </div>
      ) : null}
    </Panel>
  );
}

function SlackPanel({ status }: { status: SystemIntegrationStatus }) {
  return (
    <Panel title="Communication">
      <IntegrationRow
        slug="slack"
        name="Slack"
        help="Workspace app for run notifications and approvals."
      >
        <IntegrationValue status={status} detail={slackDetail(status)} />
      </IntegrationRow>
      <SlackWorkspaceForm status={status} />
      <div className="px-4 py-3 text-sm text-fg-3">
        Pick each project's channel and notifications in its settings:{" "}
        <Link to="/projects" className="text-teal-300 hover:text-teal-500">
          Projects
        </Link>
      </div>
      <IntegrationRow
        slug="microsoft-teams"
        name="Microsoft Teams"
        help="Channel app for run notifications and approvals."
      >
        <span className="text-sm text-fg-muted">Coming Soon</span>
      </IntegrationRow>
      <IntegrationRow
        slug="discord"
        name="Discord"
        help="Server app for run notifications and approvals."
      >
        <span className="text-sm text-fg-muted">Coming Soon</span>
      </IntegrationRow>
    </Panel>
  );
}

function githubDetail(status: SystemIntegrationStatus): string | undefined {
  const metadata = status.metadata ?? {};
  if (metadata.slug) return `app: ${metadata.slug}`;
  if (metadata.app_id) return `app id: ${metadata.app_id}`;
  if (metadata.strategy) return `strategy: ${metadata.strategy}`;
  return missingCredentialsDetail(status);
}

function slackDetail(status: SystemIntegrationStatus): string | undefined {
  if (status.connection?.last_error) return status.connection.last_error;
  const missing = missingCredentialsDetail(status);
  if (missing) return missing;
  const defaultChannel = status.metadata?.default_channel;
  if (defaultChannel) return `channel: ${defaultChannel}`;
  if (status.connection?.kind === "socket_mode") return "socket mode";
  return undefined;
}

function missingCredentialsDetail(
  status: SystemIntegrationStatus,
): string | undefined {
  if (status.missing_credentials.length === 0) return undefined;
  return `missing: ${status.missing_credentials.join(", ")}`;
}
