import { useState } from "react";
import { Link } from "react-router";
import { useSWRConfig } from "swr";
import { Menu, MenuButton, MenuItem, MenuItems } from "@headlessui/react";
import { PlusIcon } from "@heroicons/react/16/solid";
import { EllipsisVerticalIcon } from "@heroicons/react/20/solid";
import {
  RunAgentBackend,
  type AcpAgent,
  type AcpCredentialStatus,
  type RunAgentDefault,
} from "@qltysh/fabro-api-client";

import {
  Badge,
  Mono,
  Muted,
  Panel,
  PanelSkeleton,
  Row,
  AdminManagesNotice,
  SettingsPageIntro,
} from "../components/settings-panel";
import {
  ConfirmDialog,
  ErrorMessage,
  INPUT_CLASS,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";
import { AcpCredentialNotices } from "../components/acp-credential-notices";
import { useToast } from "../components/toast";
import { removeAcpAgentFromList } from "../lib/acp-agent-cache";
import { ApiError, acpAgentsApi, apiData } from "../lib/api-client";
import { useMayConfigureServer } from "../lib/flags";
import { formatAbsoluteTs, formatRelativeTime } from "../lib/format";
import { queryKeys } from "../lib/query-keys";
import { useAcpAgents, useRunAgentDefault, useUserAcpCredentials } from "../lib/queries";

const MENU_ITEM_CLASS =
  "flex w-full items-center gap-2 px-3 py-2 text-left text-sm text-fg-3 transition-colors data-focus:bg-overlay data-focus:text-fg data-focus:outline-hidden disabled:cursor-not-allowed disabled:opacity-60";

const MENU_ITEM_DANGER_CLASS =
  "flex w-full items-center gap-2 px-3 py-2 text-left text-sm text-coral transition-colors data-focus:bg-coral/10 data-focus:text-coral data-focus:outline-hidden disabled:cursor-not-allowed disabled:opacity-60";

const NEW_BUTTON_CLASS =
  "inline-flex items-center gap-1.5 rounded-md border border-line bg-panel/80 px-2.5 py-1 text-sm font-medium text-fg-3 transition-colors hover:border-line-strong hover:bg-panel hover:text-fg disabled:cursor-not-allowed disabled:opacity-60 disabled:hover:border-line disabled:hover:bg-panel/80 disabled:hover:text-fg-3";

const DESCRIPTION =
  "ACP agents are external coding agents, such as Claude Code or Antigravity, that Fabro starts inside a run's sandbox and drives over the Agent Client Protocol. Each agent has a launch command, environment variables, and a default model and reasoning effort.";

export function meta() {
  return [{ title: "ACP agents — Fabro" }];
}

export default function SettingsAcpAgents() {
  const agents = useAcpAgents();
  const runDefault = useRunAgentDefault();
  const defaultAgentId = runDefault.data?.acp_agent_id ?? null;

  return (
    <div className="space-y-6">
      <SettingsPageIntro description={DESCRIPTION} action={<NewAgentButton />} />
      <AdminManagesNotice what="ACP agents and the default agent for runs" />
      <AcpCredentialNotices />
      {runDefault.data && (agents.data || agents.error) ? (
        <RunAgentDefaultPanel
          key={runDefaultKey(runDefault.data)}
          current={runDefault.data}
          agents={agents.data?.data ?? []}
          onStored={(stored) => runDefault.mutate(stored, { revalidate: false })}
          onReset={() => runDefault.mutate()}
        />
      ) : runDefault.error ? (
        <Panel title="Default for runs">
          <div className="px-4 py-6 text-sm text-fg-2">
            Couldn&apos;t load the default run agent. Please try again.
          </div>
        </Panel>
      ) : (
        <PanelSkeleton />
      )}
      {agents.data ? (
        <AcpAgentsPanel agents={agents.data.data} defaultAgentId={defaultAgentId} />
      ) : agents.error ? (
        <Panel title="ACP agents">
          <div className="px-4 py-6 text-sm text-fg-2">
            Couldn&apos;t load ACP agents. Please try again.
          </div>
        </Panel>
      ) : (
        <PanelSkeleton />
      )}
    </div>
  );
}

function NewAgentButton() {
  const mayConfigure = useMayConfigureServer();
  if (!mayConfigure) return null;
  return (
    <Link to="/settings/acp-agents/new" className={NEW_BUTTON_CLASS}>
      <PlusIcon className="size-3.5" aria-hidden="true" />
      New agent
    </Link>
  );
}

// The panel's selects start from the server's value; a new server value (after
// a save, a reset, or a revalidation) remounts the panel instead of syncing.
function runDefaultKey(current: RunAgentDefault): string {
  return [
    current.source,
    current.backend,
    current.acp_agent_id ?? "",
    current.acp_command ?? "",
  ].join("|");
}

function RunAgentDefaultPanel({
  current,
  agents,
  onStored,
  onReset,
}: {
  current: RunAgentDefault;
  agents: AcpAgent[];
  onStored: (stored: RunAgentDefault) => unknown;
  onReset: () => unknown;
}) {
  const toast = useToast();
  const [backend, setBackend] = useState<RunAgentBackend>(current.backend);
  const [agentId, setAgentId] = useState(current.acp_agent_id ?? "");
  const [pending, setPending] = useState<"save" | "reset" | null>(null);
  const [error, setError] = useState<string | null>(null);

  const mayConfigure = useMayConfigureServer();
  const fromFile = current.source === "settings_file";
  const missingAgent = backend === RunAgentBackend.ACP && agentId === "";
  // When settings.toml already satisfies `backend = "acp"` with an inline
  // command (for example if its catalog entry was deleted), runs are not
  // broken; only saving a web override requires picking a catalog agent.
  const activeFromInlineCommand =
    fromFile && missingAgent && Boolean(current.acp_command);
  const unchanged = backend === current.backend && agentId === (current.acp_agent_id ?? "");
  // A value from settings.toml can be saved as is: that pins it on the server.
  const canSave = mayConfigure && pending === null && !missingAgent && (fromFile || !unchanged);
  // Keep a stored id selectable even if the catalog no longer lists it.
  const unknownAgentId = agentId !== "" && !agents.some((agent) => agent.id === agentId);

  async function save() {
    if (!canSave) return;
    setPending("save");
    setError(null);
    try {
      const stored = await apiData(() =>
        acpAgentsApi.updateRunAgentDefault({ backend, acp_agent_id: agentId || null }),
      );
      toast.push({ message: "Default run agent saved." });
      await onStored(stored);
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't save the default run agent. Please try again.",
      );
    } finally {
      setPending(null);
    }
  }

  async function reset() {
    if (pending !== null) return;
    setPending("reset");
    setError(null);
    try {
      await apiData(() => acpAgentsApi.resetRunAgentDefault());
      toast.push({ message: "Default run agent reset to the settings file." });
      await onReset();
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't reset the default run agent. Please try again.",
      );
    } finally {
      setPending(null);
    }
  }

  return (
    <Panel title="Default for runs">
      <Row
        title="Backend"
        help="How a run's LLM stages reach a model when the project and workflow name none. API calls model providers directly; ACP agent runs the agent chosen below inside the sandbox."
      >
        <select
          name="backend"
          aria-label="Default backend"
          value={backend}
          onChange={(e) =>
            setBackend(e.target.value === RunAgentBackend.ACP ? RunAgentBackend.ACP : RunAgentBackend.API)
          }
          disabled={!mayConfigure || pending !== null}
          className={INPUT_CLASS}
        >
          <option value={RunAgentBackend.API}>API</option>
          <option value={RunAgentBackend.ACP}>ACP agent</option>
        </select>
      </Row>
      <Row
        title="ACP agent"
        help="Required for the ACP agent backend. With the API backend, the agent chosen here is used only by workflow nodes that ask for ACP."
      >
        <div className="space-y-1">
          <select
            name="acp_agent_id"
            aria-label="Default ACP agent"
            value={agentId}
            onChange={(e) => setAgentId(e.target.value)}
            disabled={!mayConfigure || pending !== null}
            className={INPUT_CLASS}
          >
            <option value="">None</option>
            {unknownAgentId ? <option value={agentId}>{agentId}</option> : null}
            {agents.map((agent) => (
              <option key={agent.id} value={agent.id}>
                {agent.display_name} ({agent.id})
              </option>
            ))}
          </select>
          {activeFromInlineCommand ? (
            <p className="ml-0.5 text-xs/5 text-fg-3">
              Active via inline command in settings.toml.{" "}
              {agents.length === 0
                ? "Create an ACP agent below to manage it or save an override here."
                : "Choose an agent to save an override here."}
            </p>
          ) : missingAgent ? (
            <p className="ml-0.5 text-xs/5 text-amber">
              {agents.length === 0
                ? "Create an ACP agent below before choosing the ACP agent backend."
                : "Choose an agent to use the ACP agent backend."}
            </p>
          ) : null}
        </div>
      </Row>
      {fromFile && current.acp_command ? (
        <Row
          title="Agent command in settings.toml"
          help={
            current.acp_agent_id
              ? "Synced from settings.toml into the ACP agents catalog below. Saving here pins a server override; editing settings.toml updates it automatically."
              : "settings.toml names this agent command inline instead of a catalog agent. Saving a default here replaces it."
          }
        >
          <Mono title={current.acp_command}>{current.acp_command}</Mono>
        </Row>
      ) : null}
      <Row
        title="Source"
        help={
          fromFile
            ? "This value comes from settings.toml and built-in defaults. Saving here stores a server value that overrides the file."
            : "This value was saved here and overrides settings.toml. Reset to use the settings file again."
        }
      >
        {fromFile ? <Badge>settings.toml</Badge> : <Badge>saved here</Badge>}
      </Row>
      {error ? (
        <div className="px-4 py-3.5">
          <ErrorMessage message={error} />
        </div>
      ) : null}
      {mayConfigure ? (
      <div className="flex items-center justify-end gap-3 px-4 py-3.5">
        {fromFile ? null : (
          <button
            type="button"
            onClick={reset}
            disabled={pending !== null}
            className={SECONDARY_BUTTON_CLASS}
          >
            {pending === "reset" ? "Resetting…" : "Reset to settings file"}
          </button>
        )}
        <button type="button" onClick={save} disabled={!canSave} className={PRIMARY_BUTTON_CLASS}>
          {pending === "save" ? "Saving…" : "Save"}
        </button>
      </div>
      ) : null}
    </Panel>
  );
}

