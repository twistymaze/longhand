import { setImmediate } from "node:timers/promises";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks } from "@tauri-apps/api/mocks";
import { mockTauri } from "../test/tauri";
import { writeCopyEvent } from "../lib/clipboard";

// The real clipboard write, which a cut test can replace for one call.
vi.mock("../lib/clipboard", async (actual) => {
  const real = await actual<typeof import("../lib/clipboard")>();
  return { ...real, writeCopyEvent: vi.fn(real.writeCopyEvent) };
});

import { NoteEditor, type NoteEditorProps, SAVE_DEBOUNCE_MS, SAVE_MAX_WAIT_MS } from "./NoteEditor";

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

function setup(markdown: string, autoFocus = true) {
  const changes: string[] = [];
  const view = render(
    <NoteEditor markdown={markdown} onChange={(m) => changes.push(m)} autoFocus={autoFocus} />,
  );
  // No delay between keys: the test moves the clock itself.
  const user = userEvent.setup({ delay: null });
  return { changes, view, user, box: screen.getByRole("textbox") };
}

function advance(ms: number) {
  act(() => {
    vi.advanceTimersByTime(ms);
  });
}

const overLimitSource = "[a][r] ".repeat(100) + "\n\n[r]: https://example.org/" + "x".repeat(1000);
const selectAll = /Mac/.test(navigator.platform) ? "{Meta>}a{/Meta}" : "{Control>}a{/Control}";

