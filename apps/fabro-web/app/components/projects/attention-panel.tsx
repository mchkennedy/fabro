import { useState } from "react";
import { Link } from "react-router";
import type { AttentionItem, AttentionKind, Project } from "@qltysh/fabro-api-client";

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
  release_approved: "Merge",
};

/** Questions and approvals read as blocked runs do (amber); failures as
 * failures (coral). */
export const ATTENTION_KIND_CLASSES: Record<AttentionKind, string> = {
  question: "text-amber",
  approval: "text-amber",
  failed: "text-coral",
  release_due: "text-amber",
  release_approved: "text-amber",
};

/** What an item is. The question of a run that cuts a release or rolls one back is that. */
export function attentionLabel(item: AttentionItem): string {
  if (item.kind !== "question" || !item.release_id) return ATTENTION_KIND_LABELS[item.kind];
  return item.rollback ? "Rollback" : "Release";
}

/** Where an item is dealt with: the release's page, else the run's. */
export function attentionPath(item: AttentionItem): string {
  return item.release_id
    ? releasePath({ id: item.project_id }, { id: item.release_id })
    : `/runs/${encodeURIComponent(item.run_id ?? "")}`;
}

export function attentionKey(item: AttentionItem): string {
  return `${item.kind}-${item.run_id ?? item.release_id}`;
}

/** What on the project waits on a person: questions, approvals, failures and releases. */
export function AttentionPanel({ project }: { project: Project }) {
  const [mine, setMine] = useState(false);
  const attention = useProjectAttention(project.id, { mine, refreshInterval: REFRESH_MS });
  const now = useTickingNow(true, 15_000);
  const items = attention.data?.data ?? [];
  return (
    <Panel title="Needs a response">
      <div className="flex items-center justify-between gap-4 px-4 py-2 text-xs text-fg-muted">
        <span>Questions, approvals, releases, and failures from the last 7 days.</span>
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
        items.map((item) => <AttentionRow key={attentionKey(item)} item={item} now={now} />)
      )}
    </Panel>
  );
}

export function AttentionRow({ item, now }: { item: AttentionItem; now: number }) {
  return (
    <Link
      to={attentionPath(item)}
      className="flex items-center gap-4 px-4 py-3 text-sm transition-colors hover:bg-overlay"
    >
      <span className={`w-20 shrink-0 text-xs font-medium ${ATTENTION_KIND_CLASSES[item.kind]}`}>
        {attentionLabel(item)}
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
