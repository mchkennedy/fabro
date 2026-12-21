import { useSWRConfig } from "swr";
import type {
  CreatePlannedItemRequest,
  PlannedItem,
  Project,
  Release,
  UpdatePlannedItemRequest,
} from "@qltysh/fabro-api-client";

import { apiData, releasesApi } from "../../lib/api-client";
import { queryKeys } from "../../lib/query-keys";
import { mutateReleaseCaches } from "../../lib/releases";

/**
 * Writes to what is planned into a project's releases. Each one refreshes what
 * is cached about them and throws what the server answered, for the caller to
 * show.
 */
export function usePlanWrites(project: Project) {
  const { mutate } = useSWRConfig();

  async function write<T>(call: Parameters<typeof apiData<T>>[0]): Promise<T> {
    const answer = await apiData(call);
    mutateReleaseCaches(mutate, project.id);
    return answer;
  }

  async function carry(call: Parameters<typeof apiData<Release>>[0]): Promise<Release> {
    const release = await write(call);
    void mutate(queryKeys.projects.release(project.id, release.id), release, {
      revalidate: false,
    });
    return release;
  }

  return {
    create: (request: CreatePlannedItemRequest) =>
      write(() => releasesApi.createPlannedItem(project.id, request)),

    update: (item: PlannedItem, change: UpdatePlannedItemRequest) =>
      write(() => releasesApi.updatePlannedItem(project.id, item.key, change)),

    remove: (item: PlannedItem) =>
      write(() => releasesApi.deletePlannedItem(project.id, item.key)),

    attach: (item: PlannedItem, runId: string) =>
      write(() => releasesApi.attachPlannedItemRun(project.id, item.key, { run_id: runId })),

    detach: (item: PlannedItem, runId: string) =>
      write(() => releasesApi.detachPlannedItemRun(project.id, item.key, runId)),

    /** Where `item` goes when `release` is published without it. */
    carryOver: (release: Release, item: PlannedItem, to: string | null) =>
      carry(() =>
        releasesApi.setReleaseCarryOver(project.id, release.id, item.key, { release_id: to }),
      ),

    /** Let `item` go to the next planned release again. */
    clearCarryOver: (release: Release, item: PlannedItem) =>
      carry(() => releasesApi.clearReleaseCarryOver(project.id, release.id, item.key)),
  };
}
