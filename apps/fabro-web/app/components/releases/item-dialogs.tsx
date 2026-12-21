import { useState } from "react";
import type {
  PlannedItem,
  Project,
  Release,
  UpdatePlannedItemRequest,
} from "@qltysh/fabro-api-client";

import { issueNumber, releaseLabel } from "../../lib/planning";
import { useProjectRuns, useReleases } from "../../lib/queries";
import { acceptsItems, describeReleaseError, RELEASES_PAGE_SIZE } from "../../lib/releases";
import { SLUG_PATTERN, suggestSlug } from "../../lib/slug";
import { Label } from "../settings-panel";
import { useToast } from "../toast";
import { INPUT_CLASS } from "../ui";
import { FormDialog } from "./form-dialog";
import { usePlanWrites } from "./use-plan-writes";

/** The value of a choice that puts an item in no release. */
const UNSCHEDULED = "";

/** The releases an item can be put into, on every track. */
export function useDestinations(project: Project): Release[] {
  const releases = useReleases(project.id, { limit: RELEASES_PAGE_SIZE, offset: 0 });
  return (releases.data?.data ?? []).filter(acceptsItems);
}

/** Add an item to `release`, or to the unscheduled ones; or change `item`. */
export function ItemFormDialog({
  project,
  item,
  release,
  onClose,
}: {
  project: Project;
  item?: PlannedItem;
  release?: Release;
  onClose: () => void;
}) {
  const toast = useToast();
  const writes = usePlanWrites(project);
  const savedIssue = item ? issueNumber(item) : null;
  const [title, setTitle] = useState(item?.title ?? "");
  const [slug, setSlug] = useState(item?.slug ?? "");
  const [issue, setIssue] = useState(savedIssue === null ? "" : String(savedIssue));
  const slugInvalid = slug.trim() !== "" && !SLUG_PATTERN.test(slug.trim());
  const issueInvalid = issue.trim() !== "" && !/^[1-9]\d*$/.test(issue.trim());
  const suggested = slug.trim() === "" ? suggestSlug(title) : "";

  async function save() {
    const next = {
      title: title.trim(),
      slug: slug.trim() || null,
      issue_number: issue.trim() ? Number(issue.trim()) : null,
    };
    if (!item) {
      await writes.create({ ...next, release_id: release?.id ?? null });
      toast.push({ message: `“${next.title}” added to ${release?.tag ?? "the unscheduled items"}.` });
      return;
    }
    // Only what was changed: the link of an item from elsewhere is no issue.
    const change: UpdatePlannedItemRequest = {};
    if (next.title !== item.title) change.title = next.title;
    if (next.slug !== item.slug) change.slug = next.slug;
    if (next.issue_number !== savedIssue) change.issue_number = next.issue_number;
    if (Object.keys(change).length > 0) await writes.update(item, change);
    toast.push({ message: `“${next.title}” saved.` });
  }

  return (
    <FormDialog
      title={item ? "Edit planned item" : `Add an item to ${release?.tag ?? "the unscheduled items"}`}
      submitLabel={item ? "Save" : "Add item"}
      blocked={title.trim() === "" || slugInvalid || issueInvalid}
      onSubmit={save}
      describeError={(cause) => describeReleaseError(cause, project)}
      onClose={onClose}
    >
      <div>
        <label htmlFor="item-title" className="text-sm text-fg-2">
          <Label required>Title</Label>
        </label>
        <input
          id="item-title"
          type="text"
          value={title}
          maxLength={200}
          onChange={(event) => setTitle(event.target.value)}
          className={`${INPUT_CLASS} mt-1.5`}
        />
      </div>
      <div>
        <div className="flex items-baseline justify-between gap-2">
          <label htmlFor="item-slug" className="text-sm text-fg-2">
            <Label optional>Slug</Label>
          </label>
          {suggested ? (
            <button
              type="button"
              onClick={() => setSlug(suggested)}
              className="text-xs text-fg-3 underline-offset-2 hover:text-fg hover:underline"
            >
              Suggest from title
            </button>
          ) : null}
        </div>
        <input
          id="item-slug"
          type="text"
          value={slug}
          spellCheck={false}
          autoCapitalize="none"
          aria-invalid={slugInvalid || undefined}
          onChange={(event) => setSlug(event.target.value)}
          className={`${INPUT_CLASS} mt-1.5 font-mono`}
        />
        <p className={`mt-1 text-xs/5 ${slugInvalid ? "text-coral" : "text-fg-3"}`}>
          {slugInvalid
            ? "Use only lowercase letters, digits, and dashes."
            : "Runs that are started with this slug belong to the item, wherever they are started."}
        </p>
      </div>
      <div>
        <label htmlFor="item-issue" className="text-sm text-fg-2">
          <Label optional>GitHub issue</Label>
        </label>
        <input
          id="item-issue"
          type="text"
          inputMode="numeric"
          value={issue}
          placeholder="371"
          aria-invalid={issueInvalid || undefined}
          onChange={(event) => setIssue(event.target.value)}
          className={`${INPUT_CLASS} mt-1.5 font-mono`}
        />
        <p className={`mt-1 text-xs/5 ${issueInvalid ? "text-coral" : "text-fg-3"}`}>
          {issueInvalid ? "Give the issue's number." : `The number of an issue of ${project.repository}.`}
        </p>
      </div>
    </FormDialog>
  );
}

