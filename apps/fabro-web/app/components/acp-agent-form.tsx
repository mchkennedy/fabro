import { useState, type ReactNode } from "react";
import { PlusIcon, XMarkIcon } from "@heroicons/react/16/solid";
import type {
  AcpAgent,
  AcpAgentOptionValue,
  AcpAgentOptions,
  AcpCredentialMode,
  CreateAcpAgentRequest,
  ReplaceAcpAgentRequest,
} from "@qltysh/fabro-api-client";

import { Label, Panel, Row } from "./settings-panel";
import { INPUT_CLASS } from "./ui";

/**
 * One environment variable row. A `stored` row names a variable the server
 * already holds: its value is never returned, so an empty `value` means "keep
 * the stored value" and a non-empty one overwrites it.
 */
export interface AcpAgentEnvEntry {
  key: string;
  value: string;
  stored: boolean;
}

export interface AcpAgentFormValues {
  id: string;
  displayName: string;
  description: string;
  command: string;
  env: AcpAgentEnvEntry[];
  /** Credential slot names, separated by spaces or commas. */
  credentialEnv: string;
  credentials: AcpCredentialMode;
  model: string;
  reasoningEffort: string;
  readOnlyMode: string;
}

const ACP_AGENT_ID_PATTERN = /^[a-z0-9][a-z0-9-]{0,62}$/;
const CUSTOM_OPTION = "__custom__";

export function defaultAcpAgentFormValues(): AcpAgentFormValues {
  return {
    id:              "",
    displayName:     "",
    description:     "",
    command:         "",
    env:             [],
    credentialEnv:   "",
    credentials:     "per_user",
    model:           "",
    reasoningEffort: "",
    readOnlyMode:    "",
  };
}

export function acpAgentToFormValues(agent: AcpAgent): AcpAgentFormValues {
  return {
    id:              agent.id,
    displayName:     agent.display_name,
    description:     agent.description ?? "",
    command:         commandToInput(agent.command),
    env:             agent.env_keys.map((key) => ({ key, value: "", stored: true })),
    credentialEnv:   (agent.credential_env ?? []).join(" "),
    credentials:     agent.credentials ?? "per_user",
    model:           agent.model ?? "",
    reasoningEffort: agent.reasoning_effort ?? "",
    readOnlyMode:    agent.read_only_mode ?? "",
  };
}

function commandToInput(command: string[]): string {
  return command.join(" ");
}

function commandFromInput(command: string): string[] {
  return command.trim().split(/\s+/).filter(Boolean);
}

export function createAcpAgentRequestFromForm(values: AcpAgentFormValues): CreateAcpAgentRequest {
  return {
    id:      values.id.trim(),
    ...settingsFromForm(values),
    command: commandFromInput(values.command),
    env:     envFromForm(values.env).env,
  };
}

export function replaceAcpAgentRequestFromForm(
  values: AcpAgentFormValues,
  agent: AcpAgent,
): ReplaceAcpAgentRequest {
  const { env, preserveEnvKeys } = envFromForm(values.env);
  return {
    ...settingsFromForm(values),
    // The input joins arguments with spaces. An untouched command goes back as
    // the saved argv so an argument that itself contains a space survives.
    command:
      values.command === commandToInput(agent.command)
        ? agent.command
        : commandFromInput(values.command),
    env,
    preserve_env_keys: preserveEnvKeys,
  };
}

export function credentialEnvFromInput(input: string): string[] {
  const names: string[] = [];
  for (const name of input.split(/[\s,]+/)) {
    if (name !== "" && !names.includes(name)) names.push(name);
  }
  return names;
}

function settingsFromForm(values: AcpAgentFormValues) {
  return {
    credential_env:   credentialEnvFromInput(values.credentialEnv),
    credentials:      values.credentials,
    display_name:     values.displayName.trim(),
    description:      values.description.trim() || null,
    model:            values.model.trim() || null,
    reasoning_effort: values.reasoningEffort.trim() || null,
    read_only_mode:   values.readOnlyMode.trim() || null,
  };
}

/**
 * Splits the rows into the values to write and the stored names to keep. A
 * stored row left blank is kept; any row with a value is written; a stored
 * name in neither list is removed by the server.
 */
