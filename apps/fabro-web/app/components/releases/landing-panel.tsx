import type {
  BranchDivergence,
  Project,
  Release,
  ReleaseLanding,
  ReleaseLevel,
} from "@qltysh/fabro-api-client";

import { plural } from "../../lib/plural";
import { Panel, Row } from "../settings-panel";

const LEVEL_LABELS: Record<ReleaseLevel["method"], string> = {
  fast_forward: "fast-forwarded",
  merge_back: "brought level by merging the default branch back into it",
  none: "already level",
};

/** Whether a release cut from an integration branch has reached the default branch. */
export function hasLanded(landing: ReleaseLanding): boolean {
  return landing.state === "merged" || landing.state === "landed";
}

/** A few words for a release that has not reached the default branch, for a list row. */
export function landingNote(release: Release): string | null {
  const { landing } = release;
  if (!landing || hasLanded(landing)) return null;
  return `Not landed on ${landing.into}`;
}

/** Where the landing is, in a sentence. */
function landingSummary(landing: ReleaseLanding): string {
  const pull = landing.pull_request;
  switch (landing.state) {
    case "not_opened":
      return `Published from ${landing.branch}, and not on ${landing.into} yet. Fabro opens a pull request that lands it.`;
    case "open":
      return `Not on ${landing.into} yet. Merge pull request #${pull?.number} with a merge commit to land it.`;
    case "closed":
      return `Not on ${landing.into}: pull request #${pull?.number} was closed without merging.`;
    case "merged":
      return `On ${landing.into}. Fabro is bringing ${landing.branch} level with it.`;
    case "landed":
      return `On ${landing.into}, and ${landing.branch} is level with it.`;
  }
}

/**
 * How a release cut from an integration branch reaches the default branch:
 * the landing pull request, what keeps it, and how the branch was brought
 * level afterwards.
 */
export function LandingPanel({ project, release }: { project: Project; release: Release }) {
  const { landing, divergence } = release;
  if (!landing) {
    // Not out yet: how far its branch is from the default branch.
    return divergence ? (
      <Panel title="Integration branch">
        <DivergenceNote project={project} divergence={divergence} />
      </Panel>
    ) : null;
  }
  const pull = landing.pull_request;
  const problem = landing.level?.problem ?? landing.problem;
  return (
    <Panel title="Landing">
      <div className="space-y-1.5 px-4 py-3.5 text-sm">
        <p className={hasLanded(landing) ? "text-fg-2" : "font-medium text-amber"}>
          {landingSummary(landing)}
        </p>
        {problem ? (
          <p role="alert" className="text-xs/5 text-coral">
            {problem}
          </p>
        ) : null}
      </div>
      <Row title="Pull request" help={`From the released commit to ${landing.into}.`}>
        {pull ? (
          <a href={pull.url} target="_blank" rel="noreferrer" className="text-mint hover:text-fg">
            #{pull.number}
            <span className="ml-1.5 text-xs text-fg-3">{pull.state}</span>
          </a>
        ) : (
          <span className="text-fg-muted">Not opened yet</span>
        )}
      </Row>
      {landing.level ? (
        <Row
          title={<span className="font-mono">{landing.branch}</span>}
          help="Brought level with the default branch after the landing, so that the next landing has only the next release."
        >
          {landing.level.problem
            ? `Not ${LEVEL_LABELS[landing.level.method]} yet`
            : LEVEL_LABELS[landing.level.method].replace(/^./, (first) => first.toUpperCase())}
        </Row>
      ) : null}
      <DivergenceNote project={project} divergence={divergence} />
    </Panel>
  );
}

/** How far an integration branch and the default branch have moved apart. */
export function DivergenceNote({
  project,
  divergence,
}: {
  project: Project;
  divergence: BranchDivergence | null;
}) {
  if (!divergence) return null;
  const { branch, default_branch: main } = divergence;
  if (!divergence.exists) {
    return (
      <p role="alert" className="px-4 py-2.5 text-xs/5 text-coral">
        This track cuts from <span className="font-mono">{branch}</span>, which GitHub no longer
        has. Save the track in the project's settings to make it again from{" "}
        <span className="font-mono">{main}</span>.
      </p>
    );
  }
  const compare = `https://github.com/${project.repository}/compare/${encodeURIComponent(main)}...${encodeURIComponent(branch)}`;
  return (
    <p className="px-4 py-2.5 text-xs/5 text-fg-3">
      Cut from the integration branch <span className="font-mono text-fg-2">{branch}</span>,{" "}
      <a href={compare} target="_blank" rel="noreferrer" className="text-mint hover:text-fg">
        {divergence.ahead_by} {plural(divergence.ahead_by, "commit", "commits")} ahead of{" "}
        <span className="font-mono">{main}</span> and {divergence.behind_by} behind
      </a>
      .
      {divergence.behind_by > 0 ? (
        <span className="text-amber">
          {" "}
          What merged into <span className="font-mono">{main}</span> directly is not in{" "}
          <span className="font-mono">{branch}</span>, and makes the next landing conflict until it
          is merged in.
        </span>
      ) : null}
    </p>
  );
}
