import { afterEach, describe, expect, mock, test } from "bun:test";
import type { ReactNode } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter, Route, Routes } from "react-router";

import type { SandboxDetails } from "@qltysh/fabro-api-client";

let currentDetails: SandboxDetails | null = null;
let currentRunState: any = null;
let currentRun: any = null;
let startRunSandbox = mock((_id: string): Promise<any> => Promise.resolve({ data: null }));
const mutateDetails = mock((_details?: unknown, _options?: unknown) => Promise.resolve(null));
let currentLoading = false;
let currentError: Error | null = null;
let currentMetrics: any = undefined;
let metricsRequestedFor: string | undefined;
const BOAT_SIZES = [
  { name: "small", label: "Small", cpu: 2, memory_gb: 4, disk_gb: 50, available: true },
  { name: "default", label: "Default", cpu: 4, memory_gb: 8, disk_gb: 50, available: true },
];

mock.module("../lib/queries", () => ({
  useRun: () => ({
    data:         currentRun,
    error:        null,
    isLoading:    false,
    isValidating: false,
    mutate:       mock(() => Promise.resolve(null)),
  }),
  useRunState: () => ({
    data:         currentRunState,
    error:        null,
    isLoading:    false,
    isValidating: false,
    mutate:       mock(() => Promise.resolve(currentRunState)),
  }),
  useRunSandboxMetrics: (id: string | undefined) => {
    metricsRequestedFor = id;
    return { data: id ? currentMetrics : undefined, error: undefined };
  },
  useSandboxProviderSizes: (kind: string | null) => ({
    data:  kind === "boat" ? { data: BOAT_SIZES } : undefined,
    error: undefined,
  }),
  useRunSandboxDetails: () => ({
    data:         currentDetails,
    error:        currentError,
    isLoading:    currentLoading,
    isValidating: false,
    mutate:       mutateDetails,
  }),
  // FilesystemPanel and VncPanel import these. They never run in this
  // file's tests, but the export shape needs to exist for module evaluation.
  useSandboxFiles: () => ({
    data:         undefined,
    error:        undefined,
    isValidating: false,
    mutate:       mock(() => Promise.resolve()),
  }),
  useSandboxFile: () => ({
    data:   undefined,
    error:  undefined,
    mutate: mock(() => Promise.resolve()),
  }),
  useSandboxVncPreview: () => ({
    data:         undefined,
    error:        undefined,
    isLoading:    false,
    isValidating: false,
    mutate:       mock(() => Promise.resolve()),
  }),
  useSandboxServices: () => ({
    data:         undefined,
    error:        undefined,
    isLoading:    false,
    isValidating: false,
    mutate:       mock(() => Promise.resolve()),
  }),
}));

mock.module("../components/terminal-view", () => ({
  // Render the leading slot so the mode toggle (now hosted inside each panel
  // header) is reachable from outer tab-presence assertions.
  default: ({ leading }: { leading?: ReactNode }) => <div data-terminal-view>{leading}</div>,
  TERMINAL_DOCK_CLEARANCE_CLASS: "",
}));

// Stub the services panel the same way as terminal-view: render only the
// leading slot so tab-presence assertions reach the mode toggle without
// pulling in the panel's own data-fetching dependencies.
mock.module("./run-sandbox/services-panel", () => ({
  default: ({ leading }: { leading?: ReactNode }) => <div data-services-panel>{leading}</div>,
}));

// Stub @pierre/trees and @pierre/diffs runtime so the filesystem panel can
// render in this test without pulling in shiki/highlighter modules. The
// filesystem panel's own behavior is exercised in filesystem-panel.test.tsx.
mock.module("@pierre/trees/react", () => ({
  FileTree:             () => <div data-test-id="file-tree-stub" />,
  useFileTree:          () => ({ model: { resetPaths: () => {} } }),
  useFileTreeSelection: () => [],
}));
mock.module("@pierre/trees", () => ({ themeToTreeStyles: () => ({}) }));
mock.module("@pierre/theme/pierre-dark", () => ({ default: {} }));
mock.module("@pierre/diffs/react", () => ({
  File: () => <div data-test-id="pierre-file-stub" />,
  Virtualizer: ({ children }: { children?: ReactNode }) => (
    <div data-test-id="pierre-virtualizer-stub">{children}</div>
  ),
  WorkerPoolContextProvider: ({ children }: { children?: ReactNode }) => (
    <div data-test-id="pierre-worker-pool-stub">{children}</div>
  ),
}));

