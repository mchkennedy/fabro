import { useState, type ReactNode } from "react";
import { ArrowPathIcon, ChevronDownIcon } from "@heroicons/react/20/solid";
import { Menu, MenuButton, MenuItem, MenuItems } from "@headlessui/react";
import type { MergeMethod } from "@qltysh/fabro-api-client";

import { ApiError, apiData, runsApi } from "../lib/api-client";
import { useRunPullRequest } from "../lib/queries";
import {
  pullRequestIsOpen,
  pullRequestStatus,
  type PullRequestStatus,
} from "../lib/pull-request-status";
import { GitPullRequestIcon } from "./icons";
import { useToast } from "./toast";
import { ConfirmDialog, HoverCard, SECONDARY_BUTTON_CLASS, Tooltip } from "./ui";

const MENU_ITEM_CLASS =
  "flex w-full items-center gap-2 px-3 py-2 text-left text-sm text-fg-3 transition-colors data-focus:bg-overlay data-focus:text-fg data-focus:outline-hidden disabled:cursor-not-allowed disabled:opacity-60";

const MENU_ITEM_DANGER_CLASS =
  "flex w-full items-center gap-2 px-3 py-2 text-left text-sm text-coral transition-colors data-focus:bg-coral/10 data-focus:text-coral data-focus:outline-hidden disabled:cursor-not-allowed disabled:opacity-60";

const MERGE_METHODS: ReadonlyArray<{ method: MergeMethod; label: string }> = [
  { method: "squash", label: "Squash and merge" },
  { method: "merge", label: "Create a merge commit" },
  { method: "rebase", label: "Rebase and merge" },
];

/** How often an open pull request is read again, to notice a merge. */
const OPEN_REFRESH_MS = 30_000;

type Action =
  | { kind: "ready" }
  | { kind: "merge"; method: MergeMethod }
  | { kind: "close" };

function actionFailure(caught: unknown, fallback: string): string {
  return caught instanceof ApiError && caught.message ? caught.message : fallback;
}

/**
 * The run page's pull request: its number, where it stands (coloured by
 * whether it needs a person), and what can be done to it from here.
 */
