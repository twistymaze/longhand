import { getCurrentWindow } from "@tauri-apps/api/window";
import { memo, type PointerEvent as ReactPointerEvent, useEffect, useLayoutEffect, useRef, useState } from "react";
import { commands, type LiveSummaryView } from "../bindings";
import { count, sentence } from "../processing/describe";
import { destination } from "./ProcessingStatus";
import { SummaryBody } from "./SummaryTab";
import { formatClock } from "./TranscriptTab";
import type { useLiveSummary } from "./useLiveSummary";

const HEIGHT_KEY = "live-summary-height";
const COLLAPSED_KEY = "live-summary-collapsed";
const MIN_HEIGHT = 150;
/// The height that My Notes keeps.
const MIN_NOTES_HEIGHT = 160;
const KEY_STEP = 24;

function stored(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function store(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch (e) {
    console.error("The Live Summary pane could not keep its size:", e);
  }
}

function SummaryIcon({ on }: { on: boolean }) {
  return (
    <svg aria-hidden viewBox="0 0 14 14" className={`size-[13px] shrink-0 ${on ? "text-accent" : "text-label-tertiary"}`}>
      <path d="M1.5 3h11M4.5 7h8M4.5 11h5.5" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
    </svg>
  );
}

/// A smaller and quieter switch than the one in Settings: the recording page
/// must not draw attention.
function SheetSwitch({ checked, unavailable, onChange }: { checked: boolean; unavailable?: string | null; onChange: (next: boolean) => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-label="Live Summary"
      aria-checked={checked}
      disabled={!!unavailable}
      title={unavailable ?? undefined}
      aria-description={unavailable ?? undefined}
      onClick={() => onChange(!checked)}
      className={`relative h-[16px] w-[28px] shrink-0 rounded-full transition-colors duration-150 before:absolute before:-inset-2 ${
        checked ? "bg-label-secondary" : "bg-fill-pressed"
      } outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent`}
    >
      <span
        aria-hidden
        className={`absolute top-[2px] left-[2px] size-[12px] rounded-full bg-group transition-transform duration-150 ease-[cubic-bezier(0.23,1,0.32,1)] motion-reduce:transition-none ${
          checked ? "translate-x-[12px]" : ""
        }`}
      />
    </button>
  );
}

type Props = {
  view: LiveSummaryView;
  run: ReturnType<typeof useLiveSummary>["run"];
  paused: boolean;
  interrupted: boolean;
};

// A shortcut can start a recording while the main window is hidden. Only
// acknowledge a destination after the disclosure and switch have mounted.
function useDisclosure({ view, run }: Props) {
  const { note_id, instance, generation, on, endpoint, interval_minutes } = view;
  const host = endpoint?.host;
  useEffect(() => {
    if (!on || !host) return;
    const current = getCurrentWindow();
    let done = false;
    const check = async () => {
      if (done || document.hidden) return;
      const [visible, minimized] = await Promise.all([current.isVisible(), current.isMinimized()]);
      if (done || document.hidden || !visible || minimized) return;
      done = true;
      await run(commands.liveSummaryShown(note_id, instance, generation));
    };
    void check();
    window.addEventListener("focus", check);
    document.addEventListener("visibilitychange", check);
    return () => {
      done = true;
      window.removeEventListener("focus", check);
      document.removeEventListener("visibilitychange", check);
    };
  }, [note_id, instance, generation, on, host, interval_minutes, run]);
}

function updateUnavailable({ view, paused, interrupted }: Props) {
  if (!view.on) return "Live Summary is off";
  if (paused) return "Recording is paused";
  if (interrupted) return "Recording is interrupted";
  if (view.updating) return "An update is in progress";
  return view.unavailable;
}

function statusText({ view, paused, interrupted }: Props, failure: string | null) {
  const parts = [];
  if (!view.on) parts.push("Off");
  else if (paused) parts.push("Paused");
  else if (interrupted) parts.push("Recording interrupted");
  else if (view.updating) parts.push("Updating…");
  else if (!view.markdown && !view.unavailable && !view.error) parts.push("Waiting for the first update");
  if (view.updated_at_ms != null) {
    const time = new Date(view.updated_at_ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
    parts.push("Updated " + time);
  }
  if (view.behind && view.markdown) parts.push("Through " + formatClock(view.coverage_ms));
  if (view.revising) parts.push("Awaiting revision");
  if (view.gap) parts.push("Gap in the transcript");
  const error = failure ?? (view.on ? view.unavailable ?? view.error : null);
  if (error) parts.push(sentence(error));
  return parts.join(" · ");
}

export const LiveSummaryPane = memo(function LiveSummaryPane(props: Props) {
  const { view, run } = props;
  const { note_id, instance, endpoint, on, markdown } = view;
  useDisclosure(props);
  const pane = useRef<HTMLElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [height, setHeight] = useState<number>(() => Number(stored(HEIGHT_KEY)) || 260);
  const [collapsed, setCollapsed] = useState(() => stored(COLLAPSED_KEY) === "true");
  const [failure, setFailure] = useState<{ version: number; message: string } | null>(null);
  const report = (message: string | null) => setFailure(message ? { version: view.version, message } : null);
  const hasContent = !!markdown || (on && !view.unavailable);
  const open = hasContent && !collapsed;

  // The recording bar can grow when it needs to show an action. Keep room
  // for the editor without losing the preferred height on a small window.
  const [maxHeight, setMaxHeight] = useState(window.innerHeight);
  useLayoutEffect(() => {
    const sheet = pane.current;
    const notes = sheet?.previousElementSibling;
    if (!sheet || !notes) return;
    const measure = () => {
      const room = notes.clientHeight + sheet.offsetHeight;
      if (room) setMaxHeight(Math.max(MIN_HEIGHT, room - MIN_NOTES_HEIGHT));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(notes);
    return () => observer.disconnect();
  }, []);
  const limit = (wanted: number) => Math.round(Math.min(maxHeight, Math.max(MIN_HEIGHT, wanted)));
  const resize = (wanted: number) => {
    const next = limit(wanted);
    setHeight(next);
    store(HEIGHT_KEY, String(next));
  };

  const drag = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const handle = e.currentTarget;
    const from = { y: e.clientY, height: pane.current?.offsetHeight ?? height };
    handle.setPointerCapture(e.pointerId);
    const move = (m: PointerEvent) => setHeight(limit(from.height + from.y - m.clientY));
    const end = (m: PointerEvent) => {
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", end);
      handle.removeEventListener("pointercancel", end);
      if (m.type === "pointerup") resize(from.height + from.y - m.clientY);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", end);
    handle.addEventListener("pointercancel", end);
  };

  const collapse = (next: boolean) => {
    setCollapsed(next);
    store(COLLAPSED_KEY, String(next));
  };

  // Follow new text at the end. Else keep the first visible paragraph or
  // list item at the same offset when earlier passages change.
  const place = useRef<{ line: Element; text: string | null; offset: number } | null>(null);
  const remember = () => {
    const box = scroller.current;
    if (!box || !open) return;
    place.current = null;
    if (box.scrollHeight - box.scrollTop - box.clientHeight < 24) return;
    const top = box.getBoundingClientRect().top;
    for (const line of box.querySelectorAll("h3, p, li")) {
      const rect = line.getBoundingClientRect();
      if (rect.bottom > top) {
        place.current = { line, text: line.textContent, offset: rect.top - top };
        break;
      }
    }
  };
  useLayoutEffect(() => {
    const box = scroller.current;
    if (!box || !open) return;
    const anchor = place.current;
    if (!anchor) box.scrollTop = box.scrollHeight;
    else {
      const line = anchor.line.isConnected && anchor.line.textContent === anchor.text
        ? anchor.line
        : Array.from(box.querySelectorAll("h3, p, li")).find((item) => item.textContent === anchor.text);
      if (line) {
        anchor.line = line;
        box.scrollTop += line.getBoundingClientRect().top - box.getBoundingClientRect().top - anchor.offset;
      }
    }
  }, [markdown, open, height, maxHeight]);

  const message = failure?.version === view.version ? failure.message : null;
  const status = statusText(props, message);
  const reason = updateUnavailable(props);
  return (
    <section
      ref={pane}
      aria-label="Live Summary"
      className="relative flex shrink-0 flex-col rounded-t-[16px] bg-group shadow-[0_0_0_0.5px_var(--separator),0_-6px_24px_rgb(0_0_0/0.07)] dark:shadow-[0_0_0_0.5px_var(--separator),0_-6px_24px_rgb(0_0_0/0.3)]"
      style={open ? { height: limit(height) } : undefined}
    >
      {open && (
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="Height of Live Summary"
          aria-valuenow={limit(height)}
          aria-valuemax={maxHeight}
          aria-valuemin={MIN_HEIGHT}
          tabIndex={0}
          onPointerDown={drag}
          onKeyDown={(e) => {
            if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
            e.preventDefault();
            resize((pane.current?.offsetHeight || height) + (e.key === "ArrowUp" ? KEY_STEP : -KEY_STEP));
          }}
          className="absolute inset-x-0 -top-[3px] z-10 flex h-[16px] cursor-row-resize items-center justify-center rounded-t-[16px] outline-offset-[-3px] focus-visible:outline-2 focus-visible:outline-accent"
        >
          <span aria-hidden className="h-[4px] w-[34px] rounded-full bg-fill-pressed" />
        </div>
      )}
      <div className={`note-column flex w-full shrink-0 items-center gap-3 pb-2 select-none ${open ? "pt-3.5" : "pt-2"}`}>
        <button
          type="button"
          disabled={!hasContent}
          aria-expanded={open}
          onClick={() => collapse(!collapsed)}
          className={`-ml-1.5 flex shrink-0 items-center gap-2 rounded-md px-1.5 py-[3px] font-medium enabled:hover:bg-fill outline-offset-1 focus-visible:outline-2 focus-visible:outline-accent ${on || open ? "" : "text-label-secondary"}`}
        >
          <SummaryIcon on={on} />
          Live Summary
        </button>
        <p role="status" title={status} className={`min-w-0 flex-1 wrap-anywhere text-[0.85rem] ${view.error || view.gap || message ? "text-caution" : "text-label-secondary"}`}>
          {status}
        </p>
        <span className="inline-flex shrink-0" title={reason ?? undefined}>
          <button
            type="button"
            disabled={reason !== null}
            className="rounded px-1 text-[0.85rem] text-accent enabled:hover:underline outline-offset-1 focus-visible:outline-2 focus-visible:outline-accent disabled:pointer-events-none disabled:text-label-tertiary"
            onClick={() => void run(commands.updateLiveSummary(note_id, instance)).then(report)}
          >
            {view.updating ? "Updating…" : "Update now"}
          </button>
        </span>
        <SheetSwitch
          checked={on}
          unavailable={on ? null : view.unavailable}
          onChange={(next) => void run(commands.setLiveSummaryOn(note_id, instance, next)).then(report)}
        />
      </div>
      {hasContent && (
        <div
          ref={scroller}
          hidden={!open}
          tabIndex={0}
          role="region"
          aria-label="Live draft"
          onScroll={remember}
          className="min-h-0 flex-1 overflow-y-auto select-text outline-offset-[-2px] focus-visible:outline-2 focus-visible:outline-accent"
        >
          <div className="note-column pt-1 pb-3">
            {markdown ? <SummaryBody markdown={markdown} /> : (
              <p className="text-label-secondary">The first update will include the conversation so far.</p>
            )}
          </div>
        </div>
      )}
      {endpoint && (on || !view.unavailable) && (
        <p className="note-column w-full shrink-0 pb-2 text-[0.85rem] text-label-secondary wrap-anywhere">
          {on ? "Sends" : "When on, sends"} the transcript, My Notes, Background and previous draft to {destination(endpoint)} ({endpoint.model})
          {!endpoint.encrypted && <span className="text-caution">, unencrypted</span>} every {count(view.interval_minutes, "minute")} when speech changes.
        </p>
      )}
    </section>
  );
});
