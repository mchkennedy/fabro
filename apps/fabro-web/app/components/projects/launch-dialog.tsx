import { useRef, useState, type FormEvent } from "react";
import { useNavigate } from "react-router";
import { useSWRConfig } from "swr";
import { Dialog, DialogPanel, DialogTitle } from "@headlessui/react";
import type { Project, ProjectWorkflow } from "@qltysh/fabro-api-client";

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
    Object.fromEntries(workflow.inputs.map((input) => [input.name, defaultText(input.default)])),
  );
  const [branch, setBranch] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const missing = workflow.inputs.filter(
    (input) => input.required && !values[input.name]?.trim(),
  );

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (inFlight.current || missing.length > 0) return;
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
                const long = LONG_INPUTS.has(input.name);
                return (
                  <div key={input.name}>
                    <label htmlFor={id} className="text-sm text-fg-2">
                      <Label required={input.required} optional={!input.required}>
                        <span className="font-mono text-xs">{input.name}</span>
                      </Label>
                    </label>
                    {long ? (
                      <textarea
                        id={id}
                        rows={4}
                        value={values[input.name] ?? ""}
                        onChange={(event) =>
                          setValues({ ...values, [input.name]: event.target.value })
                        }
                        className={`${INPUT_CLASS} mt-1.5 resize-y`}
                      />
                    ) : (
                      <input
                        id={id}
                        type="text"
                        value={values[input.name] ?? ""}
                        onChange={(event) =>
                          setValues({ ...values, [input.name]: event.target.value })
                        }
                        className={`${INPUT_CLASS} mt-1.5`}
                      />
                    )}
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
                disabled={pending || missing.length > 0}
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
