import { useState } from "react";
import { File, MultiFileDiff } from "@pierre/diffs/react";
import type { ProjectSetupFile, ProjectSetupFileStatus } from "@qltysh/fabro-api-client";

const STATUS_LABEL: Record<ProjectSetupFileStatus, string> = {
  create:    "New",
  overwrite: "Replace",
  skip:      "Kept",
};

const STATUS_CLASS: Record<ProjectSetupFileStatus, string> = {
  create:    "bg-mint/15 text-mint",
  overwrite: "bg-amber/15 text-amber",
  skip:      "bg-overlay-strong text-fg-3",
};

export function FileStatusBadge({ status }: { status: ProjectSetupFileStatus }) {
  return (
    <span
      className={`inline-flex shrink-0 items-center rounded-sm px-1.5 py-0.5 font-mono text-[11px] ${STATUS_CLASS[status]}`}
    >
      {STATUS_LABEL[status]}
    </span>
  );
}

/**
 * The setup files of a preview: a list with a status per file, and the
 * selected file's contents, or a diff against the file it replaces.
 */
export function FileReview({ files }: { files: ProjectSetupFile[] }) {
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const selected =
    files.find((file) => file.path === selectedPath) ?? files[0] ?? null;

  return (
    <div className="grid gap-4 lg:grid-cols-[minmax(0,18rem)_minmax(0,1fr)]">
      <ul
        aria-label="Setup files"
        className="divide-y divide-line overflow-hidden rounded-md border border-line bg-panel/40"
      >
        {files.map((file) => {
          const isSelected = file.path === selected?.path;
          return (
            <li key={file.path}>
              <button
                type="button"
                onClick={() => setSelectedPath(file.path)}
                aria-current={isSelected ? "true" : undefined}
                className={`flex w-full items-center gap-2 px-3 py-2 text-left transition-colors ${
                  isSelected ? "bg-overlay-strong" : "hover:bg-overlay"
                }`}
              >
                <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg-2">
                  {file.path}
                </span>
                <FileStatusBadge status={file.status} />
              </button>
            </li>
          );
        })}
      </ul>
      <div className="min-w-0 overflow-hidden rounded-md border border-line bg-panel/50">
        {selected ? <FileContents file={selected} /> : null}
      </div>
    </div>
  );
}

function FileContents({ file }: { file: ProjectSetupFile }) {
  const header = (
    <div className="flex items-center gap-2 border-b border-line px-4 py-2.5">
      <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg-muted">{file.path}</span>
      <FileStatusBadge status={file.status} />
    </div>
  );
  if (file.status === "skip") {
    return (
      <>
        {header}
        <p className="px-4 py-3 text-sm text-fg-3">
          This file already exists and is kept. Turn on “Replace existing files” to
          overwrite it.
        </p>
      </>
    );
  }
  if (file.status === "overwrite" && file.existing_contents != null) {
    return (
      <>
        {header}
        <MultiFileDiff
          oldFile={{ name: file.path, contents: file.existing_contents }}
          newFile={{ name: file.path, contents: file.contents }}
          options={{ theme: "pierre-dark", disableFileHeader: true }}
        />
      </>
    );
  }
  return (
    <>
      {header}
      <File
        file={{ name: file.path, contents: file.contents }}
        options={{ theme: "pierre-dark", disableFileHeader: true }}
      />
    </>
  );
}