function AcpAgentsPanel({
  agents,
  defaultAgentId,
}: {
  agents: AcpAgent[];
  defaultAgentId: string | null;
}) {
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const [pendingDelete, setPendingDelete] = useState<AcpAgent | null>(null);
  const [deleting, setDeleting] = useState(false);
  const yourCredentials = useUserAcpCredentials();
  const yourStatus = (id: string) =>
    yourCredentials.data?.data.find((entry) => entry.agent_id === id)?.status;

  async function confirmDelete() {
    if (!pendingDelete) return;
    const target = pendingDelete;
    setDeleting(true);
    try {
      await apiData(() => acpAgentsApi.deleteAcpAgent(target.id, target.revision));
      await mutate(
        queryKeys.acpAgents.list(),
        (current) => removeAcpAgentFromList(current, target.id),
        { revalidate: false },
      );
      toast.push({ message: `ACP agent “${target.id}” deleted.` });
      setPendingDelete(null);
      void mutate(queryKeys.acpAgents.list());
    } catch (cause) {
      // 409 is either a revision mismatch or "this is the default run agent";
      // the API's detail says which, so show it and refresh both.
      if (cause instanceof ApiError && cause.status === 409) {
        await Promise.all([
          mutate(queryKeys.acpAgents.list()),
          mutate(queryKeys.acpAgents.runDefault()),
        ]);
        setPendingDelete(null);
      }
      toast.push({
        tone: "error",
        message:
          cause instanceof ApiError && cause.message
            ? cause.message
            : "Couldn't delete the ACP agent. Please try again.",
      });
    } finally {
      setDeleting(false);
    }
  }

  return (
    <>
      <Panel title="ACP agents">
        {agents.length === 0 ? (
          <div className="space-y-1 px-4 py-6 text-sm text-fg-muted">
            <p>No ACP agents defined yet.</p>
            <p className="max-w-[64ch] text-pretty">
              An ACP agent is an external coding agent, such as Claude Code (
              <span className="font-mono text-fg-3">claude-agent-acp</span>) or Antigravity (
              <span className="font-mono text-fg-3">agy acp</span>), that Fabro starts inside a
              run&apos;s sandbox. The command must exist in the sandbox image.
            </p>
          </div>
        ) : (
          agents.map((agent) => (
            <AcpAgentRow
              key={agent.id}
              agent={agent}
              isDefault={agent.id === defaultAgentId}
              yourStatus={yourStatus(agent.id)}
              disabled={deleting}
              onDelete={() => setPendingDelete(agent)}
            />
          ))
        )}
      </Panel>
      <ConfirmDialog
        open={pendingDelete !== null}
        title="Delete ACP agent"
        description={
          <>
            Delete <span className="font-mono text-fg-2">{pendingDelete?.id}</span>? Runs and
            workflow nodes that name this agent will fail until it is recreated.
          </>
        }
        confirmLabel="Delete"
        pendingLabel="Deleting…"
        pending={deleting}
        onConfirm={confirmDelete}
        onCancel={() => {
          if (!deleting) setPendingDelete(null);
        }}
      />
    </>
  );
}

