import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { test } from "node:test";

// GitHub manages default setup outside this repository. A PR can reuse
// the base database even when a fresh scan has no files to extract.
const configured = ["actions", "javascript-typescript", "python", "rust"];

test("the tracked sources match the expected CodeQL languages", () => {
  const files = execFileSync("git", ["ls-files", "-z"], { encoding: "utf8" }).split("\0");
  const sources = {
    actions: /^\.github\/workflows\/[^/]+\.ya?ml$/,
    "c-cpp": /\.(c|cc|cpp|cxx|h|hh|hpp|hxx)$/i,
    "javascript-typescript": /\.[cm]?[jt]sx?$/i,
    python: /\.py$/i,
    rust: /\.rs$/i,
  };
  for (const [language, pattern] of Object.entries(sources)) {
    assert.equal(
      files.some((file) => pattern.test(file)),
      configured.includes(language),
      `Check ${language} in GitHub Settings > Advanced Security > CodeQL before merge. ` +
        "Update the configured list in this test to match the language change.",
    );
  }
});
