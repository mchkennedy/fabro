import type { UserAcpCredentialAgent } from "@qltysh/fabro-api-client";

/**
 * The agents whose shared account credential the upgrade discarded and for
 * which the viewer has not connected their own: Settings → ACP agents asks
 * them to, until they have.
 */
export function agentsAwaitingViewerCredentials(
  entries: readonly UserAcpCredentialAgent[],
): UserAcpCredentialAgent[] {
  return entries.filter(
    (entry) => entry.shared_value_discarded && entry.status !== "available",
  );
}
