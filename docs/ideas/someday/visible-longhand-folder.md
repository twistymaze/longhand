---
title: A visible Longhand folder for Obsidian Sync
description: "Move .longhand to a visible _longhand folder, and make the in-use marker visible, so that Obsidian Sync can sync a storage folder"
area: library-and-sharing
added: 2026-12-08
source: "Conversation about a replacement for Resilio Sync, 2026-12-08 (research report: https://claude.ai/artifact/LQnZAF8CRTjGaxhLDHrdZv, private)"
related: [cross-machine-library, one-storage-folder]
---

# A visible Longhand folder for Obsidian Sync

## Idea

Rename the hidden `.longhand/` folder of the storage folder to a visible `_longhand/` folder. Also rename the in-use marker `.longhand-in-use-<run ID>` in each home folder to `longhand-in-use-<run ID>`. A new build moves an existing storage folder to the new names without help from the user.

## Why

Obsidian Sync does not sync a path that has a part that starts with a dot. The only exception is the vault configuration folder, and only Obsidian's own files in it. The desktop app and the headless client (`obsidian-headless`, `ob sync`) both apply this rule, and no setting changes it. Longhand refuses a `.longhand` folder that is a symlink, so a link cannot work around it.

Thus with Obsidian Sync today:

- The shared settings, the prompts, the Background and the import record stay on each computer, and they become different with no message.
- The in-use marker does not sync. Another computer cannot see that a note records or processes, and audio removal or transcript removal can delete its audio.
- A Linux computer with only the synced notes has no `.longhand/library`, so the `longhand-notes` tools refuse the folder.

Some IT departments do not permit peer-to-peer sync services such as Resilio Sync or Syncthing. Obsidian Sync uses one vendor over TLS and has a headless client for Linux, so it is a possible replacement.

## Notes / Current state

- The folder name is in five constants: `crates/library/src/scan.rs`, `crates/import-record/src/store.rs`, `crates/shared-settings/src/file.rs`, `crates/summary-lab/src/snapshot.rs`, and the watcher filter in `src-tauri/src/managers/library.rs`. Also change the agent rules in `src-tauri/src/managers/agent_block.rs`, the plugin reader `plugins/longhand/skills/longhand-notes/scripts/_longhand.py` and its references, and `CONCEPTS.md`. Put the name in one shared constant first.
- The library scan skips hidden names, so it skips `.longhand` with no special rule. A visible `_longhand` needs an explicit skip in the scan, in type-folder detection and in the note tools.
- Migration: read `_longhand` first, then `.longhand`. Copy `.longhand` to `_longhand` (temporary name, then rename, marker last) and leave the old folder. For some releases, a run writes the in-use marker with both names, so that an older build still sees it. Show no message unless the copy fails.
- An older build keeps writing `.longhand`. Its settings changes do not reach a new build until it updates.
- Obsidian Sync settings that a user needs: Sync Plus (an audio segment is larger than the 5 MB limit of Sync Standard), Audio and "Sync all other types" on, and "Create conflict file" on each device. Longhand already detects the names of Obsidian conflict copies. Version history counts toward the storage limit, also for removed audio.
- Obsidian shows `_longhand/` and its prompt files in the file explorer. A user can add it to Files and links > Excluded files to keep it out of search. It must not be an excluded folder in the Sync settings.
- Do the work on a weekend, in one PR.
