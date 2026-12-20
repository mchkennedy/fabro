import { describe, expect, test } from "bun:test";
import type { FileDiff } from "@qltysh/fabro-api-client";

import { reviewedFileCandidates, runFileHref } from "./reviewed-files";

function diff(path: string, overrides: Partial<FileDiff> = {}): FileDiff {
  return {
    old_file: { name: path, contents: "" },
    new_file: { name: path, contents: `# ${path}` },
    change_kind: "modified",
    ...overrides,
  };
}

const paths = (files: ReturnType<typeof reviewedFileCandidates>) => files.map((file) => file.path);

describe("reviewedFileCandidates", () => {
  test("puts a document the question names first, then its directory, specs, plans", () => {
    const files = [
      diff("docs/plans/login.md"),
      diff("docs/specs/login.md"),
      diff("notes/review.md"),
      diff("docs/design/flow.md"),
    ];
    expect(paths(reviewedFileCandidates(files, "Review notes/review.md now."))).toEqual([
      "notes/review.md",
      "docs/specs/login.md",
      "docs/plans/login.md",
    ]);
    expect(paths(reviewedFileCandidates(files, "Look at docs/design/ first."))).toEqual([
      "docs/design/flow.md",
      "docs/specs/login.md",
      "docs/plans/login.md",
    ]);
  });

  test("offers only Markdown that still exists and can be shown", () => {
    const files = [
      diff("src/app.ts"),
      diff("docs/specs/gone.md", { change_kind: "deleted" }),
      diff("docs/specs/secret.md", { sensitive: true }),
      diff("docs/specs/big.md", { truncated: true }),
    ];
    const candidates = reviewedFileCandidates(files, "Review the spec.");
    expect(paths(candidates)).toEqual(["docs/specs/big.md"]);
    // Too large to preview inline, but still linked.
    expect(candidates[0]!.contents).toBeNull();
  });

  test("keeps other Markdown out while a spec or plan is on offer", () => {
    expect(paths(reviewedFileCandidates([diff("README.md"), diff("docs/specs/a.md")], ""))).toEqual([
      "docs/specs/a.md",
    ]);
    expect(paths(reviewedFileCandidates([diff("README.md")], ""))).toEqual(["README.md"]);
  });

  test("offers at most three", () => {
    const files = ["a", "b", "c", "d"].map((name) => diff(`docs/specs/${name}.md`));
    expect(reviewedFileCandidates(files, "")).toHaveLength(3);
  });
});

describe("runFileHref", () => {
  test("deep-links the file in the run's Files tab", () => {
    expect(runFileHref("run 1", "docs/specs/a b.md")).toBe(
      "/runs/run%201/files#file=docs%2Fspecs%2Fa%20b.md",
    );
  });
});
