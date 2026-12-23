import { describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";

import type { SlackLinkListResponse } from "@qltysh/fabro-api-client";

let links: SlackLinkListResponse = { data: [] };
const deleteMock = mock(() => Promise.resolve({ data: undefined }));

const actualQueries = await import("../lib/queries");
mock.module("../lib/queries", () => ({
  ...actualQueries,
  useUserSlackLinks: () => ({ data: links, error: undefined }),
}));
const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  usersApi: { ...actualApiClient.usersApi, deleteUserSlackLinks: () => deleteMock() },
}));
const actualSwr = await import("swr");
mock.module("swr", () => ({
  ...actualSwr,
  useSWRConfig: () => ({ mutate: () => Promise.resolve(undefined) }),
}));

const { SlackLinkPanel } = await import("./slack-link-panel");

function render(): TestRenderer.ReactTestRenderer {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  let tree!: TestRenderer.ReactTestRenderer;
  act(() => {
    tree = TestRenderer.create(<SlackLinkPanel />);
  });
  return tree;
}

function text(tree: TestRenderer.ReactTestRenderer): string {
  return JSON.stringify(tree.toJSON());
}

describe("SlackLinkPanel", () => {
  test("says how to link when nothing is linked", () => {
    links = { data: [] };
    const tree = render();
    expect(text(tree)).toContain("@fabro link");
    expect(text(tree)).toContain("None");
  });

  test("lists a linked Slack user and unlinks it", async () => {
    links = {
      data: [{ team_id: "T1", slack_user_id: "U1", slack_user_name: "ada", linked_at: "2026-12-22T10:00:00Z" }],
    };
    const tree = render();
    expect(text(tree)).toContain("ada");
    const button = tree.root.find((node) => node.type === "button");
    await act(async () => {
      button.props.onClick();
    });
    expect(deleteMock).toHaveBeenCalledTimes(1);
  });
});
