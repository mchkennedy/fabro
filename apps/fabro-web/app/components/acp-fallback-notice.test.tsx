import { describe, expect, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";

import { AcpFallbackNotice, type AcpFallbackNoticeProps } from "./acp-fallback-notice";
import type { Stage } from "../lib/stage-sidebar";
import { makeStage } from "../lib/test-utils";

function render(props: AcpFallbackNoticeProps): TestRenderer.ReactTestRenderer {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  let tree!: TestRenderer.ReactTestRenderer;
  act(() => {
    tree = TestRenderer.create(
      <MemoryRouter>
        <AcpFallbackNotice {...props} />
      </MemoryRouter>,
    );
  });
  return tree;
}

function textOf(tree: TestRenderer.ReactTestRenderer): string {
  const collect = (n: ReturnType<TestRenderer.ReactTestRenderer["toJSON"]>): string => {
    if (!n) return "";
    if (typeof n === "string") return n;
    if (Array.isArray(n)) return n.map(collect).join("");
    return (n.children ?? []).map(collect).join("");
  };
  return collect(tree.toJSON());
}

function fellBack(id: string): Stage {
  return makeStage({
    id,
    backendFallback: { agent: "claude", reason: "no_credentials", model: "claude-sonnet-4-6" },
  });
}

describe("AcpFallbackNotice", () => {
  test("renders nothing when every ACP stage ran on its agent", () => {
    const tree = render({
      stages:      [makeStage({ credentialLogin: "bob" })],
      actingLogin: "bob",
      viewerLogin: "bob",
    });
    expect(tree.toJSON()).toBeNull();
  });

  test("counts the stages that ran on the API agent and says why", () => {
    const tree = render({
      stages:      [fellBack("a@1"), fellBack("b@1"), makeStage({ id: "c@1" })],
      actingLogin: "bob",
      viewerLogin: "alice",
    });
    expect(textOf(tree)).toContain(
      "2 stages ran on the API agent (claude-sonnet-4-6): bob has no credentials for claude.",
    );
    expect(tree.root.findAll((node) => node.props.href === "/profile/acp-credentials")).toHaveLength(0);
  });

  test("links the acting user to their ACP credentials", () => {
    const tree = render({
      stages:      [fellBack("a@1")],
      actingLogin: "bob",
      viewerLogin: "bob",
    });
    const text = textOf(tree);
    expect(text).toContain("1 stage ran on the API agent");
    expect(text).toContain("Add your ACP credentials");
    expect(
      tree.root.findAll((node) => node.type === "a" && node.props.href === "/profile/acp-credentials"),
    ).toHaveLength(1);
  });
});