function AcpAgentRow({
  agent,
  isDefault,
  yourStatus,
  disabled,
  onDelete,
}: {
  agent: AcpAgent;
  isDefault: boolean;
  /** Whether the agent can start for the reader; absent while loading. */
  yourStatus?: AcpCredentialStatus;
  disabled: boolean;
  onDelete: () => void;
}) {
  const command = agent.command.join(" ");
  return (
    <div className="grid grid-cols-[minmax(0,1.2fr)_minmax(0,1.5fr)_minmax(0,1fr)_auto] items-center gap-4 px-4 py-3.5">
      <div className="min-w-0">
        <div className="flex items-center gap-2">
          <span className="truncate text-sm text-fg" title={agent.display_name}>
            {agent.display_name}
          </span>
          {isDefault ? <Badge>default</Badge> : null}
        </div>
        <div className="mt-0.5 flex min-w-0 items-center gap-2 text-xs/5 text-fg-3">
          <span className="truncate font-mono" title={agent.id}>{agent.id}</span>
          {agent.description ? <span className="truncate">{agent.description}</span> : null}
        </div>
      </div>
      <div className="min-w-0">
        <div className="truncate font-mono text-xs text-fg-2" title={command}>
          {command}
        </div>
        <div className="mt-0.5 truncate text-xs/5 text-fg-3">
          Model{" "}
          {agent.model ? <span className="font-mono text-fg-2">{agent.model}</span> : <Muted>agent default</Muted>}
          {" · "}Effort{" "}
          {agent.reasoning_effort ? (
            <span className="font-mono text-fg-2">{agent.reasoning_effort}</span>
          ) : (
            <Muted>agent default</Muted>
          )}
        </div>
      </div>
      <div className="min-w-0 truncate text-xs/5 text-fg-3">
        {agent.detected ? (
          <span title={formatAbsoluteTs(agent.detected.detected_at)}>
            Options detected {formatRelativeTime(agent.detected.detected_at)}
          </span>
        ) : (
          <Muted>Options not detected</Muted>
        )}
        {yourStatus && agent.credentials === "per_user" ? (
          <div className="mt-0.5 truncate">
            Your credentials{" "}
            {yourStatus === "available" ? (
              <span className="text-fg-2">connected</span>
            ) : (
              <Link to="/profile/acp-credentials" className="text-teal-300 hover:underline">
                missing
              </Link>
            )}
          </div>
        ) : null}
      </div>
      <RowMenu agent={agent} disabled={disabled} onDelete={onDelete} />
    </div>
  );
}