/** Put an item into another release, or into none. */
export function MoveItemDialog({
  project,
  item,
  onClose,
}: {
  project: Project;
  item: PlannedItem;
  onClose: () => void;
}) {
  const toast = useToast();
  const writes = usePlanWrites(project);
  const destinations = useDestinations(project).filter((release) => release.id !== item.release_id);
  const [chosen, setChosen] = useState<string | null>(null);
  // Until the person chooses: the first release, and else no release.
  const to = chosen ?? destinations[0]?.id ?? UNSCHEDULED;
  const nowhere = destinations.length === 0 && item.release_id === null;

  async function move() {
    await writes.update(item, { release_id: to === UNSCHEDULED ? null : to });
    const release = destinations.find((candidate) => candidate.id === to);
    toast.push({ message: `“${item.title}” moved to ${release?.tag ?? "the unscheduled items"}.` });
  }

  return (
    <FormDialog
      title={`Move “${item.title}”`}
      submitLabel="Move"
      pendingLabel="Moving…"
      blocked={nowhere}
      onSubmit={move}
      describeError={(cause) => describeReleaseError(cause, project)}
      onClose={onClose}
    >
      {nowhere ? (
        <p className="text-sm text-fg-3">No release is planned yet. Plan one first.</p>
      ) : (
        <div>
          <label htmlFor="move-release" className="text-sm text-fg-2">
            Release
          </label>
          <select
            id="move-release"
            value={to}
            onChange={(event) => setChosen(event.target.value)}
            className={`${INPUT_CLASS} mt-1.5`}
          >
            {destinations.map((release) => (
              <option key={release.id} value={release.id}>
                {releaseLabel(release)}
              </option>
            ))}
            {item.release_id === null ? null : <option value={UNSCHEDULED}>Unscheduled</option>}
          </select>
          <p className="mt-1 text-xs/5 text-fg-3">It goes to the end of the list there.</p>
        </div>
      )}
    </FormDialog>
  );
}

const RECENT_RUNS = 50;
/** The choice to give a run's id instead of picking a recent run. */
const BY_ID = "by-id";

/** Attach a run that was not started from the item. */
export function AttachRunDialog({
  project,
  item,
  onClose,
}: {
  project: Project;
  item: PlannedItem;
  onClose: () => void;
}) {
  const toast = useToast();
  const writes = usePlanWrites(project);
  const recent = useProjectRuns(project.id, { limit: RECENT_RUNS });
  const [chosen, setChosen] = useState("");
  const [id, setId] = useState("");
  const attached = new Set(item.runs.map((run) => run.id));
  const runs = (recent.data?.data ?? []).filter((run) => !attached.has(run.id));
  const byId = chosen === BY_ID;
  const runId = byId ? id.trim() : chosen;

  return (
    <FormDialog
      title={`Attach a run to “${item.title}”`}
      description="For a run that was started from somewhere else. Its pull request then counts for this item."
      submitLabel="Attach"
      pendingLabel="Attaching…"
      blocked={runId === ""}
      onSubmit={async () => {
        await writes.attach(item, runId);
        toast.push({ message: "Run attached." });
      }}
      describeError={(cause) => describeReleaseError(cause, project)}
      onClose={onClose}
    >
      <div>
        <label htmlFor="attach-run" className="text-sm text-fg-2">
          Run
        </label>
        <select
          id="attach-run"
          value={chosen}
          onChange={(event) => setChosen(event.target.value)}
          className={`${INPUT_CLASS} mt-1.5`}
        >
          <option value="">{recent.isLoading ? "Loading runs…" : "Choose a run"}</option>
          {runs.map((run) => (
            <option key={run.id} value={run.id}>
              {run.workflow.slug ? `${run.workflow.slug}: ${run.title}` : run.title}
            </option>
          ))}
          <option value={BY_ID}>Another run, by its id</option>
        </select>
      </div>
      {byId ? (
        <div>
          <label htmlFor="attach-run-id" className="text-sm text-fg-2">
            <Label required>Run id</Label>
          </label>
          <input
            id="attach-run-id"
            type="text"
            value={id}
            spellCheck={false}
            onChange={(event) => setId(event.target.value)}
            className={`${INPUT_CLASS} mt-1.5 font-mono`}
          />
        </div>
      ) : null}
    </FormDialog>
  );
}