const { default: RunSandbox, normalizeSandboxMode } =
  await import("./run-sandbox");
const { formatBytesAsMemory } = await import("../lib/format");
const { humanInTheLoopApi } = await import("../lib/api-client");
humanInTheLoopApi.startRunSandbox = (id: string) => startRunSandbox(id);
mock.restore();

const mountedRenderers: TestRenderer.ReactTestRenderer[] = [];

function sandboxDetails(
  overrides: {
    sandbox?: Partial<SandboxDetails["sandbox"]> & {
      runtime?: Partial<NonNullable<SandboxDetails["sandbox"]["runtime"]>>;
    };
    status?: Partial<SandboxDetails["status"]>;
    vnc_supported?: boolean;
  } = {},
): SandboxDetails {
  const sandbox = overrides.sandbox ?? {};
  const status = overrides.status ?? {};
  return {
    sandbox: {
      provider: "docker",
      image:    null,
      snapshot: null,
      runtime:  {
        id:                "",
        working_directory: "",
        repo_cloned:       null,
        clone_origin_url:  null,
        clone_branch:      null,
        ...sandbox.runtime,
      },
      ...sandbox,
    },
    status: {
      id:                  sandbox.runtime?.id ?? "",
      state:               "running",
      provider_state:      "",
      error_reason:        null,
      resources:           null,
      sandbox_kind:        null,
      region:              null,
      labels:              {},
      image:               null,
      snapshot:            null,
      network:             null,
      workspace_ownership: null,
      web_url:             null,
      created_at:          null,
      updated_at:          null,
      ...status,
    },
    // As the drivers declare it: Daytona and Boat offer a desktop.
    vnc_supported:
      overrides.vnc_supported
      ?? (sandbox.provider === "daytona" || sandbox.provider === "boat"),
  };
}

function textContent(renderer: TestRenderer.ReactTestRenderer): string {
  return renderer.root
    .findAll((node) => typeof node.type === "string")
    .flatMap((node) => node.children)
    .filter((child): child is string => typeof child === "string")
    .join(" ");
}

function renderRoute(initialPath: string = "/runs/run_1/sandbox") {
  let renderer!: TestRenderer.ReactTestRenderer;
  act(() => {
    renderer = TestRenderer.create(
      <MemoryRouter initialEntries={[initialPath]}>
        <Routes>
          <Route path="/runs/:id/sandbox" element={<RunSandbox params={{ id: "run_1" }} />} />
        </Routes>
      </MemoryRouter>,
    );
  });
  mountedRenderers.push(renderer);
  return renderer;
}

afterEach(() => {
  for (const renderer of mountedRenderers.splice(0)) {
    act(() => renderer.unmount());
  }
  currentDetails = null;
  currentRunState = null;
  currentRun = null;
  startRunSandbox = mock((_id: string) => Promise.resolve({ data: null }));
  mutateDetails.mockClear();
  currentLoading = false;
  currentError = null;
  currentMetrics = undefined;
  metricsRequestedFor = undefined;
});

