import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { useSWRConfig } from "swr";
import { ArrowPathIcon } from "@heroicons/react/16/solid";
import { FolderIcon } from "@heroicons/react/24/outline";
import type { Project } from "@qltysh/fabro-api-client";

import { Panel, Row } from "../components/settings-panel";
import { EmptyState, ErrorState, LoadingState } from "../components/state";
import { ProjectEnvironmentSelect } from "../components/projects/environment-select";
import { ProjectBreadcrumb } from "../components/projects/breadcrumb";
import { GithubPanel } from "../components/projects/github-panel";
import { McpPanel } from "../components/projects/mcp-panel";
import { SlackPanel } from "../components/projects/slack-panel";
import { useSaveProject } from "../components/projects/use-save-project";
import { useToast } from "../components/toast";
import {
  ConfirmDialog,
  ErrorMessage,
  INPUT_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
  Switch,
} from "../components/ui";
import { ApiError, apiData, apiNullableData, projectsApi } from "../lib/api-client";
import { replaceRequest, triggerWorkflows, withTriggerWorkflow } from "../lib/project-settings";
import {
  useEnvironments,
  useProject,
  useProjectIntegrations,
  useProjectWorkflows,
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

function WorkflowsPanel({ project }: { project: Project }) {
  const catalog = useProjectWorkflows(project.id);
  const { save, saving } = useSaveProject(project);
  const [refreshing, setRefreshing] = useState(false);
  const allowed = triggerWorkflows(project);

  async function refresh() {
    setRefreshing(true);
    try {
      await catalog.mutate(
        apiNullableData(() => projectsApi.listProjectWorkflows(project.id, true)),
        { revalidate: false },
      );
    } catch {
      void catalog.mutate();
    } finally {
      setRefreshing(false);
    }
  }

  const data = catalog.data;
  const slugs = data?.workflows.map((workflow) => workflow.slug) ?? [];
  // Allowed workflows no longer on the branch stay listed so they can be
  // turned off.
  const stale = allowed.filter((slug) => !slugs.includes(slug));

  return (
    <Panel title="Workflows">
      <div className="px-4 py-3 text-xs/5 text-fg-3">
        Switch on the workflows GitHub comments, labels and Slack may start. Anyone can start any
        workflow from the web.
      </div>
      {catalog.error && !data ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">
          Couldn't read the workflows from {project.repository}.
        </p>
      ) : !data ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Reading the default branch…</p>
      ) : data.setup === "not_set_up" ? (
        <p className="px-4 py-3.5 text-sm text-fg-3">
          <span className="font-mono text-xs">{data.branch}</span> has no workflows yet.{" "}
          <Link to="/repositories/setup" className="text-mint hover:text-fg">
            Set up the repository
          </Link>
          ; setup arrives as a pull request to merge.
        </p>
      ) : (
        data.workflows.map((workflow) => (
          <WorkflowRow
            key={workflow.slug}
            slug={workflow.slug}
            description={workflow.description ?? undefined}
            checked={allowed.includes(workflow.slug)}
            disabled={saving}
            onChange={(on) =>
              void save(withTriggerWorkflow(project, workflow.slug, on), "Workflows saved.")
            }
          />
        ))
      )}
      {stale.map((slug) => (
        <WorkflowRow
          key={slug}
          slug={slug}
          description={`Not on ${data?.branch ?? project.default_branch}.`}
          checked
          disabled={saving}
          onChange={(on) => void save(withTriggerWorkflow(project, slug, on), "Workflows saved.")}
        />
      ))}
      <div className="flex items-center justify-between gap-4 px-4 py-2.5 text-xs text-fg-muted">
        <Link to="/repositories/setup" className="text-mint hover:text-fg">
          Add workflows with the setup wizard
        </Link>
        <button
          type="button"
          onClick={() => void refresh()}
          disabled={refreshing}
          className="inline-flex items-center gap-1 hover:text-fg-2 disabled:opacity-60"
        >
          <ArrowPathIcon
            className={`size-3.5 ${refreshing ? "animate-spin [animation-duration:450ms]" : ""}`}
            aria-hidden="true"
          />
          Refresh
        </button>
      </div>
    </Panel>
  );
}

function WorkflowRow({
  slug,
  description,
  checked,
  disabled,
  onChange,
}: {
  slug: string;
  description?: string;
  checked: boolean;
  disabled: boolean;
  onChange: (on: boolean) => void;
}) {
  return (
    <div className="flex items-center gap-4 px-4 py-3">
      <div className="min-w-0 flex-1">
        <div className="font-mono text-sm text-fg-2">{slug}</div>
        {description ? <div className="mt-0.5 truncate text-xs text-fg-3">{description}</div> : null}
      </div>
      <Switch
        checked={checked}
        disabled={disabled}
        label={`GitHub and Slack may start ${slug}`}
        onChange={onChange}
      />
    </div>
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
