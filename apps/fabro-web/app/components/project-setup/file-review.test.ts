import { describe, expect, test } from "bun:test";
import type { ProjectSetupFile } from "@qltysh/fabro-api-client";

import { groupByFolder } from "./file-review";

function file(path: string): ProjectSetupFile {
  return { path, status: "create", contents: "" };
}

describe("setup file list", () => {
  test("files are gathered under their folder: root, then .fabro, then the rest", () => {
    const groups = groupByFolder([
      file("docs/specs/TEMPLATE.md"),
      file("AGENTS.md"),
      file(".fabro/workflows/deliver/workflow.fabro"),
      file(".fabro/workflows/deliver/workflow.toml"),
    ]);
    expect(groups.map((group) => [group.folder, group.files.map((entry) => entry.path)])).toEqual([
      ["", ["AGENTS.md"]],
      [
        ".fabro/workflows/deliver/",
        [".fabro/workflows/deliver/workflow.fabro", ".fabro/workflows/deliver/workflow.toml"],
      ],
      ["docs/specs/", ["docs/specs/TEMPLATE.md"]],
    ]);
  });
});
