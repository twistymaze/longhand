import { afterEach, describe, expect, test } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Prompt_Serialize as Prompt, Readiness_Serialize as Readiness, RecordingStatus_Serialize as RecordingStatus, SessionEntry_Serialize as SessionEntry, Settings_Serialize as Settings } from "./bindings";
import App from "./App";
import { mockTauri, shortcutStatuses } from "./test/tauri";

const available: Settings["shared"] = { availability: { kind: "available" }, newer_version: false, unknown_values: [], files_writable: true, damaged_file: null };

const readiness: Readiness = {
  microphone_authorized: true,
  system_audio: "allowed",
  destination: { kind: "ready", path: "/x", free_bytes: null },
  armed: true,
  shortcut: { chord: "Alt+Shift+L", registered: true, error: null },
  missing_models: [],
  endpoint_configured: true, can_start_note: true, note_start_refusal: null,
};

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

const recordingEntry: SessionEntry = {
  id: "rec",
  started: new Date().toISOString(),
  duration_ms: 0,
  state: "capturing",
  stage: null,
  title: null,
  found_speakers: null,
  storage_unavailable: false,
  problem: null,
  remote: null,
  note_type: null,
  tags: [],
  waits_for: null,
};

function mockApp(
  status: { current: RecordingStatus },
  entries: { current: SessionEntry[] },
  leave: () => { kind: "removed" | "kept" } = () => ({ kind: "kept" }),
) {
  return mockTauri({
    set_shown_note: () => null,
    leave_note: () => leave(),
    get_settings: () => ({ shortcut: "Alt+Shift+L", shared: available, apps: [] }) as Partial<Settings>,
    readiness: () => readiness,
    shortcut_status: () => shortcutStatuses,
    login_item_status: () => "disabled",
    model_statuses: () => [],
    speaker_models_status: () => ({ ids: [], size_bytes: 0, state: { state: "present" } }),
    recording_status: () => status.current,
    app_audio_available: () => true,
    list_sessions: () => entries.current,
    load_session_notes: () => ({ markdown: "", fingerprint: "f" }),
    session_detail: ({ noteId }) => ({ entry: entries.current.find((e) => e.id === noteId) ?? recordingEntry, done: [], current: null, resumable: false }),
    session_document: () => ({ has_speakers: false, lines: [], transcript_markdown: "", summary: null }),
    keep_recording: () => null,
    stop_from_prompt: () => null,
  });
}

// happy-dom starts at about:blank, where history cannot set a query.
const setURL = (url: string) =>
  (window as unknown as { happyDOM: { setURL: (u: string) => void } }).happyDOM.setURL(url);

afterEach(() => setURL("about:blank"));

