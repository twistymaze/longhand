import { beforeEach, describe, expect, test, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { OutlineLive_Serialize as OutlineLive, OutlineTopic, OutlineView_Serialize as OutlineView } from "../bindings";
import { OutlinePane } from "./OutlinePane";

const topics: OutlineTopic[] = [
  { id: 1, title: "Hiring", bullets: [{ id: 2, text: "Two engineers by March.", detail: ["The budget covers one.", "Finance decides."] }] },
  {
    id: 3,
    title: "Release",
    bullets: [
      { id: 4, text: "It moves to May.", detail: ["Testing is late."] },
      { id: 5, text: "No blockers.", detail: [] },
    ],
  },
];
const live: OutlineLive = {
  on: true,
  unavailable: null,
  endpoint: { provider: "anthropic", host: "api.anthropic.com", model: "m", encrypted: true },
  catching_up: false,
  error: null,
  updating: false,
  updated_at_ms: null,
};
const view = (over: Partial<OutlineView> = {}, state: Partial<OutlineLive> = {}): OutlineView => ({
  topics,
  current: 4,
  tidies: 0,
  end_missing: false, markdown: "",
  live: { ...live, ...state },
  ...over,
});

/// Each test has a note of its own: the open and closed details stay while
/// the app runs.
let note = 0;
function renderPane(first: OutlineView, onSwitch = vi.fn(async (_: boolean): Promise<string | null> => null)) {
  const id = `note-${++note}`;
  const onUpdateNow = vi.fn(async (): Promise<string | null> => null);
  const page = (v: OutlineView) => <OutlinePane noteId={id} view={v} onSwitch={onSwitch} onUpdateNow={onUpdateNow} />;
  const r = render(page(first));
  return { onSwitch, onUpdateNow, unmount: r.unmount, show: (v: OutlineView) => r.rerender(page(v)) };
}

const detail = (bullet: string) => screen.getByRole("button", { name: bullet }).getAttribute("aria-expanded") === "true";
const bar = () => screen.getByRole("button", { name: "Live Outline" });
const toggle = () => screen.getByRole("switch", { name: "Live Outline" });

beforeEach(() => localStorage.clear());

describe("the live outline", () => {
  test("only the detail of the current bullet is open, and it follows the current bullet (AE1)", () => {
    const { show } = renderPane(view());
    expect([detail("Two engineers by March."), detail("It moves to May.")]).toEqual([false, true]);
    expect(screen.getByText("Testing is late.")).toBeTruthy();
    show(view({ current: 2 }));
    expect([detail("Two engineers by March."), detail("It moves to May.")]).toEqual([true, false]);
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual(["Hiring", "Release"]);
  });

  test("reopening the current bullet restores automatic collapse when the discussion moves on", async () => {
    const { show } = renderPane(view());
    const user = userEvent.setup();
    await user.click(screen.getByText("It moves to May."));
    expect(detail("It moves to May.")).toBe(false);
    await user.click(screen.getByRole("button", { name: "It moves to May." }));
    expect(detail("It moves to May.")).toBe(true);
    show(view({ current: 2 }));
    expect([detail("Two engineers by March."), detail("It moves to May.")]).toEqual([true, false]);
  });

  test("a closed current bullet reopens on new detail, not a refresh", async () => {
    const { show } = renderPane(view());
    const user = userEvent.setup();
    await user.click(screen.getByText("It moves to May."));
    const updated = structuredClone(topics);
    show(view({ topics: updated }, { updated_at_ms: 1000 }));
    expect(detail("It moves to May.")).toBe(false);
    const changed = structuredClone(topics);
    changed[1].bullets[0].detail.push("Testing resumes tomorrow.");
    show(view({ topics: changed }));
    expect(detail("It moves to May.")).toBe(true);
    show(view({ topics: changed, current: 2 }));
    expect(detail("It moves to May.")).toBe(false);
  });

  test("a detail that the user opened or closed stays that way until an edit (AE2)", async () => {
    const user = userEvent.setup();
    const { show } = renderPane(view());
    await user.click(screen.getByRole("button", { name: "Two engineers by March." }));
    await user.click(screen.getByText("It moves to May."));
    expect([detail("Two engineers by March."), detail("It moves to May.")]).toEqual([true, false]);
    show(view({ current: 5 }));
    show(view({ current: 4 }));
    expect([detail("Two engineers by March."), detail("It moves to May.")]).toEqual([true, false]);
  });

  test("the header expands mixed details, then closes only that topic", async () => {
    const user = userEvent.setup();
    const list = structuredClone(topics);
    list[1].bullets.push({ id: 6, text: "Beta", detail: ["Next week."] });
    renderPane(view({ topics: list }));
    await user.click(screen.getByText("Two engineers by March."));
    const header = screen.getByRole("button", { name: "Release" });
    await user.click(header);
    expect([detail("It moves to May."), detail("Beta")]).toEqual([true, true]);
    await user.keyboard("{Enter}");
    expect([detail("It moves to May."), detail("Beta")]).toEqual([false, false]);
    expect(detail("Two engineers by March.")).toBe(true);
    expect(screen.getByText("No blockers.")).toBeTruthy();
  });

  test("a bullet with no detail has no control", () => {
    renderPane(view());
    expect(screen.getByText("No blockers.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "No blockers." })).toBeNull();
  });

  test("the pane collapses to its bar, and the next note opens the same way", async () => {
    const user = userEvent.setup();
    const { unmount, onSwitch } = renderPane(view());
    await user.click(bar());
    expect(screen.queryByText("Hiring")).toBeNull();
    // Collapsed is not off.
    expect(screen.getByText("Sends the transcript to Anthropic")).toBeTruthy();
    expect(toggle().getAttribute("aria-checked")).toBe("true");
    expect(onSwitch).not.toHaveBeenCalled();
    unmount();
    renderPane(view());
    expect(screen.queryByText("Hiring")).toBeNull();
    await user.click(bar());
    expect(screen.getByText("Hiring")).toBeTruthy();
  });

  test("the arrow keys move the splitter, and the next note has the same height", () => {
    const { unmount } = renderPane(view());
    const height = () => Number(screen.getByRole("separator").getAttribute("aria-valuenow"));
    const before = height();
    fireEvent.keyDown(screen.getByRole("separator"), { key: "ArrowUp" });
    expect(height()).toBeGreaterThan(before);
    const chosen = height();
    unmount();
    renderPane(view());
    expect(height()).toBe(chosen);
    for (let i = 0; i < 50; i++) fireEvent.keyDown(screen.getByRole("separator"), { key: "ArrowDown" });
    expect(height()).toBe(110);
  });

  test("off keeps the outline that exists, and shows only the bar when there is none", async () => {
    const user = userEvent.setup();
    const { show, onSwitch } = renderPane(view());
    await user.click(toggle());
    expect(onSwitch).toHaveBeenCalledWith(false);
    show(view({}, { on: false }));
    expect(screen.getByText("Hiring")).toBeTruthy();
    show(view({ topics: [], current: null }, { on: false }));
    expect(screen.queryByRole("separator")).toBeNull();
    expect((bar() as HTMLButtonElement).disabled).toBe(true);
  });

  test("an outline that cannot run says why, and its switch is off and disabled (AE4)", () => {
    const why = "The outline needs a live transcript.";
    renderPane(view({ topics: [], current: null }, { unavailable: why }));
    expect(screen.getByText(why)).toBeTruthy();
    expect(toggle().getAttribute("aria-checked")).toBe("false");
    expect((toggle() as HTMLButtonElement).disabled).toBe(true);
  });

  test("the bar names the provider, and shows an error only when the updates continue to fail", () => {
    const { show } = renderPane(view({ topics: [], current: null }));
    expect(screen.getByText("Sends the transcript to Anthropic")).toBeTruthy();
    expect(screen.getByText(/shows here after a minute or two/)).toBeTruthy();
    show(view({ topics: [], current: null }, { catching_up: true }));
    expect(screen.getByText("Reading what was said so far…")).toBeTruthy();
    show(view({}, { error: "The model did not reply." }));
    expect(screen.getByText("Live Outline can’t update. The model did not reply.")).toBeTruthy();
    expect(screen.getByText("Hiring")).toBeTruthy();
    show(view({}, { on: false, error: null, endpoint: { provider: "custom", host: "10.0.0.5", model: "m", encrypted: false } }));
    expect(screen.getByRole("status").textContent).toBe("Sends the transcript to 10.0.0.5, unencrypted");
  });

  test("Update now asks for an update, and the last update shows its time", async () => {
    const user = userEvent.setup();
    const { onUpdateNow, show } = renderPane(view());
    expect(screen.queryByText(/^Updated/)).toBeNull();
    await user.click(screen.getByRole("button", { name: "Update now" }));
    expect(onUpdateNow).toHaveBeenCalledOnce();
    show(view({}, { updating: true }));
    expect((screen.getByRole("button", { name: "Updating…" }) as HTMLButtonElement).disabled).toBe(true);
    show(view({}, { updated_at_ms: new Date(2026, 0, 5, 14, 7).getTime() }));
    expect(screen.getByText(/^Updated .*07/)).toBeTruthy();
    show(view({}, { on: false }));
    expect(screen.queryByRole("button", { name: "Update now" })).toBeNull();
  });

  test("a detail that opens past the end keeps the reader in place", async () => {
    const user = userEvent.setup();
    const { show } = renderPane(view());
    const box = document.querySelector<HTMLElement>("section[aria-label='Live Outline'] .overflow-y-auto")!;
    Object.defineProperty(box, "clientHeight", { configurable: true, value: 200 });
    Object.defineProperty(box, "scrollHeight", { configurable: true, value: 1000 });
    await user.click(screen.getByRole("button", { name: "Two engineers by March." }));
    show(view({ current: 5 }));
    expect(box.scrollTop).toBe(0);
    expect(screen.getByRole("button", { name: "Scroll to bottom" })).toBeTruthy();
  });

  test("a reader who scrolled up keeps the place, and a tidy-up waits for the end (AE7)", async () => {
    const user = userEvent.setup();
    const { show } = renderPane(view());
    const box = document.querySelector<HTMLElement>("section[aria-label='Live Outline'] .overflow-y-auto")!;
    Object.defineProperty(box, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(box, "clientHeight", { configurable: true, value: 200 });
    expect(screen.queryByRole("button", { name: "Scroll to bottom" })).toBeNull();
    box.scrollTop = 100;
    fireEvent.scroll(box);
    expect(screen.getByRole("button", { name: "Scroll to bottom" })).toBeTruthy();
    const tidied = [{ id: 9, title: "Plans", bullets: [{ id: 10, text: "All of it.", detail: [] }] }];
    show(view({ topics: tidied, current: 10, tidies: 1 }));
    expect(screen.getByText("Hiring")).toBeTruthy();
    expect(screen.queryByText("Plans")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Scroll to bottom" }));
    expect(screen.getByText("Plans")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Scroll to bottom" })).toBeNull();
  });
});
