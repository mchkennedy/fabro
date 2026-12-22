import { useSWRConfig } from "swr";
import type {
  CreateReleaseRequest,
  Project,
  Release,
  ReplaceReleaseRequest,
} from "@qltysh/fabro-api-client";

import { apiData, releasesApi } from "../../lib/api-client";
import { mutateRunListCaches } from "../../lib/board-cache";
import { queryKeys } from "../../lib/query-keys";
import { mutateReleaseCaches } from "../../lib/releases";

/** The part of a release a person decides, as a replacement leaves it alone. */
function replacement(release: Release): ReplaceReleaseRequest {
  return {
    version: release.version,
    name: release.name,
    target_date: release.target_date,
    cancelled: release.cancelled_at !== null,
  };
}

/**
 * Writes to a project's releases. Each one refreshes what is cached about them
 * and throws what the server answered, for the caller to show.
 */
export function useReleaseWrites(project: Project) {
  const { mutate } = useSWRConfig();

  /** Refresh the lists, and show `release` as the server just returned it. */
  function settle(release: Release): Release {
    mutateReleaseCaches(mutate, project.id);
    void mutate(queryKeys.projects.release(project.id, release.id), release, {
      revalidate: false,
    });
    return release;
  }

  /** `settle`, after a write that started a run. */
  function started(release: Release): Release {
    mutateRunListCaches(mutate);
    return settle(release);
  }

  return {
    plan: async (request: CreateReleaseRequest): Promise<Release> =>
      settle(await apiData(() => releasesApi.createRelease(project.id, request))),

    replace: async (release: Release, change: Partial<ReplaceReleaseRequest>): Promise<Release> =>
      settle(
        await apiData(() =>
          releasesApi.replaceRelease(project.id, release.id, `"${release.revision}"`, {
            ...replacement(release),
            ...change,
          }),
        ),
      ),

    remove: async (release: Release): Promise<void> => {
      await apiData(() =>
        releasesApi.deleteRelease(project.id, release.id, `"${release.revision}"`),
      );
      mutateReleaseCaches(mutate, project.id);
    },

    /**
     * Cut `release`, with the changes since `baseTag` when its track has no
     * earlier one. `fromBranch` is needed on a track that promotes another
     * one's releases, and skips them.
     */
    cut: async (
      release: Release,
      { baseTag, fromBranch }: { baseTag?: string; fromBranch?: boolean } = {},
    ): Promise<Release> =>
      started(
        await apiData(() =>
          releasesApi.cutRelease(project.id, release.id, {
            trigger: "web",
            ...(baseTag ? { base_tag: baseTag } : {}),
            ...(fromBranch ? { from_branch: true } : {}),
          }),
        ),
      ),

    /** Cut a release of `track` from the published release `candidate`. */
    promote: async (
      candidate: Pick<Release, "id">,
      track: string,
      baseTag?: string,
    ): Promise<Release> =>
      started(
        await apiData(() =>
          releasesApi.promoteRelease(project.id, candidate.id, {
            trigger: "web",
            track,
            ...(baseTag ? { base_tag: baseTag } : {}),
          }),
        ),
      ),

    /** Go back from `release` to the release `to`, or to the one the server finds. */
    rollBack: async (release: Pick<Release, "id">, to?: string): Promise<Release> =>
      started(
        await apiData(() =>
          releasesApi.rollbackRelease(project.id, release.id, {
            trigger: "web",
            ...(to ? { to } : {}),
          }),
        ),
      ),
  };
}
