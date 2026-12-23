import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import type { SandboxProviderAccount } from "@qltysh/fabro-api-client";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";

import { setupReactTestEnv, textContent } from "../lib/test-utils";

let providers: Record<string, { enabled: boolean }> = {};
let secretNames: string[] = [];
let secretsError: Error | undefined;
let renderer: TestRenderer.ReactTestRenderer;
let teardown: () => void;

const account: SandboxProviderAccount = {
  can_start: true,
  plan:      "pro",
  spend_31d: { billed_seconds: 5400, cost: { usd_micros: 54_000, source: "provider" } },
};

mock.module("../lib/queries", () => ({
  useServerSettings:         () => ({ data: { server: { sandbox: { providers } } } }),
  useSandboxProviderAccount: () => ({ data: account }),
  useSecrets:                () =>
    secretsError
      ? { error: secretsError }
      : { data: { data: secretNames.map((name) => ({ name })) } },
}));

const { default: SettingsSandboxes } = await import("./settings-sandboxes");
const { AdminProvider } = await import("../lib/flags");
mock.restore();

function render({ admin }: { admin: boolean }) {
  act(() => {
    renderer = TestRenderer.create(
      <AdminProvider value={admin}>
        <MemoryRouter initialEntries={["/settings/sandboxes"]}>
          <SettingsSandboxes />
        </MemoryRouter>
      </AdminProvider>,
    );
  });
  const show = renderer.root.findAll(
    (node) => node.type === "button" && textContent(node).includes("disabled provider"),
  );
  if (show.length > 0) act(() => show[0].props.onClick());
  return textContent(renderer.root);
}

function addSecretLinks(): string[] {
  return renderer.root
    .findAll((node) => node.type === "a" && textContent(node).includes("Add secret"))
    .map((node) => node.props.href as string);
}

describe("SettingsSandboxes", () => {
  beforeEach(() => {
    teardown = setupReactTestEnv();
    secretNames = [];
    secretsError = undefined;
  });

  afterEach(() => {
    act(() => renderer?.unmount());
    teardown();
  });

  test("an admin is offered to add the Boat key", () => {
    providers = { docker: { enabled: true }, boat: { enabled: false } };
    render({ admin: true });
    expect(addSecretLinks()).toEqual(["/settings/secrets/new?name=BOAT_API_KEY"]);
  });

  test("a non-admin is not offered to add a provider's key", () => {
    providers = { docker: { enabled: true }, daytona: { enabled: false }, boat: { enabled: false } };
    const text = render({ admin: false });
    expect(addSecretLinks()).toEqual([]);
    expect(text).toContain("Boat");
    expect(text).toContain("Disabled");
  });

  test("a non-admin still reads the Boat account and its spend", () => {
    providers = { docker: { enabled: true }, boat: { enabled: true } };
    secretNames = ["BOAT_API_KEY"];
    const text = render({ admin: false });
    expect(text).toContain("Boat account");
    expect(text).toContain("Spend on Fabro runs");
    expect(text).not.toContain("Needs BOAT_API_KEY");
  });

  // Boat is enabled by default, before its key is saved: the page that the
  // server's errors and the docs send people to must offer to add it.
  test("an admin is offered to add the key an enabled provider lacks", () => {
    providers = { docker: { enabled: true }, boat: { enabled: true } };
    const text = render({ admin: true });
    expect(addSecretLinks()).toEqual(["/settings/secrets/new?name=BOAT_API_KEY"]);
    expect(text).toContain("Needs BOAT_API_KEY");
    expect(text).not.toContain("Boat account");
  });

  test("a non-admin is told which key an enabled provider lacks", () => {
    providers = { docker: { enabled: true }, boat: { enabled: true } };
    const text = render({ admin: false });
    expect(addSecretLinks()).toEqual([]);
    expect(text).toContain("Needs BOAT_API_KEY");
  });

  test("a provider whose key is stored is not offered another", () => {
    providers = { docker: { enabled: true }, boat: { enabled: true }, daytona: { enabled: false } };
    secretNames = ["BOAT_API_KEY", "DAYTONA_API_KEY"];
    render({ admin: true });
    expect(addSecretLinks()).toEqual([]);
  });

  test("an unreadable secret list reports no key missing and leaves the account to answer", () => {
    providers = { docker: { enabled: true }, boat: { enabled: true } };
    secretsError = new Error("secrets unavailable");
    const text = render({ admin: true });
    expect(addSecretLinks()).toEqual([]);
    expect(text).not.toContain("Needs BOAT_API_KEY");
    expect(text).toContain("Boat account");
  });
});
