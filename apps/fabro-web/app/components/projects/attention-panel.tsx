import { useState } from "react";
import { Link } from "react-router";
import type { AttentionItem, AttentionKind, Project, Release } from "@qltysh/fabro-api-client";

import { formatRelativeTime } from "../../lib/format";
import { useProjectAttention } from "../../lib/queries";
import { releasePath } from "../../lib/releases";
import { useTickingNow } from "../../lib/time";
import { Panel } from "../settings-panel";

const REFRESH_MS = 10_000;

export const ATTENTION_KIND_LABELS: Record<AttentionKind, string> = {
  question: "Question",
  approval: "Approval",
  failed: "Failed",
  release_due: "Release due",
};

/** Questions and approvals read as blocked runs do (amber); failures as
 * failures (coral). */
export const ATTENTION_KIND_CLASSES: Record<AttentionKind, string> = {
  question: "text-amber",
  approval: "text-amber",
  failed: "text-coral",
  release_due: "text-amber",
};

/**
 * Runs on the project waiting on a person: questions, approvals, failures. A
 * run that is the approval of one of `releases` is labelled as a release and
 * opens the release's page.
 */
export function AttentionPanel({ project, releases }: { project: Project; releases?: Release[] }) {
  const [mine, setMine] = useState(false);
  const attention = useProjectAttention(project.id, { mine, refreshInterval: REFRESH_MS });
  const now = useTickingNow(true, 15_000);
  const items = attention.data?.data ?? [];
  return (
    <Panel title="Needs a response">
      <div className="flex items-center justify-between gap-4 px-4 py-2 text-xs text-fg-muted">
        <span>Questions, approvals and failures from the last 7 days.</span>
        <div className="flex gap-1" role="group" aria-label="Whose runs">
          {[
            { value: false, label: "Everyone" },
            { value: true, label: "Mine" },
          ].map((option) => (
            <button
              key={option.label}
              type="button"
              aria-pressed={mine === option.value}
              onClick={() => setMine(option.value)}
              className={`rounded-md px-2 py-0.5 transition-colors ${
                mine === option.value
                  ? "bg-overlay-strong text-fg-2"
                  : "text-fg-muted hover:text-fg-2"
              }`}
            >
              {option.label}
            </button>
          ))}
        </div>
      </div>
      {attention.isLoading && !attention.data ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">Loading…</p>
      ) : items.length === 0 ? (
        <p className="px-4 py-3.5 text-sm text-fg-muted">
          {mine ? "Nothing of yours needs a response." : "Nothing needs a response."}
        </p>
      ) : (
        items.map((item) => {
          // A release that is due has no run yet; it opens its own page.
          const due = item.release_id ? { id: item.release_id } : undefined;
          const release = releases?.find(
            ({ run, status }) => status === "waiting_for_approval" && run?.id === item.run_id,
          );
          return (
            <AttentionRow
              key={`${item.kind}-${item.run_id ?? item.release_id}`}
              item={item}
              now={now}
              releaseTo={release || due ? releasePath(project, release ?? due) : undefined}
            />
          );
        })
      )}
    </Panel>
  );
}

export function AttentionRow({
  item,
  now,
  releaseTo,
}: {
  item: AttentionItem;
  now: number;
  /** The page of the release that is due, or that this run is the approval of. */
  releaseTo?: string;
}) {
  return (
    <Link
      to={releaseTo ?? `/runs/${encodeURIComponent(item.run_id)}`}
      className="flex items-center gap-4 px-4 py-3 text-sm transition-colors hover:bg-overlay"
    >
      <span className={`w-20 shrink-0 text-xs font-medium ${ATTENTION_KIND_CLASSES[item.kind]}`}>
        {releaseTo && item.kind !== "release_due" ? "Release" : ATTENTION_KIND_LABELS[item.kind]}
      </span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-fg-2">{item.title}</span>
        <span className="block truncate text-xs text-fg-3">{item.summary}</span>
      </span>
      <span className="shrink-0 font-mono text-xs text-fg-muted">{item.workflow}</span>
      <span className="hidden w-24 shrink-0 text-right font-mono text-xs text-fg-muted sm:inline">
        {formatRelativeTime(item.at, now)}
      </span>
    </Link>
  );
}