describe("App", () => {
  test("the settings query shows the Settings window with its panes and no sessions", async () => {
    setURL("http://localhost/?window=settings");
    mockApp({ current: idle }, { current: [] });
    render(<App />);
    expect(await screen.findByRole("tab", { name: "General" })).toBeTruthy();
    for (const name of ["Storage", "Summaries", "Transcription", "About"]) {
      expect(screen.getByRole("tab", { name: new RegExp(name) })).toBeTruthy();
    }
    expect(screen.queryByRole("tab", { name: /Licences/ })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Notes" })).toBeNull();
  });

  describe("the Settings window on a given pane (KTD10)", () => {
    const empty = { address: null, model: "", context_limit_tokens: null, thinking: null, requests_at_once: null };
    const mockSettings = () =>
      mockTauri({
        get_settings: () =>
          ({
            shortcut: "Alt+Shift+L",
            shared: available,
            apps: [],
            active_provider: null,
            providers: { openai: empty, anthropic: empty, gemini: empty, openrouter: empty, ollama: empty, lm_studio: empty, custom: empty },
          }) as Partial<Settings>,
        readiness: () => readiness,
        shortcut_status: () => shortcutStatuses,
        login_item_status: () => "disabled",
        model_statuses: () => [],
        speaker_models_status: () => ({ ids: [], size_bytes: 0, state: { state: "present" } }),
      });
    const selected = (name: string) => screen.getByRole("tab", { name: new RegExp(name) }).getAttribute("aria-selected");

    test("a new window shows the pane that its URL names", async () => {
      setURL("http://localhost/?window=settings&pane=provider");
      mockSettings();
      render(<App />);
      expect(await screen.findByRole("heading", { name: "AI Provider" })).toBeTruthy();
      expect(selected("AI Provider")).toBe("true");
      expect(selected("General")).toBe("false");
    });

    test("an open window that receives the event shows the AI Provider pane", async () => {
      setURL("http://localhost/?window=settings");
      const tauri = mockSettings();
      render(<App />);
      await screen.findByRole("tab", { name: "General" });
      expect(selected("General")).toBe("true");
      await act(() => tauri.emit("settings-pane-requested", { pane: "provider" }));
      expect(await screen.findByRole("heading", { name: "AI Provider" })).toBeTruthy();
      expect(selected("AI Provider")).toBe("true");
    });
  });

  test("the licences query shows the full licence list and not the main window", async () => {
    setURL("http://localhost/?window=licences");
    mockTauri({ licence_text: () => "Rust crates\n\nexample 1.0.0\nMIT text" });
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Rust crates" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Notes" })).toBeNull();
    expect(screen.queryByRole("tab", { name: "General" })).toBeNull();
  });

  test("the changelog query shows the Recent changes window and not the main window", async () => {
    setURL("http://localhost/?window=changelog");
    mockTauri({
      changelog: () => ({
        available: true,
        head: { id: "head", time: 0 },
        entries: [{ id: "a", time: 0, month: "2026-10", group: "New", rank: 0, line: "Add tags", pr: null }],
      }),
    });
    render(<App />);
    expect(await screen.findByRole("heading", { name: "October 2026" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Notes" })).toBeNull();
    expect(screen.queryByRole("tab", { name: "General" })).toBeNull();
  });

  // Covers AE6 and KTD2.
  test("a recording that starts opens its page, and Back shows Home with the recording row", async () => {
    const status = { current: idle };
    const entries = { current: [] as SessionEntry[] };
    const tauri = mockApp(status, entries);
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Notes" })).toBeTruthy();

    status.current = { ...idle, note_id: "rec", state: "capturing", recording: true };
    entries.current = [recordingEntry];
    await act(() => tauri.emit("recording-changed", { note_id: "rec", opened: true }));
    const back = await screen.findByRole("button", { name: "Back" });

    await userEvent.setup().click(back);
    expect(screen.getByRole("option", { name: /Recording/ })).toBeTruthy();
    expect(screen.getByRole("heading", { name: "Notes" })).toBeTruthy();
  });

  test("a change of the recording note that opens no segment keeps the note that the user opened", async () => {
    const b: SessionEntry = { ...recordingEntry, id: "b", title: "Beta", state: "saved" };
    const status = { current: { ...idle, note_id: "rec", state: "capturing", recording: true } };
    const tauri = mockApp(status, { current: [{ ...recordingEntry, title: "Alpha" }, b] });
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Notes" })).toBeTruthy();
    await act(() => tauri.emit("show-session", { note_id: "b" }));
    const title = (await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement;
    expect(title.value).toBe("Beta");

    // A pause, a device switch or a Computer audio change sends the id with `opened: false`.
    await act(() => tauri.emit("recording-changed", { note_id: "rec", opened: false }));
    expect((screen.getByRole("textbox", { name: "Title" }) as HTMLInputElement).value).toBe("Beta");

    // A resume opens a segment and shows the recording note.
    await act(() => tauri.emit("recording-changed", { note_id: "rec", opened: true }));
    await waitFor(() =>
      expect((screen.getByRole("textbox", { name: "Title" }) as HTMLInputElement).value).toBe("Alpha"),
    );
  });

  // Covers R9, R11, and a window opened while paused.
  test("a paused note shows on Home as the paused open-note row with the recorded time, and no New Note", async () => {
    const status = {
      current: { ...idle, note_id: "rec", state: "capturing", recording: true, paused: true, recorded_ms: 312_000 },
    };
    mockApp(status, { current: [recordingEntry] });
    render(<App />);
    const row = await screen.findByRole("option", { name: /Paused/ });
    await waitFor(() => expect(row.textContent).toContain("00:05:12"));
    expect(row.textContent).not.toMatch(/Recording interrupted/);
    expect(screen.queryByRole("button", { name: /New Note/ })).toBeNull();
  });

  // Covers R9: an interrupted note keeps its own row.
  test("an interrupted note shows on Home as Recording interrupted", async () => {
    const status = {
      current: { ...idle, note_id: "rec", state: "interrupted", interruption: { headline: "Microphone lost", disk: false } },
    };
    mockApp(status, { current: [{ ...recordingEntry, state: "interrupted" }] });
    render(<App />);
    expect(await screen.findByRole("option", { name: /Recording interrupted/ })).toBeTruthy();
  });

  // Covers R3: the tray's "Open Longhand" during a recording.
  test("a request to show a session opens its page", async () => {
    const status = { current: { ...idle, note_id: "rec", state: "capturing", recording: true } };
    const entries = { current: [recordingEntry] };
    const tauri = mockApp(status, entries);
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Notes" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Back" })).toBeNull();
    await act(() => tauri.emit("show-session", { note_id: "rec" }));
    expect(await screen.findByRole("button", { name: "Back" })).toBeTruthy();
  });

  // The shortcut opens a new note that does not record with `showSession`.
  test("a new note that the shortcut opens has the cursor in its editor", async () => {
    const note: SessionEntry = { ...recordingEntry, id: "n", state: "saved" };
    const tauri = mockApp({ current: idle }, { current: [note] });
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Notes" })).toBeTruthy();
    await act(() => tauri.emit("show-session", { note_id: "n" }));
    const editor = await screen.findByRole("textbox", { name: "My Notes" });
    await waitFor(() => expect(editor === document.activeElement || editor.contains(document.activeElement)).toBe(true));
  });

  // A page that opens in place of another starts again, so an edit on the
  // first page never goes to the second session.
  test("a title typed on one page is not given to the session that opens in its place", async () => {
    const saved = (id: string, title: string): SessionEntry => ({ ...recordingEntry, id, title, state: "saved" });
    const entries = [saved("a", "Alpha"), saved("b", "Beta")];
    const tauri = mockTauri({
      set_shown_note: () => null,
      leave_note: () => ({ kind: "kept" }),
      get_settings: () => ({ shortcut: "Alt+Shift+L", shared: available, apps: [] }) as Partial<Settings>,
      readiness: () => readiness,
      shortcut_status: () => shortcutStatuses,
      login_item_status: () => "disabled",
      model_statuses: () => [],
      recording_status: () => idle,
      app_audio_available: () => true,
      list_sessions: () => entries,
        load_session_notes: () => ({ markdown: "", fingerprint: "f" }),
      session_detail: ({ noteId }) => ({
        entry: entries.find((e) => e.id === noteId),
        done: [],
        current: null,
        resumable: false,
      }),
      session_document: () => ({ has_speakers: false, lines: [], transcript_markdown: "", summary: null }),
      rename_session: () => ({ kind: "later" }),
    });
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Notes" })).toBeTruthy();
    await screen.findByRole("option", { name: /Alpha/ });

    await act(() => tauri.emit("show-session", { note_id: "a" }));
    const first = (await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement;
    expect(first.value).toBe("Alpha");
    const user = userEvent.setup();
    await user.click(first);
    await user.keyboard(" draft");

    await act(() => tauri.emit("show-session", { note_id: "b" }));
    const second = screen.getByRole("textbox", { name: "Title" }) as HTMLInputElement;
    await act(async () => {
      fireEvent.blur(second);
    });
    expect(second.value).toBe("Beta");
    expect(tauri.calls.filter((c) => c.cmd === "rename_session").map((c) => c.args)).toEqual([]);
  });

  test("the Settings window shows an error that reads the settings", async () => {
    setURL("http://localhost/?window=settings");
    mockTauri({
      get_settings: () => {
        throw "the settings file is damaged";
      },
      readiness: () => readiness,
      shortcut_status: () => shortcutStatuses,
      login_item_status: () => "disabled",
      model_statuses: () => [],
    });
    render(<App />);
    expect(await screen.findByText("The settings file is damaged.")).toBeTruthy();
  });

  test("a read that fails when the Settings window comes back keeps the panes and shows the error", async () => {
    setURL("http://localhost/?window=settings");
    let fail = false;
    mockTauri({
      get_settings: () => ({ shortcut: "Alt+Shift+L", shared: available, apps: [] }) as Partial<Settings>,
      readiness: () => readiness,
      shortcut_status: () => shortcutStatuses,
      login_item_status: () => "disabled",
      model_statuses: () => {
        if (fail) throw "the models folder cannot be read";
        return [];
      },
      speaker_models_status: () => ({ ids: [], size_bytes: 0, state: { state: "present" } }),
    });
    render(<App />);
    expect(await screen.findByRole("tab", { name: "General" })).toBeTruthy();
    fail = true;
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(await screen.findByText("The models folder cannot be read.")).toBeTruthy();
    expect(screen.getByRole("tab", { name: "General" })).toBeTruthy();
  });
});


