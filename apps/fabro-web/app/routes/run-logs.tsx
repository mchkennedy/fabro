import { useMemo, useState } from "react";
import { useParams } from "react-router";
import {
  Listbox,
  ListboxButton,
  ListboxOption,
  ListboxOptions,
} from "@headlessui/react";
import {
  CheckIcon,
  ChevronUpDownIcon,
  FunnelIcon,
  MagnifyingGlassIcon,
} from "@heroicons/react/16/solid";

import { EmptyState, ErrorState, LoadingState } from "../components/state";
import { StageSidebar } from "../components/stage-sidebar";
import { CopyButton } from "../components/ui";
import type { RunStreamItem } from "@qltysh/fabro-api-client";
import { stepLogLinesOf, type StepLogLine } from "../lib/petri-stream";
import { useRun, useRunLogs, useRunStages, useRunStream } from "../lib/queries";
import { mapRunStagesToSidebarStages } from "../lib/stage-sidebar";

export const handle = { wide: true };

const LIVE_REFRESH_MS = 5000;

export default function RunLogs() {
  const { id } = useParams();
  const runQuery = useRun(id);
  const stagesQuery = useRunStages(id);
  const isLive = runQuery.data?.lifecycle.status.kind === "running";
  const logsQuery = useRunLogs(id, isLive ? LIVE_REFRESH_MS : undefined);
  const streamQuery = useRunStream(id);
  const stages = useMemo(
    () => mapRunStagesToSidebarStages(stagesQuery.data),
    [stagesQuery.data],
  );
  const stepLines = useMemo(
    () => stepLogLinesOf(streamQuery.data ?? EMPTY_STREAM),
    [streamQuery.data],
  );

  return (
    <div className="flex gap-6">
      <StageSidebar stages={stages} runId={id!} activeLink="logs" />
      <div className="min-w-0 flex-1">
        <RunLogsBody
          logsQuery={logsQuery}
          streamLoaded={streamQuery.data !== undefined || streamQuery.error != null}
          stepLines={stepLines}
        />
      </div>
    </div>
  );
}

const EMPTY_STREAM: RunStreamItem[] = [];

function RunLogsBody({
  logsQuery,
  streamLoaded,
  stepLines,
}: {
  logsQuery: ReturnType<typeof useRunLogs>;
  streamLoaded: boolean;
  stepLines: StepLogLine[];
}) {
  const hasStepLines = stepLines.length > 0;
  const workerSettled = logsQuery.data !== undefined || logsQuery.error != null;
  // Either source alone is enough to show: the stages' lines while the
  // worker's log loads, or the worker's log when no stage wrote output.
  if (!hasStepLines) {
    if (logsQuery.error) {
      return (
        <ErrorState
          title="Couldn't load run log"
          description={errorMessage(logsQuery.error)}
          onRetry={() => void logsQuery.mutate()}
        />
      );
    }
    if (!workerSettled || (!logsQuery.data && !streamLoaded)) {
      return <LoadingState label="Loading log…" />;
    }
    if (!logsQuery.data) {
      return (
        <EmptyState
          title="No run log yet"
          description="Neither the worker nor any stage has written output for this run."
        />
      );
    }
  }
  return (
    <LogPanel
      serverLog={logsQuery.data ?? null}
      stepLines={stepLines}
      workerLogError={
        logsQuery.error ? (errorMessage(logsQuery.error) ?? "Couldn't load the worker log.") : null
      }
    />
  );
}

const LOG_LEVELS = ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"] as const;
type LogLevel = (typeof LOG_LEVELS)[number];

const LEVEL_COLOR: Record<LogLevel, string> = {
  ERROR: "text-coral",
  WARN: "text-amber",
  INFO: "text-teal-500",
  DEBUG: "text-fg-3",
  TRACE: "text-fg-muted",
};

const LOG_LINE_RE =
  /^(\S+)(\s+)(TRACE|DEBUG|INFO|WARN|ERROR)(\s+)(.*)$/;

interface LogLineEntry {
  key: string;
  text: string;
}

/**
 * One row of the merged run log: a worker tracing record (its first line
 * and any continuation lines) from `runtime/server.log`, or one line a
 * stage's step wrote (a command's or container's stdout/stderr, an ACP
 * agent's stderr) from the run's event stream.
 */
export type LogRow =
  | {
      source: "worker";
      key: string;
      /** The record's timestamp, or the last one before it when it has none. */
      tsMs: number | null;
      level: LogLevel | null;
      lines: LogLineEntry[];
    }
  | {
      source: "stage";
      key: string;
      tsMs: number;
      entry: StepLogLine;
      /** The line as the log shows and copies it. */
      text: string;
    };

/** The log's sources, as its segmented filter offers them. */
export const LOG_SOURCES = ["all", "stage", "worker"] as const;
export type LogSource = (typeof LOG_SOURCES)[number];

