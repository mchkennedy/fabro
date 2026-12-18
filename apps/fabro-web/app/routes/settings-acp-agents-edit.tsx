import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { useSWRConfig } from "swr";
import { ChevronRightIcon } from "@heroicons/react/20/solid";
import type { AcpAgent } from "@qltysh/fabro-api-client";

import { AcpAgentDetectPanel } from "../components/acp-agent-detect-panel";
import {
  AcpAgentFormFields,
  acpAgentToFormValues,
  hasUnsavedLaunchChanges,
  isAcpAgentFormValid,
  replaceAcpAgentRequestFromForm,
  type AcpAgentFormValues,
} from "../components/acp-agent-form";
import { Panel, PanelSkeleton } from "../components/settings-panel";
import {
  ErrorMessage,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";
import { useToast } from "../components/toast";
import { upsertAcpAgentInList } from "../lib/acp-agent-cache";
import { ApiError, acpAgentsApi, apiData } from "../lib/api-client";
import { queryKeys } from "../lib/query-keys";
import { useAcpAgent } from "../lib/queries";

export function meta() {
  return [{ title: "Edit ACP agent — Fabro" }];
}

export default function SettingsAcpAgentsEdit() {
  const { id } = useParams<{ id: string }>();
  const query = useAcpAgent(id);

  return (
    <div className="space-y-6">
      <PageHeader id={id ?? ""} />
      {query.data ? (
        // Keyed by revision: a saved change resets the form, while detection
        // (which leaves the revision alone) keeps unsaved edits in place.
        <EditAcpAgentForm key={query.data.revision} agent={query.data} />
      ) : query.error || query.data === null ? (
        <Panel title="ACP agent">
          <div className="px-4 py-6 text-sm text-fg-2">
            Couldn&apos;t load this ACP agent. It may have been deleted.
          </div>
        </Panel>
      ) : (
        <PanelSkeleton />
      )}
    </div>
  );
}

function PageHeader({ id }: { id: string }) {
  return (
    <nav className="flex items-center gap-1 text-sm text-fg-muted">
      <Link to="/settings/acp-agents" className="text-fg-3 hover:text-fg">
        ACP agents
      </Link>
      <ChevronRightIcon className="size-3" aria-hidden="true" />
      <span className="font-mono text-fg-2">{id}</span>
    </nav>
  );
}

function EditAcpAgentForm({ agent }: { agent: AcpAgent }) {
  const navigate = useNavigate();
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const [values, setValues] = useState<AcpAgentFormValues>(() => acpAgentToFormValues(agent));
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const canSubmit = isAcpAgentFormValid(values, { isEdit: true }) && !submitting;

  async function onSubmit(event: React.FormEvent) {
    event.preventDefault();
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    try {
      const updated = await apiData(() =>
        acpAgentsApi.replaceAcpAgent(
          agent.id,
          agent.revision,
          replaceAcpAgentRequestFromForm(values, agent),
        ),
      );
      await Promise.all([
        mutate(
          queryKeys.acpAgents.list(),
          (current) => upsertAcpAgentInList(current, updated),
          { revalidate: false },
        ),
        mutate(queryKeys.acpAgents.detail(agent.id), updated, { revalidate: false }),
      ]);
      toast.push({ message: `ACP agent “${agent.id}” updated.` });
      navigate("/settings/acp-agents");
      void mutate(queryKeys.acpAgents.list());
      void mutate(queryKeys.acpAgents.detail(agent.id));
    } catch (cause) {
      setError(staleAwareMessage(cause));
      setSubmitting(false);
    }
  }

  return (
    <form onSubmit={onSubmit} className="space-y-6">
      <AcpAgentFormFields
        values={values}
        onChange={setValues}
        lockId
        detected={agent.detected}
        detection={
          <AcpAgentDetectPanel
            agent={agent}
            unsavedLaunchChanges={hasUnsavedLaunchChanges(values, agent)}
          />
        }
      />

      {error ? <ErrorMessage message={error} /> : null}

      <div className="flex items-center justify-end gap-3 pt-2">
        <button
          type="button"
          onClick={() => navigate("/settings/acp-agents")}
          disabled={submitting}
          className={SECONDARY_BUTTON_CLASS}
        >
          Cancel
        </button>
        <button type="submit" disabled={!canSubmit} className={PRIMARY_BUTTON_CLASS}>
          {submitting ? "Saving…" : "Save changes"}
        </button>
      </div>
    </form>
  );
}

function staleAwareMessage(cause: unknown): string {
  if (cause instanceof ApiError && cause.status === 409) {
    return "This ACP agent changed since you opened it. Reload the page to get the latest version, then reapply your edits.";
  }
  if (cause instanceof ApiError && cause.message) {
    return cause.message;
  }
  return "Couldn't update the ACP agent. Please try again.";
}