test("an older selection survives opening, returning, and a newly synced note", async () => {
  const entries = { current: [
    { ...recordingEntry, id: "a", title: "Older", state: "saved", started: "2026-09-23T12:00:00Z" },
    { ...recordingEntry, id: "b", title: "Recent", state: "saved", started: "2026-09-24T12:00:00Z" },
  ] };
  const tauri = mockApp({ current: idle }, entries);
  render(<App />);
  const older = await screen.findByRole("option", { name: /Older/ });
  const user = userEvent.setup();
  await user.dblClick(older);
  expect(await screen.findByRole("button", { name: "Back" })).toBeTruthy();
  entries.current = [...entries.current, { ...recordingEntry, id: "c", title: "Newest", state: "saved", started: "2026-09-25T12:00:00Z" }];
  await act(() => tauri.emit("library-changed", { changed: ["c"], removed: [] }));
  await user.click(screen.getByRole("button", { name: "Back" }));
  expect(screen.getByRole("option", { name: /Older/ }).getAttribute("aria-selected")).toBe("true");
  expect(screen.getByRole("option", { name: /Newest/ })).toBeTruthy();
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("option", { name: /Older/ })));
});

describe("the shown note (KTD7, R18)", () => {
  const saved = (id: string, title: string): SessionEntry => ({ ...recordingEntry, id, title, state: "saved" });
  const args = (tauri: { calls: { cmd: string; args: Record<string, unknown> }[] }, cmd: string) =>
    tauri.calls.filter((c) => c.cmd === cmd).map((c) => c.args);
  /** The last shown note that the page reported. */
  const shownLast = (tauri: { calls: { cmd: string; args: Record<string, unknown> }[] }) => {
    const reports = args(tauri, "set_shown_note");
    return reports[reports.length - 1];
  };

  test("each view change reports the shown note, and the note that the window stops showing is left", async () => {
    const tauri = mockApp({ current: idle }, { current: [saved("a", "Alpha")] });
    render(<App />);
    const user = userEvent.setup();
    await user.dblClick(await screen.findByRole("option", { name: /Alpha/ }));
    await waitFor(() => expect(shownLast(tauri)).toEqual({ noteId: "a" }));
    expect(args(tauri, "leave_note")).toEqual([]);

    await user.click(await screen.findByRole("button", { name: "Back" }));
    await waitFor(() => expect(shownLast(tauri)).toEqual({ noteId: null }));
    expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]);
  });

  test("a note that opens in place of another leaves the first note", async () => {
    const tauri = mockApp({ current: idle }, { current: [saved("a", "Alpha"), saved("b", "Beta")] });
    render(<App />);
    await screen.findByRole("option", { name: /Alpha/ });
    await act(() => tauri.emit("show-session", { note_id: "a" }));
    await screen.findByRole("button", { name: "Back" });
    await act(() => tauri.emit("show-session", { note_id: "b" }));
    await waitFor(() => expect(shownLast(tauri)).toEqual({ noteId: "b" }));
    expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]);
  });

  test("when the main window hides, the shown note is left and is reported again when the window comes back", async () => {
    const tauri = mockApp({ current: idle }, { current: [saved("a", "Alpha")] });
    render(<App />);
    await screen.findByRole("option", { name: /Alpha/ });
    await act(() => tauri.emit("show-session", { note_id: "a" }));
    await screen.findByRole("button", { name: "Back" });

    await act(() => tauri.emit("main-window-hidden", null));
    await waitFor(() => expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]));
    expect(shownLast(tauri)).toEqual({ noteId: null });
    // The note stays, so its page stays.
    expect(screen.getByRole("button", { name: "Back" })).toBeTruthy();

    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(shownLast(tauri)).toEqual({ noteId: "a" }));
  });

  // Covers AE4 when the window closes.
  test("an empty note that is removed when the main window hides gives Home in its place", async () => {
    const tauri = mockApp({ current: idle }, { current: [saved("a", "Alpha")] }, () => ({ kind: "removed" }));
    render(<App />);
    await screen.findByRole("option", { name: /Alpha/ });
    await act(() => tauri.emit("show-session", { note_id: "a" }));
    await screen.findByRole("button", { name: "Back" });

    await act(() => tauri.emit("main-window-hidden", null));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Back" })).toBeNull());
    expect(screen.getByRole("heading", { name: "Notes" })).toBeTruthy();
    // The note is left one time only.
    expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]);
    expect(shownLast(tauri)).toEqual({ noteId: null });
  });
});

