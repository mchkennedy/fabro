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

/**
 * Whether the signed-in user is an admin of the server, as `/auth/me` says.
 * The app shell always provides it. A page rendered without the shell (a
 * test) sees the admin's view; the server refuses what a non-admin may not
 * do either way.
 */
const AdminContext = createContext<boolean>(true);

export function AdminProvider({
  value,
  children,
}: {
  value: boolean;
  children: React.ReactNode;
}) {
  return <AdminContext.Provider value={value}>{children}</AdminContext.Provider>;
}

/**
 * Whether the user may change the ACP agents, the default agent for runs,
 * environments, the MCP server catalog and server secrets. Demo mode shows
 * the controls; its writes are never stored.
 */
export function useMayConfigureServer(): boolean {
  const admin = use(AdminContext);
  return useDemoMode() || admin;
}
