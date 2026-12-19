import { describe, expect, mock, test } from "bun:test";
import type { PullRequestDetails, PullRequestResponse } from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";

let details: Partial<PullRequestDetails> | null = {};

function response(): PullRequestResponse | null {
  if (details == null) return null;
  return {
    data: {
      link:    {
        owner:    "acme",
        repo:     "widgets",
        number:   7,
        html_url: "https://github.com/acme/widgets/pull/7",
      },
      details: {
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
        timestamps:    {
          created_at: "2026-01-01T00:00:00Z",
          updated_at: "2026-01-01T00:00:00Z",
        },
        ...details,
      },
    },
    meta: { details_status: "available" },
  } as PullRequestResponse;
}

mock.module("../lib/queries", () => ({
  useRunPullRequest: () => ({
    data:      response(),
    isLoading: false,
    mutate:    () => Promise.resolve(undefined),
  }),
}));

const { PullRequestControl } = await import("./pull-request-control");

function render(): string {
  let renderer: TestRenderer.ReactTestRenderer | undefined;
  act(() => {
    renderer = TestRenderer.create(
      <PullRequestControl runId="run-1" number={7} url="https://github.com/acme/widgets/pull/7" />,
    );
  });
  return JSON.stringify(renderer!.toJSON());
}

describe("PullRequestControl", () => {
  test("a draft is flagged and offers actions", () => {
    details = { draft: true };
    const rendered = render();
    expect(rendered).toContain("Draft");
    expect(rendered).toContain("amber");
    expect(rendered).toContain("Actions for pull request #7");
  });

  test("an open pull request nobody will merge is flagged", () => {
    details = {};
    const rendered = render();
    expect(rendered).toContain("Ready to merge");
    expect(rendered).toContain("Actions for pull request #7");
  });

  test("a merged pull request offers nothing more", () => {
    details = { merged: true, state: "closed" };
    const rendered = render();
    expect(rendered).toContain("Merged");
    expect(rendered).not.toContain("Actions for pull request #7");
  });

  test("without live details it is still a link", () => {
    details = null;
    const rendered = render();
    expect(rendered).toContain("pull/7");
    expect(rendered).not.toContain("Actions for pull request #7");
  });
});