describe("a leave that waits (R18)", () => {
  const saved = (id: string, title: string): SessionEntry => ({ ...recordingEntry, id, title, state: "saved" });
  const args = (tauri: { calls: { cmd: string; args: Record<string, unknown> }[] }, cmd: string) =>
    tauri.calls.filter((c) => c.cmd === cmd).map((c) => c.args);

  /// The app with a `leave_note` that waits until `finish` is called. Like
  /// the backend, it keeps a note that the last report names as shown.
  function waitingLeave(extra: Record<string, (args: Record<string, unknown>) => unknown> = {}) {
    let shown: unknown = null;
    const waiting: (() => void)[] = [];
    const tauri = mockTauri({
      set_shown_note: ({ noteId }) => {
        shown = noteId;
        return null;
      },
      leave_note: ({ noteId }) =>
        new Promise((resolve) => {
          waiting.push(() => resolve({ kind: shown === noteId ? "kept" : "removed" }));
        }),
      get_settings: () => ({ shortcut: "Alt+Shift+L", shared: available, apps: [] }) as Partial<Settings>,
      readiness: () => readiness,
      shortcut_status: () => shortcutStatuses,
      login_item_status: () => "disabled",
      model_statuses: () => [],
      speaker_models_status: () => ({ ids: [], size_bytes: 0, state: { state: "present" } }),
      recording_status: () => idle,
      app_audio_available: () => true,
      list_sessions: () => [saved("a", "Alpha")],
      load_session_notes: () => ({ markdown: "", fingerprint: "f" }),
      session_detail: () => ({ entry: saved("a", "Alpha"), done: [], current: null, resumable: false }),
      session_document: () => ({ has_speakers: false, lines: [], transcript_markdown: "", summary: null }),
      ...extra,
    });
    const finish = async () => {
      await act(async () => {
        for (const f of waiting.splice(0)) f();
      });
    };
    return { tauri, finish };
  }

  async function openAlpha(tauri: ReturnType<typeof mockTauri>) {
    render(<App />);
    await screen.findByRole("option", { name: /Alpha/ });
    await act(() => tauri.emit("show-session", { note_id: "a" }));
    await screen.findByRole("button", { name: "Back" });
  }

  test("a note that opens again before its leave ends stays on the page", async () => {
    const { tauri, finish } = waitingLeave();
    await openAlpha(tauri);
    const user = userEvent.setup();

    await user.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]));
    await user.dblClick(screen.getByRole("option", { name: /Alpha/ }));
    await screen.findByRole("button", { name: "Back" });
    await waitFor(() => expect(args(tauri, "set_shown_note").slice(-1)[0]).toEqual({ noteId: "a" }));

    await finish();
    expect(screen.getByRole("button", { name: "Back" })).toBeTruthy();
    expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]);
  });

  test("a window that shows the note again before its leave ends keeps the page", async () => {
    const { tauri, finish } = waitingLeave();
    await openAlpha(tauri);

    await act(() => tauri.emit("main-window-hidden", null));
    await waitFor(() => expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]));
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(args(tauri, "set_shown_note").slice(-1)[0]).toEqual({ noteId: "a" }));

    await finish();
    expect(screen.getByRole("button", { name: "Back" })).toBeTruthy();
  });

  test("a leave waits for the notes that the user typed just before", async () => {
    let finishSave = () => {};
    const { tauri, finish } = waitingLeave({
      save_session_notes: () =>
        new Promise((resolve) => {
          finishSave = () => resolve({ kind: "saved", fingerprint: "f1" });
        }),
    });
    await openAlpha(tauri);
    const box = await screen.findByRole("textbox", { name: "My Notes" });
    await userEvent.setup().type(box, "x");

    // The editor has not sent the change yet: the leave sends it first.
    await act(() => tauri.emit("main-window-hidden", null));
    await waitFor(() =>
      expect(args(tauri, "save_session_notes")).toEqual([{ noteId: "a", markdown: "x", loadedFingerprint: "f" }]),
    );
    await act(async () => {});
    expect(args(tauri, "leave_note")).toEqual([]);

    await act(async () => finishSave());
    await waitFor(() => expect(args(tauri, "leave_note")).toEqual([{ noteId: "a" }]));
    await finish();
  });

  test("a quit saves the notes that the user typed just before, then answers", async () => {
    let finishSave = () => {};
    const { tauri } = waitingLeave({
      save_session_notes: () =>
        new Promise((resolve) => {
          finishSave = () => resolve({ kind: "saved", fingerprint: "f1" });
        }),
      notes_saved_for_quit: () => null,
    });
    await openAlpha(tauri);
    const box = await screen.findByRole("textbox", { name: "My Notes" });
    await userEvent.setup().type(box, "x");

    // The answer waits for the save of the change, whether the quit or the
    // editor's own wait sent it. A quit that does not send the change
    // answers before the editor's wait sends it.
    await act(() => tauri.emit("quit-requested", null));
    await waitFor(() =>
      expect(args(tauri, "save_session_notes")).toEqual([{ noteId: "a", markdown: "x", loadedFingerprint: "f" }]),
    );
    await act(async () => {});
    expect(args(tauri, "notes_saved_for_quit")).toEqual([]);

    await act(async () => finishSave());
    await waitFor(() => expect(args(tauri, "notes_saved_for_quit")).toHaveLength(1));
    // The quit sends nothing more.
    expect(args(tauri, "save_session_notes")).toHaveLength(1);
  });

  test("a quit with no waiting change answers at once", async () => {
    const { tauri } = waitingLeave({ notes_saved_for_quit: () => null });
    await openAlpha(tauri);

    await act(() => tauri.emit("quit-requested", null));
    await waitFor(() => expect(args(tauri, "notes_saved_for_quit")).toHaveLength(1));
    expect(args(tauri, "save_session_notes")).toEqual([]);
  });
});

