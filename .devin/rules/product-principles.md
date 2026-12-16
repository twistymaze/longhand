---
description: "Longhand product principles: privacy boundary, real-user migrations, reference repos, and quality over minor resource costs."
trigger: model_decision
---

# Longhand Product and Engineering Principles

- **Privacy boundary is about user choice, not consent gates.** Never send data to a host the user did not configure (no redirects to unnamed hosts, no reusing credentials across endpoints). Once the user configures a base URL, model, and credential, honour the choice: do not add consent dialogs or refuse deliberate configurations (for example a LAN HTTP server). Surface what a stage sends and where it sends it, and prefer a visible warning over a refusal. Route security-review proposals for consent gates or hard transport refusals to the user as product decisions.
- **Longhand has real users.** Stored-data and format changes (settings, SQLite store, note folder files such as `longhand.json`) require a migration or read-old/write-new compatibility, and must account for another computer running an older build on the same shared storage folder. Never assume there are no installs to migrate.
- **Check reference repositories before general web search.** When planning or implementing features, check `reference-source/anarlog`, `reference-source/Handy`, and (as a secondary reference, e.g. system audio) `reference-source/shorthand` first, and read `docs/reference/borrowing-notes.md`. An external approach should displace a borrowable reference solution only when the reference is broken for Longhand, licence-blocked (for example `reference-source/anarlog/enterprise/`), or lacks the capability. Record borrowed code in `PROVENANCE.md`.
- **Reliability and quality outweigh modest resource costs.** A small RAM or CPU increase (for example +40 MB RAM on 8–32 GB machines) is an informational note, not a regression or blocker. Define regressions by quality (lost text, lower coverage, crashes, wrong output) or large resource increases relative to target machines.
