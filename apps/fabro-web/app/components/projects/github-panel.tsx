import { useState } from "react";
import { ArrowPathIcon, ArrowTopRightOnSquareIcon } from "@heroicons/react/16/solid";
import type { Project, ProjectGithubIntegration } from "@qltysh/fabro-api-client";

import { Panel, Row } from "../settings-panel";
import { CheckLine, IntegrationRow } from "../integration-status";
import { COMPACT_SECONDARY_BUTTON_CLASS, CopyButton, INPUT_CLASS, Switch } from "../ui";
import { formatRelativeTime } from "../../lib/format";
import { githubGuide } from "../../lib/integration-guides";
import {
  deliveryModeHelp,
  deliveryModeLabel,
  githubChecks,
  githubSettings,
  triggerOutcomeLabel,
  triggerWorkflows,
  withGithub,
} from "../../lib/project-settings";
import { IntegrationGuide } from "./integration-guide";
import { ProjectRunAsRow } from "./run-as-row";
import { useSaveProject } from "./use-save-project";

/** GitHub on one project: access, delivery, and the trigger switches. */
export function GithubPanel({
  project,
  github,
  checking,
  onCheck,
}: {
  project: Project;
  github: ProjectGithubIntegration | undefined;
  checking: boolean;
  onCheck: () => void;
}) {
  const { save, saving } = useSaveProject(project);
  const settings = githubSettings(project);
  const checks = github ? githubChecks(github) : [];
  const ok = checks.length > 0 && checks.every((check) => check.ok);

  return (
    <Panel title="GitHub">
      <IntegrationRow
        slug="github"
        name="GitHub"
        help="Start workflows from issue and pull request comments and labels."
      >
        <span className="flex flex-wrap items-center gap-3">
          {github ? (
            <CheckLine ok={ok}>{ok ? "Ready" : "Needs attention"}</CheckLine>
          ) : (
            <span className="text-sm text-fg-muted">Checking…</span>
          )}
          <button
            type="button"
            onClick={onCheck}
            disabled={checking}
            className={COMPACT_SECONDARY_BUTTON_CLASS}
          >
            <ArrowPathIcon
              className={`size-3.5 ${checking ? "animate-spin [animation-duration:450ms]" : ""}`}
              aria-hidden="true"
            />
            Check
          </button>
        </span>
      </IntegrationRow>
      {github ? (
        <>
          <Row title="Access" help="What the GitHub App may do on this repository.">
            <ul className="space-y-1.5">
              {checks.map((check) => (
                <li key={check.text}>
                  <CheckLine ok={check.ok}>{check.text}</CheckLine>
                </li>
              ))}
            </ul>
            <div className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs">
              {github.install_url ? (
                <ExternalLink href={github.install_url}>
                  Install the App on {project.repository}
                </ExternalLink>
              ) : null}
              {github.app_settings_url &&
              (github.missing_permissions.length > 0 || github.missing_events.length > 0) ? (
                <ExternalLink href={github.app_settings_url}>Open the App's settings</ExternalLink>
              ) : null}
            </div>
            {github.missing_permissions.length > 0 ? (
              <p className="mt-2 text-xs/5 text-fg-3">
                After changing permissions, an organization owner must accept them on the
                installation before they apply.
              </p>
            ) : null}
          </Row>
          <Row title="Delivery" help={deliveryModeHelp(github.delivery_mode)}>
            <div className="space-y-1.5">
              <div className="text-sm text-fg-2">{deliveryModeLabel(github.delivery_mode)}</div>
              {github.webhook_url ? (
                <div className="flex items-center gap-1">
                  <code
                    className="min-w-0 truncate font-mono text-xs text-fg-3"
                    title={github.webhook_url}
                  >
                    {github.webhook_url}
                  </code>
                  <CopyButton value={github.webhook_url} label="Copy the webhook URL" />
                </div>
              ) : null}
              {github.delivery_mode !== "poll" && github.subscribed_events.length > 0 ? (
                <div className="font-mono text-xs text-fg-3">
                  events: {github.subscribed_events.join(", ")}
                </div>
              ) : null}
            </div>
          </Row>
          <Row title="Last delivery" help="The most recent GitHub event for this project.">
            {github.last_delivery ? (
              <div className="space-y-0.5">
                <div className="text-sm text-fg-2">
                  <span className="font-mono text-xs">{github.last_delivery.event}</span>{" "}
                  {triggerOutcomeLabel(github.last_delivery.outcome)}{" "}
                  <span className="text-fg-muted">
                    {formatRelativeTime(github.last_delivery.at)}
                  </span>
                </div>
                {github.last_delivery.detail ? (
                  <div className="truncate text-xs text-fg-3" title={github.last_delivery.detail}>
                    {github.last_delivery.detail}
                  </div>
                ) : null}
              </div>
            ) : (
              <span className="text-sm text-fg-muted">No events yet</span>
            )}
          </Row>
        </>
      ) : null}
      <Row
        title="Comment commands"
        help="Start a workflow by commenting /fabro <workflow> <request>."
      >
        <Switch
          checked={settings.comment_commands}
          disabled={saving}
          label="Comment commands"
          onChange={(comment_commands) =>
            void save(
              withGithub(project, { comment_commands }),
              comment_commands ? "Comment commands are on." : "Comment commands are off.",
            )
          }
        />
      </Row>
      <Row
        title="Label triggers"
        help="Start a workflow when an issue is labeled fabro:<workflow>."
      >
        <Switch
          checked={settings.label_triggers}
          disabled={saving}
          label="Label triggers"
          onChange={(label_triggers) =>
            void save(
              withGithub(project, { label_triggers }),
              label_triggers ? "Label triggers are on." : "Label triggers are off.",
            )
          }
        />
      </Row>
      <Row
        title="Active run limit"
        help="The most runs GitHub may have going at once. Further requests are refused with a reply."
      >
        <MaxActiveInput
          key={settings.max_active_triggered_runs}
          value={settings.max_active_triggered_runs}
          disabled={saving}
          onSave={(max_active_triggered_runs) =>
            void save(
              withGithub(project, { max_active_triggered_runs }),
              "Active run limit saved.",
            )
          }
        />
      </Row>
      <ProjectRunAsRow project={project} />
      <div className="px-4 py-3">
        <IntegrationGuide guide={githubGuide(triggerWorkflows(project))} />
      </div>
    </Panel>
  );
}

function MaxActiveInput({
  value,
  disabled,
  onSave,
}: {
  value: number;
  disabled: boolean;
  onSave: (value: number) => void;
}) {
  const [draft, setDraft] = useState(String(value));
  function commit() {
    const parsed = Number.parseInt(draft, 10);
    if (!Number.isFinite(parsed) || parsed < 1) {
      setDraft(String(value));
      return;
    }
    if (parsed !== value) onSave(parsed);
  }
  return (
    <input
      type="number"
      min={1}
      aria-label="Active run limit"
      value={draft}
      disabled={disabled}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.key === "Enter") commit();
      }}
      className={`${INPUT_CLASS} w-24 font-mono`}
    />
  );
}

export function ExternalLink({ href, children }: { href: string; children: React.ReactNode }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noreferrer"
      className="inline-flex items-center gap-1 text-mint hover:text-fg"
    >
      {children}
      <ArrowTopRightOnSquareIcon className="size-3" aria-hidden="true" />
    </a>
  );
}
