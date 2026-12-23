import type {
  ActingUser,
  AuthSessionUser,
  RunAgentDefault,
  UserAcpCredentialListResponse,
} from "@qltysh/fabro-api-client";

import { defaultAgentWarning } from "./acp-fallback";

/**
 * Whether the signed-in viewer is `owner`: by identity when the session
 * carries one, else by login.
 */
export function viewerIsOwner(
  owner: ActingUser | null | undefined,
  viewer: AuthSessionUser | null | undefined,
): boolean {
  if (!owner || !viewer) return false;
  if (viewer.idpIssuer && viewer.idpSubject) {
    return owner.identity.issuer === viewer.idpIssuer
      && owner.identity.subject === viewer.idpSubject;
  }
  return owner.login === viewer.login;
}

/**
 * The warning beside an automation's owner, when its scheduled runs would run
 * their ACP stages on the API agent: it has no owner, or the viewer owns it
 * and has no credentials for the default agent. Another owner's credentials
 * are theirs alone, so they are not checked.
 */
export function automationOwnerWarning(
  owner: ActingUser | null | undefined,
  isViewer: boolean,
  runDefault: RunAgentDefault | undefined,
  credentials: UserAcpCredentialListResponse | undefined,
): string | null {
  if (runDefault?.backend !== "acp") return null;
  if (!owner) {
    return "With no owner, its scheduled runs use the API agent for ACP stages.";
  }
  if (!isViewer) return null;
  return defaultAgentWarning(runDefault, credentials);
}
