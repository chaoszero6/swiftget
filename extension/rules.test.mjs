import assert from "node:assert/strict";
import { test } from "node:test";
import { noExclusions, shouldCatch, siteMatches, streamKind } from "./rules.js";

const item = (o = {}) => ({ url: "https://files.example.com/a.zip", state: "in_progress", ...o });

test("everything is caught until the user excludes it", () => {
  assert.ok(shouldCatch(item(), noExclusions));
  assert.ok(!shouldCatch(item(), { ...noExclusions, file_types: ["zip"] }));
  assert.ok(!shouldCatch(item(), { ...noExclusions, download_sites: ["example.com"] }));
  assert.ok(!shouldCatch(item({ url: "https://cdn.test/a", referrer: "https://example.com/" }), { ...noExclusions, download_sites: ["example.com"] }));
});

test("page-made and finished downloads stay in the browser", () => {
  assert.ok(!shouldCatch(item({ url: "blob:https://example.com/1" }), noExclusions));
  assert.ok(!shouldCatch(item({ state: "complete" }), noExclusions));
});

test("sites match with subdomains but not look-alikes", () => {
  assert.ok(siteMatches("https://www.example.com/x", ["example.com"]));
  assert.ok(!siteMatches("https://notexample.com/", ["example.com"]));
});

test("streams are recognised by name or type", () => {
  assert.equal(streamKind("https://x.test/v/master.m3u8?t=1"), "stream");
  assert.equal(streamKind("https://x.test/play", "application/dash+xml"), "stream");
  assert.equal(streamKind("https://x.test/a.js", "text/javascript"), null);
});
