import type { ReactNode } from "react";
import { Link } from "react-router";
import type { Project, Release, ReleaseRollback } from "@qltysh/fabro-api-client";

import { ROLLBACK_STATUS_CLASSES, ROLLBACK_STATUS_LABELS } from "../../lib/deployments";
import { formatUtcMoment, releasePath, sentence } from "../../lib/releases";
import { Panel } from "../settings-panel";

/** The runs that rolled `release` back, or are at it, newest first. */
export function RollbacksPanel({
  project,
  release,
  answered,
}: {
  project: Project;
  release: Release;
  /** Whether the question of the one that waits was just answered. */
  answered: boolean;
}) {
  if (release.rollbacks.length === 0) return null;
  return (
    <Panel title="Rollbacks">
      {release.rollbacks.map((rollback) => (
        <RollbackRow
          key={rollback.run_id}
          project={project}
          rollback={rollback}
          answered={answered}
        />
      ))}
    </Panel>
  );
}

function RollbackRow({
  project,
  rollback,
  answered,
}: {
  project: Project;
  rollback: ReleaseRollback;
  answered: boolean;
}) {
  const { status, to, deploy_target, run, created_at } = rollback;
  const detail = rollbackDetail(rollback, answered);
  return (
    <div className="flex flex-wrap items-start gap-x-4 gap-y-1 px-4 py-3 text-sm">
      <span
        className={`w-36 shrink-0 pt-0.5 text-xs font-medium ${ROLLBACK_STATUS_CLASSES[status]}`}
      >
        {ROLLBACK_STATUS_LABELS[status]}
      </span>
      <div className="min-w-0 flex-[1_1_16rem]">
        <p className="text-fg-2">
          Back to{" "}
          <Link to={releasePath(project, to)} className="font-mono text-mint hover:text-fg">
            {to.tag}
          </Link>
          {deploy_target ? ` on ${deploy_target}` : ""}
        </p>
        {detail ? <p className="mt-0.5 text-xs/5 text-fg-3">{detail}</p> : null}
      </div>
      <span className="shrink-0 text-xs text-fg-3 sm:text-right">
        {formatUtcMoment(created_at)}
        {run ? (
          <Link
            to={`/runs/${encodeURIComponent(run.id)}`}
            className="ml-3 text-mint hover:text-fg"
          >
            Open the run
          </Link>
        ) : null}
      </span>
    </div>
  );
}

/** Where a rollback is, and what a person can do about it. */
function rollbackDetail(rollback: ReleaseRollback, answered: boolean): ReactNode {
  const { status, pull_request, run } = rollback;
  switch (status) {
    case "in_progress":
      return run?.stage ? `Now at ${run.stage.label}.` : "The rollback run is going.";
    case "waiting_for_approval":
      return answered
        ? "The answer was sent, and the run is going on."
        : "Read below what is undone and how, then answer. Nothing changes until you approve.";
    case "revert_proposed":
      return (
        <>
          Nothing is rolled back yet.{" "}
          {pull_request ? (
            <a
              href={pull_request.url}
              target="_blank"
              rel="noreferrer"
              className="font-medium text-mint hover:text-fg"
            >
              Pull request #{pull_request.number}
            </a>
          ) : (
            "Its pull request"
          )}{" "}
          takes the changes out. It must be merged, and then released and deployed as usual.
        </>
      );
    case "rolled_back":
      return "The project's rollback command succeeded. Where releases run follows what GitHub reports.";
    case "failed":
      return run
        ? sentence(run.failure ?? "The run ended without rolling back")
        : "Its run was deleted before it rolled anything back.";
    default:
      return null;
  }
}
