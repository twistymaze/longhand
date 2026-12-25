---
title: Default live prompt
description: "Choose one live summary prompt for the library and override it by note type."
area: transcript-and-summary
added: 2026-12-24
source: "Maintainer request after using Live Summary"
related: [live-outline]
plan: docs/plans/2026-12-24-2106-feat-default-live-prompt-plan.md
---

# Default live prompt

## Idea

Choose a shared live prompt in Recording. A note type can inherit it, follow its own final prompt, or use a named prompt.

## Why

Users who want a common live format currently have to set it on each type.

## Outcome

Shipped in [#150](https://github.com/twistymaze/longhand/pull/150) with Longhand 1.5.1. Existing named choices stay in place. Other types follow the default live prompt in Recording, which starts at Same as final.
