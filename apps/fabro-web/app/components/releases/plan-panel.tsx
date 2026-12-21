import { useState } from "react";
import type {
  Project,
  ReconciledItem,
  Release,
  ReleasePlan,
  WrongBranchItem,
} from "@qltysh/fabro-api-client";

import { plural } from "../../lib/plural";
import { providerName, releaseLabel } from "../../lib/planning";
import {
  acceptsItems,
  describeReleaseError,
  formatReleaseDate,
  isReleaseOpen,
  isReleasePublished,
} from "../../lib/releases";
import { Panel } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS } from "../ui";
import { ChangesList } from "./changes-list";
import { useDestinations } from "./item-dialogs";
import { AddItem, PlannedItemRow, PlannedItems } from "./planned-items";
import { usePlanWrites } from "./use-plan-writes";

/**
 * What was planned into a release: the items and how far each has got, and
 * once the release was cut, what it has of them.
 */
export function PlanPanel({ project, release }: { project: Project; release: Release }) {
  const { plan } = release;
  if (!plan) return null;
  if (plan.unavailable !== null) {
    return (
      <Panel title="Planned items">
        <p role="alert" className="px-4 py-3.5 text-sm/6 text-fg-3">
          The planned items can't be read from {providerName(plan.provider)} right now:{" "}
          {plan.unavailable.replace(/\.$/, "")}. Everything else on this page works, and the release
          can be cut without them. What it contains comes from Git.
        </p>
      </Panel>
    );
  }
  if (plan.reconciliation) return <Reconciliation project={project} release={release} plan={plan} />;
  const open = acceptsItems(release);
  return (
    <Panel title="Planned items">
      <PlannedItems project={project} items={plan.items} capabilities={plan.capabilities} />
      {open ? (
        <AddItem
          project={project}
          release={release}
          capabilities={plan.capabilities}
          empty={plan.items.length === 0 ? "Nothing is planned into this release yet." : undefined}
        />
      ) : plan.items.length === 0 ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Nothing was planned into this release.</p>
      ) : null}
    </Panel>
  );
}

function Heading({ title, detail }: { title: string; detail: string }) {
  return (
    <div className="bg-overlay/50 px-4 py-2">
      <h3 className="text-sm font-medium text-fg-2">{title}</h3>
      <p className="text-xs/5 text-fg-3">{detail}</p>
    </div>
  );
}

/** Few unplanned changes are read at a glance; all of them are under "Changes". */
const UNPLANNED_SHOWN = 5;

/** What was planned beside what the release has. */
function Reconciliation({
  project,
  release,
  plan,
}: {
  project: Project;
  release: Release;
  plan: ReleasePlan;
}) {
  const { included, missing, unplanned, wrong_branch: wrongBranch } = plan.reconciliation!;
  const published = isReleasePublished(release);
  // What went out is history: its items are changed where they are now.
  const capabilities = published ? null : plan.capabilities;
  const changes = (release.changes?.data ?? []).filter((change) =>
    unplanned.includes(change.commit),
  );
  const nothingPlanned = included.length === 0 && missing.length === 0;
  return (
    <Panel title="Planned and actual">
      {nothingPlanned ? (
        <p className="px-4 py-3.5 text-sm text-fg-3">
          Nothing was planned into this release, so every change in it is unplanned.
        </p>
      ) : (
        <>
          <Heading
            title={`Planned and included (${included.length})`}
            detail={
              included.length === 0
                ? "None of what was planned is in this release."
                : "Every pull request of these items is in the release."
            }
          />
          {included.map((entry) => (
            <PlannedItemRow
              key={entry.item.key}
              project={project}
              item={entry.item}
              capabilities={capabilities}
            >
              <p className="mt-1.5 text-xs text-fg-3">
                {entry.earlier_release
                  ? `Already out in ${entry.earlier_release}.`
                  : `${entry.commits.length} ${plural(entry.commits.length, "change", "changes")} in this release.`}
              </p>
            </PlannedItemRow>
          ))}
          <Heading
            title={`Planned and missing (${missing.length})`}
            detail={
              missing.length === 0
                ? "Nothing that was planned is missing."
                : published
                  ? "Not in the release, or not all of it."
                  : "Not merged when the release was cut, or not all of it. The release goes out without them."
            }
          />
          {missing.map((entry) => (
            <PlannedItemRow
              key={entry.item.key}
              project={project}
              item={entry.item}
              capabilities={capabilities}
            >
              <CarryOver project={project} release={release} plan={plan} entry={entry} />
            </PlannedItemRow>
          ))}
          {wrongBranch.length > 0 ? (
            <WrongBranch items={wrongBranch} missing={missing} />
          ) : null}
          <Heading
            title={`Unplanned (${unplanned.length})`}
            detail={
              unplanned.length === 0
                ? "Every change belongs to a planned item."
                : "In the release, and part of no planned item."
            }
          />
          <ChangesList
            project={project}
            changes={{ data: changes, truncated: false }}
            collapsed={UNPLANNED_SHOWN}
          />
        </>
      )}
      {acceptsItems(release) ? (
        <AddItem project={project} release={release} capabilities={plan.capabilities} />
      ) : null}
    </Panel>
  );
}

