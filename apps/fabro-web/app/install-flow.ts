export type FinishHealthPollResult =
  | { kind: "error" }
  | { kind: "response"; ok: boolean; mode?: string };

export function shouldRedirectAfterHealthPoll(
  result: FinishHealthPollResult,
): boolean {
  return result.kind === "response" && result.ok && result.mode !== "install";
}

/**
 * What the finishing screen does after a health poll: keep waiting, go to
 * the restarted server, or stay put with the dev token on screen until the
 * operator continues (the sign-in page asks for that token).
 */
export function finishStepAfterHealthPoll(
  result: FinishHealthPollResult,
  hasDevToken: boolean,
): "wait" | "redirect" | "hold" {
  if (!shouldRedirectAfterHealthPoll(result)) return "wait";
  return hasDevToken ? "hold" : "redirect";
}