const LOG_SOURCE_LABEL: Record<LogSource, string> = {
  all: "All",
  stage: "Stage & Container",
  worker: "Worker",
};

function splitLogLines(text: string): LogLineEntry[] {
  let offset = 0;
  return text.split("\n").map((line) => {
    const key = `${offset}:${line.length}`;
    offset += line.length + 1;
    return { key, text: line };
  });
}

function parseTimestamp(token: string): number | null {
  const ms = Date.parse(token);
  return Number.isNaN(ms) ? null : ms;
}

function parseWorkerRows(text: string): Extract<LogRow, { source: "worker" }>[] {
  const rows: Extract<LogRow, { source: "worker" }>[] = [];
  let current: Extract<LogRow, { source: "worker" }> | null = null;
  let lastTs: number | null = null;
  for (const line of splitLogLines(text)) {
    const match = LOG_LINE_RE.exec(line.text);
    if (match) {
      if (current) rows.push(current);
      lastTs = parseTimestamp(match[1]) ?? lastTs;
      current = {
        source: "worker",
        key: `w:${line.key}`,
        tsMs: lastTs,
        level: match[3] as LogLevel,
        lines: [line],
      };
    } else if (current) {
      current.lines.push(line);
    } else {
      current = { source: "worker", key: `w:${line.key}`, tsMs: lastTs, level: null, lines: [line] };
    }
  }
  if (current) rows.push(current);
  // A trailing newline leaves one empty line after the last record.
  const last = rows[rows.length - 1];
  if (last && last.lines.length > 1 && last.lines[last.lines.length - 1].text === "") {
    last.lines.pop();
  } else if (last && last.lines.length === 1 && last.lines[0].text === "" && last.level === null) {
    rows.pop();
  }
  return rows;
}

export function stageLogText(entry: StepLogLine): string {
  const ts = new Date(entry.recordedAt).toISOString();
  return `${ts}  ${entry.stream}  ${entry.stageLabel ?? "run"}: ${entry.line}`;
}

/**
 * The worker's log and the stages' step lines as one log, in time order:
 * each source keeps its own order, and a stage line goes before the first
 * worker record recorded after it.
 */
export function buildLogRows(
  serverLog: string | null | undefined,
  stepLines: readonly StepLogLine[],
): LogRow[] {
  const worker = serverLog ? parseWorkerRows(serverLog) : [];
  const out: LogRow[] = [];
  let w = 0;
  let s = 0;
  while (w < worker.length || s < stepLines.length) {
    const workerRow = worker[w];
    const step = stepLines[s];
    const takeStep =
      step !== undefined &&
      (workerRow === undefined ||
        (workerRow.tsMs !== null && step.recordedAt < workerRow.tsMs));
    if (takeStep) {
      out.push({
        source: "stage",
        key: `s:${step.seq}:${step.part ?? 0}`,
        tsMs: step.recordedAt,
        entry: step,
        text: stageLogText(step),
      });
      s += 1;
    } else {
      out.push(workerRow);
      w += 1;
    }
  }
  return out;
}

export interface LogFilters {
  source: LogSource;
  levels: readonly LogLevel[];
  search: string;
}

function rowTexts(row: LogRow): string[] {
  return row.source === "worker" ? row.lines.map((line) => line.text) : [row.text];
}

/**
 * The rows the filters keep. The level filter reads worker records only: a
 * step's line carries a stream, not a level.
 */
export function filterLogRows(rows: readonly LogRow[], filters: LogFilters): LogRow[] {
  const levelSet = new Set<LogLevel>(filters.levels);
  const allLevels = LOG_LEVELS.every((level) => levelSet.has(level));
  const needle = filters.search.toLowerCase();
  return rows.filter((row) => {
    if (filters.source !== "all" && row.source !== filters.source) return false;
    if (row.source === "worker" && !allLevels && row.level !== null && !levelSet.has(row.level)) {
      return false;
    }
    if (needle && !rowTexts(row).some((text) => text.toLowerCase().includes(needle))) {
      return false;
    }
    return true;
  });
}

function lineCount(rows: readonly LogRow[]): number {
  return rows.reduce((total, row) => total + (row.source === "worker" ? row.lines.length : 1), 0);
}