export function envFromForm(entries: AcpAgentEnvEntry[]): {
  env: { [key: string]: string };
  preserveEnvKeys: string[];
} {
  const env: { [key: string]: string } = {};
  const kept: string[] = [];
  for (const entry of entries) {
    const key = entry.key.trim();
    if (key === "") continue;
    if (entry.stored && entry.value === "") {
      kept.push(key);
    } else {
      env[key] = entry.value;
    }
  }
  return { env, preserveEnvKeys: kept.filter((key) => !(key in env)) };
}

export function isAcpAgentFormValid(
  values: AcpAgentFormValues,
  { isEdit }: { isEdit: boolean },
): boolean {
  if (!isEdit && !ACP_AGENT_ID_PATTERN.test(values.id.trim())) return false;
  if (values.displayName.trim() === "") return false;
  if (values.command.trim() === "") return false;
  return true;
}

/**
 * True when the form's command or environment differs from the saved agent.
 * Detection starts the saved agent, so it is held back until these are saved.
 */
export function hasUnsavedLaunchChanges(values: AcpAgentFormValues, agent: AcpAgent): boolean {
  if (values.command !== commandToInput(agent.command)) return true;
  const stored = values.env.filter((entry) => entry.stored);
  if (stored.length !== agent.env_keys.length) return true;
  if (stored.some((entry) => entry.value !== "")) return true;
  return values.env.some(
    (entry) => !entry.stored && (entry.key.trim() !== "" || entry.value !== ""),
  );
}

interface AcpAgentFormFieldsProps {
  values: AcpAgentFormValues;
  onChange: (values: AcpAgentFormValues) => void;
  lockId?: boolean;
  /** What the agent last offered; null or absent leaves the defaults as text inputs. */
  detected?: AcpAgentOptions | null;
  /** Rendered between the command and the defaults: the detection panel. */
  detection?: ReactNode;
}

