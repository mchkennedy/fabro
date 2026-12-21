import { describe, expect, test } from "bun:test";

import { activeItemRunIds, groupOpenItems, issueNumber, planProgress } from "./planning";
import { makeItem, makeItemRun, makeRelease } from "./release-fixtures";

describe("planned items", () => {
  test("are grouped by open release, without what is out, the unscheduled last", () => {
    const next = makeRelease({ version: "1.5.0" });
    const out = makeRelease({ version: "1.4.0", status: "published" });
    const loose = makeItem({ key: "loose" });
    const first = makeItem({ key: "first", release_id: next.id });
    const gone = makeItem({ key: "gone", release_id: out.id });
    const released = makeItem({ key: "released", state: "released" });
    expect(groupOpenItems([loose, first, gone, released], [out, next])).toEqual([
      { release: next, items: [first] },
      { release: null, items: [loose] },
    ]);
  });

  test("progress counts the items of one release", () => {
    const items = [
      makeItem({ key: "a", release_id: "r", state: "merged" }),
      makeItem({ key: "b", release_id: "r", state: "building" }),
      makeItem({ key: "c" }),
    ];
    expect(planProgress(items, "r")).toBe("2 planned items, 1 merged");
    expect(planProgress(items, "other")).toBeNull();
  });

  test("only runs that are going are followed, each once", () => {
    const going = makeItemRun({ id: "going", status: { kind: "running" } });
    expect(
      activeItemRunIds([makeItem({ runs: [going, makeItemRun()] }), makeItem({ runs: [going] })]),
    ).toEqual(["going"]);
  });

  test("only a link to an issue has an issue number", () => {
    expect(issueNumber({ url: "https://github.com/acme/web-app/issues/371" })).toBe(371);
    expect(issueNumber({ url: "https://tracker.test/WEB-12" })).toBeNull();
    expect(issueNumber({ url: null })).toBeNull();
  });
});
