import { useState } from "react";
import { Link, useNavigate } from "react-router";
import { useSWRConfig } from "swr";
import { ChevronRightIcon } from "@heroicons/react/20/solid";

import {
  AcpAgentFormFields,
  createAcpAgentRequestFromForm,
  defaultAcpAgentFormValues,
  isAcpAgentFormValid,
  type AcpAgentFormValues,
} from "../components/acp-agent-form";
import { Muted, Panel, Row } from "../components/settings-panel";
import {
  ErrorMessage,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../components/ui";
import { useToast } from "../components/toast";
import { upsertAcpAgentInList } from "../lib/acp-agent-cache";
import { ApiError, acpAgentsApi, apiData } from "../lib/api-client";
import { queryKeys } from "../lib/query-keys";

export function meta() {
  return [{ title: "New ACP agent — Fabro" }];
}

export default function SettingsAcpAgentsNew() {
  return (
    <div className="space-y-6">
      <PageHeader />
      <CreateAcpAgentForm />
    </div>
  );
}

function PageHeader() {
  return (
    <nav className="flex items-center gap-1 text-sm text-fg-muted">
      <Link to="/settings/acp-agents" className="text-fg-3 hover:text-fg">
        ACP agents
      </Link>
      <ChevronRightIcon className="size-3" aria-hidden="true" />
      <span>New ACP agent</span>
    </nav>
  );
}

function CreateAcpAgentForm() {
  const navigate = useNavigate();
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const [values, setValues] = useState<AcpAgentFormValues>(defaultAcpAgentFormValues);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const canSubmit = isAcpAgentFormValid(values, { isEdit: false }) && !submitting;

  async function onSubmit(event: React.FormEvent) {
    event.preventDefault();
    if (!canSubmit) return;
    setSubmitting(true);
    setError(null);
    try {
      const created = await apiData(() =>
        acpAgentsApi.createAcpAgent(createAcpAgentRequestFromForm(values)),
      );
      await Promise.all([
        mutate(
          queryKeys.acpAgents.list(),
          (current) => upsertAcpAgentInList(current, created),
          { revalidate: false },
        ),
        mutate(queryKeys.acpAgents.detail(created.id), created, { revalidate: false }),
      ]);
      toast.push({ message: `ACP agent “${created.id}” created.` });
      // Land on the edit page: detecting the agent's models is the next step.
      navigate(`/settings/acp-agents/${encodeURIComponent(created.id)}/edit`);
      void mutate(queryKeys.acpAgents.list());
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't create the ACP agent. Please try again.",
      );
      setSubmitting(false);
    }
  }

  return (
    <form onSubmit={onSubmit} className="space-y-6">
      <AcpAgentFormFields
        values={values}
        onChange={setValues}
        detection={
          <Panel title="Detect options">
            <Row
              title="Detect models"
              help="Detection starts the saved agent in a short-lived sandbox and reads the models, reasoning efforts and session modes it offers, so the defaults below become pickers."
            >
              <Muted>Available after you create the agent.</Muted>
            </Row>
          </Panel>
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
          {submitting ? "Creating…" : "Create ACP agent"}
        </button>
      </div>
    </form>
  );
}
