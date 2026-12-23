import type { AcpAgent, AcpAgentOptions } from "@qltysh/fabro-api-client";

/** Test fixture: a saved ACP agent whose options were never detected. */
export function makeAcpAgent(overrides: Partial<AcpAgent> = {}): AcpAgent {
  return {
    id:               "claude",
    revision:         "a".repeat(64),
    display_name:     "Claude",
    description:      "Claude Code through claude-agent-acp.",
    command:          ["claude-agent-acp"],
    env_keys:         ["ANTHROPIC_BASE_URL"],
    credential_env:   [],
    credentials:      "per_user",
    model:            null,
    reasoning_effort: null,
    read_only_mode:   null,
    detected:         null,
    ...overrides,
  };
}

/** Test fixture: what an agent offered when its options were detected. */
export function makeAcpAgentOptions(overrides: Partial<AcpAgentOptions> = {}): AcpAgentOptions {
  return {
    detected_at:              "2026-04-09T12:00:00Z",
    environment_id:           "default",
    protocol_version:         1,
    models:                   [
      { value: "opus", name: "Opus 5.5", group: "Anthropic" },
      { value: "sonnet", name: "Sonnet 5.5", group: "Anthropic" },
      { value: "auto", name: "Auto" },
    ],
    current_model:            "sonnet",
    reasoning_efforts:        [
      { value: "low", name: "Low" },
      { value: "high", name: "High" },
    ],
    current_reasoning_effort: "low",
    modes:                    [
      { value: "default", name: "Default" },
      { value: "plan", name: "Plan" },
    ],
    ...overrides,
  };
}
