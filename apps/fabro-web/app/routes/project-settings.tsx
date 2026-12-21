import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { useSWRConfig } from "swr";
import { FolderIcon } from "@heroicons/react/24/outline";
import type { Project } from "@qltysh/fabro-api-client";

import { Panel, Row } from "../components/settings-panel";
import { EmptyState, ErrorState, LoadingState } from "../components/state";
import { ProjectEnvironmentSelect } from "../components/projects/environment-select";
import { ProjectBreadcrumb } from "../components/projects/breadcrumb";
import { GithubPanel } from "../components/projects/github-panel";
import { WorkflowsPanel } from "../components/projects/workflows-panel";
import { McpPanel } from "../components/projects/mcp-panel";
import { ReleasesPanel } from "../components/projects/releases-panel";
import { SlackPanel } from "../components/projects/slack-panel";
import { useSaveProject } from "../components/projects/use-save-project";
import { useToast } from "../components/toast";
import {
  ConfirmDialog,
  ErrorMessage,
  INPUT_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";
import { ApiError, apiData, projectsApi } from "../lib/api-client";
import { onboardingStore } from "../lib/project-onboarding";
import { replaceRequest } from "../lib/project-settings";
import {
  useEnvironments,
  useProject,
  useProjectIntegrations,
} from "../lib/queries";
import { queryKeys } from "../lib/query-keys";

export const handle = { hideHeader: true };

export function meta() {
  return [{ title: "Project settings — Fabro" }];
}

export default function ProjectSettings() {
  const { id } = useParams<{ id: string }>();
  const projectQuery = useProject(id);

  if (projectQuery.error) {
    return (
      <div className="py-12">
        <ErrorState
          title="Couldn't load this project"
          description="The server returned an error. Try again in a moment."
          onRetry={() => void projectQuery.mutate()}
        />
      </div>
    );
  }
  if (projectQuery.isLoading) return <LoadingState label="Loading project…" />;
  if (!projectQuery.data) {
    return (
      <div className="py-12">
        <EmptyState
          icon={FolderIcon}
          title="Project not found"
          description="It may have been deleted."
          action={
            <Link to="/projects" className="text-sm text-mint hover:text-fg">
              Back to projects
            </Link>
          }
        />
      </div>
    );
  }
  return <ProjectSettingsPage project={projectQuery.data} />;
}

function ProjectSettingsPage({ project }: { project: Project }) {
  const integrations = useProjectIntegrations(project.id);
  const [checking, setChecking] = useState(false);
  async function check() {
    setChecking(true);
    try {
      await integrations.mutate();
    } finally {
      setChecking(false);
    }
  }
  const data = integrations.data ?? undefined;

  return (
    <div className="space-y-6">
      <div className="space-y-2">
        <ProjectBreadcrumb project={project} current="Settings" />
        <h2 className="text-xl font-semibold text-fg">Settings</h2>
      </div>
      {integrations.error ? (
        <ErrorMessage message="Couldn't read the integration status. The panels below may be incomplete." />
      ) : null}
      <GeneralPanel key={project.revision} project={project} />
      <WorkflowsPanel project={project} />
      <ReleasesPanel project={project} />
      <GithubPanel
        project={project}
        github={data?.github}
        checking={checking}
        onCheck={() => void check()}
      />
      <SlackPanel project={project} slack={data?.slack} onChanged={() => void integrations.mutate()} />
      <McpPanel project={project} mcp={data?.mcp} />
      <DangerZone project={project} />
    </div>
  );
}

function GeneralPanel({ project }: { project: Project }) {
  const environments = useEnvironments();
  const { save, saving } = useSaveProject(project);
  const [name, setName] = useState(project.name);
  const [branch, setBranch] = useState(project.default_branch);
  const [environment, setEnvironment] = useState(project.environment_id);
  const dirty =
    name.trim() !== project.name ||
    branch.trim() !== project.default_branch ||
    environment !== project.environment_id;
  const valid = name.trim() !== "" && branch.trim() !== "" && environment !== "";

  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (!dirty || !valid) return;
        void save(
          replaceRequest(project, {
            name: name.trim(),
            default_branch: branch.trim(),
            environment_id: environment,
          }),
          "Project saved.",
        );
      }}
    >
      <Panel title="General">
        <Row title="Name" help="Shown in lists, Slack and MCP.">
          <input
            type="text"
            aria-label="Project name"
            value={name}
            onChange={(event) => setName(event.target.value)}
            className={INPUT_CLASS}
          />
        </Row>
        <Row title="Repository" help="Fixed when the project is created.">
          <span className="font-mono text-sm text-fg-2">{project.repository}</span>
        </Row>
        <Row title="Default branch" help="Workflows are read from, and runs start on, this branch.">
          <input
            type="text"
            aria-label="Default branch"
            value={branch}
            onChange={(event) => setBranch(event.target.value)}
            spellCheck={false}
            className={`${INPUT_CLASS} font-mono`}
          />
        </Row>
        <Row title="Environment" help="Where the project's runs execute.">
          <ProjectEnvironmentSelect
            value={environment}
            onChange={setEnvironment}
            environments={environments.data?.data}
            loading={environments.isLoading}
            error={Boolean(environments.error)}
          />
        </Row>
        <div className="flex justify-end px-4 py-3">
          <button type="submit" disabled={!dirty || !valid || saving} className={PRIMARY_BUTTON_CLASS}>
            {saving ? "Saving…" : "Save"}
          </button>
        </div>
      </Panel>
    </form>
  );
}

function DangerZone({ project }: { project: Project }) {
  const navigate = useNavigate();
  const toast = useToast();
  const { mutate } = useSWRConfig();
  const [confirming, setConfirming] = useState(false);
  const [deleting, setDeleting] = useState(false);

  async function remove() {
    setDeleting(true);
    try {
      await apiData(() => projectsApi.deleteProject(project.id, `"${project.revision}"`));
      onboardingStore.forgetProject(project.id);
      void mutate(queryKeys.projects.list());
      toast.push({ message: `Project “${project.name}” deleted.` });
      navigate("/projects");
    } catch (cause) {
      toast.push({
        tone: "error",
        message:
          cause instanceof ApiError && cause.message
            ? cause.message
            : "Couldn't delete the project.",
      });
      setDeleting(false);
      setConfirming(false);
    }
  }

  return (
    <Panel title="Danger zone">
      <Row
        title="Delete project"
        help="Removes the project and its integration settings. Runs, the repository and the Slack channel are not touched."
      >
        <button
          type="button"
          onClick={() => setConfirming(true)}
          className={`${SECONDARY_BUTTON_CLASS} text-coral`}
        >
          Delete project
        </button>
      </Row>
      <ConfirmDialog
        open={confirming}
        title={`Delete ${project.name}?`}
        description="GitHub comments and Slack mentions will stop starting runs for this repository."
        confirmLabel="Delete project"
        pendingLabel="Deleting…"
        pending={deleting}
        onConfirm={() => void remove()}
        onCancel={() => setConfirming(false)}
      />
    </Panel>
  );
}
