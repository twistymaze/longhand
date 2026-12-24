import { describe, expect, test, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import type { Prompt_Serialize as Prompt, RecordingStatus_Serialize as RecordingStatus } from "../bindings";
import { mockTauri } from "../test/tauri";
import { useCapture } from "./useCapture";
import { QUIET_TICKS } from "./inputStatus";

const idle: RecordingStatus = {
  note_id: null,
  state: null,
  recording: false,
  reconnecting: false,
  interruption: null,
  working_free_bytes: null,
  session_demand_bytes: null,
  processing_bytes_per_second: 0,
  reserve_bytes: 0,
  microphone: null,
  microphone_fallback: false,
  note_apps: [],
  app_audio: null,
  prompt: null,
  microphone_choice: null,
  paused: false,
  recorded_ms: 0,
};

test("the Transcript meter follows the louder source while a quiet microphone still triggers a warning", async () => {
  const tauri = mockTauri({
    recording_status: () => ({ ...idle, recording: true, note_id: "rec", state: "capturing" }),
  });
  const hook = renderHook(() => useCapture());
  await act(async () => {
    await tauri.emit("capture-tick", { note_id: "rec", recorded_ms: 250, peak: 0.8, speaker_peak: 0.2 });
    for (let i = 0; i < QUIET_TICKS; i++) {
      await tauri.emit("capture-tick", { note_id: "rec", recorded_ms: 500 + i * 250, peak: 0, speaker_peak: 0.5 });
    }
  });
  expect(hook.result.current.levels[0]).toBe(0.8);
  expect(hook.result.current.levels[QUIET_TICKS]).toBe(0.5);
  expect(hook.result.current.microphoneLevels[QUIET_TICKS]).toBe(0);
  expect(hook.result.current.input).toBe("quiet");
  hook.unmount();
});

// A window that reloads while the note is paused gets no ticks, so the
// time comes from the status.
test("a window opened while the note is paused shows the recorded time and the paused input", async () => {
  mockTauri({
    recording_status: () => ({ ...idle, recording: true, paused: true, note_id: "rec", state: "capturing", recorded_ms: 312_000 }),
  });
  const hook = renderHook(() => useCapture());
  await act(async () => {});
  expect(hook.result.current.recordedMs).toBe(312_000);
  expect(hook.result.current.input).toBe("paused");
  hook.unmount();
});

// While a segment records, the status holds only the kept segments, so a
// poll does not move the ticked time back.
test("a status poll while the note records keeps the time from the ticks", async () => {
  const tauri = mockTauri({
    recording_status: () => ({ ...idle, recording: true, note_id: "rec", state: "capturing", recorded_ms: 60_000 }),
  });
  const hook = renderHook(() => useCapture());
  await act(async () => {});
  await act(async () => { await tauri.emit("capture-tick", { note_id: "rec", recorded_ms: 95_000, peak: 0.5 }); });
  await act(async () => { await hook.result.current.refresh(); });
  expect(hook.result.current.recordedMs).toBe(95_000);
  hook.unmount();
});

// An interrupted note gets no ticks, so the time comes from the status.
test("an interrupted note shows its recorded time from the status", async () => {
  mockTauri({
    recording_status: () => ({
      ...idle,
      note_id: "rec",
      state: "interrupted",
      interruption: { headline: "Microphone lost", disk: false },
      recorded_ms: 600_000,
    }),
  });
  const hook = renderHook(() => useCapture());
  await act(async () => {});
  expect(hook.result.current.recordedMs).toBe(600_000);
  hook.unmount();
});

test("a new recording note shows its own time before its first tick, not the time of the note before", async () => {
  const status = { current: { ...idle, recording: true, note_id: "a", state: "capturing", recorded_ms: 0 } as RecordingStatus };
  const tauri = mockTauri({ recording_status: () => status.current });
  const hook = renderHook(() => useCapture());
  await act(async () => {});
  await act(async () => { await tauri.emit("capture-tick", { note_id: "a", recorded_ms: 600_000, peak: 0.5 }); });
  expect(hook.result.current.recordedMs).toBe(600_000);

  status.current = { ...idle, recording: true, note_id: "b", state: "capturing", recorded_ms: 120_000 };
  await act(async () => { await tauri.emit("recording-changed", { note_id: "b", opened: true }); });
  await act(async () => { await hook.result.current.refresh(); });
  expect(hook.result.current.recordedMs).toBe(120_000);
  hook.unmount();
});

// Computer audio on or off, or a speaker stream that is lost or opens
// again, changes the recording but keeps the segment open. The status
// then holds only the kept segments, so it must not move the time back.
test("a recording change inside the open segment keeps the ticked time", async () => {
  const tauri = mockTauri({
    recording_status: () => ({ ...idle, recording: true, note_id: "rec", state: "capturing", recorded_ms: 0 }),
  });
  const hook = renderHook(() => useCapture());
  await act(async () => {});
  await act(async () => { await tauri.emit("capture-tick", { note_id: "rec", recorded_ms: 600_000, peak: 0.5 }); });
  await act(async () => { await tauri.emit("recording-changed", { note_id: "rec", opened: false }); });
  await act(async () => { await hook.result.current.refresh(); });
  expect(hook.result.current.recordedMs).toBe(600_000);
  hook.unmount();
});

test("recording starts and status polls do not check sound output; capture errors remain", async () => {
  const status = { ...idle, recording: true, note_id: "rec", state: "capturing" };
  const tauri = mockTauri({ recording_status: () => status });
  const timers = new Map<number, () => void>();
  const browserTimers: {
    setInterval(handler: TimerHandler, timeout?: number): number;
    clearInterval(id?: number): void;
  } = window;
  const interval = vi.spyOn(browserTimers, "setInterval").mockImplementation((handler, timeout) => {
    timers.set(timeout!, handler as () => void);
    return timeout!;
  });
  const clear = vi.spyOn(browserTimers, "clearInterval").mockImplementation(() => {});
  let unmount: (() => void) | undefined;
  try {
    const hook = renderHook(() => useCapture());
    unmount = hook.unmount;
    await act(async () => {});
    expect(hook.result.current.status?.recording).toBe(true);
    await act(async () => { await tauri.emit("recording-changed", { note_id: "rec" }); });
    await act(async () => { timers.get(5000)!(); });
    expect(tauri.calls.map((call) => call.cmd)).toEqual([
      "recording_status", "recording_status", "recording_status",
    ]);
    await act(async () => { await tauri.emit("capture-ended", { note_id: "rec", reason: "Microphone disconnected" }); });
    expect(hook.result.current.lostReason).toBe("Microphone disconnected");
  } finally {
    unmount?.();
    interval.mockRestore();
    clear.mockRestore();
  }
});

describe("the Keep recording? prompt (R5, R9)", () => {
  const prompt = (generation: number): Prompt => ({
    note_id: "rec",
    generation,
    silence_check_minutes: 30,
    time_limit_hours: null,
    deadline_ms: Date.UTC(2026, 10, 16, 15, 32),
    countdown_minutes: 2,
  });
  const recording: RecordingStatus = { ...idle, recording: true, note_id: "rec", state: "capturing" };

  test("comes from the status of a window that opens during the prompt", async () => {
    mockTauri({ recording_status: () => ({ ...recording, prompt: prompt(3) }) });
    const hook = renderHook(() => useCapture());
    await act(async () => {});
    expect(hook.result.current.prompt?.generation).toBe(3);
    hook.unmount();
  });

  test("comes from the event, and a close event or captureEnded removes it", async () => {
    const tauri = mockTauri({ recording_status: () => recording });
    const hook = renderHook(() => useCapture());
    await act(async () => {});
    expect(hook.result.current.prompt).toBeNull();
    await act(async () => { await tauri.emit("recording-prompt", { generation: 1, prompt: prompt(1) }); });
    expect(hook.result.current.prompt?.generation).toBe(1);
    await act(async () => { await tauri.emit("recording-prompt", { generation: 1, prompt: null }); });
    expect(hook.result.current.prompt).toBeNull();
    await act(async () => { await tauri.emit("recording-prompt", { generation: 2, prompt: prompt(2) }); });
    expect(hook.result.current.prompt?.generation).toBe(2);
    await act(async () => { await tauri.emit("capture-ended", { note_id: "rec", reason: "Microphone disconnected" }); });
    expect(hook.result.current.prompt).toBeNull();
    hook.unmount();
  });

  test("a late event of an older generation changes nothing", async () => {
    const tauri = mockTauri({ recording_status: () => recording });
    const hook = renderHook(() => useCapture());
    await act(async () => {});
    await act(async () => { await tauri.emit("recording-prompt", { generation: 5, prompt: prompt(5) }); });
    await act(async () => { await tauri.emit("recording-prompt", { generation: 4, prompt: null }); });
    expect(hook.result.current.prompt?.generation).toBe(5);
    await act(async () => { await tauri.emit("recording-prompt", { generation: 5, prompt: null }); });
    await act(async () => { await tauri.emit("recording-prompt", { generation: 4, prompt: prompt(4) }); });
    expect(hook.result.current.prompt).toBeNull();
    hook.unmount();
  });

  // A status read that starts before the close event and ends after it
  // holds the old prompt. The event is newer, so the prompt stays closed.
  test("a status read that overlaps a close event does not open the prompt again", async () => {
    const open: RecordingStatus = { ...recording, prompt: prompt(2) };
    let gate: Promise<void> | null = null;
    let release = () => {};
    const tauri = mockTauri({
      recording_status: async () => {
        if (gate) await gate;
        return open;
      },
    });
    const hook = renderHook(() => useCapture());
    await act(async () => {});
    expect(hook.result.current.prompt?.generation).toBe(2);
    gate = new Promise((resolve) => { release = resolve; });
    let read: Promise<void> = Promise.resolve();
    act(() => { read = hook.result.current.refresh(); });
    await act(async () => { await tauri.emit("recording-prompt", { generation: 2, prompt: null }); });
    await act(async () => { release(); await read; });
    expect(hook.result.current.prompt).toBeNull();
    hook.unmount();
  });

  // A status read that starts before the prompt shows ends after the show
  // event with no prompt. The event is newer, so the prompt stays open.
  test("a status read that overlaps a show event does not close the prompt", async () => {
    let gate: Promise<void> | null = null;
    let release = () => {};
    const tauri = mockTauri({
      recording_status: async () => {
        if (gate) await gate;
        return recording;
      },
    });
    const hook = renderHook(() => useCapture());
    await act(async () => {});
    gate = new Promise((resolve) => { release = resolve; });
    let read: Promise<void> = Promise.resolve();
    act(() => { read = hook.result.current.refresh(); });
    await act(async () => { await tauri.emit("recording-prompt", { generation: 1, prompt: prompt(1) }); });
    await act(async () => { release(); await read; });
    expect(hook.result.current.prompt?.generation).toBe(1);
    hook.unmount();
  });
});