describe("NoteEditor", () => {
  test("keeps reference definitions when pasting over the entire source", async () => {
    const { changes, user } = setup(overLimitSource);
    await user.keyboard(selectAll);
    await user.paste("Edited\n\n" + overLimitSource);
    advance(SAVE_DEBOUNCE_MS);
    expect(changes).toEqual(["Edited\n\n" + overLimitSource]);
  });

  test("keeps source text after deleting all, typing, undo and redo", async () => {
    const { changes, user } = setup(overLimitSource);
    await user.keyboard(selectAll + "{Backspace}# Title");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("# Title");
    await user.keyboard("{Control>}z{/Control}");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).not.toBe("# Title");
    await user.keyboard("{Control>}y{/Control}");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("# Title");
  });

  test("keeps CRLF on Enter in Markdown source", async () => {
    const source = overLimitSource.replace(/\n/g, "\r\n");
    const { changes, user } = setup(source);
    await user.keyboard("{Enter}Edited");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes).toEqual([source + "\r\nEdited"]);
  });

  test("edits the source when reference links exceed the expansion limit", async () => {
    const { changes, user, box } = setup(overLimitSource);
    expect(box.textContent).toBe(overLimitSource);
    await user.keyboard("{Enter}{Enter}Edited");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes).toEqual([overLimitSource + "\n\nEdited"]);
  });

  test("shows the markdown as formatted text", () => {
    const { box } = setup("# Plan\n\n- **first**", false);
    expect(box.querySelector("h1")?.textContent).toBe("Plan");
    expect(box.querySelector("ul li strong")?.textContent).toBe("first");
  });

  test("autoFocus puts the cursor in the editor", () => {
    const { box } = setup("hello");
    expect(document.activeElement).toBe(box);
  });

  test("sends the document once after typing stops", async () => {
    const { changes, user } = setup("hello");
    // Type at the autofocus cursor. user.type would click at (0, 0) first.
    await user.keyboard(" world");

    // The fake clock can fire a timer up to a millisecond early, so the test
    // checks well before and at the debounce time.
    advance(SAVE_DEBOUNCE_MS - 50);
    expect(changes).toEqual([]);
    advance(50);
    expect(changes).toEqual(["hello world"]);
    advance(5000);
    expect(changes).toEqual(["hello world"]);
  });

  test("sends a pending change on blur, and only once", async () => {
    const { changes, user, box } = setup("hello");
    await user.keyboard("!");
    act(() => {
      fireEvent.blur(box);
    });
    expect(changes).toEqual(["hello!"]);
    advance(5000);
    expect(changes).toEqual(["hello!"]);
  });

  test("sends nothing on blur when nothing changed", () => {
    const { changes, box } = setup("hello");
    act(() => {
      fireEvent.blur(box);
    });
    advance(5000);
    expect(changes).toEqual([]);
  });

  test("sends at least once each second during continuous typing", async () => {
    const { changes, user } = setup("");
    // 3 s of typing, one key each 100 ms, with no pause as long as the
    // debounce.
    for (let i = 0; i < 30; i++) {
      await user.keyboard("a");
      advance(100);
    }
    expect(changes.length).toBeGreaterThanOrEqual(2);
    expect(changes.length).toBeGreaterThanOrEqual(Math.floor(3000 / SAVE_MAX_WAIT_MS));
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("a".repeat(30));
  });

  test("sends a pending change on unmount", async () => {
    const { changes, user, view } = setup("hello");
    await user.keyboard("!");
    view.unmount();
    expect(changes).toEqual(["hello!"]);
  });

  test("a click on a task checkbox writes - [x]", () => {
    const { changes, box } = setup("- [ ] send notes", false);
    const checkbox = box.querySelector("input[type=checkbox]") as HTMLInputElement;
    expect(checkbox.checked).toBe(false);
    act(() => {
      fireEvent.click(checkbox);
    });
    advance(SAVE_DEBOUNCE_MS);
    expect(changes).toEqual(["- [x] send notes"]);
    expect((box.querySelector("input[type=checkbox]") as HTMLInputElement).checked).toBe(true);
  });

  test("a task checkbox lets the editor finish composition before toggling", async () => {
    const { changes, user, box } = setup("- [ ] task");
    fireEvent.compositionStart(box);
    await user.click(box.querySelector("input[type=checkbox]")!);
    await user.keyboard("z");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("- [x] taskz");
  });

  test("cancelling composition adds no undo step between typing and a checkbox", async () => {
    const undo = /Mac/.test(navigator.platform) ? "{Meta>}z{/Meta}" : "{Control>}z{/Control}";
    const { changes, user, box } = setup("- [ ] task\n\nother");
    await user.keyboard("z");
    // Move the fake clock past the 500 ms history group.
    advance(1000);
    fireEvent.compositionStart(box);
    await user.click(box.querySelector("input[type=checkbox]")!);
    await act(async () => { await setImmediate(); });
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("- [x] task\n\notherz");
    await user.keyboard(undo);
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("- [ ] task\n\notherz");
    await user.keyboard(undo);
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("- [ ] task\n\nother");
  });

  test("a task checkbox keeps composed text and the next character together", async () => {
    const { changes, user, box } = setup("- [ ] task\n\nother");
    const text = box.lastElementChild!.firstChild as Text;
    document.getSelection()!.collapse(text, 2);
    await act(async () => { await setImmediate(); });
    fireEvent.compositionStart(box);
    await act(async () => {
      text.insertData(2, "文");
      document.getSelection()!.collapse(text, 3);
      fireEvent.input(box, { inputType: "insertCompositionText", data: "文", isComposing: true });
      await setImmediate();
    });
    await user.click(box.querySelector("input[type=checkbox]")!);
    await act(async () => { await setImmediate(); });
    await user.keyboard("z");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("- [x] task\n\not文zher");
  });

  test.each([false, true])("a task checkbox keeps the mid-word cursor (cancel IME %s)", async (cancelIME) => {
    const { changes, user, box } = setup("- [ ] task\n\nother");
    document.getSelection()!.collapse(box.lastElementChild!.firstChild!, 2);
    await act(async () => { await setImmediate(); });
    if (cancelIME) fireEvent.compositionStart(box);
    await user.click(box.querySelector("input[type=checkbox]")!);
    await act(async () => { await setImmediate(); });
    await user.keyboard("!");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("- [x] task\n\not!her");
  });

  test("a task checkbox keeps the cursor in the other paragraph", async () => {
    const { changes, user, box } = setup("- [ ] task\n\nother");
    await user.click(box.querySelector("input[type=checkbox]")!);
    await user.keyboard("!");
    advance(SAVE_DEBOUNCE_MS);
    expect(changes[changes.length - 1]).toBe("- [x] task\n\nother!");
  });

  test("typed markdown becomes a heading", async () => {
    const { changes, user, box } = setup("");
    await user.type(box, "## Actions");
    advance(SAVE_DEBOUNCE_MS);
    expect(box.querySelector("h2")?.textContent).toBe("Actions");
    expect(changes[changes.length - 1]).toBe("## Actions");
  });
});