export function LogPanel({
  serverLog,
  stepLines,
  workerLogError = null,
}: {
  serverLog: string | null;
  stepLines: readonly StepLogLine[];
  workerLogError?: string | null;
}) {
  const rows = useMemo(() => buildLogRows(serverLog, stepLines), [serverLog, stepLines]);
  const counts = useMemo(() => {
    let stage = 0;
    let worker = 0;
    for (const row of rows) {
      if (row.source === "stage") stage += 1;
      else worker += row.lines.length;
    }
    return { all: stage + worker, stage, worker };
  }, [rows]);

  const [source, setSource] = useState<LogSource>("all");
  const [selectedLevels, setSelectedLevels] = useState<LogLevel[]>([
    ...LOG_LEVELS,
  ]);
  const [search, setSearch] = useState("");

  const allLevelsSelected = selectedLevels.length === LOG_LEVELS.length;
  const isFiltering = source !== "all" || !allLevelsSelected || search.length > 0;

  const filteredRows = useMemo(
    () =>
      isFiltering
        ? filterLogRows(rows, { source, levels: selectedLevels, search })
        : rows,
    [rows, source, selectedLevels, search, isFiltering],
  );
  const shownText = useMemo(
    () => filteredRows.flatMap(rowTexts).join("\n"),
    [filteredRows],
  );
  const byteCount = useMemo(() => new Blob([shownText]).size, [shownText]);
  const shownLines = lineCount(filteredRows);

  function clearFilters() {
    setSource("all");
    setSelectedLevels([...LOG_LEVELS]);
    setSearch("");
  }

  return (
    <div className="rounded-md border border-line bg-panel-alt">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-line px-3 py-2">
        <div className="flex flex-1 flex-wrap items-center gap-2">
          <SourceToggle value={source} counts={counts} onChange={setSource} />
          {source !== "stage" && (
            <LevelFilter selected={selectedLevels} onChange={setSelectedLevels} />
          )}
          <SearchInput value={search} onChange={setSearch} />
          {isFiltering && (
            <button
              type="button"
              onClick={clearFilters}
              className="rounded px-2 py-1 text-xs text-fg-muted transition-colors hover:bg-overlay hover:text-fg-2 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-teal-500"
            >
              Clear
            </button>
          )}
        </div>
        <div className="flex items-center gap-3">
          <span className="text-xs tabular-nums text-fg-muted">
            {isFiltering
              ? `${shownLines.toLocaleString()} of ${counts.all.toLocaleString()} lines`
              : formatWholeBytes(byteCount)}
          </span>
          <CopyButton value={shownText} label="Copy run log" />
        </div>
      </div>
      {workerLogError && (
        <p role="alert" className="border-b border-line px-4 py-2 text-xs text-coral">
          Worker log unavailable: {workerLogError}
        </p>
      )}
      <pre className="max-h-[70vh] overflow-auto whitespace-pre p-4 font-mono text-xs leading-5 text-fg-2">
        {filteredRows.length === 0 ? (
          <span className="text-fg-muted">
            {source === "stage" && counts.stage === 0
              ? "No stage or container output recorded yet."
              : source === "worker" && counts.worker === 0
                ? "No worker log recorded yet."
                : "No lines match these filters."}
          </span>
        ) : (
          filteredRows.map((row, i) => {
            const trailingNewline = i < filteredRows.length - 1;
            if (row.source === "stage") {
              return (
                <StageLogLine
                  key={row.key}
                  entry={row.entry}
                  trailingNewline={trailingNewline}
                />
              );
            }
            return row.lines.map((line, j) => (
              <LogLine
                key={line.key}
                line={line.text}
                trailingNewline={trailingNewline || j < row.lines.length - 1}
              />
            ));
          })
        )}
      </pre>
    </div>
  );
}