export function AcpAgentFormFields({
  values,
  onChange,
  lockId = false,
  detected = null,
  detection,
}: AcpAgentFormFieldsProps) {
  function patch(partial: Partial<AcpAgentFormValues>) {
    onChange({ ...values, ...partial });
  }

  const idValid = ACP_AGENT_ID_PATTERN.test(values.id.trim());

  return (
    <>
      <Panel title="General">
        <Row
          title={<Label required>ID</Label>}
          help="Lowercase identifier (letters, digits, hyphens). Run settings name this agent by id. Cannot be changed after creation."
        >
          {lockId ? (
            <div className="font-mono text-sm text-fg">{values.id}</div>
          ) : (
            <input
              type="text"
              name="id"
              aria-label="ACP agent ID"
              value={values.id}
              onChange={(e) => patch({ id: e.target.value })}
              placeholder="claude"
              autoComplete="off"
              spellCheck={false}
              className={`${INPUT_CLASS} font-mono`}
            />
          )}
        </Row>
        <Row title={<Label required>Display name</Label>} help="Human-readable name shown in this settings catalog.">
          <input
            type="text"
            name="display_name"
            aria-label="Display name"
            value={values.displayName}
            onChange={(e) => patch({ displayName: e.target.value })}
            placeholder="Claude"
            autoComplete="off"
            spellCheck={false}
            className={INPUT_CLASS}
          />
        </Row>
        <Row title={<Label optional>Description</Label>} help="Optional note to help operators recognize this agent.">
          <input
            type="text"
            name="description"
            aria-label="Description"
            value={values.description}
            onChange={(e) => patch({ description: e.target.value })}
            className={INPUT_CLASS}
          />
        </Row>
      </Panel>

      <Panel title="Command">
        <Row
          title={<Label required>Command</Label>}
          help="Program and arguments that start the agent over stdio inside the run's sandbox. The program must exist in the sandbox image."
        >
          <input
            type="text"
            name="command"
            aria-label="Command"
            value={values.command}
            onChange={(e) => patch({ command: e.target.value })}
            placeholder="claude-agent-acp"
            autoComplete="off"
            spellCheck={false}
            className={`${INPUT_CLASS} font-mono`}
          />
        </Row>
        <Row
          title="Environment variables"
          help={
            lockId
              ? "Variables set for the agent process, the same for every user. Stored values are write-only and are not shown: leave one blank to keep it, enter a value to overwrite it, or remove the row to delete it. An account credential goes in a credential slot, not here."
              : "Variables set for the agent process, the same for every user. Values are write-only once saved. An account credential goes in a credential slot, not here."
          }
        >
          <EnvEditor entries={values.env} onChange={(env) => patch({ env })} />
        </Row>
      </Panel>

      <Panel title="Credentials">
        <Row
          title="Account"
          help="Whether each user connects their own account for this agent, or the agent needs none (a local model behind ACP)."
        >
          <select
            name="credentials"
            aria-label="Account"
            value={values.credentials}
            onChange={(e) => patch({ credentials: e.target.value as AcpCredentialMode })}
            className={INPUT_CLASS}
          >
            <option value="per_user">Each user&apos;s own account</option>
            <option value="none">No account needed</option>
          </select>
        </Row>
        {values.credentials === "per_user" ? (
          <Row
            title="Credential slots"
            help="The environment variables that carry the account credential, such as CLAUDE_CODE_OAUTH_TOKEN. Each user stores their own values in Profile → ACP credentials, and a run uses the values of the user it acts for. Separate names with spaces."
          >
            <input
              type="text"
              name="credential_env"
              aria-label="Credential slots"
              value={values.credentialEnv}
              onChange={(e) => patch({ credentialEnv: e.target.value })}
              placeholder="CLAUDE_CODE_OAUTH_TOKEN"
              autoComplete="off"
              spellCheck={false}
              className={`${INPUT_CLASS} font-mono`}
            />
          </Row>
        ) : null}
      </Panel>

      {detection}

      <Panel title="Defaults">
        <OptionRow
          title="Default model"
          name="model"
          help={
            detected
              ? "The model the agent starts on. Agent default leaves the agent's own choice."
              : "The model the agent starts on, as a value the agent offers. Leave blank to use the agent's own default."
          }
          placeholder="opus"
          value={values.model}
          onChange={(model) => patch({ model })}
          options={detected?.models}
          current={detected?.current_model ?? null}
        />
        <OptionRow
          title="Default reasoning effort"
          name="reasoning_effort"
          help={
            detected
              ? "The reasoning effort the agent starts on. The listed values are those of the agent's starting model; other models may offer different ones."
              : "The reasoning effort the agent starts on, as a value the agent offers. Leave blank to use the agent's own default."
          }
          placeholder="high"
          value={values.reasoningEffort}
          onChange={(reasoningEffort) => patch({ reasoningEffort })}
          options={detected?.reasoning_efforts}
          current={detected?.current_reasoning_effort ?? null}
        />
        <OptionRow
          title="Read-only mode"
          name="read_only_mode"
          help="A session mode Ask Fabro selects before its first turn when the agent offers it, such as plan. Leave unset to keep the agent's own mode."
          placeholder="plan"
          value={values.readOnlyMode}
          onChange={(readOnlyMode) => patch({ readOnlyMode })}
          options={detected?.modes}
          current={null}
        />
      </Panel>

      {!lockId && values.id.trim() !== "" && !idValid ? (
        <p className="text-xs text-coral">
          ID must be lowercase letters, digits, or hyphens and start with a letter or digit.
        </p>
      ) : null}
    </>
  );
}

function EnvEditor({
  entries,
  onChange,
}: {
  entries: AcpAgentEnvEntry[];
  onChange: (entries: AcpAgentEnvEntry[]) => void;
}) {
  function update(index: number, partial: Partial<AcpAgentEnvEntry>) {
    onChange(entries.map((entry, i) => (i === index ? { ...entry, ...partial } : entry)));
  }

  return (
    <div className="space-y-2">
      {entries.map((entry, index) => (
        <div key={index} className="flex items-center gap-2">
          {entry.stored ? (
            <div
              className="block w-full min-w-0 truncate px-3.5 py-2.5 font-mono text-sm text-fg-2"
              title={entry.key}
            >
              {entry.key}
            </div>
          ) : (
            <input
              type="text"
              aria-label="Key"
              value={entry.key}
              onChange={(e) => update(index, { key: e.target.value })}
              placeholder="ANTHROPIC_BASE_URL"
              autoComplete="off"
              spellCheck={false}
              className={`${INPUT_CLASS} font-mono`}
            />
          )}
          <input
            type="text"
            aria-label={entry.stored ? `New value for ${entry.key}` : "Value"}
            value={entry.value}
            onChange={(e) => update(index, { value: e.target.value })}
            placeholder={entry.stored ? "Stored — leave blank to keep" : "Value"}
            autoComplete="off"
            spellCheck={false}
            className={`${INPUT_CLASS} font-mono`}
          />
          <button
            type="button"
            onClick={() => onChange(entries.filter((_, i) => i !== index))}
            aria-label={entry.stored ? `Remove ${entry.key}` : "Remove row"}
            title="Remove"
            className="flex size-9 shrink-0 items-center justify-center rounded-lg text-fg-muted transition-colors hover:bg-overlay hover:text-coral"
          >
            <XMarkIcon className="size-4" aria-hidden="true" />
          </button>
        </div>
      ))}
      <button
        type="button"
        onClick={() => onChange([...entries, { key: "", value: "", stored: false }])}
        className="inline-flex items-center gap-1.5 rounded-md border border-line bg-panel/80 px-2.5 py-1 text-xs font-medium text-fg-3 transition-colors hover:border-line-strong hover:bg-panel hover:text-fg"
      >
        <PlusIcon className="size-3.5" aria-hidden="true" />
        Add variable
      </button>
    </div>
  );
}

