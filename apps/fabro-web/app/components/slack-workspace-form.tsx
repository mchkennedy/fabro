// Connect Fabro to a Slack workspace: the app manifest link, where to find
// the two tokens, and the default channel. Tokens are write-only: a blank
// field keeps the stored token.

import { useState } from "react";
import { useSWRConfig } from "swr";
import type { SystemIntegrationStatus } from "@qltysh/fabro-api-client";

import { Field } from "./wizard/field";
import { useToast } from "./toast";
import { ErrorMessage, INPUT_CLASS, PRIMARY_BUTTON_CLASS, Switch } from "./ui";
import { ExternalLink } from "./projects/github-panel";
import { ApiError, apiData, systemApi } from "../lib/api-client";
import { SLACK_TOKEN_HELP } from "../lib/integration-guides";
import { useSlackAppManifest } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";

export function SlackWorkspaceForm({
  status,
  onSaved,
}: {
  status: SystemIntegrationStatus;
  onSaved?: (status: SystemIntegrationStatus) => void;
}) {
  const manifest = useSlackAppManifest();
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const stored = !status.missing_credentials.length && status.status !== "disabled";
  // Opening the form on a disabled workspace is a request to connect it.
  const [enabled, setEnabled] = useState(status.enabled || status.status === "disabled");
  const [botToken, setBotToken] = useState("");
  const [appToken, setAppToken] = useState("");
  const [channel, setChannel] = useState(status.metadata?.default_channel ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(event: React.FormEvent) {
    event.preventDefault();
    setSaving(true);
    setError(null);
    try {
      const saved = await apiData(() =>
        systemApi.updateSlackIntegration({
          enabled,
          bot_token: botToken.trim() || undefined,
          app_token: appToken.trim() || undefined,
          default_channel_id: channel.trim() || null,
        }),
      );
      setBotToken("");
      setAppToken("");
      void mutate(queryKeys.system.integrations());
      void mutate(queryKeys.system.slackChannels());
      toast.push({ message: enabled ? "Slack saved; connecting." : "Slack turned off." });
      onSaved?.(saved);
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't save the Slack settings. Please try again.",
      );
    } finally {
      setSaving(false);
    }
  }

  return (
    <form onSubmit={submit} className="space-y-4 px-4 py-4">
      <div className="space-y-2 text-xs/5 text-fg-3">
        <p className="text-sm text-fg-2">Connect a workspace</p>
        <ol className="list-decimal space-y-1 pl-4">
          <li>
            {manifest.data ? (
              <ExternalLink href={manifest.data.create_url}>Create the Slack app</ExternalLink>
            ) : (
              "Create the Slack app"
            )}{" "}
            from Fabro's manifest.
          </li>
          {SLACK_TOKEN_HELP.slice(1).map((line) => (
            <li key={line}>{line}</li>
          ))}
          <li>Paste both tokens below and save.</li>
        </ol>
      </div>
      <div className="flex items-center gap-3">
        <Switch checked={enabled} onChange={setEnabled} label="Enable Slack" />
        <span className="text-sm text-fg-2">Enabled</span>
      </div>
      <Field label="Bot token" hint={stored ? "Leave blank to keep the stored token" : "xoxb-…"}>
        <input
          type="password"
          autoComplete="off"
          aria-label="Slack bot token"
          value={botToken}
          onChange={(event) => setBotToken(event.target.value)}
          placeholder={stored ? "••••••••" : "xoxb-…"}
          className={`${INPUT_CLASS} font-mono`}
        />
      </Field>
      <Field
        label="App-level token"
        hint={stored ? "Leave blank to keep the stored token" : "xapp-…, with connections:write"}
      >
        <input
          type="password"
          autoComplete="off"
          aria-label="Slack app-level token"
          value={appToken}
          onChange={(event) => setAppToken(event.target.value)}
          placeholder={stored ? "••••••••" : "xapp-…"}
          className={`${INPUT_CLASS} font-mono`}
        />
      </Field>
      <Field label="Default channel" hint="Optional. A channel id such as C0123ABCD">
        <input
          type="text"
          aria-label="Default Slack channel"
          value={channel}
          onChange={(event) => setChannel(event.target.value)}
          spellCheck={false}
          className={`${INPUT_CLASS} font-mono`}
        />
      </Field>
      {error ? <ErrorMessage message={error} /> : null}
      <div className="flex justify-end">
        <button type="submit" disabled={saving} className={PRIMARY_BUTTON_CLASS}>
          {saving ? "Saving…" : "Save"}
        </button>
      </div>
    </form>
  );
}
