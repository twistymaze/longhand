# Longhand

Local-first desktop app (Tauri 2, Rust workspace, React + Vite + Tailwind, npm). Records an in-person meeting on one microphone into a note with a transcript and a summary. The units (U1–U23) and checkpoint log in `docs/plans/2026-09-21-2052-feat-longhand-walking-skeleton-plan.md` define scope and sequencing.

## Shared project memory

`AGENTS.md` links here so Claude Code and Codex use the same guidance.

- At session start, find this checkout's project directory under `~/.claude/projects/`. For linked worktrees, identify the main checkout with `git worktree list` and use its memory directory. Match the actual checkout path; assume no fixed username or location. Verify the match, then read `memory/MEMORY.md` and only task-relevant linked entries before work. If unavailable, say so and use repository docs.
- Store lasting project knowledge in shared docs: rules here, terms in `CONCEPTS.md`, and verified lessons in `docs/solutions/`. Search relevant docs before work. Verify memory-derived lessons before adding them.
- Keep machine-specific details in local memory and private data out of shared docs. Do not deliberately save project knowledge in Codex-only memory (including update notes), or merge or symlink the tools' memory stores. Background-generated Codex memories are supplementary.

## Skills for informal requests

The user often asks for work in informal words and does not name a skill. When a Compound Engineering skill matches the task, use it, also when the user does not name it. For example:

- A defect or a failure: `ce-debug`.
- A new idea or scope: `ce-brainstorm`. A plan: `ce-plan`. Implementation of a plan or a clear request: `ce-work`.
- A commit: `ce-commit`. A PR: `ce-commit-push-pr`. An open PR: `ce-babysit-pr`.
- A review of code: `ce-code-review`. A review of a document: `ce-doc-review`.
- A solved problem with a lesson: `ce-compound`.
- An in-depth question about how or why something works, or about what happened: `ce-explain`. A request for a judgment or a recommendation: `ce-pov`.

When `ce-brainstorm` writes a plan, run `ce-doc-review` on that plan before the handoff menu. Do not ask first. Then show the menu.

Do the work directly when no skill matches, or when the task is small enough that a skill adds only steps (a simple question, one edit, one command). The rules in this file have priority over the skill when they are different.

## Compound Engineering in Devin

These instructions apply to Devin sessions in Longhand. They take precedence over the general skill defaults above. The Compound Engineering plugin's own contributor instructions apply only when working on that plugin.

- **Check the skill steps before handoff.** Run the required research and confidence checks before marking a plan deepened. For each document review, give each fresh reviewer the full template, persona, findings schema and required inputs. Run each required cross-model pass in addition to the regular reviewer for that role. Verify the reviewed revision, collect the full findings and follow the skill's synthesis rules. Report any missing or substituted step before you ask for approval.
- **Plan together.** Use `ce-brainstorm` for open product questions. Ask one question at a time. Agree on scope, acceptance criteria and tests. Use `ce-plan` to fill implementation gaps. Run `ce-doc-review` before handoff. Bring unresolved product choices to the user.
- **Use separate reviewers.** When a Compound Engineering skill calls for subagents, start one child session for each reviewer, with the reviewer's prompt and the document or diff. Apply the findings before the next step. Your own reading is not the review. If a reviewer cannot run, tell the user which one and why. Say that a tool is unavailable only after you tried it.
- **Run each skill, and stop where it asks the user.** The order is `ce-brainstorm`, `ce-plan` (which runs `ce-doc-review`), then `ce-work`. Invoke each skill: do not write its result by hand. Each stop below is one message to the user that waits for the answer:
  1. `ce-brainstorm`, before it writes the requirements: what you understood and what you assumed. Ask the user to confirm it.
  2. `ce-brainstorm`, after it writes the requirements: ask what comes next. Do not start `ce-plan` before the answer.
  3. `ce-plan`, before it writes the plan: the technical choices that the user could want to change.
  4. `ce-plan`, after `ce-doc-review`: the plan, the reviewers that ran, what changed and each open decision. Ask whether to start, and stop. Do not start `ce-work` or write product code before the user answers yes to this question.

  A skill can skip a stop only when its own text permits it. An instruction during planning about how or where to build ("build this in your current VM") is content for the plan, not the answer to stop 4.
