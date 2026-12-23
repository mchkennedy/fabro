import { useState } from "react";
import { Link, useSearchParams } from "react-router";
import { useSWRConfig } from "swr";
import type { SlackLink } from "@qltysh/fabro-api-client";

import { ApiError, apiData, usersApi } from "../lib/api-client";
import { useAuthMe } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";
import { Panel } from "../components/settings-panel";
import { ErrorMessage, PRIMARY_BUTTON_CLASS } from "../components/ui";

export function meta() {
  return [{ title: "Link Slack — Fabro" }];
}

/**
 * Where the one-time link `@fabro link` sends a Slack user: confirming it
 * while signed in links that Slack user to the signed-in Fabro user.
 */
export default function SlackLinkConfirm() {
  const [params] = useSearchParams();
  const token = params.get("token") ?? "";
  const { data: auth } = useAuthMe();
  const { mutate } = useSWRConfig();
  const [pending, setPending] = useState(false);
  const [linked, setLinked] = useState<SlackLink | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function confirm() {
    setPending(true);
    setError(null);
    try {
      const link = await apiData(() => usersApi.confirmUserSlackLink({ token }));
      setLinked(link);
      await mutate(queryKeys.user.slackLinks());
    } catch (cause) {
      setError(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't link your Slack user. Please try again.",
      );
    } finally {
      setPending(false);
    }
  }

  return (
    <div className="mx-auto max-w-xl space-y-6 py-8">
      <Panel title="Link Slack">
        <div className="space-y-4 px-4 py-4 text-sm text-fg-2">
          {linked ? (
            <p>
              Slack user{" "}
              <span className="font-mono">{linked.slack_user_name ?? linked.slack_user_id}</span>
              {" "}is linked to you. Runs it starts from Slack act for you and use your{" "}
              <Link to="/profile/acp-credentials" className="text-teal-500 hover:text-teal-300">
                ACP credentials
              </Link>
              .
            </p>
          ) : !token ? (
            <p>This link has no token. Write `@fabro link` in Slack for a new one.</p>
          ) : (
            <>
              <p>
                Link the Slack user who asked for this link to{" "}
                <span className="font-mono">{auth?.user.login ?? "you"}</span>? Runs it
                starts from Slack will act for you and use your ACP credentials.
              </p>
              {error ? <ErrorMessage message={error} /> : null}
              <button
                type="button"
                className={PRIMARY_BUTTON_CLASS}
                disabled={pending || !auth}
                onClick={() => void confirm()}
              >
                {pending ? "Linking…" : "Link"}
              </button>
            </>
          )}
        </div>
      </Panel>
    </div>
  );
}
