---
title: Main window moves up at each reopen
description: "Defect: on macOS the main window opens about 53 points higher at each restart, also in release 1.3.3"
area: interface
added: 2026-12-13
source: "Hand checks of the Tauri 2.13 test build (PR 122) on the Mac Studio, 2026-12-13"
related: []
---

# Main window moves up at each reopen

## Idea

On macOS, quit Longhand and open it again: the main window has the same size, but its top edge is about 53 points higher than before. Each restart moves it up again. The released 1.3.3 (Tauri 2.12) does the same, so the Tauri 2.13 update did not cause it. Find where the saved frame and the restored frame differ by one offset. Likely places: the y origin that `tauri-plugin-window-state` saves against the frame that tao applies with the overlay title bar, and the traffic-light inset code in `src-tauri/src/window.rs` (see `docs/solutions/ui-bugs/tao-traffic-light-y-not-top-inset.md` and `docs/solutions/ui-bugs/window-showed-before-tao-applied-saved-frame.md`).

## Why

The window must open where the user left it. After a few restarts it reaches the top of the screen. The maintainer asked to file it on 2026-12-13.
