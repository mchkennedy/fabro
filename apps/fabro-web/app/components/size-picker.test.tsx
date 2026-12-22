import { describe, expect, test } from "bun:test";
import TestRenderer, { act } from "react-test-renderer";
import type { SandboxSize } from "@qltysh/fabro-api-client";

import { setupReactTestEnv } from "../lib/test-utils";
import { SizePicker, formatHourlyPrice, sizeShape } from "./size-picker";

setupReactTestEnv();

const SIZES: SandboxSize[] = [
  { name: "small", label: "Small", cpu: 2, memory_gb: 4, disk_gb: 51, hourly_usd_micros: 18_000, available: true },
  { name: "default", label: "Default", cpu: 4, memory_gb: 8, disk_gb: 51, hourly_usd_micros: 36_000, available: true },
  {
    name: "xlarge", label: "Extra large", cpu: 16, memory_gb: 32, disk_gb: 251,
    hourly_usd_micros: 200_000, available: false, reason: "plan_required",
  },
];

function render(value: string | null, onChange: (size: string) => void = () => {}) {
  let renderer!: TestRenderer.ReactTestRenderer;
  act(() => {
    renderer = TestRenderer.create(<SizePicker sizes={SIZES} value={value} onChange={onChange} />);
  });
  return renderer;
}

function options(renderer: TestRenderer.ReactTestRenderer) {
  return renderer.root.findAll((node) => node.type === "button" && node.props.role === "radio");
}

function text(node: TestRenderer.ReactTestInstance): string {
  return node.children.map((child) => (typeof child === "string" ? child : text(child))).join("");
}

describe("SizePicker", () => {
  test("each size shows its shape and hourly price", () => {
    const [small] = options(render(null));
    expect(text(small)).toContain("Small");
    expect(text(small)).toContain("2 vCPU · 4 GB · 51 GB disk");
    expect(text(small)).toContain("$0.018/h");
  });

  test("no size set selects Boat's default", () => {
    const checked = options(render(null)).filter((option) => option.props["aria-checked"]);
    expect(checked.map(text).join("")).toContain("Default");
  });

  test("a size the account cannot start is disabled with Boat's reason", () => {
    const xlarge = options(render(null))[2];
    expect(xlarge.props.disabled).toBe(true);
    expect(text(xlarge)).toContain("plan_required");
  });

  test("a saved size stays selectable even when unavailable", () => {
    const xlarge = options(render("xlarge"))[2];
    expect(xlarge.props.disabled).toBe(false);
    expect(xlarge.props["aria-checked"]).toBe(true);
  });

  test("choosing a size reports its name", () => {
    const chosen: string[] = [];
    const small = options(render(null, (size) => chosen.push(size)))[0];
    act(() => small.props.onClick());
    expect(chosen).toEqual(["small"]);
  });

  test("prices and shapes format to the tenth of a cent", () => {
    expect(formatHourlyPrice(200_000)).toBe("$0.200/h");
    expect(formatHourlyPrice(2_500_000)).toBe("$2.50/h");
    expect(formatHourlyPrice(null)).toBeNull();
    expect(sizeShape(SIZES[1])).toBe("4 vCPU · 8 GB · 51 GB disk");
  });
});
