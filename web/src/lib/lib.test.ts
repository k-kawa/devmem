import { describe, expect, it } from "vitest";
import { groupConsecutive, niceMax } from "./chart";
import { bucketOf, duration, num, pct, usd } from "./format";
import { buildQuery } from "./filters";

describe("format", () => {
  it("renders unknown values as a dash", () => {
    expect(usd(null)).toBe("—");
    expect(pct(undefined)).toBe("—");
  });
  it("formats numbers", () => {
    expect(usd(0.176)).toBe("$0.18");
    expect(usd(1250)).toBe("$1.3K");
    expect(pct(0.8123)).toBe("81.2%");
    expect(num(950)).toBe("950");
    expect(num(12_900)).toBe("12.9K");
    expect(duration(134_000)).toBe("2m14s");
    expect(duration(3_720_000)).toBe("1h02m");
  });
  it("buckets weeks from Monday", () => {
    // 2026-12-24 is a Thursday.
    expect(bucketOf("2026-12-24T12:00:00", "week")).toBe("2026-12-21");
    expect(bucketOf("2026-12-24T12:00:00", "day")).toBe("2026-12-24");
  });
});

describe("chart helpers", () => {
  it("rounds axis maxima", () => {
    expect(niceMax(0)).toBe(1);
    expect(niceMax(17.2)).toBe(20);
    expect(niceMax(0.31)).toBe(0.4);
    expect(niceMax(2.3)).toBe(4); // quarters: 1, 2, 3
    expect(niceMax(0.46)).toBe(0.6); // quarters: 0.15, 0.3, 0.45
  });
  it("groups consecutive tool calls", () => {
    const call = (name: string, success = true) => ({
      name,
      success,
      mcp_server: null,
      skill: null,
      duration_ms: 0,
      at: "",
    });
    expect(groupConsecutive([call("Bash", false), call("Bash"), call("Read"), call("Bash", false)])).toEqual([
      { name: "Bash", count: 2, errors: 1 },
      { name: "Read", count: 1, errors: 0 },
      { name: "Bash", count: 1, errors: 1 },
    ]);
  });
});

describe("buildQuery", () => {
  it("uses the preset when no explicit dates are set", () => {
    const q = new URLSearchParams(
      buildQuery({ days: 7, from: null, to: "2026-12-22", project: "", granularity: "day" }, { group_by: "agent" }),
    );
    expect(q.get("from")).toBe("2026-12-16");
    expect(q.get("to")).toBe("2026-12-22");
    expect(q.get("project")).toBeNull();
    expect(q.get("group_by")).toBe("agent");
  });
});

describe("i18n", () => {
  it("defaults to English unless the browser prefers Japanese", async () => {
    const { detectLang, MESSAGES } = await import("../i18n");
    expect(detectLang(["en-US", "fr"])).toBe("en");
    expect(detectLang([])).toBe("en");
    expect(detectLang(["ja-JP", "en"])).toBe("ja");
    expect(detectLang(["en-US", "ja"])).toBe("ja");
    // Both languages provide every message with the same shape.
    expect(Object.keys(MESSAGES.ja).sort()).toEqual(Object.keys(MESSAGES.en).sort());
    expect(MESSAGES.ja.kpiHead).toHaveLength(MESSAGES.en.kpiHead.length);
  });
});
