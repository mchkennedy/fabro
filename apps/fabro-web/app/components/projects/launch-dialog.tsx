import { useRef, useState, type FormEvent } from "react";
import { useNavigate } from "react-router";
import { useSWRConfig } from "swr";
import { Dialog, DialogPanel, DialogTitle } from "@headlessui/react";
import type {
  PlannedItem,
  Project,
  ProjectWorkflow,
  ProjectWorkflowInput,
  PullRequestSettings,
} from "@qltysh/fabro-api-client";

import { ApiError, apiData, projectsApi } from "../../lib/api-client";
import { mutateRunListCaches } from "../../lib/board-cache";
import { groupOpenItems, releaseLabel } from "../../lib/planning";
import { launchTitle } from "../../lib/projects";
import {
  usePlannedItems,
  useProjectWorkflows,
  useReleases,
  useReleaseTracks,
} from "../../lib/queries";
import { mutateReleaseCaches, RELEASES_PAGE_SIZE } from "../../lib/releases";
import { SLUG_PATTERN, suggestSlug } from "../../lib/slug";
import { Label } from "../settings-panel";
import { useToast } from "../toast";
import {
  ErrorMessage,
  INPUT_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../ui";

/** The text a default value shows in its field. */
function defaultText(value: unknown): string {
  if (value === null || value === undefined) return "";
  return typeof value === "string" ? value : JSON.stringify(value);
}

/** Inputs whose value is free text get a text area rather than one line. */
const LONG_INPUTS = new Set(["request", "goal", "description", "question"]);

/** The values a switch input takes: a default of `on` or `off` makes one. */
const TOGGLE_VALUES = ["on", "off"] as const;

/** Whether an input's default makes it an `On | Off` choice. */
export function isToggleInput(input: ProjectWorkflowInput): boolean {
  return (
    typeof input.default === "string" &&
    (TOGGLE_VALUES as readonly string[]).includes(input.default.trim().toLowerCase())
  );
}

/** `gate_architecture` → `Gate architecture`. */
export function humanizeInputName(name: string): string {
  const words = name.split(/[_\-\s]+/).filter(Boolean).join(" ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** The initial text of an input: its default, a switch's as `on`/`off`. */
function initialValue(input: ProjectWorkflowInput): string {
  const text = defaultText(input.default);
  return isToggleInput(input) ? text.trim().toLowerCase() : text;
}

/** The workflows an item is most often worked on with, best first. */
const ITEM_WORKFLOWS = ["deliver", "implement"];

/** The inputs the server fills from the planned item when they are left empty. */
function inputFromItem(item: PlannedItem | undefined, input: string): string | null {
  if (!item) return null;
  if (input === "slug") return item.slug;
  return input === "request" ? item.title : null;
}

/**
 * Start `workflow`, or one of the project's workflows for `item`. With items
 * to choose from, the run can belong to one either way.
 */
export function LaunchDialog({
  project,
  workflow: given,
  item: from,
  onClose,
}: {
  project: Project;
  /** The workflow to start. Without one, the dialog asks. */
  workflow?: ProjectWorkflow;
  /** The planned item the run is started from. */
  item?: PlannedItem;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const toast = useToast();
  const { mutate } = useSWRConfig();
  const inFlight = useRef(false);
  const catalog = useProjectWorkflows(given ? undefined : project.id);
  const planned = usePlannedItems(project.id);
  const releases = useReleases(project.id, { limit: RELEASES_PAGE_SIZE, offset: 0 });
  const tracks = useReleaseTracks(project.id);
  const [slug, setSlug] = useState<string | null>(null);
  const [itemKey, setItemKey] = useState(from?.key ?? "");
  // What was typed, by input. It stays when another workflow is chosen.
  const [typed, setTyped] = useState<Record<string, string>>({});
  const [branch, setBranch] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const workflows = given ? [given] : (catalog.data?.workflows ?? []);
  const workflow =
    workflows.find((candidate) => candidate.slug === slug)
    ?? ITEM_WORKFLOWS.flatMap((name) => workflows.filter(({ slug: own }) => own === name))[0]
    ?? workflows[0];
  const inputs = workflow?.inputs ?? [];
  const values = Object.fromEntries(
    inputs.map((input) => [input.name, typed[input.name] ?? initialValue(input)]),
  );

  const groups = groupOpenItems(planned.data?.data ?? [], releases.data?.data ?? []);
  const items = groups.flatMap((group) => group.items);
  const item = [...items, ...(from ? [from] : [])].find((candidate) => candidate.key === itemKey);
  // The item may be out already, or the list not read yet.
  const unlisted = from && !items.some((candidate) => candidate.key === from.key) ? from : null;
  // A run for an item in a release on an integration branch works on that
  // branch; the server takes it from the release's track.
  const itemRelease = releases.data?.data.find((release) => release.id === item?.release_id);
  const integration =
    tracks.data?.data.find((track) => track.id === itemRelease?.track_id)?.branch ?? null;
  const target = integration ?? (branch.trim() || project.default_branch);
  const isFilled = (input: ProjectWorkflowInput) =>
    !values[input.name]?.trim() && inputFromItem(item, input.name) !== null;

  const missing = inputs.filter(
    (input) => input.required && !values[input.name]?.trim() && !isFilled(input),
  );
  const hasSlugInput = inputs.some((input) => input.name === "slug");
  const slugValue = values.slug ?? "";
  const slugInvalid = hasSlugInput && slugValue !== "" && !SLUG_PATTERN.test(slugValue);
  const suggestedSlug =
    hasSlugInput && slugValue.trim() === "" && !item?.slug
      ? suggestSlug(values.request || (inputFromItem(item, "request") ?? ""))
      : "";
  const blocked = !workflow || missing.length > 0 || slugInvalid;
  const setValue = (name: string, value: string) => setTyped({ ...typed, [name]: value });

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (inFlight.current || blocked || !workflow) return;
    inFlight.current = true;
    setPending(true);
    setError(null);
    try {
      const run = await apiData(() =>
        projectsApi.createProjectRun(project.id, {
          workflow: workflow.slug,
          // The server fills what is left out here, with the item's link too.
          inputs: Object.fromEntries(
            inputs.filter((input) => !isFilled(input)).map(({ name }) => [name, values[name]]),
          ),
          branch: integration ? null : branch.trim() || null,
          trigger: "web",
          ...(item ? { planned_item: { provider: item.provider, key: item.key } } : {}),
        }),
      );
      mutateRunListCaches(mutate);
      void mutate(
        (key) => Array.isArray(key) && key[0] === "projects" && key[1] === "runs" && key[2] === project.id,
      );
      if (item) mutateReleaseCaches(mutate, project.id);
      toast.push({ message: `${launchTitle(workflow.slug)} started.` });
      onClose();
      void navigate(`/runs/${encodeURIComponent(run.id)}`);
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't start the run. Please try again.",
      );
    } finally {
      inFlight.current = false;
      setPending(false);
    }
  }

  return (
    <Dialog
      open
      onClose={() => {
        if (!inFlight.current) onClose();
      }}
      className="relative z-50"
    >
      <div className="fixed inset-0 bg-black/60 backdrop-blur-sm" aria-hidden="true" />
      <div className="fixed inset-0 flex items-start justify-center overflow-y-auto px-4 pt-[12vh] pb-8">
        <DialogPanel className="w-full max-w-lg rounded-lg border border-line-strong bg-panel shadow-2xl shadow-black/40">
          <form onSubmit={(event) => void submit(event)} className="px-5 py-4">
            <DialogTitle className="text-sm font-semibold text-fg">
              {given ? launchTitle(given.slug) : `Start work on “${from?.title}”`}
            </DialogTitle>
            {workflow ? (
              <p className="mt-1 text-sm text-fg-3">
                {workflow.description ?? `Runs the ${workflow.slug} workflow`} on{" "}
                <span className="font-mono text-xs">{project.repository}</span>.
              </p>
            ) : (
              <p className="mt-1 text-sm text-fg-3">
                {catalog.isLoading
                  ? "Reading the project's workflows…"
                  : catalog.error
                    ? "The project's workflows could not be read. Try again in a moment."
                    : `There is no workflow on ${project.default_branch} yet.`}
              </p>
            )}
            <div className="mt-4 space-y-4">
              {given || !workflow ? null : (
                <div>
                  <label htmlFor="launch-workflow" className="text-sm text-fg-2">
                    Workflow
                  </label>
                  <select
                    id="launch-workflow"
                    value={workflow.slug}
                    onChange={(event) => setSlug(event.target.value)}
                    className={`${INPUT_CLASS} mt-1.5 font-mono`}
                  >
                    {workflows.map((candidate) => (
                      <option key={candidate.slug} value={candidate.slug}>
                        {candidate.slug}
                      </option>
                    ))}
                  </select>
                </div>
              )}
              {groups.length > 0 || unlisted ? (
                <div>
                  <label htmlFor="launch-item" className="text-sm text-fg-2">
                    <Label optional>Planned item</Label>
                  </label>
                  <select
                    id="launch-item"
                    value={itemKey}
                    onChange={(event) => setItemKey(event.target.value)}
                    className={`${INPUT_CLASS} mt-1.5`}
                  >
                    <option value="">None</option>
                    {unlisted ? <option value={unlisted.key}>{unlisted.title}</option> : null}
                    {groups.map((group) => (
                      <optgroup
                        key={group.release?.id ?? "unscheduled"}
                        label={group.release ? releaseLabel(group.release) : "Unscheduled"}
                      >
                        {group.items.map((candidate) => (
                          <option key={candidate.key} value={candidate.key}>
                            {candidate.title}
                          </option>
                        ))}
                      </optgroup>
                    ))}
                  </select>
                  <p className="mt-1 text-xs/5 text-fg-3">
                    The run and its pull request then count towards this item and its release.
                  </p>
                </div>
              ) : null}
              {inputs.map((input) => {
                const id = `launch-input-${input.name}`;
                const value = values[input.name] ?? "";
                if (isToggleInput(input)) {
                  return (
                    <ToggleInput
                      key={input.name}
                      id={id}
                      input={input}
                      value={value}
                      onChange={(next) => setValue(input.name, next)}
                    />
                  );
                }
                const long = LONG_INPUTS.has(input.name);
                const fromItem = inputFromItem(item, input.name);
                const isSlug = input.name === "slug";
                const hintId = `${id}-hint`;
                return (
                  <div key={input.name}>
                    <div className="flex items-baseline justify-between gap-2">
                      <label htmlFor={id} className="text-sm text-fg-2">
                        <Label
                          required={input.required && fromItem === null}
                          optional={!input.required || fromItem !== null}
                        >
                          <span className="font-mono text-xs">{input.name}</span>
                        </Label>
                      </label>
                      {isSlug && suggestedSlug ? (
                        <button
                          type="button"
                          onClick={() => setValue("slug", suggestedSlug)}
                          title={`Use “${suggestedSlug}”, from the request`}
                          className="text-xs text-fg-3 underline-offset-2 hover:text-fg hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500"
                        >
                          Suggest from request
                        </button>
                      ) : null}
                    </div>
                    {long ? (
                      <textarea
                        id={id}
                        rows={4}
                        value={value}
                        placeholder={fromItem ?? undefined}
                        onChange={(event) => setValue(input.name, event.target.value)}
                        className={`${INPUT_CLASS} mt-1.5 resize-y`}
                      />
                    ) : (
                      <input
                        id={id}
                        type="text"
                        value={value}
                        placeholder={fromItem ?? undefined}
                        onChange={(event) => setValue(input.name, event.target.value)}
                        aria-invalid={isSlug && slugInvalid ? true : undefined}
                        aria-describedby={
                          isSlug && (slugInvalid || fromItem === null) ? hintId : undefined
                        }
                        spellCheck={isSlug ? false : undefined}
                        autoCapitalize={isSlug ? "none" : undefined}
                        className={`${INPUT_CLASS} mt-1.5${isSlug ? " font-mono" : ""}${
                          isSlug && slugInvalid ? " outline-coral/60 focus:outline-coral" : ""
                        }`}
                      />
                    )}
                    {fromItem !== null && !value.trim() ? (
                      <p className="mt-1 text-xs/5 text-fg-3">
                        Left empty, it is taken from the planned item.
                      </p>
                    ) : null}
                    {isSlug && (slugInvalid || fromItem === null) ? (
                      <p
                        id={hintId}
                        className={`mt-1 text-xs/5 ${slugInvalid ? "text-coral" : "text-fg-3"}`}
                      >
                        {slugInvalid
                          ? "Use only lowercase letters, digits, and dashes."
                          : "Lowercase letters, digits, and dashes."}
                      </p>
                    ) : null}
                  </div>
                );
              })}
              {integration && itemRelease ? (
                <div>
                  <p className="text-sm text-fg-2">Branch</p>
                  <p className="mt-1 text-xs/5 text-fg-3">
                    Works on <span className="font-mono text-fg-2">{integration}</span>, the
                    integration branch {releaseLabel(itemRelease)} is cut from. The workflow
                    itself comes from{" "}
                    <span className="font-mono">{project.default_branch}</span>.
                  </p>
                </div>
              ) : (
                <div>
                  <label htmlFor="launch-branch" className="text-sm text-fg-2">
                    <Label optional>Branch</Label>
                  </label>
                  <input
                    id="launch-branch"
                    type="text"
                    value={branch}
                    placeholder={project.default_branch}
                    onChange={(event) => setBranch(event.target.value)}
                    className={`${INPUT_CLASS} mt-1.5 font-mono`}
                  />
                  <p className="mt-1 text-xs/5 text-fg-3">
                    The branch the run works on. The workflow itself always comes from{" "}
                    <span className="font-mono">{project.default_branch}</span>.
                  </p>
                </div>
              )}
              {workflow?.pull_request?.enabled ? (
                <PullRequestNotice settings={workflow.pull_request} base={target} />
              ) : null}
              {error && <ErrorMessage message={error} />}
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={onClose}
                disabled={pending}
                className={SECONDARY_BUTTON_CLASS}
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={pending || blocked}
                className={PRIMARY_BUTTON_CLASS}
              >
                {pending ? "Starting…" : "Start run"}
              </button>
            </div>
          </form>
        </DialogPanel>
      </div>
    </Dialog>
  );
}

/** An `on`/`off` input as a two-way segmented choice. */
function ToggleInput({
  id,
  input,
  value,
  onChange,
}: {
  id: string;
  input: ProjectWorkflowInput;
  value: string;
  onChange: (next: string) => void;
}) {
  const labelId = `${id}-label`;
  return (
    <div className="flex items-center justify-between gap-3">
      <span id={labelId} className="text-sm text-fg-2">
        <Label required={input.required}>
          {humanizeInputName(input.name)}{" "}
          <span className="font-mono text-xs text-fg-muted">{input.name}</span>
        </Label>
      </span>
      <div
        id={id}
        role="radiogroup"
        aria-labelledby={labelId}
        className="inline-flex shrink-0 rounded-lg bg-panel-alt p-0.5 outline-1 -outline-offset-1 outline-white/10"
      >
        {TOGGLE_VALUES.map((option) => {
          const checked = value === option;
          return (
            <button
              key={option}
              type="button"
              role="radio"
              aria-checked={checked}
              onClick={() => onChange(option)}
              className={`rounded-md px-3 py-1 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-teal-500 ${
                checked ? "bg-teal-500 text-on-primary" : "text-fg-3 hover:text-fg"
              }`}
            >
              {option === "on" ? "On" : "Off"}
            </button>
          );
        })}
      </div>
    </div>
  );
}

/** What the run publishes when it succeeds: a quiet strip, or a warning when
 * it merges on its own. */
function PullRequestNotice({ settings, base }: { settings: PullRequestSettings; base: string }) {
  if (settings.auto_merge) {
    return (
      <p
        role="note"
        aria-label="Pull request"
        className="rounded-md bg-amber/10 px-3 py-2 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-amber/40"
      >
        <span className="font-medium text-amber">Auto-merge on.</span> A successful run will open
        and auto-merge a pull request into <span className="font-mono text-xs">{base}</span>
        {settings.merge_strategy ? ` (${settings.merge_strategy} merge)` : ""}.
      </p>
    );
  }
  return (
    <p
      role="note"
      aria-label="Pull request"
      className="rounded-md bg-overlay px-3 py-2 text-xs/5 text-fg-3"
    >
      A successful run opens {settings.draft ? "a draft" : "a"} pull request into{" "}
      <span className="font-mono">{base}</span>.
    </p>
  );
}
