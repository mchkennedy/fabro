import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";

import { setupReactTestEnv } from "../../lib/test-utils";
import { RunFailureBanner } from "./failure-banner";
import type { RunFailureView } from "./failure";

let teardown: () => void;
beforeEach(() => {
  teardown = setupReactTestEnv();
});
afterEach(() => teardown());

function text(node: TestRenderer.ReactTestInstance): string {
  return node.children
    .map((child) => (typeof child === "string" ? child : text(child)))
    .join("");
}

describe("RunFailureBanner", () => {
  test("copies as one readable line: stage, dot and headline spaced apart", () => {
    const failure: RunFailureView = {
      stage: "spec.rejected",
      headline: "Spec rejected by reviewer",
      nextStep: "mkennedy chose “Reject” at spec.gate, which stops the run.",
      message: "script exited with status 1",
      provider: null,
      output: null,
    };
    let renderer!: TestRenderer.ReactTestRenderer;
    act(() => {
      renderer = TestRenderer.create(<RunFailureBanner failure={failure} />);
    });
    const summary = renderer.root.findByType("summary");
    expect(text(summary)).toContain("Stopped at spec.rejected · Spec rejected by reviewer");
    act(() => renderer.unmount());
  });
});
