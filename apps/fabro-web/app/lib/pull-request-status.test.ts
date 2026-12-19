import { describe, expect, test } from "bun:test";
import type { PullRequestDetails } from "@qltysh/fabro-api-client";

import { pullRequestIsOpen, pullRequestState, pullRequestStatus } from "./pull-request-status";

function details(overrides: Partial<PullRequestDetails>): PullRequestDetails {
  return {
    title:         "Change",
    state:         "open",
    draft:         false,
    merged:        false,
    mergeable:     true,
    auto_merge:    false,
    additions:     1,
    deletions:     0,
    changed_files: 1,
    author:        { login: "octocat" },
    head_branch:   "fabro/run/x",
    base_branch:   "main",
    timestamps:    { created_at: "2026-01-01T00:00:00Z", updated_at: "2026-01-01T00:00:00Z" },
    ...overrides,
  };
}

describe("pullRequestState", () => {
  test("names what stands between a pull request and a merge", () => {
    expect(pullRequestState(details({}))).toBe("ready");
    expect(pullRequestState(details({ draft: true }))).toBe("draft");
    expect(pullRequestState(details({ auto_merge: true }))).toBe("auto_merge");
    expect(pullRequestState(details({ mergeable: false }))).toBe("blocked");
    expect(pullRequestState(details({ mergeable: null }))).toBe("ready");
  });

  test("a merged or closed pull request is past all of that", () => {
    expect(pullRequestState(details({ merged: true, state: "closed", draft: true }))).toBe("merged");
    expect(pullRequestState(details({ state: "closed", auto_merge: true }))).toBe("closed");
    expect(pullRequestIsOpen("merged")).toBe(false);
    expect(pullRequestIsOpen("closed")).toBe(false);
    expect(pullRequestIsOpen("draft")).toBe(true);
  });

  test("a draft waits on a person even with auto-merge on", () => {
    expect(pullRequestState(details({ draft: true, auto_merge: true }))).toBe("draft");
  });

  test("states that need a person are coloured as warnings", () => {
    expect(pullRequestStatus(details({})).badge).toContain("amber");
    expect(pullRequestStatus(details({ draft: true })).badge).toContain("amber");
    expect(pullRequestStatus(details({ mergeable: false })).badge).toContain("coral");
    expect(pullRequestStatus(details({ merged: true })).badge).toContain("mint");
    expect(pullRequestStatus(details({ auto_merge: true })).hint).toContain("GitHub merges");
  });
});
