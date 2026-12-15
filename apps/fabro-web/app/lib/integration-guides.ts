// "How to use this" text for each integration, shared by project settings
// and the onboarding wizard so the two never drift.

export type GuideSection = {
  title: string;
  /** Plain sentences. */
  lines: string[];
  /** Commands or messages to copy, shown as code. */
  examples?: string[];
};

export type Guide = {
  summary: string;
  sections: GuideSection[];
};

export const MCP_CLIENTS = ["claude", "cursor", "windsurf"] as const;
export type McpClient = (typeof MCP_CLIENTS)[number];

export const MCP_CLIENT_LABELS: Record<McpClient, string> = {
  claude: "Claude Code",
  cursor: "Cursor",
  windsurf: "Windsurf",
};

/** The project tools a coding agent gets from `fabro mcp start`. */
export const MCP_PROJECT_TOOLS: { name: string; description: string }[] = [
  { name: "fabro_project_list", description: "List projects, or find one by repository." },
  {
    name: "fabro_project_get",
    description: "A project with its workflows and what needs a response.",
  },
  { name: "fabro_project_run_create", description: "Start a workflow on a project." },
  { name: "fabro_run_search", description: "Find runs, optionally within one project." },
];

function listOrNone(workflows: string[]): string {
  return workflows.length > 0 ? workflows.join(", ") : "none yet";
}

export function githubGuide(workflows: string[]): Guide {
  const example = workflows[0] ?? "brief";
  return {
    summary: "How to use this",
    sections: [
      {
        title: "Start a workflow from an issue or pull request",
        lines: [
          `Comment \`/fabro <workflow> <request>\` on an issue or pull request. Workflows GitHub may start: ${listOrNone(workflows)}.`,
          "Only people with write access to the repository can start runs. Comments from others, and from bots, get no reply; the project's last delivery shows why.",
          "Fabro replies once in the same thread, with a link to the run or the reason nothing started. Follow the run from the link or the project page.",
        ],
        examples: [
          "/fabro brief why does login take five seconds?",
          "/fabro explore what would it take to support SSO?",
        ],
      },
      {
        title: "Start a workflow with a label",
        lines: [
          `With label triggers on, labeling an issue \`fabro:${example}\` starts that workflow with the issue as the request.`,
        ],
      },
    ],
  };
}

export function slackGuide(workflows: string[], allowStart: boolean): Guide {
  const lines = [
    "Mention the bot in the project's channel. Fabro answers in a thread.",
    allowStart
      ? `Members of the channel may start: ${listOrNone(workflows)}.`
      : "Starting workflows from Slack is off for this project; turn it on below.",
    "Questions and approvals from a run arrive as buttons. Answer a freeform question by replying in its thread.",
    "A run started from Slack posts its updates in the thread it was started from.",
  ];
  return {
    summary: "How to use this",
    sections: [
      {
        title: "Commands",
        lines,
        examples: [
          "@Fabro status",
          "@Fabro waiting",
          "@Fabro projects",
          "@Fabro brief why are checkout errors up this week?",
          "@Fabro run <workflow> <request>",
        ],
      },
    ],
  };
}

export function mcpGuide(serverUrl: string | null | undefined, project: string): Guide {
  const server = serverUrl ?? "<server URL>";
  return {
    summary: "How to use this",
    sections: [
      {
        title: "Connect a coding agent",
        lines: [
          "Sign in to this server once, then add Fabro to your agent.",
        ],
        examples: [
          `fabro auth login --server ${server}`,
          ...MCP_CLIENTS.map((client) => `fabro mcp init ${client}`),
        ],
      },
      {
        title: "Ask your agent",
        lines: ["The agent finds the project from the repository you have open, or by name."],
        examples: [
          "List my Fabro projects",
          `What is waiting on me in ${project}?`,
          `Start a brief in ${project} about why the nightly build is slow`,
        ],
      },
    ],
  };
}

/** Where to find the two Slack tokens, for the workspace connection form. */
export const SLACK_TOKEN_HELP: string[] = [
  "Create the app from the manifest: it asks for the right scopes and turns on Socket Mode.",
  "Install it to your workspace, then copy the Bot User OAuth Token (xoxb-…) from OAuth & Permissions.",
  "Under Basic Information → App-Level Tokens, create a token with the connections:write scope (xapp-…).",
];