- **Take the approved plan through delivery.** Treat "go ahead with this plan" and equivalent requests as an instruction to run `lfg` on that plan through one merge-ready PR unless the user sets a narrower scope. Follow the worktree, check, commit and hands-off release rules below. Make reversible engineering decisions, give progress updates and continue. Stop for a material change to an agreed decision, a required permission, or a blocker that needs the user. Skip routine handoff menus during implementation.
- **Review the same revision.** Run `ce-simplify-code` and `ce-code-review` as directed by `lfg`. Give separate reviewers the plan and diff in fresh contexts. Check acceptance criteria and risks specific to the change. For independent model review, follow the disclosure, read-only and private-file rules below. When Devin's serving family is unknown, use both Claude and Codex if approved routes are available. Collect their findings separately. Verify the serving families before claiming independence between reviewers. A separate session alone proves no model difference. In Devin, the cross-model scripts of the skills cannot run without a vendor CLI. Then start the cross-model reviewers of a plan review and of a code review as child sessions, one with the `devin_mode` of a Claude model and one with the `devin_mode` of a GPT model. Child sessions without `devin_mode` use the agent of the parent, so they give no cross-model coverage. Tell the user before the handoff when one of the two did not run. Report missing coverage and continue with available reviewers. Verify findings, fix confirmed defects, run the affected checks again and capture lessons.
- **Test the native app.** For macOS UI changes, include native tests and recording in the handoff. Use a macOS VM with the required testing approval. Follow the manual test instructions below and the macOS blueprint's `developer-id-local` instructions for a signed build. Exercise the changed behavior in Longhand. Browser checks alone cannot verify WKWebView or OS behavior. Identify any remaining physical device tests for the Mac Studio. A connected local shell provides no direct desktop control.
- **Finish the PR.** Omit plugin branding. Continue with `ce-babysit-pr` through merge readiness even after the bounded `lfg` watch ends. Report the PR link, checks, native test evidence, reviewer coverage, unresolved findings and release effect. Leave the merge to the user unless explicitly instructed to merge.

If a skill is unavailable, report the gap and perform the equivalent work with available tools. Keep all required checks and approvals.

The plugin was not made for Devin. When a step does not fit Devin, do the step's purpose with Devin's tools. When you find that a session deviated from the flow, or the user corrects one, add a rule that prevents it here or in `.devin/rules/`, in the same session. Do not keep it only in Devin's memory.

## Models and host tools

- Use the host's native models for normal work, including brainstorms and plans: Codex in Codex, Claude in Claude Code. Use another provider only at the user's request.
- The user gives standing approval for all types of cross-model review in this project, including cloud review of requirements, plans, documents, code, and diffs. Review tools may send the relevant project content to the selected model provider without asking for approval again. This permission applies to reviews; it does not authorize unrelated uploads or override the private-file restrictions below. Keep the required provider disclosure and read-only review controls.
- Independent cross-model reviews require a different serving model family: prefer Claude from Codex and Codex from Claude Code. Follow the skill's route checks and disclosure rules. If unavailable, report that the pass did not run. Never label a same-family review independent.
- When Codex is the cross-model reviewer, use the plugin's default model and reasoning effort (a Luna model at extra-high). Do not pass a model or effort override in the peer start command. Do not set `cross_model_model` in the shared CE config: from Codex the peer is Claude, and the worker refuses a GPT model for that peer.
- Keep host-specific model overrides commented out in shared Compound Engineering config. The user's model choice takes precedence.
- Use managed worktree tools: `create_worktree` in Codex, `EnterWorktree` in Claude Code. Prefer a suitable existing worktree. In Codex, use the returned directory explicitly; the chat's default directory does not change. Use managed tools for cleanup.

## UI design

Invoke `apple-design` before any UI design, implementation, or review. Add skills as needed:

- `emil-design-eng` for component polish.
- `animate` for new motion; `review-animations` or `improve-animations` for existing motion; `find-animation-opportunities` for gaps.
- `animation-vocabulary` to name an effect.

The recording surface must not draw participants' attention back to the screen. U7's two-tier rail and attention budget take precedence over motion or ornament.

Show a notice, warning, or error message only when one of these conditions is true:

- The user must do something.
- Something abnormal or unexpected occurred, and it is likely to be important to the user.

Do not show a message for normal behaviour, for example a folder move that the app does after a recording. Do not show a message for a problem that the app corrects without help. Show it only if the app tries to correct the problem and does not succeed.