// The Settings form of the editor (KTD7). My Notes passes none of these props.
describe("NoteEditor in Settings", () => {
  function field(props: Partial<NoteEditorProps> = {}) {
    const changes: string[] = [];
    const all: NoteEditorProps = {
      markdown: "hello",
      onChange: (m: string) => changes.push(m),
      ...props,
    };
    const view = render(<NoteEditor {...all} />);
    const user = userEvent.setup({ delay: null });
    return { changes, view, user, all };
  }

  test("with immediate, one typed character calls onChange at once", async () => {
    const { changes, user } = field({ immediate: true, autoFocus: true });
    await user.keyboard("!");
    // No timer moved: the change came without a delay.
    expect(changes).toEqual(["hello!"]);
    advance(5000);
    expect(changes).toEqual(["hello!"]);
  });

  test("labelledBy and describedBy give the textbox its name and hint", () => {
    render(
      <>
        <span id="a-label">Background</span>
        <span id="a-hint">Names and terms.</span>
        <span id="b-label">Summary prompt</span>
        <NoteEditor markdown="one" onChange={() => {}} labelledBy="a-label" describedBy="a-hint" />
        <NoteEditor markdown="two" onChange={() => {}} labelledBy="b-label" />
      </>,
    );
    const a = screen.getByRole("textbox", { name: "Background" });
    expect(a.textContent).toBe("one");
    expect(a.getAttribute("aria-describedby")).toBe("a-hint");
    expect(a.getAttribute("aria-label")).toBeNull();
    expect(screen.getByRole("textbox", { name: "Summary prompt" }).textContent).toBe("two");
    expect(screen.queryByRole("textbox", { name: "My Notes" })).toBeNull();
  });

  test("without the new props, the textbox keeps the name My Notes and the placeholder", () => {
    field({ markdown: "" });
    const box = screen.getByRole("textbox", { name: "My Notes" });
    expect(box.querySelector("[data-placeholder]")?.getAttribute("data-placeholder")).toContain("Take notes.");
  });

  test("placeholder null shows no note placeholder in an empty field", () => {
    field({ markdown: "", placeholder: null, labelledBy: "x" });
    const box = screen.getByRole("textbox");
    expect(box.querySelector("[data-placeholder]")).toBeNull();
    expect(box.textContent).toBe("");
  });

  test("className adds a class to the textbox", () => {
    field({ className: "settings-markdown" });
    expect(screen.getByRole("textbox").classList.contains("settings-markdown")).toBe(true);
  });

  test("onBlur fires when focus leaves the editor", () => {
    let blurs = 0;
    field({ onBlur: () => blurs++, autoFocus: true });
    act(() => {
      fireEvent.blur(screen.getByRole("textbox"));
    });
    expect(blurs).toBe(1);
  });

  test("a mount with a text and no edit calls onChange zero times", () => {
    const { changes, view } = field({ markdown: "- a\n- b\nline one\nline two", immediate: true });
    act(() => {
      fireEvent.blur(screen.getByRole("textbox"));
    });
    advance(5000);
    view.unmount();
    expect(changes).toEqual([]);
  });

  test("the selection toolbar shows only while the editor is editable", async () => {
    const { user, view, all } = field({ autoFocus: true });
    await user.keyboard(selectAll);
    expect(window.getSelection()!.isCollapsed).toBe(false);
    expect(screen.getByRole("toolbar", { name: "Format selection" })).toBeTruthy();
    view.rerender(<NoteEditor {...all} editable={false} />);
    expect(screen.queryByRole("toolbar", { name: "Format selection" })).toBeNull();
  });

  test("the / menu shows only while the editor is editable", async () => {
    const { user, view, all } = field({ markdown: "", autoFocus: true });
    await user.type(screen.getByRole("textbox"), "/");
    expect(screen.getByRole("button", { name: "Heading 1" })).toBeTruthy();
    view.rerender(<NoteEditor {...all} editable={false} />);
    expect(screen.queryByRole("button", { name: "Heading 1" })).toBeNull();
  });

  test("a read-only editor marks itself read-only and sends no change", async () => {
    const { changes, user, view } = field({
      markdown: "- [ ] send notes",
      editable: false,
      immediate: true,
      labelledBy: "x",
    });
    const box = screen.getByRole("textbox");
    expect(box.getAttribute("aria-readonly")).toBe("true");
    await user.type(box, "abc");
    act(() => {
      fireEvent.click(box.querySelector("input[type=checkbox]")!);
    });
    advance(5000);
    view.unmount();
    expect(changes).toEqual([]);
  });
});

