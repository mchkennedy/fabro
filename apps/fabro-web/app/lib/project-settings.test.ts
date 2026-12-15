import { describe, expect, test } from "bun:test";

import { makeIntegrations, makeProject } from "./project-fixtures";
import {
  githubChecks,
  replaceRequest,
  toggleNotify,
  withGithub,
  withSlack,
  withTriggerWorkflow,
} from "./project-settings";

describe("project settings requests", () => {
  test("a replace request fills in settings the stored project leaves out", () => {
    const project = makeProject({ settings: { version: 1 } });

    const request = replaceRequest(project, { name: "Renamed" });

    expect(request.name).toBe("Renamed");
    expect(request.default_branch).toBe("main");
    expect(request.settings.trigger_workflows).toEqual(["brief", "explore"]);
    expect(request.settings.github).toEqual({
      comment_commands: true,
      label_triggers: false,
      max_active_triggered_runs: 3,
    });
    expect(request.settings.slack?.allow_start).toBe(true);
  });

  test("GitHub and Slack changes keep the other settings", () => {
    const project = makeProject();

    const github = withGithub(project, { label_triggers: true });
    expect(github.settings.github?.label_triggers).toBe(true);
    expect(github.settings.github?.comment_commands).toBe(true);
    expect(github.settings.slack).toEqual(project.settings.slack);

    const slack = withSlack(project, { channel_id: "C0123ABCD", channel_name: "eng" });
    expect(slack.settings.slack?.channel_id).toBe("C0123ABCD");
    expect(slack.settings.slack?.notify).toEqual(["run.completed", "run.failed"]);
    expect(slack.settings.github).toEqual(project.settings.github);
  });

  test("trigger workflows are added once and removed", () => {
    const project = makeProject();

    expect(withTriggerWorkflow(project, "deploy", true).settings.trigger_workflows).toEqual([
      "brief",
      "explore",
      "deploy",
    ]);
    expect(withTriggerWorkflow(project, "brief", true).settings.trigger_workflows).toEqual([
      "brief",
      "explore",
    ]);
    expect(withTriggerWorkflow(project, "brief", false).settings.trigger_workflows).toEqual([
      "explore",
    ]);
  });

  test("notify events keep their canonical order", () => {
    expect(toggleNotify(["run.failed"], "run.started", true)).toEqual([
      "run.started",
      "run.failed",
    ]);
    expect(toggleNotify(["run.started", "run.failed"], "run.started", false)).toEqual([
      "run.failed",
    ]);
  });
});

describe("GitHub checks", () => {
  test("a ready project passes every check", () => {
    const checks = githubChecks(makeIntegrations().github);
    expect(checks.every((check) => check.ok)).toBe(true);
    expect(checks).toHaveLength(3);
  });

  test("an unreachable repository skips the permission check", () => {
    const checks = githubChecks(
      makeIntegrations({ github: { repository_access: false } }).github,
    );
    expect(checks.map((check) => check.ok)).toEqual([false, true]);
  });

  test("missing permissions and events are named, and polling skips events", () => {
    const github = makeIntegrations({
      github: { missing_permissions: ["issues: write"], missing_events: ["push"] },
    }).github;
    const texts = githubChecks(github).map((check) => check.text);
    expect(texts.some((text) => text.includes("issues: write"))).toBe(true);
    expect(texts.some((text) => text.includes("push"))).toBe(true);

    const polling = githubChecks({ ...github, delivery_mode: "poll" });
    expect(polling.some((check) => check.text.includes("push"))).toBe(false);
  });

  test("an unconfigured server says so and nothing else", () => {
    const checks = githubChecks(makeIntegrations({ github: { configured: false } }).github);
    expect(checks).toEqual([{ ok: false, text: "GitHub is not configured on this server." }]);
  });
});
