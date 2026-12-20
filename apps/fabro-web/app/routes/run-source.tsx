import { useMemo } from "react";
import { useParams } from "react-router";
import type { BundledLanguage } from "@pierre/diffs";
import { useRun, useRunGraphFiles, useRunGraphSource, useRunStages, useRunState } from "../lib/queries";
import { LoadingState } from "../components/state";
import { StageSidebar } from "../components/stage-sidebar";
import { CollapsibleFile } from "../components/collapsible-file";
import { mapRunStagesToSidebarStages, runRollupOutcome } from "../lib/stage-sidebar";
import { useDotLanguageReady } from "../hooks/use-dot-language-ready";

export const handle = { wide: true };

const ROOT_WORKFLOW_PATH = "workflow.fabro";

export default function RunSource() {
  const { id } = useParams();
  const stagesQuery = useRunStages(id);
  const runQuery = useRun(id);
  const runStateQuery = useRunState(id);
  const filesQuery = useRunGraphFiles(id);
  const files = filesQuery.data?.files ?? [];
  // The single graph source is the fallback for when the file listing fails
  // or comes back empty.
  const filesUnavailable =
    filesQuery.error != null || filesQuery.data === null || (filesQuery.data != null && files.length === 0);
  const sourceQuery = useRunGraphSource(id, filesUnavailable);
  const stages = useMemo(
    () => mapRunStagesToSidebarStages(stagesQuery.data),
    [stagesQuery.data],
  );
  const graphNodes = runStateQuery.data?.spec?.graph?.nodes;
  const dotReady = useDotLanguageReady();

  const source = sourceQuery.data;
  const loading = filesUnavailable
    ? source === undefined && !sourceQuery.error
    : filesQuery.data === undefined;

  return (
    <div className="flex gap-6">
      <StageSidebar
        stages={stages}
        runId={id!}
        activeLink="source"
        graphNodeIds={graphNodes ? Object.keys(graphNodes) : undefined}
        runOutcome={runRollupOutcome(runQuery.data?.lifecycle.status.kind)}
      />

      <div className="min-w-0 flex-1">
        {loading || !dotReady ? (
          <div className="rounded-md border border-line bg-panel-alt p-4">
            <LoadingState label="Loading graph source…" />
          </div>
        ) : !filesUnavailable ? (
          <div className="space-y-3">
            {files.map((file, index) => (
              <CollapsibleFile
                key={file.path}
                defaultOpen={index === 0 || file.path === ROOT_WORKFLOW_PATH}
                file={{ name: file.path, contents: file.contents, lang: "dot" as BundledLanguage }}
              />
            ))}
          </div>
        ) : !source ? (
          <div className="rounded-md border border-line bg-panel-alt p-4">
            <p className="text-sm text-fg-muted">No graph source available for this run.</p>
          </div>
        ) : (
          <CollapsibleFile
            file={{ name: ROOT_WORKFLOW_PATH, contents: source, lang: "dot" as BundledLanguage }}
          />
        )}
      </div>
    </div>
  );
}
