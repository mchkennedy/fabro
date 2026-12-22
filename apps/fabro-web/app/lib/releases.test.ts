import { describe, expect, test } from "bun:test";

import { ApiError } from "./api-client";
import {
  deploymentsOf,
  makeDeployment,
  makeRelease,
  makeReleaseRun,
  makeRollback,
  makeSchedule,
} from "./release-fixtures";
import {
  activeRunIds,
  changesUnfollowed,
  describeReleaseError,
  formatReleaseDate,
  headlineRelease,
  isReleaseOpen,
  isOverdue,
  releaseCacheMatcher,
  releasePath,
  splitReleaseDraft,
} from "./releases";

const project = { id: "web-app", default_branch: "main" };

function refusal(status: number, code: string | null, detail: string): ApiError {
  return new ApiError({
    status,
    message: detail,
    requestId: null,
    body: { errors: [{ status: String(status), detail, ...(code ? { code } : {}) }] },
  });
}

describe("splitReleaseDraft", () => {
  test("separates what is published from what is not", () => {
    const draft = splitReleaseDraft(
      "Here it is.\n<!-- changelog:start -->\n## New\n\n- Retries\n<!-- changelog:end -->\n\n## Risk brief\n\n- none",
    );
    expect(draft?.notes).toBe("## New\n\n- Retries");
    expect(draft?.brief).toBe("Here it is.\n\n## Risk brief\n\n- none");
  });

  test("takes the last entry, as the workflow does when it publishes", () => {
    const entry = (text: string) => `<!-- changelog:start -->${text}<!-- changelog:end -->`;
    expect(splitReleaseDraft(`${entry("old")}\n${entry("new")}`)?.notes).toBe("new");
  });

  test("is null for text without a whole entry", () => {
    expect(splitReleaseDraft("Ready to publish?")).toBeNull();
    expect(splitReleaseDraft("<!-- changelog:start -->unfinished")).toBeNull();
    expect(splitReleaseDraft("<!-- changelog:start --> <!-- changelog:end -->")).toBeNull();
  });
});

describe("describeReleaseError", () => {
  const release = makeRelease({ run: makeReleaseRun() });
  const describe_ = (status: number, code: string | null, detail = "the server's reason") =>
    describeReleaseError(refusal(status, code, detail), project, release);

  test("says what to do about each refusal", () => {
    expect(describe_(409, "release_run_active").link?.to).toBe("/runs/run-rel");
    expect(describe_(409, "tag_exists").message).toContain("Tag v1.5.0 is already on GitHub");
    expect(describe_(409, "tag_exists").message).toContain("Choose another version");
    expect(describe_(409, "release_exists").message).toContain("choose another version");
    expect(describe_(409, "release_cancelled").message).toContain("Restore it first");
    expect(describe_(422, "branch_not_found").link?.to).toBe("/projects/web-app/settings");
    expect(describe_(422, "base_tag_not_found").message).toContain("Refresh the unreleased changes");
    expect(describe_(502, "github_error").message).toContain("Try again in a moment");
    expect(describe_(503, "host_not_configured").link?.to).toBe("/settings/integrations");
  });

  test("keeps the server's instruction for a missing workflow", () => {
    const view = describe_(
      404,
      "workflow_not_found",
      "acme/web-app has no workflow release. Add one by running `fabro repo init --pack sdlc`.",
    );
    expect(view.message).toContain("fabro repo init --pack sdlc");
    expect(view.link?.to).toBe("/projects/web-app/settings");
  });

  test("tells a stale revision from the other conflicts", () => {
    expect(describe_(409, null, "release revision is stale: rel-1").message).toContain(
      "Someone else changed this",
    );
    expect(describe_(422, null, "release name must be at most 200 characters").message).toBe(
      "Release name must be at most 200 characters.",
    );
    expect(describeReleaseError(new Error("boom"), project).message).toContain("Please try again");
  });
});

