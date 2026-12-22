import { useState, type ReactNode } from "react";
import { Link } from "react-router";
import type {
  Project,
  ProjectSlackIntegration,
  SlackChannel,
} from "@qltysh/fabro-api-client";

import { Panel, Row } from "../settings-panel";
import {
  CheckLine,
  IntegrationRow,
  RuntimeStatusLabel,
  statusLabel,
} from "../integration-status";
import { useToast } from "../toast";
import { COMPACT_SECONDARY_BUTTON_CLASS, INPUT_CLASS, Switch } from "../ui";
import { ApiError, apiData, projectsApi } from "../../lib/api-client";
import { slackGuide } from "../../lib/integration-guides";
import {
  NOTIFY_EVENTS,
  slackSettings,
  toggleNotify,
  triggerWorkflows,
  withSlack,
} from "../../lib/project-settings";
import { useSlackChannels } from "../../lib/queries";
import { IntegrationGuide } from "./integration-guide";
import { useSaveProject } from "./use-save-project";

function isReleaseEvent(event: string): boolean {
  return event.startsWith("release.");
}

/** Whether the Slack workspace is set up enough to list channels. */
export function slackWorkspaceReady(slack: ProjectSlackIntegration | undefined): boolean {
  return (
    slack?.status === "connected" ||
    slack?.status === "connecting" ||
    slack?.status === "configured"
  );
}