/**
 * One default (model, effort or mode). With values the agent offered it is a
 * picker with an "Agent default" choice and a "Custom value…" escape hatch;
 * without them it is a text input. A saved value that is not among the offered
 * ones opens as a custom value, so it is never dropped.
 */
function OptionRow({
  title,
  name,
  help,
  placeholder,
  value,
  onChange,
  options,
  current,
}: {
  title: string;
  name: string;
  help: string;
  placeholder: string;
  value: string;
  onChange: (value: string) => void;
  options: AcpAgentOptionValue[] | undefined;
  current: string | null;
}) {
  const [customChosen, setCustomChosen] = useState(false);

  if (!options || options.length === 0) {
    return (
      <Row
        title={<Label optional>{title}</Label>}
        help={options ? `${help} The agent offered no values for this when its options were detected.` : help}
      >
        <input
          type="text"
          name={name}
          aria-label={title}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder={placeholder}
          autoComplete="off"
          spellCheck={false}
          className={`${INPUT_CLASS} font-mono`}
        />
      </Row>
    );
  }

  const selected = options.find((option) => option.value === value);
  const isCustom = customChosen || (value !== "" && !selected);
  const { ungrouped, groups } = groupOptions(options);

  function optionLabel(option: AcpAgentOptionValue): string {
    return option.value === current ? `${option.name} (agent's current)` : option.name;
  }

  return (
    <Row title={<Label optional>{title}</Label>} help={help}>
      <div className="space-y-2">
        <select
          name={name}
          aria-label={title}
          value={isCustom ? CUSTOM_OPTION : value}
          onChange={(e) => {
            if (e.target.value === CUSTOM_OPTION) {
              setCustomChosen(true);
              return;
            }
            setCustomChosen(false);
            onChange(e.target.value);
          }}
          className={INPUT_CLASS}
        >
          <option value="">Agent default</option>
          {ungrouped.map((option) => (
            <option key={option.value} value={option.value}>
              {optionLabel(option)}
            </option>
          ))}
          {groups.map((group) => (
            <optgroup key={group.label} label={group.label}>
              {group.options.map((option) => (
                <option key={option.value} value={option.value}>
                  {optionLabel(option)}
                </option>
              ))}
            </optgroup>
          ))}
          <option value={CUSTOM_OPTION}>Custom value…</option>
        </select>
        {isCustom ? (
          <input
            type="text"
            aria-label={`${title} custom value`}
            value={value}
            onChange={(e) => onChange(e.target.value)}
            placeholder={placeholder}
            autoComplete="off"
            spellCheck={false}
            className={`${INPUT_CLASS} font-mono`}
          />
        ) : null}
        {isCustom && value !== "" && !selected ? (
          <p className="ml-0.5 text-xs/5 text-fg-3">
            The agent did not offer this value when its options were detected. It is saved as entered.
          </p>
        ) : !isCustom && selected?.description ? (
          <p className="ml-0.5 text-xs/5 text-fg-3">{selected.description}</p>
        ) : null}
      </div>
    </Row>
  );
}

function groupOptions(options: AcpAgentOptionValue[]): {
  ungrouped: AcpAgentOptionValue[];
  groups: { label: string; options: AcpAgentOptionValue[] }[];
} {
  const ungrouped: AcpAgentOptionValue[] = [];
  const groups: { label: string; options: AcpAgentOptionValue[] }[] = [];
  for (const option of options) {
    if (!option.group) {
      ungrouped.push(option);
      continue;
    }
    const group = groups.find((candidate) => candidate.label === option.group);
    if (group) {
      group.options.push(option);
    } else {
      groups.push({ label: option.group, options: [option] });
    }
  }
  return { ungrouped, groups };
}
