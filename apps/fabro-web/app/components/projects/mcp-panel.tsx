import type { Project, ProjectMcpIntegration } from "@qltysh/fabro-api-client";

import { Panel, Row } from "../settings-panel";
import { IntegrationRow } from "../integration-status";
import {
  MCP_CLIENTS,
  MCP_CLIENT_LABELS,
  MCP_PROJECT_TOOLS,
  mcpGuide,
} from "../../lib/integration-guides";
import { ExampleList, IntegrationGuide } from "./integration-guide";

/** How a coding agent connects to Fabro and what it can do on a project. */
export function McpPanel({
  project,
  mcp,
}: {
  project: Project;
  mcp: ProjectMcpIntegration | undefined;
}) {
  const server = mcp?.server_url ?? null;
  return (
    <Panel title="Coding agents (MCP)">
      <IntegrationRow
        slug="mcp"
        name="Coding agents"
        help="Let Claude Code, Cursor or Windsurf list projects, see what is waiting and start runs."
      >
        <span className="font-mono text-xs text-fg-3">{server ?? "server URL not set"}</span>
      </IntegrationRow>
      <Row title="Sign in" help="Once per machine, with your Fabro account.">
        <ExampleList examples={[`fabro auth login --server ${server ?? "<server URL>"}`]} />
      </Row>
      <Row title="Add Fabro to your agent" help="Writes the agent's MCP configuration.">
        <div className="space-y-1.5">
          {MCP_CLIENTS.map((client) => (
            <div key={client} className="space-y-0.5">
              <div className="text-xs text-fg-3">{MCP_CLIENT_LABELS[client]}</div>
              <ExampleList examples={[`fabro mcp init ${client}`]} />
            </div>
          ))}
        </div>
      </Row>
      <Row title="Tools" help="What the agent can call.">
        <ul className="space-y-1">
          {MCP_PROJECT_TOOLS.map((tool) => (
            <li key={tool.name} className="text-xs/5">
              <span className="font-mono text-fg-2">{tool.name}</span>{" "}
              <span className="text-fg-3">{tool.description}</span>
            </li>
          ))}
        </ul>
      </Row>
      <div className="px-4 py-3">
        <IntegrationGuide guide={mcpGuide(server, project.name)} />
      </div>
    </Panel>
  );
}
