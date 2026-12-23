import { useState } from "react";
import { useSWRConfig } from "swr";

import { ApiError, apiData, usersApi } from "../lib/api-client";
import { formatAbsoluteTs, formatRelativeTime } from "../lib/format";
import { useUserSlackLinks } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";
import { Muted, Panel, Row } from "./settings-panel";
import { COMPACT_SECONDARY_BUTTON_CLASS } from "./ui";

/**
 * The Slack users linked to the viewer, and how to link one: runs started
 * from Slack by a linked user act for them and use their ACP credentials.
 */
export function SlackLinkPanel() {
  const { mutate } = useSWRConfig();
  const { data, error } = useUserSlackLinks();
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const links = data?.data ?? [];

  async function unlink() {
    setPending(true);
    setFailure(null);
    try {
      await apiData(() => usersApi.deleteUserSlackLinks());
      await mutate(queryKeys.user.slackLinks());
    } catch (cause) {
      setFailure(
        cause instanceof ApiError && cause.message
          ? cause.message
          : "Couldn't remove the link. Please try again.",
      );
    } finally {
      setPending(false);
    }
  }

  return (
    <Panel title="Slack">
      <Row
        title="Linked Slack users"
        help="Runs a linked Slack user starts with @fabro act for you and use your ACP credentials. To link, write `@fabro link` in a channel Fabro is in and open the link it sends you."
      >
        {error ? (
          <Muted>Couldn&apos;t load your Slack links.</Muted>
        ) : links.length === 0 ? (
          <Muted>None</Muted>
        ) : (
          <span className="flex flex-wrap items-center gap-3 text-sm">
            {links.map((link) => (
              <span key={`${link.team_id}:${link.slack_user_id}`} title={formatAbsoluteTs(link.linked_at)}>
                <span className="font-mono">{link.slack_user_name ?? link.slack_user_id}</span>
                {" "}
                <Muted>linked {formatRelativeTime(link.linked_at)}</Muted>
              </span>
            ))}
            <button
              type="button"
              className={COMPACT_SECONDARY_BUTTON_CLASS}
              disabled={pending}
              onClick={() => void unlink()}
            >
              Unlink
            </button>
          </span>
        )}
        {failure ? <p className="mt-1 text-sm text-coral">{failure}</p> : null}
      </Row>
    </Panel>
  );
}
