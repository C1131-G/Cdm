import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { defaultRules, normalizeCandidates, sanitizeRules, shouldInclude } from "../src/rules";

describe("media rules", () => {
  test("keeps supported media and deduplicates candidates", () => {
    expect(normalizeCandidates([
      { url: "https://cdn.example/movie.mp4", size: 2_000_000 },
      { url: "https://cdn.example/movie.mp4", size: 2_000_000 },
      { url: "https://cdn.example/page.html" },
    ], "https://site.example/watch")).toEqual([{ url: "https://cdn.example/movie.mp4", size: 2_000_000 }]);
  });

  test("honors minimum size, manifest exception, exclusions, and Shift bypass", () => {
    expect(shouldInclude({ url: "https://cdn.example/file.mp4", size: 4 }, "https://site.example/watch", defaultRules)).toBe(false);
    expect(shouldInclude({ url: "https://cdn.example/list.m3u8", type: "application/vnd.apple.mpegurl", size: 4 }, "https://site.example/watch", defaultRules)).toBe(true);
    expect(shouldInclude({ url: "https://cdn.example/file.mp4", size: 4 }, "https://site.example/watch", defaultRules, true)).toBe(true);
    expect(shouldInclude({ url: "file:///secret.mp4" }, "https://site.example/watch", defaultRules, true)).toBe(false);
    expect(shouldInclude({ url: "https://cdn.example/file.mp4" }, "https://excluded.example/watch", { ...defaultRules, excludedHosts: ["excluded.example"] })).toBe(false);
  });

  test("uses active-tab access and declares Firefox's optional collection categories", () => {
    const chromium = JSON.parse(readFileSync(new URL("../manifest.json", import.meta.url), "utf8")) as Record<string, unknown>;
    const firefox = JSON.parse(readFileSync(new URL("../manifest.firefox.json", import.meta.url), "utf8")) as { browser_specific_settings?: { gecko?: { data_collection_permissions?: { required?: string[]; optional?: string[] } } } };
    expect(chromium.manifest_version).toBe(3);
    expect(chromium.host_permissions).toEqual([]);
    expect(chromium.content_scripts).toBeUndefined();
    expect(chromium.permissions).toContain("activeTab");
    expect(chromium.permissions).not.toContain("tabs");
    expect(firefox.browser_specific_settings?.gecko?.data_collection_permissions).toEqual({ required: ["none"], optional: ["websiteActivity", "websiteContent"] });
  });

  test("sanitizes corrupt extension settings", () => {
    expect(sanitizeRules({ minimumBytes: -1, allowedExtensions: [".mp4", "bad/value"], excludedHosts: ["good.example", "*/*"] })).toEqual({
      minimumBytes: 0,
      allowedExtensions: [".mp4"],
      excludedHosts: ["good.example"],
    });
  });
});