## Language

Code identifiers, comments, logs, docs, plans, and agent guidance follow ASD-STE100. Use short, active sentences, one meaning per word (one sense, not one use), and one term per concept. Use the terms in `CONCEPTS.md`. Use no metaphors.

UI text uses short, direct plain language with consistent terms, no metaphors, and no jargon. STE's controlled vocabulary does not apply.

## Lessons become checks

A lesson in prose gives no signal when an agent does not read it or when it becomes wrong. A check does. After `ce-debug` fixes a defect, after `ce-compound` writes a lesson, and after you accept a review finding or a correction from the user:

1. Invoke the `correct-lesson` skill on the mistake. Do not wait for a request: the skill loads pstack's `/correct`, which only the user can start by name.
2. Put the rule at the highest level that works: a structure or type that makes the mistake impossible, then a lint whose message names the fix, then a test, then a runtime check, then a gate (CI step or hook). Use prose only for a real judgment.
3. Add or update the mistake family in `rules/` with a negative example that puts the mistake back. Run `node scripts/check-rules.ts` after the commit. `rules/README.md` gives the format.

A mistake seen for the first time, with no low-cost check, needs only the lesson document, with `check: none: <reason>` in its front matter. When it repeats, do the steps above. `node scripts/check-rules.ts --validate` fails on a lesson in `docs/solutions/` that no family lists and that has no `check: none` reason. Do not weaken a negative example to make it pass: fix the check. A known defect that a new check finds goes in the check's exception list, and a separate fix removes it.

`.claude/hooks/rules.mjs` holds some of the rules below for Claude Code. Codex does not run Claude Code hooks, so for Codex these rules stay as text here.

## Working in this repo

