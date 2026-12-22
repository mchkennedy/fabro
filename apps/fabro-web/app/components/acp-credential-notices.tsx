import { Link } from "react-router";

import { agentsAwaitingViewerCredentials } from "../lib/acp-credential-notices";
import {
  useAcpSharedCredentialsCheck,
  useUserAcpCredentials,
} from "../lib/queries";

/**
 * Settings → ACP agents: a banner while the upgrade to per-user credentials
 * left the viewer without their own for an agent whose shared credential it
 * discarded, and the shared-credentials warnings of the server diagnostics.
 */
export function AcpCredentialNotices() {
  const credentials = useUserAcpCredentials();
  const check = useAcpSharedCredentialsCheck();
  const awaiting = agentsAwaitingViewerCredentials(credentials.data?.data ?? []);
  const warnings =
    check.data?.status === "warning"
      ? (check.data.details ?? []).filter((detail) => detail.warn)
      : [];
  if (awaiting.length === 0 && warnings.length === 0) return null;
  return (
    <div className="space-y-3">
      {awaiting.length > 0 && (
        <div
          role="status"
          className="rounded-md border border-amber/40 bg-amber/10 px-4 py-3 text-sm text-fg-2"
        >
          Fabro now runs ACP agents on each person&apos;s own account. The shared
          credential of {awaiting.map((agent) => agent.display_name).join(", ")}{" "}
          was removed, because nothing said whose account it was.{" "}
          <Link to="/profile/acp-credentials" className="text-teal-500 hover:underline">
            Connect your own
          </Link>{" "}
          to use {awaiting.length === 1 ? "it" : "them"}; until then your runs use
          the API agent.
        </div>
      )}
      {warnings.length > 0 && (
        <div
          role="status"
          className="rounded-md border border-line bg-panel/60 px-4 py-3 text-sm text-fg-2"
        >
          <p className="font-medium text-fg">
            Account credentials more than one person can reach
          </p>
          <ul className="mt-2 list-disc space-y-1 pl-5">
            {warnings.map((detail) => (
              <li key={detail.text}>{detail.text}</li>
            ))}
          </ul>
          {check.data?.remediation && (
            <p className="mt-2 text-fg-3">{check.data.remediation}</p>
          )}
        </div>
      )}
    </div>
  );
}
