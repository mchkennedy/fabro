import { useState } from "react";
import { Link } from "react-router";
import { ArrowPathIcon } from "@heroicons/react/16/solid";
import type { Project } from "@qltysh/fabro-api-client";

import { Panel } from "../settings-panel";
import { Switch } from "../ui";
import { apiNullableData, projectsApi } from "../../lib/api-client";
import { triggerWorkflows, withTriggerWorkflow } from "../../lib/project-settings";
import { useProjectWorkflows } from "../../lib/queries";
import { useSaveProject } from "./use-save-project";

/**
 * The workflows on the project's default branch, with a switch for each
 * saying whether GitHub and Slack may start it.
 */
export function WorkflowsPanel({ project }: { project: Project }) {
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
