import { ExclamationTriangleIcon } from "@heroicons/react/20/solid";
import { Link } from "react-router";

import {
  backendFallbackReasonText,
  groupBackendFallbacks,
} from "../lib/acp-fallback";
import type { Stage } from "../lib/stage-sidebar";

export interface AcpFallbackNoticeProps {
  stages: readonly Stage[];
  /** The login of the user the run acts for, if any. */
  actingLogin: string | null;
  /** The login of the signed-in viewer, if known. */
  viewerLogin: string | null;
}

/**
 * Says which ACP stages ran on the API agent and why, with a link to the
 * viewer's ACP credentials when the run acts for them.
 */
export function AcpFallbackNotice({
  stages,
  actingLogin,
  viewerLogin,
}: AcpFallbackNoticeProps) {
  const groups = groupBackendFallbacks(stages);
  if (groups.length === 0) return null;
  const viewerIsActingUser = actingLogin != null && actingLogin === viewerLogin;
  const linkCredentials = viewerIsActingUser
    && groups.some((group) => group.reason === "no_credentials");

  return (
    <div
      role="status"
      className="flex items-start gap-2 rounded-md border border-amber/30 bg-amber/10 px-4 py-3 text-sm text-fg-2"
    >
      <ExclamationTriangleIcon className="mt-0.5 size-4 shrink-0 text-amber" aria-hidden="true" />
      <div className="space-y-1">
        {groups.map((group) => {
          const stagesText = group.count === 1 ? "1 stage" : `${group.count} stages`;
          const modelText = group.model ? ` (${group.model})` : "";
          const reason = backendFallbackReasonText(
            { agent: group.agent ?? undefined, reason: group.reason },
            actingLogin,
          );
          return (
            <p key={`${group.agent}:${group.reason}:${group.model}`}>
              {stagesText} ran on the API agent{modelText}: {reason}.
            </p>
          );
        })}
        {linkCredentials && (
          <p>
            <Link
              to="/profile/acp-credentials"
              className="text-teal-500 hover:text-teal-300"
            >
              Add your ACP credentials
            </Link>
          </p>
        )}
      </div>
    </div>
  );
}