/**
 * Items whose pull request merged into another branch than the integration
 * branch the release is cut from: done, and not in the release.
 */
function WrongBranch({
  items,
  missing,
}: {
  items: WrongBranchItem[];
  missing: ReconciledItem[];
}) {
  const { merged_into: into, expected } = items[0];
  return (
    <>
      <Heading
        title={`Merged into the wrong branch (${items.length})`}
        detail={`Their pull requests merged into ${into}, not ${expected}, which this release is cut from. Merge the changes into ${expected} too, or they reach a release only when ${into} is merged into ${expected}.`}
      />
      <ul className="divide-y divide-line">
        {items.map((entry) => {
          const title = missing.find((other) => other.item.key === entry.key)?.item.title;
          return (
            <li
              key={`${entry.key}:${entry.pull_request.number}`}
              className="flex flex-wrap items-baseline gap-x-3 gap-y-1 px-4 py-2.5 text-sm"
            >
              <span className="min-w-0 flex-[1_1_12rem] truncate text-fg-2">
                {title ?? entry.key}
              </span>
              <span className="text-xs text-fg-3">
                <a
                  href={entry.pull_request.url}
                  target="_blank"
                  rel="noreferrer"
                  className="text-mint hover:text-fg"
                >
                  #{entry.pull_request.number}
                </a>{" "}
                merged into <span className="font-mono">{entry.merged_into}</span>
                {entry.merged_into === into ? null : (
                  <>, expected <span className="font-mono">{entry.expected}</span></>
                )}
              </span>
            </li>
          );
        })}
      </ul>
    </>
  );
}

/** The choice that leaves it to Fabro. */
const BY_DEFAULT = "default";
const UNSCHEDULED = "unscheduled";

/** Where a missing item goes when the release is published, or where it went. */
function CarryOver({
  project,
  release,
  plan,
  entry,
}: {
  project: Project;
  release: Release;
  plan: ReleasePlan;
  entry: ReconciledItem;
}) {
  const { item, carry_over: carry } = entry;
  if (carry?.moved_at) {
    return (
      <p className="mt-1.5 text-xs text-fg-3">
        Moved to {carry.version ?? "the unscheduled items"} on {formatReleaseDate(carry.moved_at)}.
      </p>
    );
  }
  if (!carry) {
    // Its own release moves it, or its provider does, or nothing is left to do.
    const why =
      item.release_id !== release.id
        ? "It is planned into another release and stays there."
        : !plan.capabilities.assign
          ? `Fabro can't move items of ${providerName(plan.provider)}. Move it there.`
          : null;
    return why ? <p className="mt-1.5 text-xs text-fg-3">{why}</p> : null;
  }
  if (!isReleaseOpen(release)) {
    return isReleasePublished(release) ? (
      <p className="mt-1.5 text-xs text-fg-3">
        Moves to {carry.version ?? "the unscheduled items"} in a moment.
      </p>
    ) : null;
  }
  return <CarryOverChoice project={project} release={release} entry={entry} />;
}

function CarryOverChoice({
  project,
  release,
  entry: { item, carry_over: carry },
}: {
  project: Project;
  release: Release;
  entry: ReconciledItem;
}) {
  const toast = useToast();
  const writes = usePlanWrites(project);
  const destinations = useDestinations(project).filter((candidate) => candidate.id !== release.id);
  const [pending, setPending] = useState(false);
  const id = `carry-over-${item.key}`;
  const value = !carry?.chosen ? BY_DEFAULT : (carry.release_id ?? UNSCHEDULED);
  const byDefault = carry?.chosen
    ? "Next planned release"
    : carry?.version
      ? `Next planned release (${carry.version})`
      : "Unscheduled, since no release is planned next";
  // A chosen release stays selectable until the list of releases is read.
  const unread =
    carry?.chosen && carry.release_id
    && !destinations.some((candidate) => candidate.id === carry.release_id)
      ? carry
      : null;

  async function choose(next: string) {
    setPending(true);
    try {
      if (next === BY_DEFAULT) await writes.clearCarryOver(release, item);
      else await writes.carryOver(release, item, next === UNSCHEDULED ? null : next);
    } catch (cause) {
      toast.push({
        tone: "error",
        message: describeReleaseError(cause, project, release).message,
      });
    } finally {
      setPending(false);
    }
  }

  return (
    <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1.5">
      <label htmlFor={id} className="text-xs text-fg-3">
        When {release.tag} is published, move it to
      </label>
      <select
        id={id}
        value={value}
        disabled={pending}
        onChange={(event) => void choose(event.target.value)}
        className={`${INPUT_CLASS} max-w-72 px-2.5 py-1.5 disabled:opacity-60`}
      >
        <option value={BY_DEFAULT}>{byDefault}</option>
        {unread ? <option value={unread.release_id!}>{unread.version}</option> : null}
        {destinations.map((candidate) => (
          <option key={candidate.id} value={candidate.id}>
            {releaseLabel(candidate)}
          </option>
        ))}
        <option value={UNSCHEDULED}>Unscheduled</option>
      </select>
    </div>
  );
}