describe("formatBytesAsMemory", () => {
  test("renders gibibytes for round values", () => {
    expect(formatBytesAsMemory(2 * 1024 * 1024 * 1024)).toBe("2 GiB");
  });

  test("renders fractional gibibytes with one decimal", () => {
    expect(formatBytesAsMemory(2.5 * 1024 * 1024 * 1024)).toBe("2.5 GiB");
  });

  test("falls back to mebibytes when below a gibibyte", () => {
    expect(formatBytesAsMemory(512 * 1024 * 1024)).toBe("512 MiB");
  });

  test("falls back to kibibytes when below a mebibyte", () => {
    expect(formatBytesAsMemory(4 * 1024)).toBe("4 KiB");
    expect(formatBytesAsMemory(1536)).toBe("1.5 KiB");
  });

  test("renders raw bytes when below a kibibyte", () => {
    expect(formatBytesAsMemory(742)).toBe("742 B");
  });

  test("rounds to whole units when fractionDigits is 0", () => {
    expect(formatBytesAsMemory(51.8 * 1024 * 1024 * 1024, 0)).toBe("52 GiB");
    expect(formatBytesAsMemory(1536, 0)).toBe("2 KiB");
  });

  test("groups large values with thousands separators", () => {
    expect(formatBytesAsMemory(2173 * 1024 * 1024 * 1024, 0)).toBe("2,173 GiB");
  });
});