export function PullRequestControl({
  runId,
  number,
  url,
  hoverContent,
}: {
  runId: string;
  number: number;
  url: string;
  /** Shown while the pointer is over the link. */
  hoverContent?: ReactNode;
}) {
  const toast = useToast();
  // An open pull request is read again now and then, to notice a merge; one
  // that is merged or closed no longer changes.
  const query = useRunPullRequest(runId, {
    refreshInterval: (latest) => {
      const live = latest?.meta.details_status === "available" ? latest.data.details : null;
      return live && !pullRequestIsOpen(pullRequestStatus(live).state) ? 0 : OPEN_REFRESH_MS;
    },
  });
  const [pending, setPending] = useState(false);
  const [confirmingClose, setConfirmingClose] = useState(false);

  const response = query.data;
  const details =
    response?.meta.details_status === "available" ? response.data.details : null;
  const status: PullRequestStatus | null = details ? pullRequestStatus(details) : null;
  const stillOpen = status ? pullRequestIsOpen(status.state) : false;

  async function run(action: Action) {
    setPending(true);
    try {
      if (action.kind === "ready") {
        await apiData(() => runsApi.markRunPullRequestReady(runId));
        toast.push({ message: `Pull request #${number} is ready for review.` });
      } else if (action.kind === "merge") {
        await apiData(() => runsApi.mergeRunPullRequest(runId, { method: action.method }));
        toast.push({ message: `Pull request #${number} merged.` });
      } else {
        await apiData(() => runsApi.closeRunPullRequest(runId));
        toast.push({ message: `Pull request #${number} closed.` });
      }
    } catch (caught) {
      toast.push({
        tone:    "error",
        message: actionFailure(caught, `Pull request #${number} could not be changed.`),
      });
    } finally {
      setPending(false);
      setConfirmingClose(false);
      await query.mutate();
    }
  }

  const link = (
    <a
      href={url}
      target="_blank"
      rel="noopener noreferrer"
      className={`${SECONDARY_BUTTON_CLASS} ${stillOpen ? "rounded-r-none" : ""}`}
    >
      <GitPullRequestIcon className={`size-4 ${status?.text ?? "text-fg-muted"}`} />
      <span className="font-mono">#{number}</span>
      {status ? (
        <span className={`rounded px-1.5 py-0.5 text-[11px] font-medium ${status.badge}`}>
          {status.label}
        </span>
      ) : null}
    </a>
  );

  return (
    <div className="flex shrink-0 items-center">
      {hoverContent ? <HoverCard content={hoverContent}>{link}</HoverCard> : link}
      {stillOpen && status ? (
        <Menu as="div" className="-ml-px shrink-0">
          <MenuButton
            aria-label={`Actions for pull request #${number}`}
            disabled={pending}
            className={`${SECONDARY_BUTTON_CLASS} rounded-l-none px-2 disabled:cursor-not-allowed disabled:opacity-60`}
          >
            {pending ? (
              <ArrowPathIcon className="size-4 animate-spin" aria-hidden="true" />
            ) : (
              <ChevronDownIcon className="size-4 text-fg-muted" aria-hidden="true" />
            )}
          </MenuButton>
          <MenuItems
            transition
            anchor={{ to: "bottom end", gap: 4 }}
            className="z-20 w-56 origin-top-right rounded-md bg-panel py-1 outline-1 -outline-offset-1 outline-line-strong transition data-closed:scale-95 data-closed:opacity-0 data-enter:duration-100 data-enter:ease-out data-leave:duration-75 data-leave:ease-in"
          >
            {status.state === "draft" ? (
              <MenuItem>
                <button
                  type="button"
                  className={MENU_ITEM_CLASS}
                  onClick={() => void run({ kind: "ready" })}
                >
                  Mark ready for review
                </button>
              </MenuItem>
            ) : (
              MERGE_METHODS.map(({ method, label }) => (
                <MenuItem key={method}>
                  <button
                    type="button"
                    className={MENU_ITEM_CLASS}
                    disabled={status.state === "blocked"}
                    onClick={() => void run({ kind: "merge", method })}
                  >
                    {label}
                  </button>
                </MenuItem>
              ))
            )}
            <hr className="my-1 h-px border-0 bg-line" />
            <MenuItem>
              <button
                type="button"
                className={MENU_ITEM_DANGER_CLASS}
                onClick={() => setConfirmingClose(true)}
              >
                Close pull request
              </button>
            </MenuItem>
          </MenuItems>
        </Menu>
      ) : null}
      <ConfirmDialog
        open={confirmingClose}
        title={`Close pull request #${number}?`}
        description="The pull request is closed on GitHub without merging. Its branch is kept."
        confirmLabel="Close pull request"
        pendingLabel="Closing…"
        pending={pending}
        onConfirm={() => void run({ kind: "close" })}
        onCancel={() => setConfirmingClose(false)}
      />
    </div>
  );
}

/**
 * A pull request number coloured by where it stands, for a list. It reads the
 * pull request once and keeps the answer for a minute, so a long list does
 * not ask GitHub again on every render.
 */
export function PullRequestStateIcon({ runId, className }: { runId: string; className: string }) {
  const query = useRunPullRequest(runId, {
    dedupingInterval:  60_000,
    revalidateOnFocus: false,
  });
  const response = query.data;
  const details =
    response?.meta.details_status === "available" ? response.data.details : null;
  if (!details) return <GitPullRequestIcon className={className} />;
  const status = pullRequestStatus(details);
  return (
    <Tooltip label={status.hint ? `${status.label}. ${status.hint}` : status.label}>
      <span className={`inline-flex ${status.text}`}>
        <GitPullRequestIcon className={className} />
      </span>
    </Tooltip>
  );
}
