import { Link } from "react-router";
import type { PaginatedReleaseList, Project } from "@qltysh/fabro-api-client";

import {
  describeReleaseError,
  formatReleaseDate,
  headlineRelease,
  isReleasePublished,
  releasePath,
  releasesPath,
} from "../../lib/releases";
import { Panel } from "../settings-panel";
import { releaseDetail, ReleaseStatusLabel, TargetDate } from "./release-status";

/** The next or active release on a project's overview. */
export function HeadlineReleasePanel({
  project,
  releases,
  error,
}: {
  project: Project;
  releases: PaginatedReleaseList | undefined;
  error: unknown;
}) {
  const release = headlineRelease(releases?.data ?? []);
  const publishedAt = release?.publication?.published_at;
  return (
    <Panel title={release && isReleasePublished(release) ? "Last release" : "Next release"}>
      {release ? (
        <Link
          to={releasePath(project, release)}
          className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3 text-sm transition-colors hover:bg-overlay"
        >
          <ReleaseStatusLabel status={release.status} className="w-36 shrink-0" />
          <span className="min-w-0 flex-1">
            <span className="block truncate text-fg-2">
              <span className="font-mono">{release.tag}</span>
              {release.name ? ` ${release.name}` : ""}
            </span>
            {releaseDetail(release) ? (
              <span className="block truncate text-xs text-fg-3">{releaseDetail(release)}</span>
            ) : null}
          </span>
          <span className="shrink-0 text-xs text-fg-3">
            {!isReleasePublished(release) ? (
              <TargetDate release={release} />
            ) : publishedAt ? (
              formatReleaseDate(publishedAt)
            ) : null}
          </span>
        </Link>
      ) : (
        <p className="px-4 py-3.5 text-sm text-fg-muted">
          {releases
            ? "Nothing is planned or released yet."
            : error
              ? describeReleaseError(error, project).message
              : "Reading releases…"}
        </p>
      )}
      <div className="px-4 py-2.5 text-xs">
        <Link to={releasesPath(project)} className="text-mint hover:text-fg">
          See unreleased changes and all releases
        </Link>
      </div>
    </Panel>
  );
}
