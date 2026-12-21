import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { ArrowTopRightOnSquareIcon, TagIcon } from "@heroicons/react/24/outline";
import type { ApiQuestion, Project, Release } from "@qltysh/fabro-api-client";

import { InterviewDock } from "../components/interview-dock";
import { Markdown } from "../components/markdown";
import { ProjectBreadcrumb } from "../components/projects/breadcrumb";
import { ProjectPage } from "../components/projects/project-page";
import { ChangesList, changesSummary } from "../components/releases/changes-list";
import { CutDialog } from "../components/releases/cut-dialog";
import { GateEvidence } from "../components/releases/gate-evidence";
import { PlanPanel } from "../components/releases/plan-panel";
import { ReleaseError } from "../components/releases/release-error";
import { ReleaseFormDialog } from "../components/releases/release-form-dialog";
import {
  approvedDetail,
  ReleaseStatusLabel,
  TargetDate,
} from "../components/releases/release-status";
import { useReleaseWrites } from "../components/releases/use-release-writes";
import { Muted, Panel, Row } from "../components/settings-panel";
import { EmptyState, ErrorState, LoadingState } from "../components/state";
import { useToast } from "../components/toast";
import { ConfirmDialog, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../components/ui";
import { activeItemRunIds } from "../lib/planning";
import { useRelease, useReleaseTracks, useRunQuestions, useUnreleased } from "../lib/queries";
import { useReleaseEvents } from "../lib/release-events";
import {
  activeRunIds,
  canCancelRelease,
  canCutRelease,
  commitUrl,
  compareUrl,
  describeReleaseError,
  formatReleaseDate,
  formatUtcMoment,
  isReleaseActive,
  isReleasePublished,
  releasesPath,
} from "../lib/releases";

export const handle = { hideHeader: true };

export function meta() {
  return [{ title: "Release — Fabro" }];
}

export default function ProjectRelease() {
  const { release } = useParams<{ release: string }>();
  return (
    <ProjectPage>
      {(project) => <LoadRelease key={release} project={project} reference={release ?? ""} />}
    </ProjectPage>
  );
}

function LoadRelease({ project, reference }: { project: Project; reference: string }) {
  const query = useRelease(project.id, reference);
  if (query.data) return <ReleasePage project={project} release={query.data} />;
  if (query.error) {
    return (
      <div className="py-12">
        <ErrorState
          title="Couldn't load this release"
          description={describeReleaseError(query.error, project).message}
          onRetry={() => void query.mutate()}
        />
      </div>
    );
  }
  if (query.data === undefined) return <LoadingState label="Loading release…" />;
  return (
    <div className="py-12">
      <EmptyState
        icon={TagIcon}
        title="Release not found"
        description="It may have been deleted, or its version was changed."
        action={
          <Link to={releasesPath(project)} className="text-sm text-mint hover:text-fg">
            Back to releases
          </Link>
        }
      />
    </div>
  );
}

function ReleasePage({ project, release }: { project: Project; release: Release }) {
  useReleaseEvents(project.id, [
    ...activeRunIds([release]),
    ...activeItemRunIds(release.plan?.items ?? []),
  ]);
  const waiting = release.status === "waiting_for_approval" && release.run !== null;
  const questions = useRunQuestions(release.run?.id, waiting);
  const pending = waiting ? (questions.data ?? []) : [];
  // The question with the draft is the one the release itself names.
  const gate = pending.find((question) => question.id === release.run?.question?.id) ?? pending[0];

  return (
    <div className="space-y-6">
      <ReleaseHeader project={project} release={release} />
      <StatusNotice release={release} answered={waiting && questions.data?.length === 0} />
      <PlanPanel project={project} release={release} />
      {release.run && gate ? <GateEvidence runId={release.run.id} question={gate} /> : null}
      <NotesPanel release={release} />
      <DetailsPanel project={project} release={release} />
      <ChangesPanel project={project} release={release} />
      {release.run && pending.length > 0 ? (
        <GateDock runId={release.run.id} questions={pending} />
      ) : null}
    </div>
  );
}

/** The run's own gate, kept in reach at the foot of the window. */
function GateDock({ runId, questions }: { runId: string; questions: ApiQuestion[] }) {
  return (
    <div className="sticky bottom-0 z-20 -mx-4 border-t border-line bg-page sm:-mx-6 lg:-mx-8">
      <InterviewDock runId={runId} questions={questions} />
    </div>
  );
}

type OpenDialog = "cut" | "edit" | "cancel" | "delete";

function ReleaseHeader({ project, release }: { project: Project; release: Release }) {
  const navigate = useNavigate();
  const toast = useToast();
  const writes = useReleaseWrites(project);
  const [dialog, setDialog] = useState<OpenDialog | null>(null);
  const [pending, setPending] = useState(false);
  const active = isReleaseActive(release);
  const close = () => setDialog(null);

  async function run(action: () => Promise<unknown>, message: string) {
    setPending(true);
    try {
      await action();
      toast.push({ message });
      return true;
    } catch (cause) {
      toast.push({ tone: "error", message: describeReleaseError(cause, project, release).message });
      return false;
    } finally {
      setPending(false);
      close();
    }
  }

  async function remove() {
    if (await run(() => writes.remove(release), `${release.tag} deleted.`)) {
      void navigate(releasesPath(project));
    }
  }

  return (
    <div className="space-y-4">
      <ProjectBreadcrumb
        project={project}
        parent={{ label: "Releases", to: releasesPath(project) }}
        current={release.tag}
      />
      <div className="flex flex-wrap items-start gap-4">
        <div className="min-w-0 flex-1">
          <h2 className="text-xl font-semibold text-fg">
            <span className="font-mono">{release.tag}</span>{" "}
            {release.name}
          </h2>
          <ReleaseStatusLabel status={release.status} className="mt-1 block" />
        </div>
        <div className="flex max-w-full flex-wrap gap-2 sm:shrink-0">
          {release.publication?.url ? (
            <a
              href={release.publication.url}
              target="_blank"
              rel="noreferrer"
              className={SECONDARY_BUTTON_CLASS}
            >
              GitHub Release
              <ArrowTopRightOnSquareIcon className="size-4" aria-hidden="true" />
            </a>
          ) : null}
          {active && release.run ? (
            <Link
              to={`/runs/${encodeURIComponent(release.run.id)}`}
              className={SECONDARY_BUTTON_CLASS}
            >
              Open the run
            </Link>
          ) : null}
          {release.recorded ? (
            <button
              type="button"
              onClick={() => setDialog("edit")}
              className={SECONDARY_BUTTON_CLASS}
            >
              Edit
            </button>
          ) : null}
          {canCancelRelease(release) ? (
            <button
              type="button"
              onClick={() => setDialog("cancel")}
              className={SECONDARY_BUTTON_CLASS}
            >
              Cancel release
            </button>
          ) : null}
          {release.recorded && !active ? (
            <button
              type="button"
              onClick={() => setDialog("delete")}
              className={`${SECONDARY_BUTTON_CLASS} text-coral`}
            >
              Delete
            </button>
          ) : null}
          {release.status === "cancelled" ? (
            <button
              type="button"
              disabled={pending}
              onClick={() =>
                void run(
                  () => writes.replace(release, { cancelled: false }),
                  `${release.tag} restored.`,
                )
              }
              className={PRIMARY_BUTTON_CLASS}
            >
              Restore
            </button>
          ) : null}
          {canCutRelease(release) ? (
            <button type="button" onClick={() => setDialog("cut")} className={PRIMARY_BUTTON_CLASS}>
              {release.status === "failed" ? "Cut again" : "Cut release"}
            </button>
          ) : null}
        </div>
      </div>
      {dialog === "cut" ? (
        <CutDialog project={project} releases={[release]} onClose={close} />
      ) : null}
      {dialog === "edit" ? (
        <ReleaseFormDialog project={project} release={release} onClose={close} />
      ) : null}
      <ConfirmDialog
        open={dialog === "cancel"}
        title={`Cancel ${release.tag}?`}
        description={
          release.status === "approved"
            ? "It moves to the history as cancelled, and merging its pull request no longer publishes it. You can restore it later."
            : "It moves to the history as cancelled. You can restore it later."
        }
        confirmLabel="Cancel release"
        pendingLabel="Cancelling…"
        cancelLabel="Keep it"
        pending={pending}
        onConfirm={() =>
          void run(() => writes.replace(release, { cancelled: true }), `${release.tag} cancelled.`)
        }
        onCancel={close}
      />
      <ConfirmDialog
        open={dialog === "delete"}
        title={`Delete ${release.tag}?`}
        description={
          isReleasePublished(release)
            ? "This deletes Fabro's record of it. The tag and the GitHub Release stay, and the release stays in the history as one made outside Fabro."
            : "This deletes the release and its plan. Runs and the repository are not touched."
        }
        confirmLabel="Delete release"
        pendingLabel="Deleting…"
        pending={pending}
        onConfirm={() => void remove()}
        onCancel={close}
      />
    </div>
  );
}

const NOTICE_CLASS = "rounded-md border border-line bg-panel/40 px-4 py-3 text-sm/6 text-fg-2";

/** What is going on with the release, and what a person can do about it. */
function StatusNotice({ release, answered }: { release: Release; answered: boolean }) {
  switch (release.status) {
    case "planned":
      return <PlannedNotice release={release} />;
    case "in_progress":
      return (
        <p role="status" className={NOTICE_CLASS}>
          {release.run?.stage ? (
            <>
              Now at <span className="font-medium text-fg">{release.run.stage.label}</span>.
            </>
          ) : (
            "The release run is starting."
          )}{" "}
          This page follows the run and asks for approval here when the draft is ready.
        </p>
      );
    case "waiting_for_approval":
      return (
        <p role="status" className={NOTICE_CLASS}>
          {answered
            ? "The answer was sent, and the run is going on."
            : "Read the draft and the changes, then answer below. Nothing is published until you approve."}
        </p>
      );
    case "approved":
      return <ApprovedNotice release={release} />;
    case "failed":
      return (
        <div className="space-y-2">
          <ReleaseError
            error={{
              message: release.run?.failure ?? "The release run ended without publishing.",
              link: release.run
                ? { label: "Open the run", to: `/runs/${encodeURIComponent(release.run.id)}` }
                : undefined,
            }}
          />
          <p className="text-sm/6 text-fg-3">
            {release.tag} was not tagged. “Cut again” starts a new run on the newest commit, with
            this version. A run that was waiting for approval also ends here when the Fabro server
            is stopped or upgraded; cutting again is all it needs.
            {release.pull_request ? (
              <>
                {" "}
                <a
                  href={release.pull_request.url}
                  target="_blank"
                  rel="noreferrer"
                  className="text-mint hover:text-fg"
                >
                  Open pull request #{release.pull_request.number}
                </a>
              </>
            ) : null}
          </p>
        </div>
      );
    case "cancelled":
      return (
        <p className={NOTICE_CLASS}>
          Cancelled
          {release.cancelled_at ? ` on ${formatReleaseDate(release.cancelled_at)}` : ""}. Restore it
          to cut it.
        </p>
      );
    case "published":
    case "deployed":
      return release.recorded ? null : (
        <p className={NOTICE_CLASS}>
          Made outside Fabro, by hand or by CI. Fabro only reads it from GitHub, so it can't be
          changed here.
        </p>
      );
    default:
      return null;
  }
}

const CUT_ASKS =
  "Cutting it checks the newest commit, drafts the release notes and asks for approval before anything is published.";

/** When a planned release is cut and by whom, and what came of trying. */
function PlannedNotice({ release }: { release: Release }) {
  const { schedule } = release;
  if (!schedule) return <p className={NOTICE_CLASS}>Not cut yet. {CUT_ASKS}</p>;
  const { refusal } = schedule;
  if (refusal) {
    return (
      <div className="space-y-2">
        <ReleaseError
          error={{
            message: `Fabro could not cut this release: ${refusal.detail.replace(/\.$/, "")}.`,
          }}
        />
        <p className="text-sm/6 text-fg-3">
          It was due {formatUtcMoment(schedule.due_at)} and last tried{" "}
          {formatUtcMoment(refusal.at)}.{" "}
          {schedule.automatic ? `Fabro tries again ${formatUtcMoment(refusal.retry_at)}. ` : ""}
          Put it right and choose “Cut release” to cut it now, or change its target date.
        </p>
      </div>
    );
  }
  if (schedule.due) {
    return (
      <p role="status" className={NOTICE_CLASS}>
        Due since {formatUtcMoment(schedule.due_at)}.{" "}
        {schedule.automatic
          ? "Fabro cuts it within a minute, and then asks for approval here."
          : `This track asks before it cuts, so choose “Cut release” when it is time. ${CUT_ASKS}`}
      </p>
    );
  }
  return (
    <p className={NOTICE_CLASS}>
      Due {formatUtcMoment(schedule.due_at)}.{" "}
      {schedule.automatic
        ? "Fabro cuts it then by itself, checks the newest commit, drafts the release notes and asks for approval. Nothing is published before that."
        : `Fabro then asks for someone to cut it. ${CUT_ASKS}`}
    </p>
  );
}

/** What a person has to do on GitHub, and what is in the way. */
function ApprovedNotice({ release }: { release: Release }) {
  const pull = release.pull_request;
  const link = pull ? (
    <a
      href={pull.url}
      target="_blank"
      rel="noreferrer"
      className="font-medium text-mint hover:text-fg"
    >
      Open pull request #{pull.number}
    </a>
  ) : null;
  if (pull?.problem) {
    return (
      <p
        role="alert"
        className="rounded-md bg-coral/10 px-4 py-3 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-coral/40"
      >
        {pull.problem.replace(/\.$/, "")}. {link}
      </p>
    );
  }
  if (pull?.state === "merged") {
    return (
      <p role="status" className={NOTICE_CLASS}>
        {approvedDetail(release)}. {link}
      </p>
    );
  }
  return (
    <div role="status" className={`${NOTICE_CLASS} space-y-1`}>
      <p>
        <span className="font-medium text-fg">
          {pull ? `Merge pull request #${pull.number} to publish this release.` : "Merge its pull request to publish this release."}
        </span>{" "}
        Fabro then creates the tag and the GitHub Release. {link}
      </p>
      <p className="text-fg-3">
        Use a merge commit or a fast-forward. Squashing or rebasing works only if nothing else has
        merged since the release was cut: the tag goes on exactly the files that were approved.
      </p>
    </div>
  );
}

function NotesPanel({ release }: { release: Release }) {
  if (!release.publication) return null;
  const { notes, url } = release.publication;
  return (
    <Panel title="Release notes">
      {notes?.trim() ? (
        <div className="px-4 py-3.5">
          <Markdown content={notes} />
        </div>
      ) : (
        <p className="px-4 py-3.5 text-sm text-fg-3">
          {url
            ? "The GitHub Release has no text."
            : "The tag is on GitHub, but there is no GitHub Release for it."}
          {!url && release.run ? (
            <>
              {" "}
              <Link
                to={`/runs/${encodeURIComponent(release.run.id)}`}
                className="text-mint hover:text-fg"
              >
                Open the run
              </Link>{" "}
              and retry it to publish what is missing.
            </>
          ) : null}
        </p>
      )}
    </Panel>
  );
}

function CommitLink({ project, commit }: { project: Project; commit: string }) {
  return (
    <a
      href={commitUrl(project, commit)}
      target="_blank"
      rel="noreferrer"
      className="font-mono text-xs text-fg-2 hover:text-fg hover:underline"
    >
      {commit.slice(0, 7)}
    </a>
  );
}

function DetailsPanel({ project, release }: { project: Project; release: Release }) {
  const { publication, run } = release;
  const tracks = useReleaseTracks(project.id).data?.data ?? [];
  const track = tracks.find((candidate) => candidate.id === release.track_id);
  return (
    <Panel title="Details">
      <Row title="Version">
        <span className="font-mono text-xs">{release.version}</span>
        {release.prerelease ? <Muted> prerelease</Muted> : null}
      </Row>
      <Row title="Tag">
        <span className="font-mono text-xs">{release.tag}</span>
        {publication ? null : <Muted> not created yet</Muted>}
      </Row>
      {tracks.length > 1 && track ? <Row title="Track">{track.name}</Row> : null}
      {release.recorded ? (
        <Row title="Target date">
          <TargetDate release={release} />
          {release.schedule ? (
            <p className="mt-0.5 text-xs/5 text-fg-3">
              {release.schedule.automatic
                ? "Fabro cuts it when it is due."
                : "Fabro asks for someone to cut it when it is due."}
            </p>
          ) : null}
        </Row>
      ) : null}
      {publication?.published_at ? (
        <Row title="Published">{formatReleaseDate(publication.published_at)}</Row>
      ) : null}
      {release.head_sha ? (
        <>
          <Row title="Follows">
            {release.base_tag ? (
              <a
                href={compareUrl(project, release.base_tag, release.head_sha)}
                target="_blank"
                rel="noreferrer"
                title="Compare on GitHub"
                className="font-mono text-xs text-fg-2 hover:text-fg hover:underline"
              >
                {release.base_tag}
              </a>
            ) : (
              <Muted>No earlier release</Muted>
            )}
          </Row>
          <Row title="Commit">
            <CommitLink project={project} commit={release.head_sha} />
          </Row>
        </>
      ) : null}
      {run ? (
        <Row title="Run">
          <Link
            to={`/runs/${encodeURIComponent(run.id)}`}
            className="text-mint hover:text-fg"
          >
            {run.title}
          </Link>
        </Row>
      ) : null}
    </Panel>
  );
}

function ChangesPanel({ project, release }: { project: Project; release: Release }) {
  if (release.head_sha === null) {
    return release.status === "planned" ? <PlannedChanges project={project} release={release} /> : null;
  }
  return (
    <Panel title="Changes">
      {release.changes ? (
        <>
          <p className="px-4 py-3 text-sm text-fg-3">{changesSummary(release.changes)}</p>
          <ChangesList project={project} changes={release.changes} />
        </>
      ) : (
        <p className="px-4 py-3.5 text-sm text-fg-3">
          The changes could not be worked out from GitHub. Reload the page to try again.
        </p>
      )}
    </Panel>
  );
}

/** A planned release has pinned nothing: it takes what is unreleased at its cut. */
function PlannedChanges({ project, release }: { project: Project; release: Release }) {
  const unreleased = useUnreleased(project.id, release.track_id);
  return (
    <Panel title="Would be released now">
      {unreleased.data ? (
        <>
          <p className="px-4 py-3 text-sm text-fg-3">
            {changesSummary(unreleased.data.changes)}. Anything merged before the cut is added.
          </p>
          <ChangesList project={project} changes={unreleased.data.changes} />
        </>
      ) : unreleased.error ? (
        <div className="px-4 py-3.5">
          <ReleaseError error={describeReleaseError(unreleased.error, project)} />
        </div>
      ) : (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Reading what has merged…</p>
      )}
    </Panel>
  );
}