describe("releases", () => {
  test("the headline is what needs a person first", () => {
    const planned = makeRelease({ version: "1.7.0" });
    const running = makeRelease({ version: "1.6.0", status: "in_progress" });
    const waiting = makeRelease({ version: "1.5.0", status: "waiting_for_approval" });
    const published = makeRelease({ version: "1.4.0", status: "published" });
    const cancelled = makeRelease({ version: "1.3.0", status: "cancelled" });
    expect(headlineRelease([planned, running, waiting, published])).toBe(waiting);
    expect(headlineRelease([planned, running, published])).toBe(running);
    const approved = makeRelease({ status: "approved" });
    expect(headlineRelease([planned, approved, running, published])).toBe(approved);
    const asked = makeRelease({ version: "1.8.0", schedule: makeSchedule({ due: true, automatic: false }) });
    expect(headlineRelease([planned, running, asked])).toBe(asked);
    const automatic = makeRelease({ schedule: makeSchedule({ due: true }) });
    expect(headlineRelease([automatic, running])).toBe(running);
    expect(headlineRelease([planned, published])).toBe(planned);
    expect(headlineRelease([cancelled, published])).toBe(published);

    const deployed = makeRelease({ version: "1.4.1", status: "deployed" });
    expect(headlineRelease([planned, deployed, published])).toBe(planned);
    expect(headlineRelease([cancelled, deployed, published])).toBe(deployed);
    expect(isReleaseOpen(deployed)).toBe(false);
    expect(headlineRelease([cancelled])).toBeUndefined();
  });

  test("only runs that are going are followed", () => {
    const run = makeReleaseRun();
    expect(
      activeRunIds([
        makeRelease({ status: "in_progress", run }),
        makeRelease({ status: "failed", run: makeReleaseRun({ id: "run-old" }) }),
        makeRelease(),
      ]),
    ).toEqual(["run-rel"]);
  });

  test("a date keeps its day in every time zone", () => {
    expect(formatReleaseDate("2026-03-07")).toBe("Mar 7, 2026");
    expect(formatReleaseDate("2026-02-25T23:30:00Z")).toBe("Feb 25, 2026");
  });

  test("only an open release can be overdue, from the day after its date", () => {
    const release = makeRelease({ target_date: "2026-12-10" });
    expect(isOverdue(release, new Date(2026, 11, 10, 23))).toBe(false);
    expect(isOverdue(release, new Date(2026, 11, 11))).toBe(true);
    // Fabro has a schedule for it, and says "due" itself.
    expect(isOverdue({ ...release, schedule: makeSchedule() }, new Date(2026, 11, 11))).toBe(false);
    expect(isOverdue({ ...release, status: "published" }, new Date(2026, 11, 11))).toBe(false);
  });

  test("a tag with a slash stays one path segment", () => {
    expect(releasePath(project, { id: "api/v1.0.0" })).toBe("/projects/web-app/releases/api%2Fv1.0.0");
  });

  test("the cache matcher covers one project's releases and nothing else", () => {
    const matches = releaseCacheMatcher("web-app");
    expect(matches(["projects", "releases", "web-app", { limit: 50, offset: 0 }])).toBe(true);
    expect(matches(["projects", "release", "web-app", "rel-1"])).toBe(true);
    expect(matches(["projects", "unreleased", "web-app"])).toBe(true);
    expect(matches(["projects", "planned-items", "web-app"])).toBe(true);
    expect(matches(["projects", "releases", "other", {}])).toBe(false);
    expect(matches(["projects", "runs", "web-app", {}])).toBe(false);
  });
});

describe("What a page follows", () => {
  const now = Date.parse("2026-12-05T12:00:00Z");
  const deployed = (deployment: Parameters<typeof makeDeployment>[0]) =>
    makeRelease({ status: "deployed", deployments: deploymentsOf(makeDeployment(deployment)) });

  test("the runs that roll a release back, while they are going", () => {
    const rolling = (status: "waiting_for_approval" | "rolled_back") =>
      makeRelease({ status: "deployed", rollbacks: [makeRollback({ status })] });
    expect(activeRunIds([rolling("waiting_for_approval")])).toEqual(["run-back"]);
    expect(activeRunIds([rolling("rolled_back")])).toEqual([]);
  });

  test("a deployment that is going, unless it has said nothing for a day", () => {
    const going = (created_at: string) =>
      changesUnfollowed(deployed({ state: "in_progress", deployed_at: null, created_at }), now);
    expect(going("2026-12-05T11:00:00Z")).toBe(true);
    expect(going("2026-12-03T11:00:00Z")).toBe(false);
    expect(changesUnfollowed(deployed({}), now)).toBe(false);
  });

  test("a rollback that is done, until GitHub reports what runs", () => {
    const rollbacks = [
      makeRollback({
        status: "rolled_back",
        run: makeReleaseRun({ completed_at: "2026-12-05T11:50:00Z" }),
      }),
    ];
    const running = { ...deployed({}), rollbacks };
    expect(changesUnfollowed(running, now)).toBe(true);
    expect(changesUnfollowed({ ...running, status: "published" }, now)).toBe(false);
    expect(changesUnfollowed({ ...deployed({ deployed_at: "2026-12-05T11:55:00Z" }), rollbacks }, now)).toBe(false);
  });
});
