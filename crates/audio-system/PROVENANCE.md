# Provenance

Borrowed material in this crate, one record per file (R27). `src/lib.rs` (the public API, the app set and the own-process exclusion rule) and `src/rate.rs` (the rate reader) are new (KTD4). `src/windows_apps.rs` (the Windows running-app list, process table and build number) is new. `src/windows_app_audio.rs` (the Windows per-process capture and the Teams mode), `src/windows_mix.rs` (the block mixer) and `src/windows_tree.rs` (the process tree) are new.

## `src/macos.rs`

- Repository: https://github.com/fastrepl/anarlog
- Revision: 39613e537ba4c2ddbd2eb5fb4f33c6bf9e79d11e
- Source paths: `crates/audio-actual/src/speaker/macos.rs`
- Copyright: Copyright (c) 2023-present Fastrepl, Inc.
- Licence: MIT, licences/sources/anarlog-MIT.txt
- Status: modified — an app tap records only the processes of the note's app set and takes a new process list when an app starts or quits, and a global tap excludes Longhand's own process; a dedicated thread owns the tap and the device and reads an `rtrb` ring in place of anarlog's async ring reader; the thread reads the rate that the device measures and resamples to fixed-size frames; a device that is no longer alive ends the stream

## `src/windows.rs`

- Repository: https://github.com/fastrepl/anarlog
- Revision: 39613e537ba4c2ddbd2eb5fb4f33c6bf9e79d11e
- Source paths: `crates/audio-actual/src/speaker/windows.rs`
- Copyright: Copyright (c) 2023-present Fastrepl, Inc.
- Licence: MIT, licences/sources/anarlog-MIT.txt
- Status: modified — only the loopback client of one output device is kept (the Teams mode of app audio uses it); the capture format holds every channel, so the caller downmixes all channels in place of the first channel only

## `src/follow.rs`

- Repository: https://github.com/fastrepl/anarlog
- Revision: 39613e537ba4c2ddbd2eb5fb4f33c6bf9e79d11e
- Source paths: `crates/audio-actual/src/speaker/windows.rs` (`ENDPOINT_POLL_INTERVAL`)
- Copyright: Copyright (c) 2023-present Fastrepl, Inc.
- Licence: MIT, licences/sources/anarlog-MIT.txt
- Status: modified — only the poll interval is kept, as the scan interval of app audio; `TeamsMode` (the Teams mode rule of app audio) is new

## `src/convert.rs`

- Repository: https://github.com/fastrepl/anarlog
- Revision: 39613e537ba4c2ddbd2eb5fb4f33c6bf9e79d11e
- Source paths: `crates/audio-actual/src/speaker/windows.rs` (`push_wasapi_bytes`, `push_pcm_bytes_first_channel_to_ringbuf`)
- Copyright: Copyright (c) 2023-present Fastrepl, Inc.
- Licence: MIT, licences/sources/anarlog-MIT.txt
- Status: modified — the mean of all channels in place of the first channel; the converter resamples to fixed-size frames and takes a new format on an endpoint switch

## `tests/hardware.rs`

- Repository: https://github.com/fastrepl/anarlog
- Revision: 39613e537ba4c2ddbd2eb5fb4f33c6bf9e79d11e
- Source paths: `crates/audio-actual/src/speaker/mod.rs` (`test_macos`, `test_windows`)
- Copyright: Copyright (c) 2023-present Fastrepl, Inc.
- Licence: MIT, licences/sources/anarlog-MIT.txt
- Status: modified — reads fixed-size frames through the public API; the macOS tone comes from another process (`afplay`), and a second test checks that a tone from the test process is not in the tap

## `src/permission.rs`

- Repository: https://github.com/fastrepl/anarlog
- Revision: 39613e537ba4c2ddbd2eb5fb4f33c6bf9e79d11e
- Source paths: `crates/tcc/swift-lib/src/lib.swift` (`_audio_capture_permission_status`), `crates/tcc/src/lib.rs` (the result codes); anarlog took the Swift function from AudioCap (https://github.com/insidegui/AudioCap, `AudioCap/ProcessTap/AudioRecordingPermission.swift` at 93881a4)
- Origin: AudioCap by Guilherme Rambo, Copyright (c) 2024, BSD-2-Clause, licences/sources/AudioCap-BSD-2-Clause.txt
- Copyright: Copyright (c) 2023-present Fastrepl, Inc.
- Licence: MIT, licences/sources/anarlog-MIT.txt
- Status: modified — Rust in place of Swift: `dlopen` and `dlsym` load `TCCAccessPreflight` directly, so no Swift build step is needed (KTD12); the function returns a C `int`; a missing function or an unknown result gives "unknown"; the loader is a test seam; `request` (a short tap) and the Windows result are new; a result other than "allowed" is read again in a new process of the app binary (`CHILD_FLAG`), in place of anarlog's `check-permissions` helper

## `src/apps.rs`

- Repository: https://github.com/fastrepl/anarlog
- Revision: 20e40c708b1e54b6cf157686501418d406842c9a
- Source paths: `crates/detect/src/list/macos.rs` (`find_outermost_app`, `APPLE_CALL_DAEMON_IDS`), `crates/detect/src/list/mod.rs` (`mic_app_id`)
- Copyright: Copyright (c) 2023-present Fastrepl, Inc.
- Licence: MIT, licences/sources/anarlog-MIT.txt
- Status: modified — the outermost `.app` rule works on the executable path text, and the FaceTime processes map to the FaceTime app ID in place of a display label; a standalone Teams ModuleHost maps to the Teams app ID for app audio; the WebKit rule (the responsible app), the call-app table, the Windows app ID, the running-app list and the icon read are new
