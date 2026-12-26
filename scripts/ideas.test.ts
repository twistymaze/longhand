import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, test } from "node:test";

const SCRIPT = join(import.meta.dirname, "ideas.ts");
// The script imports helpers from this folder, so each copy of the script gets a copy of it.
const LIB = join(import.meta.dirname, "lib");

const dirs: string[] = [];

afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

type Gh =
  | { mode: "list"; branches: { headRefName: string; base: string }[] }
  | { mode: "fail" }
  | { mode: "exit127" }
  | { mode: "notJson" }
  | { mode: "absent" };

function git(root: string, ...args: string[]) {
  const r = spawnSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", ...args], { cwd: root, encoding: "utf8" });
  if (r.status !== 0) throw new Error(`git ${args.join(" ")}: ${r.error?.message ?? r.stderr}`);
}

function write(root: string, path: string, text: string) {
  mkdirSync(dirname(join(root, path)), { recursive: true });
  writeFileSync(join(root, path), text);
}

function idea(slug: string, extra = "", body = "") {
  return `---\ntitle: ${slug}\ndescription: "An idea"\narea: interface\nadded: 2026-10-01\nsource: "a test"\n${extra}---\n\n# ${slug}\n${body}`;
}

function repo(files: Record<string, string>): string {
  const root = mkdtempSync(join(tmpdir(), "ideas-test-"));
  dirs.push(root);
  cpSync(SCRIPT, join(root, "scripts/ideas.ts"));
  cpSync(LIB, join(root, "scripts/lib"), { recursive: true });
  write(root, ".gitignore", "/docs/ideas/**/*-screenshots/\n");
  write(root, "docs/ideas/README.md", "# Ideas\n");
  for (const folder of ["next", "someday", "parked", "done"]) mkdirSync(join(root, "docs/ideas", folder), { recursive: true });
  for (const [path, text] of Object.entries(files)) write(root, path, text);
  git(root, "init", "-q", "-b", "main");
  git(root, "add", "-A");
  git(root, "commit", "-q", "-m", "start");
  return root;
}

function run(root: string, args: string[], gh: Gh, ci = false) {
  write(root, ".gh.json", JSON.stringify(gh));
  const env = { ...process.env };
  delete env.CI;
  delete env.GITHUB_ACTIONS;
  if (ci) env.CI = "true";
  const preload = new URL("./cli-preload.ts", import.meta.url).href;
  const r = spawnSync(process.execPath, ["--import", preload, join(root, "scripts/ideas.ts"), ...args], {
    cwd: root,
    env,
    encoding: "utf8",
  });
  return { exitCode: r.status, stdout: r.stdout, stderr: r.stderr };
}

const noPrs: Gh = { mode: "list", branches: [] };

// ---------------------------------------------------------------- move

test("move updates Markdown links to an idea with CRLF frontmatter", () => {
  const root = repo({
    "docs/ideas/next/x.md": idea("x").replaceAll("\n", "\r\n"),
    "docs/notes.md": "[Idea](ideas/next/x.md#x) in docs/ideas/next/x.md\n",
  });
  const result = run(root, ["move", "x", "done"], noPrs);
  assert.equal(result.exitCode, 0, result.stderr);
  assert.equal(readFileSync(join(root, "docs/notes.md"), "utf8"), "[Idea](ideas/done/x.md#x) in docs/ideas/done/x.md\n");
  const check = run(root, ["check"], noPrs);
  assert.equal(check.exitCode, 0, check.stderr);
});

test("move takes the screenshots folder of the idea with it", () => {
  const root = repo({
    "docs/ideas/next/x.md": idea("x", "", "\n![Shot](x-screenshots/a.png)\n"),
    "docs/notes.md": "See `docs/ideas/next/x-screenshots/a.png` and `docs/ideas/next/x-screenshots.png`.\n",
  });
  write(root, "docs/ideas/next/x-screenshots/a.png", "png");
  const r = run(root, ["move", "x", "done"], noPrs);
  assert.deepEqual({ exitCode: r.exitCode, stderr: r.stderr }, { exitCode: 0, stderr: "" });
  assert.equal(readFileSync(join(root, "docs/ideas/done/x-screenshots/a.png"), "utf8"), "png");
  assert.equal(existsSync(join(root, "docs/ideas/next/x-screenshots")), false);
  assert.ok(readFileSync(join(root, "docs/ideas/done/x.md"), "utf8").includes("](x-screenshots/a.png)"));
  assert.equal(
    readFileSync(join(root, "docs/notes.md"), "utf8"),
    "See `docs/ideas/done/x-screenshots/a.png` and `docs/ideas/next/x-screenshots.png`.\n",
  );
});

