import { useState } from "react";
import { useSWRConfig } from "swr";
import type { Project } from "@qltysh/fabro-api-client";

import { ApiError, apiData, projectsApi } from "../../lib/api-client";
import { viewerIsOwner } from "../../lib/automation-owner";
import { useAuthMe } from "../../lib/queries";
import { queryKeys } from "../../lib/query-keys";
import { Row } from "../settings-panel";
import { COMPACT_SECONDARY_BUTTON_CLASS } from "../ui";

/**
 * Who a GitHub-started run acts for when its sender is not a Fabro user,
 * with "Run as me" for anyone else and "Clear" for that user.
 */
export function ProjectRunAsRow({ project }: { project: Project }) {
  const { mutate } = useSWRConfig();
  const { data: auth } = useAuthMe();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const runAs = project.run_as ?? null;
  const isViewer = viewerIsOwner(runAs, auth?.user);

  async function change(take: boolean) {
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      const updated = await apiData(() =>
        take
          ? projectsApi.takeProjectRunAs(project.id)
          : projectsApi.clearProjectRunAs(project.id),
      );
      await mutate(queryKeys.projects.detail(project.id), updated, { revalidate: false });
      await mutate(queryKeys.projects.list());
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't change who it runs as. Please try again.",
      );
    } finally {
      setPending(false);
    }
  }

  return (
    <Row
      title="Runs for others act as"
      help="A sender who is a Fabro user runs as themselves. Anyone else (a bot, an outside contributor) runs as this user, whose ACP credentials the run uses; with nobody, ACP stages use the API agent. Cleared when someone else changes these trigger settings."
    >
      <span className="flex flex-wrap items-center gap-3 text-sm">
        {runAs ? (
          <span className="font-mono text-fg">{runAs.login}</span>
        ) : (
          <span className="text-fg-muted">Nobody</span>
        )}
        <button
          type="button"
          className={COMPACT_SECONDARY_BUTTON_CLASS}
          disabled={pending || !auth}
          onClick={() => void change(!isViewer)}
        >
          {isViewer ? "Clear" : "Run as me"}
        </button>
        {error ? <span className="text-coral">{error}</span> : null}
      </span>
    </Row>
  );
}