describe("a failed shortcut press", () => {
  const saved = (id: string, title: string): SessionEntry => ({ ...recordingEntry, id, title, state: "saved" });
  const reason = "Microphone: the microphone did not start within 5s.";

  test("shows its reason on Home, and the reason goes at the next view change", async () => {
    const tauri = mockApp({ current: idle }, { current: [saved("a", "Alpha")] });
    render(<App />);
    await screen.findByRole("option", { name: /Alpha/ });
    await act(() => tauri.emit("shortcut-failed", { text: "microphone: the microphone did not start within 5s" }));
    expect(await screen.findByText(reason)).toBeTruthy();

    await act(() => tauri.emit("show-session", { note_id: "a" }));
    const back = await screen.findByRole("button", { name: "Back" });
    expect(screen.queryByText(reason)).toBeNull();
    await userEvent.setup().click(back);
    await screen.findByRole("heading", { name: "Notes" });
    expect(screen.queryByText(reason)).toBeNull();
  });

  test("shows its reason on the note page that the window shows", async () => {
    const tauri = mockApp({ current: idle }, { current: [saved("a", "Alpha")] });
    render(<App />);
    await screen.findByRole("option", { name: /Alpha/ });
    await act(() => tauri.emit("show-session", { note_id: "a" }));
    const back = await screen.findByRole("button", { name: "Back" });
    await act(() => tauri.emit("shortcut-failed", { text: "microphone: the microphone did not start within 5s" }));
    expect(await screen.findByText(reason)).toBeTruthy();

    await userEvent.setup().click(back);
    await screen.findByRole("heading", { name: "Notes" });
    expect(screen.queryByText(reason)).toBeNull();
  });

  // A later press that records into the same note gives a new view of that
  // note, and the page stays.
  test("its reason goes from the note page when a later press records into that note", async () => {
    const tauri = mockApp({ current: idle }, { current: [saved("a", "Alpha")] });
    render(<App />);
    await screen.findByRole("option", { name: /Alpha/ });
    await act(() => tauri.emit("show-session", { note_id: "a" }));
    await screen.findByRole("button", { name: "Back" });
    await act(() => tauri.emit("shortcut-failed", { text: "microphone: the microphone did not start within 5s" }));
    expect(await screen.findByText(reason)).toBeTruthy();

    await act(() => tauri.emit("recording-changed", { note_id: "a", opened: true }));
    await waitFor(() => expect(screen.queryByText(reason)).toBeNull());
    expect(screen.getByRole("button", { name: "Back" })).toBeTruthy();
  });
});

