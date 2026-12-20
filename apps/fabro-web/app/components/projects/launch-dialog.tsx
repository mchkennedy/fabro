import { useRef, useState, type FormEvent } from "react";
import { useNavigate } from "react-router";
import { useSWRConfig } from "swr";
import { Dialog, DialogPanel, DialogTitle } from "@headlessui/react";
import type {
  Project,
  ProjectWorkflow,
  ProjectWorkflowInput,
  PullRequestSettings,
} from "@qltysh/fabro-api-client";

import { ApiError, apiData, projectsApi } from "../../lib/api-client";
import { mutateRunListCaches } from "../../lib/board-cache";
import { launchTitle } from "../../lib/projects";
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

/** What a `slug` input accepts. */
export const SLUG_PATTERN = /^[a-z0-9-]+$/;

const SLUG_MAX_LENGTH = 48;

/** A slug for `text`: lowercase words joined by dashes, cut at a word. */
export function suggestSlug(text: string): string {
  const words = text
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
  let slug = "";
  for (const word of words) {
    const next = slug ? `${slug}-${word}` : word;
    if (next.length > SLUG_MAX_LENGTH) {
      if (!slug) slug = word.slice(0, SLUG_MAX_LENGTH);
      break;
    }
    slug = next;
  }
  return slug;
}

/** The initial text of an input: its default, a switch's as `on`/`off`. */
function initialValue(input: ProjectWorkflowInput): string {
  const text = defaultText(input.default);
  return isToggleInput(input) ? text.trim().toLowerCase() : text;
}

export function LaunchDialog({
  project,
  workflow,
  onClose,
}: {
  project: Project;
  workflow: ProjectWorkflow;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const toast = useToast();
  const { mutate } = useSWRConfig();
  const inFlight = useRef(false);
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(workflow.inputs.map((input) => [input.name, initialValue(input)])),
  );
  const [branch, setBranch] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const missing = workflow.inputs.filter(
    (input) => input.required && !values[input.name]?.trim(),
  );
  const hasSlugInput = workflow.inputs.some((input) => input.name === "slug");
  const slugValue = values.slug ?? "";
  const slugInvalid = hasSlugInput && slugValue !== "" && !SLUG_PATTERN.test(slugValue);
  const suggestedSlug =
    hasSlugInput && slugValue.trim() === "" ? suggestSlug(values.request ?? "") : "";
  const blocked = missing.length > 0 || slugInvalid;
  const setValue = (name: string, value: string) => setValues({ ...values, [name]: value });

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (inFlight.current || blocked) return;
    inFlight.current = true;
    setPending(true);
    setError(null);
    try {
      const run = await apiData(() =>
        projectsApi.createProjectRun(project.id, {
          workflow: workflow.slug,
          inputs: values,
          branch: branch.trim() || null,
          trigger: "web",
        }),
      );
      mutateRunListCaches(mutate);
      void mutate(
        (key) => Array.isArray(key) && key[0] === "projects" && key[1] === "runs" && key[2] === project.id,
      );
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
      <div className="fixed inset-0 flex items-start justify-center px-4 pt-[12vh]">
        <DialogPanel className="w-full max-w-lg rounded-lg border border-line-strong bg-panel shadow-2xl shadow-black/40">
          <form onSubmit={(event) => void submit(event)} className="px-5 py-4">
            <DialogTitle className="text-sm font-semibold text-fg">
              {launchTitle(workflow.slug)}
            </DialogTitle>
            <p className="mt-1 text-sm text-fg-3">
              {workflow.description ?? `Runs the ${workflow.slug} workflow`} on{" "}
              <span className="font-mono text-xs">{project.repository}</span>.
            </p>
            <div className="mt-4 space-y-4">
              {workflow.inputs.map((input) => {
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
                const isSlug = input.name === "slug";
                const hintId = `${id}-hint`;
                return (
                  <div key={input.name}>
                    <div className="flex items-baseline justify-between gap-2">
                      <label htmlFor={id} className="text-sm text-fg-2">
                        <Label required={input.required} optional={!input.required}>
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
                        onChange={(event) => setValue(input.name, event.target.value)}
                        className={`${INPUT_CLASS} mt-1.5 resize-y`}
                      />
                    ) : (
                      <input
                        id={id}
                        type="text"
                        value={value}
                        onChange={(event) => setValue(input.name, event.target.value)}
                        aria-invalid={isSlug && slugInvalid ? true : undefined}
                        aria-describedby={isSlug ? hintId : undefined}
                        spellCheck={isSlug ? false : undefined}
                        autoCapitalize={isSlug ? "none" : undefined}
                        className={`${INPUT_CLASS} mt-1.5${isSlug ? " font-mono" : ""}${
                          isSlug && slugInvalid ? " outline-coral/60 focus:outline-coral" : ""
                        }`}
                      />
                    )}
                    {isSlug ? (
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
              {workflow.pull_request?.enabled ? (
                <PullRequestNotice
                  settings={workflow.pull_request}
                  base={branch.trim() || project.default_branch}
                />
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
