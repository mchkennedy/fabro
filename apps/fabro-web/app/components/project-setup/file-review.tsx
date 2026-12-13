import { useState } from "react";
import type { BundledLanguage } from "@pierre/diffs";
import { File, MultiFileDiff } from "@pierre/diffs/react";
import type { ProjectSetupFile, ProjectSetupFileStatus } from "@qltysh/fabro-api-client";

import { useDotLanguageReady } from "../../hooks/use-dot-language-ready";
import { LoadingState } from "../state";

/**
 * The highlighter language for a setup file. Workflow graphs are Graphviz
 * DOT, a language the viewer only knows once it is registered; every file
 * gets an explicit language so the viewer never guesses from the extension.
 */
function languageOf(path: string): BundledLanguage {
  if (path.endsWith(".fabro")) return "dot" as BundledLanguage;
  if (path.endsWith(".toml")) return "toml";
  if (path.endsWith(".md")) return "markdown";
  return "text" as BundledLanguage;
}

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

/** The folder of a path ("" for the repository root) and its file name. */
function splitPath(path: string): { folder: string; name: string } {
  const cut = path.lastIndexOf("/");
  return cut < 0
    ? { folder: "", name: path }
    : { folder: path.slice(0, cut + 1), name: path.slice(cut + 1) };
}

/** Files in their given order, gathered under the folder each is in. */
export function groupByFolder(
  files: ProjectSetupFile[],
): Array<{ folder: string; files: ProjectSetupFile[] }> {
  const groups: Array<{ folder: string; files: ProjectSetupFile[] }> = [];
  for (const file of files) {
    const { folder } = splitPath(file.path);
    const group = groups.find((entry) => entry.folder === folder);
    if (group) group.files.push(file);
    else groups.push({ folder, files: [file] });
  }
  // The repository root first, then Fabro's own folder, then the rest.
  const rank = (folder: string) => (folder === "" ? 0 : folder.startsWith(".fabro/") ? 1 : 2);
  return groups
    .map((group, index) => ({ group, index }))
    .sort((a, b) => rank(a.group.folder) - rank(b.group.folder) || a.index - b.index)
    .map((entry) => entry.group);
}

/**
 * The setup files of a preview: a list grouped by folder with a status per
 * file, and the selected file's contents, or a diff against the file it
 * replaces. The first file that will be written is shown to begin with.
 */
export function FileReview({ files }: { files: ProjectSetupFile[] }) {
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const selected =
    files.find((file) => file.path === selectedPath)
    ?? files.find((file) => file.status !== "skip")
    ?? files[0]
    ?? null;

  return (
    <div className="grid items-start gap-4 lg:grid-cols-[minmax(0,20rem)_minmax(0,1fr)]">
      <div
        role="group"
        aria-label="Setup files"
        className="max-h-[70vh] overflow-y-auto rounded-md border border-line bg-panel/40"
      >
        {groupByFolder(files).map((group) => (
          <div key={group.folder} className="border-b border-line last:border-b-0">
            <p
              className="truncate bg-overlay px-3 py-1.5 font-mono text-[11px] text-fg-3"
              title={group.folder || "Repository root"}
            >
              {group.folder || "Repository root"}
            </p>
            <ul>
              {group.files.map((file) => {
                const isSelected = file.path === selected?.path;
                return (
                  <li key={file.path}>
                    <button
                      type="button"
                      onClick={() => setSelectedPath(file.path)}
                      aria-current={isSelected ? "true" : undefined}
                      title={file.path}
                      className={`flex w-full items-center gap-2 px-3 py-2 text-left transition-colors focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-teal-500 ${
                        isSelected ? "bg-overlay-strong" : "hover:bg-overlay"
                      }`}
                    >
                      <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg-2">
                        {splitPath(file.path).name}
                      </span>
                      <FileStatusBadge status={file.status} />
                    </button>
                  </li>
                );
              })}
            </ul>
          </div>
        ))}
      </div>
      <div className="max-h-[70vh] min-w-0 overflow-auto rounded-md border border-line bg-panel/50">
        {selected ? <FileContents file={selected} /> : null}
      </div>
    </div>
  );
}

function FileContents({ file }: { file: ProjectSetupFile }) {
  const lang = languageOf(file.path);
  const dotReady = useDotLanguageReady();
  const header = (
    <div className="flex items-center gap-2 border-b border-line px-4 py-2.5">
      <span className="min-w-0 flex-1 truncate font-mono text-xs text-fg-3" title={file.path}>
        {file.path}
      </span>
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
  if (file.path.endsWith(".fabro") && !dotReady) {
    return (
      <>
        {header}
        <LoadingState label="Loading the file…" />
      </>
    );
  }
  if (file.status === "overwrite" && file.existing_contents != null) {
    return (
      <>
        {header}
        <MultiFileDiff
          oldFile={{ name: file.path, contents: file.existing_contents, lang }}
          newFile={{ name: file.path, contents: file.contents, lang }}
          options={{ theme: "pierre-dark", disableFileHeader: true }}
        />
      </>
    );
  }
  return (
    <>
      {header}
      <File
        file={{ name: file.path, contents: file.contents, lang }}
        options={{ theme: "pierre-dark", disableFileHeader: true }}
      />
    </>
  );
}