describe("the Keep recording? prompt in the main window (R5, R9, KTD12)", () => {
  const prompt = (generation: number): Prompt => ({
    note_id: "rec",
    generation,
    silence_check_minutes: null,
    time_limit_hours: 6,
    deadline_ms: Date.now() + 120_000,
    countdown_minutes: 2,
  });
  const recording: RecordingStatus = { ...idle, note_id: "rec", state: "capturing", recording: true };
  const region = () => screen.queryByRole("region", { name: "Keep recording?" });

  test("shows on Home from the status, and its answers call the commands with the generation", async () => {
    const tauri = mockApp({ current: { ...recording, prompt: prompt(3) } }, { current: [recordingEntry] });
    render(<App />);
    await screen.findByRole("heading", { name: "Notes" });
    const row = await screen.findByRole("region", { name: "Keep recording?" });
    expect(within(row).getByRole("status").textContent).toContain("Recording for 6 hours.");
    const user = userEvent.setup();
    await user.click(within(row).getByRole("button", { name: "Keep Recording" }));
    await user.click(within(row).getByRole("button", { name: "Stop" }));
    expect(tauri.calls.filter((c) => c.cmd === "keep_recording").map((c) => c.args)).toEqual([{ generation: 3 }]);
    expect(tauri.calls.filter((c) => c.cmd === "stop_from_prompt").map((c) => c.args)).toEqual([{ generation: 3 }]);
    expect(tauri.calls.some((c) => c.cmd === "stop_recording")).toBe(false);
  });

  test("shows above the note page from the event, takes no focus, and goes on a close event", async () => {
    const tauri = mockApp({ current: recording }, { current: [recordingEntry] });
    render(<App />);
    await act(() => tauri.emit("show-session", { note_id: "rec" }));
    await screen.findByRole("button", { name: "Back" });
    expect(region()).toBeNull();
    const focused = document.activeElement;
    await act(() => tauri.emit("recording-prompt", { generation: 1, prompt: prompt(1) }));
    expect(region()).not.toBeNull();
    expect(document.activeElement).toBe(focused);
    expect(screen.getByRole("button", { name: "Back" })).toBeTruthy();
    await act(() => tauri.emit("recording-prompt", { generation: 1, prompt: null }));
    expect(region()).toBeNull();
  });

  test("goes when the capture ends", async () => {
    const tauri = mockApp({ current: recording }, { current: [recordingEntry] });
    render(<App />);
    await screen.findByRole("heading", { name: "Notes" });
    await act(() => tauri.emit("recording-prompt", { generation: 2, prompt: prompt(2) }));
    expect(region()).not.toBeNull();
    await act(() => tauri.emit("capture-ended", { note_id: "rec", reason: "Microphone disconnected" }));
    expect(region()).toBeNull();
  });
});
