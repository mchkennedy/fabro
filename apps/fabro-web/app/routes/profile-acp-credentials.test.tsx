import { afterEach, describe, expect, mock, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";

import type {
  UserAcpCredentialAgent,
  UserAcpCredentialListResponse,
} from "@qltysh/fabro-api-client";

let currentResponse: UserAcpCredentialListResponse | undefined;

const setMock = mock((_id: string, _body: unknown) => Promise.resolve({ data: undefined }));
const deleteMock = mock((_id: string) => Promise.resolve({ data: undefined }));
const mutateMock = mock((..._args: unknown[]) => Promise.resolve(undefined));

const actualQueries = await import("../lib/queries");
mock.module("../lib/queries", () => ({
  ...actualQueries,
  useUserAcpCredentials: () => ({ data: currentResponse, error: undefined }),
  useUserSlackLinks: () => ({ data: { data: [] }, error: undefined }),
}));

const actualApiClient = await import("../lib/api-client");
mock.module("../lib/api-client", () => ({
  ...actualApiClient,
  usersApi: {
    ...actualApiClient.usersApi,
    setUserAcpCredentials:    (id: string, body: unknown) => setMock(id, body),
    deleteUserAcpCredentials: (id: string) => deleteMock(id),
  },
}));

const actualSwr = await import("swr");
mock.module("swr", () => ({
  ...actualSwr,
  useSWRConfig: () => ({ mutate: mutateMock }),
}));

const { default: ProfileAcpCredentials } = await import("./profile-acp-credentials");

function agent(overrides: Partial<UserAcpCredentialAgent> = {}): UserAcpCredentialAgent {
  return {
    agent_id:     "claude",
    display_name: "Claude",
    credentials:  "per_user",
    slots:        [{ name: "CLAUDE_CODE_OAUTH_TOKEN", set: false, updated_at: null }],
    status:       "no_credentials",
    ...overrides,
  };
}

function textFromNode(node: ReturnType<TestRenderer.ReactTestRenderer["toJSON"]>): string {
  if (!node) return "";
  if (typeof node === "string") return node;
  if (Array.isArray(node)) return node.map(textFromNode).join(" ");
  return (node.children ?? []).map(textFromNode).join(" ");
}

const mounted: TestRenderer.ReactTestRenderer[] = [];

function render(): TestRenderer.ReactTestRenderer {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  let renderer!: TestRenderer.ReactTestRenderer;
  act(() => {
    renderer = TestRenderer.create(<ProfileAcpCredentials />);
  });
  mounted.push(renderer);
  return renderer;
}

function button(renderer: TestRenderer.ReactTestRenderer, label: string) {
  return renderer.root.findAll(
    (node) => node.type === "button" && textFromNode(node as never).includes(label),
  )[0];
}

afterEach(() => {
  for (const renderer of mounted.splice(0)) act(() => renderer.unmount());
  currentResponse = undefined;
  setMock.mockClear();
  deleteMock.mockClear();
  mutateMock.mockClear();
  delete (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT;
});

describe("ProfileAcpCredentials", () => {
  test("shows each agent's slots and why it cannot start yet", () => {
    currentResponse = {
      data: [
        agent(),
        agent({ agent_id: "local", display_name: "Local", credentials: "none", slots: [], status: "available" }),
        agent({ agent_id: "agy", display_name: "Antigravity", slots: [], status: "agent_has_no_slots" }),
      ],
    };
    const renderer = render();
    const text = textFromNode(renderer.toJSON());

    expect(text).toContain("CLAUDE_CODE_OAUTH_TOKEN");
    expect(text).toContain("Not set");
    expect(text).toContain("your runs use the API agent");
    expect(text).toContain("Needs no account");
    expect(text).toContain("an admin names one");
    expect(button(renderer, "Disconnect")).toBeUndefined();
  });

  test("saves only the values typed and refreshes the list", async () => {
    currentResponse = { data: [agent()] };
    const renderer = render();
    const input = renderer.root.findByProps({ "aria-label": "Value for CLAUDE_CODE_OAUTH_TOKEN" });
    expect(input.props.type).toBe("password");
    expect(button(renderer, "Save").props.disabled).toBe(true);

    act(() => input.props.onChange({ target: { value: "tok-1" } }));
    await act(async () => {
      await button(renderer, "Save").props.onClick();
    });

    expect(setMock).toHaveBeenCalledTimes(1);
    expect(setMock.mock.calls[0]).toEqual([
      "claude",
      { values: { CLAUDE_CODE_OAUTH_TOKEN: "tok-1" } },
    ]);
    expect(mutateMock.mock.calls[0]?.[0]).toEqual(["user", "acp-credentials"]);
  });

  test("disconnects an agent whose slots are set", async () => {
    currentResponse = {
      data: [
        agent({
          slots:  [{ name: "CLAUDE_CODE_OAUTH_TOKEN", set: true, updated_at: "2026-12-22T10:00:00Z" }],
          status: "available",
        }),
      ],
    };
    const renderer = render();
    expect(textFromNode(renderer.toJSON())).toContain("Connected");

    await act(async () => {
      await button(renderer, "Disconnect").props.onClick();
    });
    expect(deleteMock.mock.calls[0]?.[0]).toBe("claude");
  });
});
