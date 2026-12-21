import { describe, expect, test } from "bun:test";

import {
  coverageText,
  formatLeadTime,
  frequencyText,
  leftOutText,
  parsePeriod,
  releaseMetricsPath,
  trendPoints,
} from "./release-metrics";

describe("release metrics text", () => {
  test("lead times are in the unit that matters", () => {
    expect(formatLeadTime(10)).toBe("1 minute");
    expect(formatLeadTime(40 * 60)).toBe("40 minutes");
    expect(formatLeadTime(5 * 3600)).toBe("5 hours");
    expect(formatLeadTime(47 * 3600)).toBe("47 hours");
    expect(formatLeadTime(2.6 * 86_400)).toBe("2.5 days");
    expect(formatLeadTime(12.4 * 86_400)).toBe("12 days");
  });

  test("frequency is a rate over the period", () => {
    expect(frequencyText(0, 90)).toBe("No releases in the last 90 days.");
    expect(frequencyText(26, 91)).toBe("26 releases in the last 91 days, about 2 a week.");
    expect(frequencyText(3, 90)).toBe("3 releases in the last 90 days, about one every 30 days.");
    expect(frequencyText(1, 365)).toBe("1 release in the last year, about one every 365 days.");
  });

  test("what is left out is named and counted, never zeroed", () => {
    expect(leftOutText([])).toBeNull();
    expect(
      leftOutText([
        { reason: "not_recorded", releases: 1 },
        { reason: "changes_truncated", releases: 2 },
      ]),
    ).toBe(
      "Left out: 1 release was made outside Fabro; 2 releases have more changes than Fabro lists, so their oldest are missing.",
    );
    expect(coverageText(3, 3)).toBe("Based on all 3 releases");
    expect(coverageText(1, 1)).toBe("Based on 1 release");
    expect(coverageText(2, 2)).toBe("Based on both releases");
    expect(coverageText(2, 5)).toBe("Based on 2 of 5 releases");
  });

  test("a trend needs four known values", () => {
    expect(trendPoints([1, null, 2, 3])).toBeNull();
    expect(trendPoints([1, null, 2, 3, 4])).toEqual([1, 2, 3, 4]);
  });

  test("the address carries the track and a period other than the default", () => {
    expect(releaseMetricsPath({ id: "web-app" })).toBe("/projects/web-app/release-metrics");
    expect(releaseMetricsPath({ id: "web-app" }, { track: "beta", days: 90 })).toBe(
      "/projects/web-app/release-metrics?track=beta",
    );
    expect(releaseMetricsPath({ id: "web-app" }, { days: 30 })).toBe(
      "/projects/web-app/release-metrics?days=30",
    );
    expect(parsePeriod("365")).toBe(365);
    expect(parsePeriod("7")).toBe(90);
    expect(parsePeriod(null)).toBe(90);
  });
});
