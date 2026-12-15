import { useState } from "react";
import { useSWRConfig } from "swr";
import type { Project, ReplaceProjectRequest } from "@qltysh/fabro-api-client";

import { useToast } from "../toast";
import { ApiError, apiData, projectsApi } from "../../lib/api-client";
import { queryKeys } from "../../lib/query-keys";

/**
 * Save a change to `project` against its current revision, then refresh the
 * project and its integration status. Failures are shown as a toast.
 */
export function useSaveProject(project: Project) {
  const { mutate } = useSWRConfig();
  const toast = useToast();
  const [saving, setSaving] = useState(false);

  async function save(request: ReplaceProjectRequest, message?: string): Promise<boolean> {
    setSaving(true);
    try {
      const updated = await apiData(() =>
        projectsApi.replaceProject(project.id, `"${project.revision}"`, request),
      );
      await mutate(queryKeys.projects.detail(project.id), updated, { revalidate: false });
      void mutate(queryKeys.projects.integrations(project.id));
      void mutate(queryKeys.projects.list());
      if (message) toast.push({ message });
      return true;
    } catch (cause) {
      toast.push({
        tone: "error",
        message:
          cause instanceof ApiError && cause.status === 412
            ? "Someone else changed this project. Reload to see their change."
            : cause instanceof ApiError && cause.message
              ? cause.message
              : "Couldn't save the project. Please try again.",
      });
      return false;
    } finally {
      setSaving(false);
    }
  }

  return { save, saving };
}
