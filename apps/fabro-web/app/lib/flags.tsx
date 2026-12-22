import { createContext, use } from "react";

import { useDemoMode } from "./demo-mode";

/** The feature flags the signed-in user holds, as `/auth/me` says. */
const FlagsContext = createContext<readonly string[]>([]);

export function FlagsProvider({
  value,
  children,
}: {
  value: readonly string[];
  children: React.ReactNode;
}) {
  return <FlagsContext.Provider value={value}>{children}</FlagsContext.Provider>;
}

/** Turns integration branches on for a track. */
export const INTEGRATION_BRANCHES = "releases.integration_branches";

/** Whether the signed-in user holds `flag`. */
export function useFlag(flag: string): boolean {
  return use(FlagsContext).includes(flag);
}

/**
 * Whether the user may point a track at an integration branch. Demo mode
 * shows the field too, so that the feature can be seen; its writes are never
 * stored.
 */
export function useMaySetIntegrationBranch(): boolean {
  const held = useFlag(INTEGRATION_BRANCHES);
  return useDemoMode() || held;
}