describe("RunSandbox route", () => {
  test("renders panels for a fully populated sandbox", () => {
    currentDetails = sandboxDetails({
      sandbox:           {
        provider:          "docker",
        image:             "ghcr.io/fabro/sandbox:latest",
        runtime:           {
          id:                "abcdef123456",
          working_directory: "/workspace",
        },
        ready_duration_ms: 1500,
        retained:          true,
      },
      status:            {
        state:          "running",
        provider_state: "running",
        resources:      {
          cpu_cores: 2,
          memory_mb: 4 * 1024,
          disk_mb:   null,
          gpus:      null,
        },
        network:        "allow_all",
        labels:         { run: "abc" },
        created_at:     "2026-05-09T12:00:00Z",
      },
    });
    const renderer = renderRoute();

    const panelHeadings = renderer.root
      .findAll((node) => node.type === "h3")
      .map((node) => node.children.find((child) => typeof child === "string"))
      .filter((text): text is string => typeof text === "string");
    expect(panelHeadings).toEqual(["Overview", "Resources", "Network", "Labels", "Timestamps"]);
    const copy = textContent(renderer);
    expect(copy).toContain("Allow all");
    expect(copy).toContain("4 GiB");
    expect(copy).toContain("Ready in");
    expect(copy).toContain("1.5s");
    expect(copy).toContain("Retained");
    expect(copy).toContain("Yes");
  });

  test("links to the provider dashboard when a sandbox web URL is present", () => {
    currentDetails = sandboxDetails({
      sandbox: {
        provider: "daytona",
        runtime:  {
          id:                "ad65029a-2d01-421e-8936-49451653fcd9",
          working_directory: "/workspace",
        },
      },
      status: {
        web_url:
          "https://app.daytona.io/dashboard/sandboxes?sandboxId=ad65029a-2d01-421e-8936-49451653fcd9",
      },
    });
    const renderer = renderRoute();

    const providerLinks = renderer.root.findAll(
      (node) =>
        node.type === "a" &&
        node.props.href ===
          "https://app.daytona.io/dashboard/sandboxes?sandboxId=ad65029a-2d01-421e-8936-49451653fcd9",
    );
    expect(providerLinks).toHaveLength(1);
    expect(providerLinks[0]?.props.target).toBe("_blank");
    expect(providerLinks[0]?.props.rel).toBe("noopener noreferrer");
    const linkText = providerLinks[0]?.findByType("span");
    expect(linkText?.children).toContain("Open in Daytona");
  });

  test("renders without crashing when most fields are null", () => {
    currentDetails = sandboxDetails({
      sandbox:           {
        provider: "local",
        runtime:  {
          id:                "local:run_1",
          working_directory: "/tmp/project",
        },
      },
      status:            {
        state:      "unknown",
        resources:  { cpu_cores: null, memory_mb: null, disk_mb: null, gpus: null },
        labels:     {},
        created_at: null,
        updated_at: null,
      },
    });
    const renderer = renderRoute();

    const labelsHeading = renderer.root.findAll(
      (node) =>
        node.type === "h3" &&
        node.children.find((child) => typeof child === "string") === "Labels",
    );
    expect(labelsHeading).toHaveLength(1);

    const noLabelsCopy = renderer.root.findAll(
      (node) =>
        node.type === "div" &&
        Array.isArray(node.children) &&
        node.children.includes("No labels"),
    );
    expect(noLabelsCopy).toHaveLength(1);
  });

  test("renders an unknown network policy", () => {
    currentDetails = sandboxDetails({ status: { network: null } });
    const renderer = renderRoute();

    const copy = textContent(renderer);
    expect(copy).toContain("Network");
    expect(copy).toContain("Policy");
    expect(copy).toContain("Unknown");
  });

  test("renders blocked and CIDR allow list network policies", () => {
    currentDetails = sandboxDetails({
      status: { network: { cidr_allow_list: { cidrs: ["10.0.0.0/8", "192.168.0.0/16"] } } },
    });
    const renderer = renderRoute();

    const copy = textContent(renderer);
    expect(copy).toContain("CIDR allow list");
    expect(copy).toContain("10.0.0.0/8, 192.168.0.0/16");

    currentDetails = sandboxDetails({ status: { network: "block" } });
    const blocked = renderRoute();
    expect(textContent(blocked)).toContain("Blocked");
  });

  test("shows the empty state when no sandbox is reported", () => {
    currentDetails = null;
    const renderer = renderRoute();

    const titles = renderer.root.findAll(
      (node) =>
        node.type === "p" &&
        Array.isArray(node.children) &&
        node.children.includes("No sandbox"),
    );
    expect(titles).toHaveLength(2);
  });

  test("renders a planned sandbox as not created without controls", () => {
    currentRunState = {
      sandbox: {
        kind: "planned",
        plan: { provider: "docker", image: null, snapshot: null },
      },
    };
    currentDetails = null;
    currentError = new Error("Run sandbox was not created.");
    const renderer = renderRoute();

    expect(textContent(renderer)).toContain("Not created");
    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    expect(tabs).toHaveLength(0);
  });

  test("renders a failed sandbox lifecycle without service or file controls", () => {
    currentRunState = {
      sandbox: {
        kind: "failed",
        plan: { provider: "docker", image: null, snapshot: null },
        failure: {
          provider: "docker",
          error: "Docker daemon unavailable",
          causes: ["connection refused"],
          duration_ms: 42,
        },
      },
    };
    currentDetails = null;
    currentError = new Error("Run sandbox was not created.");
    const renderer = renderRoute("/runs/run_1/sandbox?mode=services");

    const copy = textContent(renderer);
    expect(copy).toContain("Failed");
    expect(copy).toContain("Docker daemon unavailable");
    expect(copy).toContain("connection refused");
    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    expect(tabs).toHaveLength(0);
  });

  test("Terminal is the default right-column mode", () => {
    currentDetails = sandboxDetails({ sandbox: { provider: "docker" } });
    const renderer = renderRoute();

    const tabs = renderer.root.findAll(
      (node) =>
        node.type === "button" && node.props.role === "tab",
    );
    // Docker provider hides the VNC tab.
    expect(tabs).toHaveLength(3);
    const labels = tabs.map((tab) => tab.children.find((c) => typeof c === "string"));
    expect(labels).toEqual(["Terminal", "Services", "Filesystem"]);
    const selected = tabs.find((tab) => tab.props["aria-selected"] === true);
    expect(selected?.children.find((c) => typeof c === "string")).toBe("Terminal");
  });

  test("a Boat sandbox exposes a VNC tab because its driver offers a desktop", () => {
    currentDetails = sandboxDetails({ sandbox: { provider: "boat" } });
    const renderer = renderRoute();
    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    const labels = tabs.map((tab) => tab.children.find((c) => typeof c === "string"));
    expect(labels).toEqual(["Terminal", "Services", "Filesystem", "VNC"]);
  });

  test("the VNC tab follows the details, not the provider's name", () => {
    currentDetails = sandboxDetails({ sandbox: { provider: "daytona" }, vnc_supported: false });
    const renderer = renderRoute();
    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    expect(tabs).toHaveLength(3);
  });

  test("the provider link names Boat", () => {
    currentDetails = sandboxDetails({
      sandbox: { provider: "boat" },
      status:  { web_url: "https://boat.test/sandboxes/bx_fake" },
    });
    const renderer = renderRoute();
    expect(textContent(renderer)).toContain("Open in Boat");
  });

  test("a running Boat sandbox shows its size and its load", () => {
    currentDetails = sandboxDetails({
      sandbox: { provider: "boat", runtime: { id: "bx_1" } },
      status:  { resources: { cpu_cores: 4, memory_mb: 8192, disk_mb: null, gpus: null } },
    });
    currentMetrics = {
      range:  "1h",
      series: [
        { ts: "2026-12-22T10:00:00Z", cpu_pct: 10, mem_pct: 30 },
        { ts: "2026-12-22T10:00:30Z", cpu_pct: 42.4, mem_pct: 31.2 },
      ],
    };
    const renderer = renderRoute();
    const text = textContent(renderer);
    expect(text).toContain("Size");
    expect(text).toContain("Default");
    expect(text).toContain("42%");
    expect(text).toContain("31%");
    expect(metricsRequestedFor).toBe("run_1");
    const titles = renderer.root.findAll((node) => node.type === "title");
    expect(titles).toHaveLength(4);
  });

  test("a stopped Boat sandbox does not ask for its load", () => {
    currentDetails = sandboxDetails({
      sandbox: { provider: "boat", runtime: { id: "bx_1" } },
      status:  { state: "stopped" },
    });
    renderRoute();
    expect(metricsRequestedFor).toBeUndefined();
  });

  test("Daytona provider exposes a VNC tab", () => {
    currentDetails = sandboxDetails({ sandbox: { provider: "daytona" } });
    const renderer = renderRoute();
    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    expect(tabs).toHaveLength(4);
    const labels = tabs.map((tab) => tab.children.find((c) => typeof c === "string"));
    expect(labels).toEqual(["Terminal", "Services", "Filesystem", "VNC"]);
  });

  test("Services mode is selected when ?mode=services is requested", () => {
    currentDetails = sandboxDetails({ sandbox: { provider: "docker" } });
    const renderer = renderRoute("/runs/run_1/sandbox?mode=services");
    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    const selected = tabs.find((tab) => tab.props["aria-selected"] === true);
    expect(selected?.children.find((c) => typeof c === "string")).toBe("Services");
  });

  test("Docker provider falls back to terminal when ?mode=vnc is requested", () => {
    currentDetails = sandboxDetails({ sandbox: { provider: "docker" } });
    const renderer = renderRoute("/runs/run_1/sandbox?mode=vnc");
    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    const selected = tabs.find((tab) => tab.props["aria-selected"] === true);
    expect(selected?.children.find((c) => typeof c === "string")).toBe("Terminal");
  });

  test("Filesystem mode keeps sandbox details visible in the left column", () => {
    currentDetails = sandboxDetails({ sandbox: { provider: "docker" } });
    const renderer = renderRoute("/runs/run_1/sandbox?mode=filesystem");

    const panelHeadings = renderer.root
      .findAll((node) => node.type === "h3")
      .map((node) => node.children.find((child) => typeof child === "string"))
      .filter((text): text is string => typeof text === "string");
    expect(panelHeadings).toEqual(["Overview", "Resources", "Network", "Labels", "Timestamps"]);

    const tabs = renderer.root.findAll(
      (node) => node.type === "button" && node.props.role === "tab",
    );
    const selected = tabs.find((tab) => tab.props["aria-selected"] === true);
    expect(selected?.children.find((c) => typeof c === "string")).toBe("Filesystem");
  });
});

