import { describe, expect, test } from "bun:test";

import {
  finishStepAfterHealthPoll,
  shouldRedirectAfterHealthPoll,
} from "./install-flow";

describe("shouldRedirectAfterHealthPoll", () => {
  test("waits when the health request fails", () => {
    expect(shouldRedirectAfterHealthPoll({ kind: "error" })).toBe(false);
  });

  test("waits when the server returns a non-success status", () => {
    expect(
      shouldRedirectAfterHealthPoll({
        kind: "response",
        ok: false,
      }),
    ).toBe(false);
  });

  test("waits while the server is still in install mode", () => {
    expect(
      shouldRedirectAfterHealthPoll({
        kind: "response",
        ok: true,
        mode: "install",
      }),
    ).toBe(false);
  });

  test("redirects only after the server returns success outside install mode", () => {
    expect(
      shouldRedirectAfterHealthPoll({
        kind: "response",
        ok: true,
        mode: "normal",
      }),
    ).toBe(true);
  });
});

describe("finishStepAfterHealthPoll", () => {
  const back = { kind: "response", ok: true, mode: "normal" } as const;

  test("waits while the server is down or still in install mode", () => {
    expect(finishStepAfterHealthPoll({ kind: "error" }, true)).toBe("wait");
    expect(
      finishStepAfterHealthPoll({ kind: "response", ok: true, mode: "install" }, false),
    ).toBe("wait");
  });

  test("redirects once the server is back and no dev token is shown", () => {
    expect(finishStepAfterHealthPoll(back, false)).toBe("redirect");
  });

  test("holds on the dev token instead of redirecting", () => {
    expect(finishStepAfterHealthPoll(back, true)).toBe("hold");
  });
});