function RowMenu({
  agent,
  disabled,
  onDelete,
}: {
  agent: AcpAgent;
  disabled: boolean;
  onDelete: () => void;
}) {
  const mayConfigure = useMayConfigureServer();
  if (!mayConfigure) return null;
  return (
    <Menu as="div" className="relative inline-block">
      <MenuButton
        type="button"
        disabled={disabled}
        aria-label={`Actions for ${agent.id}`}
        title="Actions"
        className="flex size-7 items-center justify-center rounded text-fg-muted transition-colors hover:bg-overlay hover:text-fg-3 disabled:cursor-not-allowed disabled:opacity-60"
      >
        <EllipsisVerticalIcon className="size-4" aria-hidden="true" />
      </MenuButton>
      <MenuItems
        transition
        anchor={{ to: "bottom end", gap: 4 }}
        className="z-30 w-36 origin-top-right rounded-md bg-panel py-1 outline-1 -outline-offset-1 outline-line-strong transition data-closed:scale-95 data-closed:opacity-0 data-enter:duration-100 data-enter:ease-out data-leave:duration-75 data-leave:ease-in"
      >
        <MenuItem>
          <Link
            to={`/settings/acp-agents/${encodeURIComponent(agent.id)}/edit`}
            className={MENU_ITEM_CLASS}
          >
            Edit
          </Link>
        </MenuItem>
        <hr className="my-1 h-px border-0 bg-line" />
        <MenuItem>
          <button
            type="button"
            onClick={onDelete}
            disabled={disabled}
            className={MENU_ITEM_DANGER_CLASS}
          >
            Delete
          </button>
        </MenuItem>
      </MenuItems>
    </Menu>
  );
}