for (const withSource of [true, false])
  test(`move stops when the target folder already has a screenshots folder (${withSource ? "with" : "with no"} folder beside the idea)`, () => {
    const root = repo({ "docs/ideas/next/x.md": idea("x") });
    if (withSource) write(root, "docs/ideas/next/x-screenshots/a.png", "mine");
    write(root, "docs/ideas/done/x-screenshots/b.png", "other");
    const r = run(root, ["move", "x", "done"], noPrs);
    assert.notEqual(r.exitCode, 0);
    assert.ok(r.stderr.includes("x-screenshots"));
    assert.equal(existsSync(join(root, "docs/ideas/next/x.md")), true);
    assert.equal(existsSync(join(root, "docs/ideas/done/x.md")), false);
    if (withSource) assert.equal(readFileSync(join(root, "docs/ideas/next/x-screenshots/a.png"), "utf8"), "mine");
  });

// ---------------------------------------------------------------- check

function shippedRepo() {
  return repo({
    "docs/plans/p.md": "---\ntopic: talk-to-notes\n---\n# Plan\n",
    "docs/ideas/next/x.md": idea("x", "plan: docs/plans/p.md\n"),
  });
}

const squashMerged: Gh = { mode: "list", branches: [{ headRefName: "worktree-talk-to-notes", base: "main" }] };

test("check reports an open idea whose plan branch merged into main by squash", () => {
  const root = shippedRepo();
  const r = run(root, ["check"], squashMerged);
  assert.equal(r.exitCode, 1);
  assert.ok(r.stderr.includes("docs/ideas/next/x.md: branch worktree-talk-to-notes of its plan merged"));
  assert.equal(readFileSync(join(root, ".gh-args"), "utf8"), "pr list --state merged --base main --limit 1000 --json headRefName\n");
});

test("check reports an open idea whose codex plan branch merged", () => {
  const root = shippedRepo();
  const r = run(root, ["check"], { mode: "list", branches: [{ headRefName: "codex/talk-to-notes", base: "main" }] });
  assert.equal(r.exitCode, 1);
  assert.ok(r.stderr.includes("branch codex/talk-to-notes of its plan merged"));
});

test("check says that it did not read all merged PRs when gh gives the full limit", () => {
  const root = shippedRepo();
  const branches = Array.from({ length: 1000 }, (_, n) => ({ headRefName: `b${n}`, base: "main" }));
  const r = run(root, ["check"], { mode: "list", branches });
  assert.ok(r.stderr.includes("Shipped-plan check: merged PRs not read (more than 1000 merged PRs)"));
});

test("check does not count a PR that merged into another branch", () => {
  const root = shippedRepo();
  const r = run(root, ["check"], { mode: "list", branches: [{ headRefName: "worktree-talk-to-notes", base: "release" }] });
  assert.equal(r.exitCode, 0);
});

test("in CI, a shipped idea is a warning and does not fail the check", () => {
  const root = shippedRepo();
  const r = run(root, ["check"], squashMerged, true);
  assert.equal(r.exitCode, 0);
  assert.ok((r.stdout + r.stderr).includes("::warning file=docs/ideas/next/x.md::"));
});

for (const [mode, reason] of [
  ["fail", "HTTP 401: Bad credentials"],
  ["exit127", "gh: command not found"],
  ["notJson", "gh gave output that is not JSON"],
  ["absent", "gh is not installed"],
] as const)
  test(`check says that it did not read merged PRs and passes when gh gives "${reason}"`, () => {
    const root = shippedRepo();
    const r = run(root, ["check"], { mode });
    assert.equal(r.exitCode, 0);
    assert.ok(r.stderr.includes(`Shipped-plan check: merged PRs not read (${reason}); merge commits only.`));
  });

test("in CI, check fails when it cannot read merged PRs", () => {
  const root = shippedRepo();
  const r = run(root, ["check"], { mode: "fail" }, true);
  assert.equal(r.exitCode, 1);
  assert.ok(r.stderr.includes("Shipped-plan check: merged PRs not read"));
});

test("in CI, check fails when it cannot read merged PRs also with no open plan", () => {
  const root = repo({ "docs/ideas/someday/y.md": idea("y") });
  const r = run(root, ["check"], { mode: "absent" }, true);
  assert.equal(r.exitCode, 1);
  assert.ok(r.stderr.includes("Shipped-plan check: merged PRs not read"));
  assert.equal(run(root, ["check"], { mode: "absent" }).exitCode, 0);
});

test("check still reports from a merge commit when gh is missing", () => {
  const root = shippedRepo();
  git(root, "checkout", "-q", "-b", "worktree-talk-to-notes");
  write(root, "docs/work.md", "work\n");
  git(root, "add", "-A");
  git(root, "commit", "-q", "-m", "work");
  git(root, "checkout", "-q", "main");
  git(root, "merge", "-q", "--no-ff", "-m", "Merge pull request #7 from owner/worktree-talk-to-notes", "worktree-talk-to-notes");
  const r = run(root, ["check"], { mode: "absent" });
  assert.equal(r.exitCode, 1);
  assert.ok(r.stderr.includes("branch worktree-talk-to-notes of its plan merged"));
});
