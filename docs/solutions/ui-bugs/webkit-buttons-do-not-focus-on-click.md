---
title: WebKit does not focus a button on click, so key and blur handlers never fire
date: 2026-09-25
category: ui-bugs
module: "Frontend keyboard and focus controls (src/settings/ShortcutField.tsx)"
problem_type: ui_bug
component: frontend
severity: medium
symptoms:
  - "A clicked `<button>` that listens for `onKeyDown` or `onBlur` receives no key events in the signed macOS app"
  - "Unit tests using `fireEvent.keyDown` and Chromium Playwright previews pass while WKWebView fails"
root_cause: platform_behaviour
resolution_type: code_fix
tags: [webkit, wkwebview, focus, button, keyboard, blur]
check: "none: whether a clicked button expects follow-up key or blur events depends on the control's interaction design, not on a static JSX pattern"
---

# WebKit does not focus a button on click, so key and blur handlers never fire

## Problem

Longhand runs in WKWebView (WebKit) on macOS. Unlike Chromium, WebKit does not focus a `<button>` element when the user clicks it. A control that listens for keyboard or blur events on the button itself (such as the shortcut capture control in `src/settings/ShortcutField.tsx`) receives no events; key presses go to the page instead.

## Why tests missed it

- Unit tests called `fireEvent.keyDown` directly on the button without checking `document.activeElement`.
- Chromium previews focus a button on click, so visual previews in Chromium did not reproduce the defect.

## Solution

- Call `element.focus()` in the click handler whenever a `<button>` needs follow-up `onKeyDown` or `onBlur` events.
- Add a Vitest assertion on `document.activeElement` after the click (`happy-dom` does not focus on click either, so the test catches regressions).
- Do not treat a Chromium preview as proof of keyboard or focus behaviour; use WebKit or the signed macOS bundle.
