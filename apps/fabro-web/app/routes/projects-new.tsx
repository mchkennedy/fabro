import { useState } from "react";
import { Link, useNavigate } from "react-router";
import { useSWRConfig } from "swr";
import { ChevronRightIcon } from "@heroicons/react/20/solid";
import type { RepoSummary } from "@qltysh/fabro-api-client";

import { ProjectEnvironmentSelect } from "../components/projects/environment-select";
import { Label, Panel, Row } from "../components/settings-panel";
import { useToast } from "../components/toast";
import { ErrorMessage, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../components/ui";
import { RepositoryPicker } from "../components/wizard/repository-picker";
import { ApiError, apiData, projectsApi } from "../lib/api-client";
import { defaultProjectEnvironmentId } from "../lib/projects";
import { useEnvironments } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";

export function meta() {
  return [{ title: "New project — Fabro" }];
}

export default function ProjectsNew() {
  const navigate = useNavigate();
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const environments = useEnvironments();
  const [repository, setRepository] = useState<RepoSummary | null>(null);
  const [pickedEnvironment, setPickedEnvironment] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const environmentId = pickedEnvironment ?? defaultProjectEnvironmentId(environments.data?.data);
  const canSubmit = repository !== null && environmentId !== "" && !submitting;

  async function onSubmit(event: React.FormEvent) {
    event.preventDefault();
    if (!canSubmit || !repository) return;
    setSubmitting(true);
    setError(null);
    try {
      const project = await apiData(() =>
        projectsApi.createProject({
          repository: repository.slug,
          default_branch: repository.default_branch,
          environment_id: environmentId,
        }),
      );
      await mutate(queryKeys.projects.list());
      toast.push({ message: `Project “${project.name}” added.` });
      navigate(`/projects/${encodeURIComponent(project.id)}`);
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't add the project. Please try again.",
      );
      setSubmitting(false);
    }
  }

  return (
    <div className="space-y-6">
      <nav className="flex items-center gap-1 text-sm text-fg-muted">
        <Link to="/projects" className="text-fg-3 hover:text-fg">
          Projects
        </Link>
        <ChevronRightIcon className="size-3" aria-hidden="true" />
        <span>New project</span>
      </nav>
      <form onSubmit={onSubmit} className="space-y-6">
        <Panel title="Project">
          <Row
            title={<Label required>Repository</Label>}
            help="A GitHub repository the server's GitHub App can reach."
          >
            <RepositoryPicker value={repository} onChange={setRepository} />
          </Row>
          <Row
            title={<Label required>Environment</Label>}
            help="The Docker or Daytona environment the project's runs use."
          >
            <ProjectEnvironmentSelect
              value={environmentId}
              onChange={setPickedEnvironment}
              environments={environments.data?.data}
              loading={environments.isLoading}
              error={Boolean(environments.error)}
            />
          </Row>
        </Panel>
        {error ? <ErrorMessage message={error} /> : null}
        <div className="flex items-center justify-end gap-3 pt-2">
          <button
            type="button"
            onClick={() => navigate("/projects")}
            disabled={submitting}
            className={SECONDARY_BUTTON_CLASS}
          >
            Cancel
          </button>
          <button type="submit" disabled={!canSubmit} className={PRIMARY_BUTTON_CLASS}>
            {submitting ? "Adding…" : "Add project"}
          </button>
        </div>
      </form>
    </div>
  );
}