- Use Python only through `uv`, JavaScript packages only through npm, and Rust 1.100.1.
- Test microphone and Keychain behaviour only in a signed bundle, never `tauri dev`. At each manual test step, build without waiting for a request. First read [Manual tests](docs/development-workflow.md#manual-tests); provide exact local and remote launch steps, and notarize for remote tests.
- Keep the anarlog, Handy, and Shorthand clones in `reference-source/` read-only and untracked. Shorthand (https://github.com/mshish/shorthand, MIT) is a Handy fork that adds system audio and live meeting notes. Record borrowed code in `PROVENANCE.md`; `scripts/check-provenance.sh` enforces this.
- Local checks are required. Before validation or a push, read [Checks and CI](docs/development-workflow.md#checks-and-ci). Commit per unit, push in batches, and continue implementation while CI runs. Before you create a PR, do the steps in [Before a PR](docs/development-workflow.md#before-a-pr): rebase when `main` has new code changes. Once the PR is open and work is done, run `ce-babysit-pr` on it until the PR is ready to merge. Do this for each PR that you open.
- A test that passes or fails because of timing is a defect in the test. Do not run CI again to get a pass, and do not call the failure "flaky" or "not caused by this change". Find the race and fix the test in the same PR, also when the PR did not cause it. A test must wait for the event that it checks, not for a delay, a poll count or a lucky order of threads. Run a CI job again only for an infrastructure fault, for example a runner that did not start or a network download that failed.
- Write, commit, and push planning documents and docs-only changes directly on `main` in the main checkout. A change to `plugins/` (the agent skill, also its Markdown files) is not a docs-only change: it goes through a PR, because the plugin reaches users from `main` with no release. Other sessions can use that checkout. Commit only this session's files by path (`git commit -- <paths>`), and run `git pull --rebase origin main` before each push.
  - Push a branch other than `main` only when the branch is for a pull request. This rule also applies when a session tells you to push its branch. A pushed branch that has no pull request stays on GitHub, and the user must delete it.
  - A cloud session (claude.ai/code) starts on its own `claude/*` branch and has no main checkout. For docs-only changes, commit on that branch, but do not push it. Put the commits on `main` (`git fetch origin main`, `git checkout -B main origin/main`, `git cherry-pick <commits>`), run `node scripts/ideas.ts check` when `docs/ideas/` changed, and push `main`. This rule is the user's permission to push docs-only changes to `main` from a cloud session. The push to `main` keeps the work, so a push of the session branch is not necessary. The session's git proxy does not delete remote branches, so a session branch that was pushed stays on GitHub. If that occurs, tell the user the branch name, so that they can delete it.
- A local evaluation or measurement tool (for example `crates/summary-lab`) is not done at green checks. Run it on real data and give the user the results. Ask before a PR for it ([lesson](docs/solutions/workflow-issues/evaluation-tool-runs-before-a-pr.md)).
- Implement (`ce-work`) in a separate worktree, never the main checkout. Push the plan to `origin/main` first. Create new worktrees from `origin/main`, named for the plan's topic. Verify that files listed in `.worktreeinclude` are present.
- Do not add Compound Engineering branding or badges to pull request descriptions or commit messages.
- Each merged PR that changes the app makes a release and an update notice. Ship one feature in one PR, also when its plan has phases: the phases are units and commits on one branch. Open more than one PR only when each PR gives users value by itself, or when the user asks. If a plan's Phased Delivery proposes more than one PR for one feature, raise it before implementation.
- Each PR title is a Conventional Commit (`type: description` or `type(scope): description`). PRs merge by squash, and the PR title becomes the commit on `main`, so the title decides the release. [Releases](docs/releases.md) gives the version rules. Choose the type by the effect on users, not by the kind of work. The type does not decide the size of the release: each release type makes a patch release, and only the user chooses a minor release.
  - `feat` is for any gain that the user can see: a new capability, an option, information, or a clear improvement to how something works.
  - `fix` is for a defect, or for small polish (wording, spacing). `perf`, `refactor`, `revert` and `build` also make a patch release.
  - A `+` after the type or scope of a `feat` title (`feat+: …`, `feat(capture)+: …`) makes a minor release. Write `+` only when the user chooses a minor release. `+` is not valid on other types.
  - When the user is present, ask "patch or minor?" before you open a PR whose type is `feat`, and before you change a PR title to `feat`. Use the host's blocking question tool, and give your recommendation and one reason. Then stop and wait for the answer; do not open or retitle the PR in the same turn. Do not ask again when the user already said patch or minor for this change. Do not ask for other types.
  - When you write the title of a PR with `+` again, keep the `+` unless the user says patch. Ask the user before you change the type of a `feat+` title.
  - A hands-off run (lfg, an unattended babysit, or another flow that runs while the user is not present) does not ask and never adds `+`, so its release is a patch. It keeps a `+` that the user already chose, and it does not change the type of a `feat+` title; it reports the change it would make instead. In its final report, say that the PR makes a patch release and that the user can add `+` to the title before merge.
  - A dependency update is `build(deps)`. Use `fix(deps)` only when the update fixes a fault that users see.
  - `style` is formatting only. A CSS or visual change is a `feat` or a `fix`.
  - A change to build tools or CI that does not change the shipped app is a `chore` or a `ci`. `docs`, `ci`, `test`, `chore` and `style` make no release.
  - A change only to `plugins/` (the agent skill) makes no app release, because the plugin updates from `main`, not from a release. Use `docs` for a change to the skill text, and `chore` for other changes, such as a change to the skill scripts. Do not use `feat` or `fix`. A PR that also changes the app uses the rules above for the app change.
  - Never write `!` or `BREAKING CHANGE` in a PR title unless the user asks for a major release. `!` on a release type makes a major release.
  - A commit pushed directly to `main` (docs-only work) uses only `docs`, `chore` or `ci`.
- After a PR merges, offer cleanup and wait for approval. Before cleanup, read [After a merge](docs/development-workflow.md#after-a-merge).
- Read relevant `docs/solutions/` entries before changing a documented area. Solutions use category folders and YAML fields `module`, `tags`, and `problem_type`.
- Record each feature idea in its own file in `docs/ideas/`, even when it also appears in a plan or conversation. The folder is the status. List ideas with `node scripts/ideas.ts`, and move them only with `node scripts/ideas.ts move`. Follow `docs/ideas/README.md`. `ce-ideate` does not read or write this folder: before a run, give it the known ideas; after a run, file each survivor that is not brainstormed. The README gives the steps. Raise and resolve conflicts between this convention and plugin updates.
- Private, gitignored paths: `sample.m4a`, `sample.txt`, `fixtures/`, `manual-tests/` (manual test sessions), `docs/ideas/**/*-screenshots/` (real names), and `.env`. Never commit, print, or upload them.
