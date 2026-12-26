// Preload in the CLI test process only. Windows cannot execute a shell
// script named gh. Redirect that command to Node and leave Git on PATH.
import childProcess, { type SpawnSyncOptions } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { join } from "node:path";
import { mock } from "node:test";

if (import.meta.main) {
  const args = process.argv.slice(2);
  appendFileSync(".gh-args", args.join(" ") + "\n");
  const gh = JSON.parse(readFileSync(".gh.json", "utf8"));
  if (gh.mode === "exit127") {
    console.error("gh: command not found");
    process.exit(127);
  }
  if (gh.mode === "fail") {
    console.error("HTTP 401: Bad credentials");
    process.exit(1);
  }
  if (gh.mode === "notJson") {
    console.log("not json");
    process.exit(0);
  }
  const base = args.includes("--base") ? args[args.indexOf("--base") + 1] : undefined;
  const branches: { headRefName: string; base: string }[] = gh.branches;
  console.log(JSON.stringify(branches.filter((p) => !base || p.base === base).map(({ headRefName }) => ({ headRefName }))));
} else {
  const { spawnSync } = childProcess;
  mock.method(childProcess, "spawnSync", (command: string, args: string[], options: SpawnSyncOptions) => {
    if (command === "gh" && JSON.parse(readFileSync(".gh.json", "utf8")).mode !== "absent") {
      return spawnSync(process.execPath, [import.meta.filename, ...args], options);
    }
    if (command === "gh" || command === "git-cliff") {
      // Let the OS return ENOENT for the missing tool.
      return spawnSync(join(process.cwd(), command), args, options);
    }
    return spawnSync(command, args, options);
  });
  syncBuiltinESMExports();
}
