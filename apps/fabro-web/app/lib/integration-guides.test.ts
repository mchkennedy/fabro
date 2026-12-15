import { describe, expect, test } from "bun:test";

import { githubGuide, mcpGuide, slackGuide } from "./integration-guides";

function text(guide: ReturnType<typeof githubGuide>): string {
  return guide.sections
    .flatMap((section) => [section.title, ...section.lines, ...(section.examples ?? [])])
    .join("\n");
}

describe("integration guides", () => {
  test("GitHub names the allowed workflows and the label for the first", () => {
    const guide = text(githubGuide(["brief", "explore"]));
    expect(guide).toContain("brief, explore");
    expect(guide).toContain("fabro:brief");
    expect(text(githubGuide([]))).toContain("none yet");
  });

  test("Slack says when starting is off", () => {
    expect(text(slackGuide(["brief"], true))).toContain("may start: brief");
    expect(text(slackGuide(["brief"], false))).toContain("is off for this project");
  });

  test("MCP uses the server URL and the project name", () => {
    const guide = text(mcpGuide("https://fabro.example.com", "Web app"));
    expect(guide).toContain("fabro auth login --server https://fabro.example.com");
    expect(guide).toContain("fabro mcp init cursor");
    expect(guide).toContain("What is waiting on me in Web app?");
    expect(text(mcpGuide(null, "Web app"))).toContain("<server URL>");
  });
});