/** Slack on one project: its channel, who may start runs, and notifications. */
export function SlackPanel({
  project,
  slack,
  onChanged,
  workspaceForm,
}: {
  project: Project;
  slack: ProjectSlackIntegration | undefined;
  onChanged: () => void;
  /** Shown in place of the link to Settings when no workspace is connected. */
  workspaceForm?: ReactNode;
}) {
  const { save, saving } = useSaveProject(project);
  const settings = slackSettings(project);
  const ready = slackWorkspaceReady(slack);
  const channels = useSlackChannels(ready);

  return (
    <Panel title="Slack">
      <IntegrationRow
        slug="slack"
        name="Slack"
        help="Ask about runs, start workflows and answer questions from a channel."
      >
        {slack ? (
          <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-1 text-sm">
            <RuntimeStatusLabel status={slack.status}>{statusLabel(slack.status)}</RuntimeStatusLabel>
            {slack.team ? <span className="font-mono text-xs text-fg-3">{slack.team}</span> : null}
          </span>
        ) : (
          <span className="text-sm text-fg-muted">Checking…</span>
        )}
      </IntegrationRow>
      {slack && !ready && workspaceForm ? workspaceForm : null}
      {slack && !ready && !workspaceForm ? (
        <div className="px-4 py-3.5 text-sm text-fg-3">
          Connect a Slack workspace first, in{" "}
          <Link to="/settings/integrations" className="text-mint hover:text-fg">
            Settings → Integrations
          </Link>
          . Then come back to pick this project's channel.
        </div>
      ) : null}
      {ready ? (
        <>
          <Row
            title="Channel"
            help="Fabro posts this project's updates here, and answers mentions here."
          >
            <div className="space-y-2">
              <ChannelSelect
                value={settings.channel_id ?? ""}
                currentName={settings.channel_name ?? null}
                channels={channels.data?.data}
                loading={channels.isLoading}
                failed={Boolean(channels.error)}
                disabled={saving}
                onChange={(channel) =>
                  void save(
                    withSlack(project, {
                      channel_id: channel?.id ?? null,
                      channel_name: channel?.name ?? null,
                    }),
                    channel ? `Bound to #${channel.name}.` : "Channel removed.",
                  )
                }
              />
              {slack?.channel_reachable === false ? (
                <CheckLine ok={false}>
                  The bot is not in this channel. Invite it with /invite @Fabro.
                </CheckLine>
              ) : null}
              <p className="text-xs/5 text-fg-3">
                Only channels the bot belongs to are listed. Invite it with{" "}
                <span className="font-mono">/invite @Fabro</span>, then{" "}
                <button
                  type="button"
                  onClick={() => void channels.mutate()}
                  className="text-mint hover:text-fg"
                >
                  refresh the list
                </button>
                .
              </p>
              {settings.channel_id ? (
                <TestMessageButton project={project} onSent={onChanged} />
              ) : null}
            </div>
          </Row>
          <Row
            title="Start workflows"
            help="Let channel members start the workflows this project allows."
          >
            <Switch
              checked={settings.allow_start}
              disabled={saving}
              label="Start workflows from Slack"
              onChange={(allow_start) =>
                void save(
                  withSlack(project, { allow_start }),
                  allow_start ? "Slack may start workflows." : "Slack may no longer start workflows.",
                )
              }
            />
          </Row>
          <Row
            title="Notifications"
            help="Run and release events posted to the channel. Release messages are off until you turn them on. A run started from Slack always updates its own thread."
          >
            <div className="space-y-4">
              {[
                { title: "Runs", events: NOTIFY_EVENTS.filter(({ event }) => !isReleaseEvent(event)) },
                { title: "Releases", events: NOTIFY_EVENTS.filter(({ event }) => isReleaseEvent(event)) },
              ].map(({ title, events }) => (
                <div key={title}>
                  <h3 className="mb-2 text-xs text-fg-muted">{title}</h3>
                  <ul className="space-y-2">
                    {events.map(({ event, label }) => (
                      <li key={event} className="flex items-center gap-3">
                        <Switch
                          checked={settings.notify.includes(event)}
                          disabled={saving}
                          label={label}
                          onChange={(on) =>
                            void save(
                              withSlack(project, {
                                notify: toggleNotify(settings.notify, event, on),
                              }),
                              "Notifications saved.",
                            )
                          }
                        />
                        <span className="text-sm text-fg-2">{label}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              ))}
            </div>
          </Row>
        </>
      ) : null}
      <div className="px-4 py-3">
        <IntegrationGuide guide={slackGuide(triggerWorkflows(project), settings.allow_start)} />
      </div>
    </Panel>
  );
}

function ChannelSelect({
  value,
  currentName,
  channels,
  loading,
  failed,
  disabled,
  onChange,
}: {
  value: string;
  currentName: string | null;
  channels: SlackChannel[] | undefined;
  loading: boolean;
  failed: boolean;
  disabled: boolean;
  onChange: (channel: SlackChannel | null) => void;
}) {
  const listed = channels ?? [];
  const missing = value !== "" && !listed.some((channel) => channel.id === value);
  return (
    <select
      aria-label="Slack channel"
      value={value}
      disabled={disabled || loading}
      onChange={(event) => {
        const id = event.target.value;
        onChange(listed.find((channel) => channel.id === id) ?? null);
      }}
      className={`${INPUT_CLASS} font-mono`}
    >
      <option value="">
        {loading ? "Loading channels…" : failed ? "Couldn't list channels" : "No channel"}
      </option>
      {missing ? (
        <option value={value}>
          #{currentName ?? value}
          {channels ? " (bot not a member)" : ""}
        </option>
      ) : null}
      {listed.map((channel) => (
        <option key={channel.id} value={channel.id}>
          #{channel.name}
          {channel.is_private ? " (private)" : ""}
        </option>
      ))}
    </select>
  );
}

function TestMessageButton({ project, onSent }: { project: Project; onSent: () => void }) {
  const toast = useToast();
  const [sending, setSending] = useState(false);
  async function send() {
    setSending(true);
    try {
      await apiData(() => projectsApi.testProjectSlackChannel(project.id));
      toast.push({ message: "Test message sent." });
      onSent();
    } catch (cause) {
      toast.push({
        tone: "error",
        message:
          cause instanceof ApiError && cause.message
            ? cause.message
            : "Couldn't send the test message.",
      });
    } finally {
      setSending(false);
    }
  }
  return (
    <button
      type="button"
      onClick={() => void send()}
      disabled={sending}
      className={COMPACT_SECONDARY_BUTTON_CLASS}
    >
      {sending ? "Sending…" : "Send a test message"}
    </button>
  );
}