describe("a sandbox that is not running", () => {
  const instance = { id: "abc", working_directory: "/workspace" };
  const endedRun = { lifecycle: { status: { kind: "succeeded", reason: "completed" } } };

  function mounted(renderer: TestRenderer.ReactTestRenderer, marker: string) {
    return renderer.root.findAll(
      (node) => typeof node.type === "string" && marker in node.props,
    ).length;
  }

  function startButton(renderer: TestRenderer.ReactTestRenderer) {
    return renderer.root.findAll(
      (node) => node.type === "button" && node.props.role !== "tab",
    )[0];
  }

  test("asks for a start instead of connecting the terminal, and keeps its details", () => {
    currentDetails = sandboxDetails({
      sandbox: { provider: "docker", runtime: instance, retained: true },
      status:  { state: "stopped", resources: { cpu_cores: 2, memory_mb: 4096, disk_mb: null, gpus: null } },
    });
    const renderer = renderRoute();

    expect(mounted(renderer, "data-terminal-view")).toBe(0);
    expect(startButton(renderer)?.children).toEqual(["Start & connect terminal"]);
    const copy = textContent(renderer);
    expect(copy).toContain("Sandbox is stopped");
    expect(copy).toContain("Overview");
    expect(copy).toContain("4 GiB");
    expect(startRunSandbox).not.toHaveBeenCalled();
  });

  test("does not read services from a stopped sandbox", () => {
    currentDetails = sandboxDetails({ sandbox: { runtime: instance }, status: { state: "stopped" } });
    const renderer = renderRoute("/runs/run_1/sandbox?mode=services");

    expect(mounted(renderer, "data-services-panel")).toBe(0);
    expect(startButton(renderer)?.children).toEqual(["Start sandbox"]);
  });

  test("starts it on request and hands the running details to the page", async () => {
    currentDetails = sandboxDetails({ sandbox: { runtime: instance }, status: { state: "stopped" } });
    const running = sandboxDetails({ sandbox: { runtime: instance }, status: { state: "running" } });
    startRunSandbox = mock(() => Promise.resolve({ data: running }));
    const renderer = renderRoute();

    await act(async () => startButton(renderer)!.props.onClick());

    expect(startRunSandbox).toHaveBeenCalledWith("run_1");
    expect(mutateDetails).toHaveBeenCalledWith(running, { revalidate: false });

    currentDetails = running;
    expect(mounted(renderRoute(), "data-terminal-view")).toBe(1);
  });

  test("shows why it could not be started and allows another try", async () => {
    currentDetails = sandboxDetails({ sandbox: { runtime: instance }, status: { state: "stopped" } });
    startRunSandbox = mock(() => Promise.reject(new Error("no such container")));
    const renderer = renderRoute();

    await act(async () => startButton(renderer)!.props.onClick());

    expect(textContent(renderer)).toContain("no such container");
    expect(startButton(renderer)?.props.disabled).toBe(false);
    expect(mutateDetails).not.toHaveBeenCalled();
  });

  test("waits for the sandbox's state before connecting on an ended run", () => {
    currentRun = endedRun;
    currentRunState = { sandbox: { kind: "ready", instance: { provider: "docker", runtime: instance } } };
    currentLoading = true;
    expect(mounted(renderRoute(), "data-terminal-view")).toBe(0);

    currentLoading = false;
    currentError = new Error("sandbox provider unreachable");
    const failed = renderRoute();
    expect(mounted(failed, "data-terminal-view")).toBe(0);
    expect(textContent(failed)).toContain("Sandbox is not running");
  });

  test("offers no start for a deleted sandbox", () => {
    currentDetails = sandboxDetails({ sandbox: { runtime: instance }, status: { state: "deleted" } });
    const renderer = renderRoute();
    expect(startButton(renderer)).toBeUndefined();
    expect(textContent(renderer)).toContain("Sandbox deleted");
  });

  test("a local sandbox is always open", () => {
    currentRun = endedRun;
    currentDetails = sandboxDetails({
      sandbox: { provider: "local", runtime: instance },
      status:  { state: "stopped" },
    });
    expect(mounted(renderRoute(), "data-terminal-view")).toBe(1);
  });
});

describe("normalizeSandboxMode", () => {
  test("defaults to terminal", () => {
    expect(normalizeSandboxMode(null)).toBe("terminal");
    expect(normalizeSandboxMode("")).toBe("terminal");
    expect(normalizeSandboxMode("unknown")).toBe("terminal");
  });

  test("accepts services, filesystem, and vnc", () => {
    expect(normalizeSandboxMode("services")).toBe("services");
    expect(normalizeSandboxMode("filesystem")).toBe("filesystem");
    expect(normalizeSandboxMode("vnc")).toBe("vnc");
  });
});