// WebKit adds the page's text colour to HTML that the page writes, so the
// editor's copy goes through src/lib/clipboard.ts with no styles.
describe("NoteEditor copy and cut", () => {
  const userAgent = navigator.userAgent;
  const setPlatform = (value: string) => Object.defineProperty(navigator, "userAgent", { value, configurable: true });
  afterEach(() => {
    setPlatform(userAgent);
    clearMocks();
  });

  function clipboardEvent(type: "copy" | "cut") {
    const data = new Map<string, string>();
    const event = new Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", {
      value: { setData: (t: string, v: string) => data.set(t, v), clearData: () => data.clear() },
    });
    return { event, data };
  }

  test("copies Markdown source with its line breaks", async () => {
    setPlatform("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/130.0");
    const { box, user } = setup(overLimitSource);
    await user.keyboard(selectAll);
    const { event, data } = clipboardEvent("copy");
    act(() => void box.dispatchEvent(event));
    expect(data.get("text/html")).toBe("<pre>" + overLimitSource + "</pre>");
  });

  test("a copy writes the selection's structure with no class or style", async () => {
    setPlatform("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/130.0");
    const { box, user } = setup("# Plan\n\n- **first**\n- [ ] task");
    await user.keyboard(selectAll);
    const { event, data } = clipboardEvent("copy");
    act(() => void box.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(true);
    expect(data.get("text/html")).toBe(
      '<h1>Plan</h1><ul data-type="taskList"><li data-type="taskItem" data-checked="false"><p><strong>first</strong></p></li>' +
        '<li data-type="taskItem" data-checked="false"><p>task</p></li></ul>',
    );
    expect(data.get("text/plain")).toBe("Plan\n\nfirst\n\ntask");
  });

  test("on macOS, a cut writes through the native command", async () => {
    setPlatform("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15");
    const tauri = mockTauri({ write_clipboard: () => true });
    const { box, user } = setup("**gone**");
    await user.keyboard(selectAll);
    const { event, data } = clipboardEvent("cut");
    act(() => void box.dispatchEvent(event));
    expect(data.size).toBe(0);
    expect(tauri.calls).toEqual([
      { cmd: "write_clipboard", args: { text: "gone", html: "<p><strong>gone</strong></p>" } },
    ]);
  });

  // The write ends when the test settles `written`. The plugin's callback on
  // that promise runs before the test's own await of it continues.
  async function cut(markdown: string, done: boolean, editable = true) {
    let settle: (done: boolean) => void = () => {};
    const written = new Promise<boolean>((resolve) => (settle = resolve));
    vi.mocked(writeCopyEvent).mockImplementationOnce((event) => {
      event.preventDefault();
      return written;
    });
    const changes: string[] = [];
    render(<NoteEditor markdown={markdown} onChange={(m) => changes.push(m)} editable={editable} immediate />);
    const box = screen.getByRole("textbox");
    act(() => box.focus());
    await userEvent.setup({ delay: null }).keyboard(selectAll);
    act(() => void box.dispatchEvent(clipboardEvent("cut").event));
    expect(box.textContent).toBe(markdown);
    await act(async () => {
      settle(done);
      await written;
    });
    return { box, changes };
  }

  test("a cut removes the selection after the clipboard holds it", async () => {
    const { box, changes } = await cut("gone", true);
    expect(box.textContent).toBe("");
    expect(changes).toEqual([""]);
  });

  test("a cut keeps the selection when the clipboard refuses it", async () => {
    const { box, changes } = await cut("kept", false);
    expect(box.textContent).toBe("kept");
    expect(changes).toEqual([]);
  });

  test("a cut in an editor that is not editable keeps the text", async () => {
    const { box, changes } = await cut("kept", true, false);
    expect(box.textContent).toBe("kept");
    expect(changes).toEqual([]);
  });
});

// A link opens in the default browser, never in the app's window: the
// window has no way back from another page.
describe("NoteEditor links", () => {
  const userAgent = navigator.userAgent;
  const setPlatform = (value: string) => Object.defineProperty(navigator, "userAgent", { value, configurable: true });
  afterEach(() => {
    setPlatform(userAgent);
    clearMocks();
  });

  function linkIn(editable: boolean) {
    const tauri = mockTauri({ "plugin:opener|open_url": () => null });
    render(<NoteEditor markdown="[site](https://example.com)" onChange={() => {}} editable={editable} />);
    const link = screen.getByRole("textbox").querySelector("a")!;
    const opened = () =>
      tauri.calls.filter((c) => c.cmd === "plugin:opener|open_url").map((c) => c.args.url);
    return { link, opened };
  }

  test("a click on a link in a read-only note opens it in the browser", () => {
    const { link, opened } = linkIn(false);
    const event = new MouseEvent("click", { bubbles: true, cancelable: true });
    act(() => {
      link.dispatchEvent(event);
    });
    expect(event.defaultPrevented).toBe(true);
    expect(opened()).toEqual(["https://example.com"]);
  });

  test("in an editable note, a plain click does not open a link", () => {
    const { link, opened } = linkIn(true);
    act(() => {
      fireEvent.click(link);
    });
    expect(opened()).toEqual([]);
  });

  test("in an editable note on macOS, a Command-click opens a link and does not select", () => {
    setPlatform("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)");
    const { link, opened } = linkIn(true);
    const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true, metaKey: true });
    act(() => {
      link.dispatchEvent(down);
      fireEvent.click(link, { metaKey: true });
    });
    expect(down.defaultPrevented).toBe(true);
    expect(opened()).toEqual(["https://example.com"]);
  });

  test("in an editable note on Windows, a Control-click opens a link", () => {
    setPlatform("Mozilla/5.0 (Windows NT 10.0; Win64; x64)");
    const { link, opened } = linkIn(true);
    act(() => {
      fireEvent.click(link, { ctrlKey: true });
    });
    expect(opened()).toEqual(["https://example.com"]);
  });
});
