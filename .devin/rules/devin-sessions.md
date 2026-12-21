---
description: "Devin sessions in Longhand: which platform to use, audio tests on a macOS VM, the private test audio repository, and the git proxy."
trigger: always_on
---

# Devin sessions in Longhand

## Platform

- The full workspace builds and the app runs only on macOS and Windows. On Linux, `libclang` and `glib` are missing, so a Linux session can run only the frontend tests, the script tests, `scripts/check-licences.sh` and the portable crates.
- Use a macOS session for each task that changes Longhand code. Use a Windows session when the change is only in Windows code. A macOS session costs the same as a Linux session (promotional pricing; it can change).
- Do not skip a build or an app test because the session runs on Linux. Tell the user, and start a macOS (or Windows) child session for the build and the test.

## Audio tests on a macOS VM

Use a signed build (the macOS blueprint's `developer-id-local` instructions) and computer use.

- **Import:** import an audio file in the app. Check the note, its transcript and its speaker turns. The app downloads its models from Hugging Face.
- **Microphone:** the VM has no microphone. Install a virtual input: `brew install blackhole-2ch`, then `sudo killall -9 coreaudiod` (`launchctl kickstart` fails because of SIP). Select `BlackHole 2ch` in Longhand, start a recording, and play a file into the input with `afplay -t <seconds> <file>`. Grant the macOS microphone prompt with computer use. Check the live and the final transcript.
- **GPU:** the VM GPU (Apple Paravirtual, Apple5) has no SIMD-group matrix multiply, so transcribe-cpp does not use Metal and recognition runs on the CPU. Compare accuracy (for example DER), not speed.
- **Not possible on the VM:** real microphones, Bluetooth devices and device changes, Teams and App Audio capture of a real meeting, GPU speed. For Mac Studio tests, [prepare a notarized ZIP and give the user the session-specific `scp` command](../../docs/development-workflow.md#manual-tests). Use a Windows session for Windows tests.

## Test audio

- Test audio is in the private repository `twistymaze/longhand-test-audio`: AMI and VoxConverse files with RTTM references, short AMI clips, and recordings of the maintainer's RPG sessions. Its README gives the contents and the licences.
- Use a sparse clone: `git clone --filter=blob:none --sparse https://github.com/twistymaze/longhand-test-audio.git`, then `git sparse-checkout set <folders>`.
- Never copy these files, or text from the RPG recordings and transcripts, into `twistymaze/longhand`. This repository is public.

## Git proxy

- The Devin git proxy refuses some public repositories with HTTP 403 (and Git LFS errors). Run the command with `GIT_CONFIG_GLOBAL=/dev/null` to bypass the proxy. This applies to `prepare-nemo` (NeMo-Speech.cpp, also in the signed build) and to `cargo deny` (the RustSec advisory database).

## Windows sessions

- PowerShell finds the WSL `bash`, or no `bash`. Before the script tests, put `C:\Program Files\Git\bin` first on `PATH`. When Git Bash or `gh` is not installed, say which script tests did not run; do not count them as failures of the change.
