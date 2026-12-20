import { useMemo, useState } from "react";
import { Link } from "react-router";
import {
  ArrowTopRightOnSquareIcon,
  DocumentTextIcon,
} from "@heroicons/react/20/solid";
import type { FileDiff } from "@qltysh/fabro-api-client";

import { classNames } from "../lib/class-names";
import { runFileScopeSelection } from "../lib/query-keys";
import { useRunFiles } from "../lib/queries";
import { Markdown } from "./markdown";

/** At most this many files are offered for review beside one question. */
const MAX_REVIEWED_FILES = 3;

/**
 * Committed and uncommitted changes both count: a gate may be asked before
 * the checkpoint that commits the document it asks about.
 */
const REVIEW_FILE_SELECTION = runFileScopeSelection("all");

export interface ReviewedFile {
  path: string;
  /** The file as the run left it; null when it can't be shown inline. */
  contents: string | null;
}

const SPEC_DIR = "docs/specs/";
const PLAN_DIR = "docs/plans/";

function dirOf(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash === -1 ? "" : path.slice(0, slash + 1);
}

/**
 * How strongly a changed document is the one a question asks about: named
 * outright in the question, in a directory the question names, a spec, a
 * plan. Other Markdown ranks last.
 */
function reviewRank(path: string, text: string): number {
  if (text.includes(path)) return 0;
  const dir = dirOf(path);
  if (dir && text.includes(dir)) return 1;
  if (path.startsWith(SPEC_DIR)) return 2;
  if (path.startsWith(PLAN_DIR)) return 3;
  return 4;
}

/**
 * The changed Markdown documents worth offering beside a question, best
 * first. Other Markdown is offered only when nothing ranks above it, so a
 * changed README doesn't crowd a spec gate.
 */
export function reviewedFileCandidates(
  files: readonly FileDiff[],
  questionText: string,
): ReviewedFile[] {
  const ranked: { file: ReviewedFile; rank: number }[] = [];
  for (const diff of files) {
    if (diff.change_kind === "deleted") continue;
    const path = diff.new_file.name;
    if (!path || !/\.md$/i.test(path) || diff.sensitive) continue;
    const showable = !diff.truncated && !diff.binary;
    ranked.push({
      file: { path, contents: showable ? diff.new_file.contents ?? null : null },
      rank: reviewRank(path, questionText),
    });
  }
  const best = Math.min(...ranked.map((entry) => entry.rank));
  return ranked
    .filter((entry) => entry.rank < 4 || best === 4)
    .sort((a, b) => a.rank - b.rank || a.file.path.localeCompare(b.file.path))
    .slice(0, MAX_REVIEWED_FILES)
    .map((entry) => entry.file);
}

/** Where a changed file opens in the run's Files tab. */
export function runFileHref(runId: string, path: string): string {
  return `/runs/${encodeURIComponent(runId)}/files#file=${encodeURIComponent(path)}`;
}

const CHIP_CLASS =
  "inline-flex max-w-full min-w-0 items-center gap-1.5 rounded-md bg-overlay px-2 py-1 text-xs font-medium text-fg-2 outline-1 -outline-offset-1 outline-line-strong transition-colors hover:bg-overlay-strong hover:text-fg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500";

/**
 * The changed specs and plans a question asks the operator to review, as
 * chips that open the document in place, so reading it never costs the
 * answer controls.
 *
 * Callers key this by question id. A new question — the next round of a
 * revise loop — mounts a fresh instance, and SWR revalidates the run's files
 * on mount, so the chips and preview show the revised document.
 */
export function ReviewedFileChips({
  runId,
  questionText,
  className,
}: {
  runId: string;
  questionText: string;
  className?: string;
}) {
  const filesQuery = useRunFiles(runId, REVIEW_FILE_SELECTION);
  const candidates = useMemo(
    () => reviewedFileCandidates(filesQuery.data?.data ?? [], questionText),
    [filesQuery.data, questionText],
  );
  const [openPath, setOpenPath] = useState<string | null>(null);
  const open = candidates.find((file) => file.path === openPath) ?? null;

  if (candidates.length === 0) return null;

  return (
    <>
      <div className={classNames("flex min-w-0 flex-wrap items-center gap-1.5", className)}>
        {candidates.map((file) => {
          const isOpen = file.path === open?.path;
          return (
            <button
              key={file.path}
              type="button"
              aria-expanded={isOpen}
              onClick={() => setOpenPath(isOpen ? null : file.path)}
              className={classNames(
                CHIP_CLASS,
                isOpen && "bg-teal-500/15 text-fg outline-teal-500/60",
              )}
            >
              <DocumentTextIcon className="size-3.5 shrink-0 text-fg-3" aria-hidden="true" />
              <span className="truncate">
                Review <span className="font-mono">{file.path}</span>
              </span>
            </button>
          );
        })}
      </div>
      {open && <ReviewedFilePreview runId={runId} file={open} />}
    </>
  );
}

function ReviewedFilePreview({ runId, file }: { runId: string; file: ReviewedFile }) {
  return (
    <section
      aria-label={`Preview of ${file.path}`}
      className="order-last basis-full rounded-lg bg-panel-alt outline-1 -outline-offset-1 outline-line"
    >
      <div className="flex items-center gap-2 border-b border-line px-3 py-1.5">
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg-3">{file.path}</span>
        <Link
          to={runFileHref(runId, file.path)}
          className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-teal-300 hover:text-fg"
        >
          Open in Files
          <ArrowTopRightOnSquareIcon className="size-3" aria-hidden="true" />
        </Link>
      </div>
      <div className="max-h-[40vh] overflow-y-auto px-4 py-3 text-sm/6 text-fg-2">
        {file.contents !== null ? (
          <Markdown content={file.contents} />
        ) : (
          <p className="text-fg-muted">This file is too large to preview here.</p>
        )}
      </div>
    </section>
  );
}