function SourceToggle({
  value,
  counts,
  onChange,
}: {
  value: LogSource;
  counts: Record<LogSource, number>;
  onChange: (source: LogSource) => void;
}) {
  return (
    <div
      role="group"
      aria-label="Log source"
      className="inline-flex rounded-md bg-panel p-0.5 outline-1 -outline-offset-1 outline-line-strong"
    >
      {LOG_SOURCES.map((option) => {
        const active = value === option;
        return (
          <button
            key={option}
            type="button"
            onClick={() => onChange(option)}
            aria-pressed={active}
            className={`inline-flex items-center gap-1.5 rounded px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-teal-500 ${
              active ? "bg-overlay-strong text-fg" : "text-fg-muted hover:text-fg-2"
            }`}
          >
            {LOG_SOURCE_LABEL[option]}
            {option !== "all" && (
              <span className="tabular-nums text-fg-muted">
                {counts[option].toLocaleString()}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

const STREAM_COLOR: Record<StepLogLine["stream"], string> = {
  stdout: "text-fg-3",
  stderr: "text-amber",
};

function StageLogLine({
  entry,
  trailingNewline,
}: {
  entry: StepLogLine;
  trailingNewline: boolean;
}) {
  return (
    <span>
      <span className="text-fg-muted">{new Date(entry.recordedAt).toISOString()}</span>
      {"  "}
      <span className={`font-semibold ${STREAM_COLOR[entry.stream]}`}>{entry.stream}</span>
      {"  "}
      <span className="text-teal-500">{entry.stageLabel ?? "run"}</span>
      <span className="text-fg-muted">:</span> {entry.line}
      {trailingNewline ? "\n" : ""}
    </span>
  );
}

function LevelFilter({
  selected,
  onChange,
}: {
  selected: LogLevel[];
  onChange: (levels: LogLevel[]) => void;
}) {
  const summary = useMemo(() => {
    if (selected.length === LOG_LEVELS.length) return "All levels";
    if (selected.length === 0) return "No levels";
    if (selected.length <= 2) {
      return LOG_LEVELS.filter((l) => selected.includes(l)).join(", ");
    }
    return `${selected.length} levels`;
  }, [selected]);

  return (
    <Listbox value={selected} onChange={onChange} multiple>
      <ListboxButton className="inline-flex items-center gap-2 rounded-md bg-panel px-2.5 py-1.5 text-xs text-fg-2 outline-1 -outline-offset-1 outline-line-strong transition-colors hover:bg-overlay-strong focus-visible:outline-2 focus-visible:-outline-offset-1 focus-visible:outline-teal-500">
        <FunnelIcon className="size-3.5 text-fg-muted" aria-hidden="true" />
        <span className="tabular-nums">{summary}</span>
        <ChevronUpDownIcon className="size-3.5 text-fg-muted" aria-hidden="true" />
      </ListboxButton>
      <ListboxOptions
        transition
        anchor={{ to: "bottom start", gap: 4 }}
        className="z-20 w-44 rounded-md bg-panel py-1 outline-1 -outline-offset-1 outline-line-strong transition data-closed:scale-95 data-closed:opacity-0 data-enter:duration-100 data-enter:ease-out data-leave:duration-75 data-leave:ease-in"
      >
        {LOG_LEVELS.map((level) => (
          <ListboxOption
            key={level}
            value={level}
            className="group flex cursor-pointer items-center gap-2.5 px-3 py-1.5 text-xs text-fg-3 data-focus:bg-overlay data-focus:text-fg data-focus:outline-hidden"
          >
            <span className="flex size-3.5 items-center justify-center rounded-sm border border-line-strong bg-panel-alt group-data-selected:border-teal-500 group-data-selected:bg-teal-500">
              <CheckIcon
                className="size-2.5 text-on-primary opacity-0 group-data-selected:opacity-100"
                aria-hidden="true"
              />
            </span>
            <span className={`font-mono font-semibold ${LEVEL_COLOR[level]}`}>
              {level}
            </span>
          </ListboxOption>
        ))}
      </ListboxOptions>
    </Listbox>
  );
}

function SearchInput({
  value,
  onChange,
}: {
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <div className="relative w-full max-w-sm min-w-48 flex-1">
      <MagnifyingGlassIcon
        className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-fg-muted"
        aria-hidden="true"
      />
      <input
        type="search"
        name="log-search"
        aria-label="Search logs"
        placeholder="Search logs"
        autoComplete="off"
        spellCheck={false}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="block w-full rounded-md bg-panel py-1.5 pl-8 pr-2.5 text-xs text-fg outline-1 -outline-offset-1 outline-line-strong placeholder:text-fg-muted focus:outline-2 focus:-outline-offset-1 focus:outline-teal-500 max-sm:text-base/5"
      />
    </div>
  );
}

function LogLine({ line, trailingNewline }: { line: string; trailingNewline: boolean }) {
  const newline = trailingNewline ? "\n" : "";
  const match = LOG_LINE_RE.exec(line);
  if (!match) {
    return <span>{line}{newline}</span>;
  }
  const [, timestamp, gap1, level, gap2, rest] = match;
  return (
    <span>
      <span className="text-fg-muted">{timestamp}</span>
      {gap1}
      <span className={`font-semibold ${LEVEL_COLOR[level as LogLevel]}`}>{level}</span>
      {gap2}
      <LogRest text={rest} />
      {newline}
    </span>
  );
}

const LOG_REST_RE = /^([a-zA-Z_][\w:]*):(\s+)(.*)$/;

function LogRest({ text }: { text: string }) {
  const match = LOG_REST_RE.exec(text);
  if (!match) return <>{text}</>;
  const [, target, gap, message] = match;
  return (
    <>
      <span className="text-fg-3">{target}</span>
      <span className="text-fg-muted">:</span>
      {gap}
      <span>{message}</span>
    </>
  );
}

function errorMessage(error: unknown): string | undefined {
  return error instanceof Error ? error.message : undefined;
}

function formatWholeBytes(bytes: number): string {
  if (bytes >= 1e9) return `${Math.round(bytes / 1e9)} GB`;
  if (bytes >= 1e6) return `${Math.round(bytes / 1e6)} MB`;
  if (bytes >= 1e3) return `${Math.round(bytes / 1e3)} KB`;
  return `${bytes} B`;
}
