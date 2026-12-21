import { Link } from "react-router";
import type { ApiQuestion } from "@qltysh/fabro-api-client";

import { splitReleaseDraft } from "../../lib/releases";
import { Markdown } from "../markdown";
import { Panel } from "../settings-panel";

/**
 * What the release workflow shows at its gate, to be read before answering:
 * the notes as they will be published, and the risk brief. A workflow that
 * was changed to show something else has it shown whole.
 */
export function GateEvidence({ runId, question }: { runId: string; question: ApiQuestion }) {
  const text = question.context_display?.trim();
  if (!text) {
    return (
      <Panel title="Draft release notes">
        <p className="px-4 py-3.5 text-sm text-fg-3">
          The workflow showed no draft with its question.{" "}
          <Link
            to={`/runs/${encodeURIComponent(runId)}/stages`}
            className="text-mint hover:text-fg"
          >
            Look through the run's stages
          </Link>{" "}
          before you answer.
        </p>
      </Panel>
    );
  }
  const draft = splitReleaseDraft(text);
  if (!draft) {
    return (
      <Panel title="From the release workflow">
        <div className="px-4 py-3.5">
          <Markdown content={text} />
        </div>
      </Panel>
    );
  }
  return (
    <>
      <Panel title="Draft release notes">
        <div className="px-4 py-3.5">
          <Markdown content={draft.notes} />
        </div>
        <p className="px-4 py-2.5 text-xs text-fg-3">
          Published word for word if you approve. To change them, type what to change in your answer.
        </p>
      </Panel>
      {draft.brief ? (
        <Panel title="For the approver, not published">
          <div className="px-4 py-3.5">
            <Markdown content={draft.brief} />
          </div>
        </Panel>
      ) : null}
    </>
  );
}
