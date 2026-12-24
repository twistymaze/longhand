import { getCurrentWindow } from "@tauri-apps/api/window";
import { memo, type PointerEvent as ReactPointerEvent, useEffect, useLayoutEffect, useRef, useState } from "react";
import { commands, type LiveSummaryView } from "../bindings";
import { Switch } from "../lib/Switch";
import { sentence } from "../processing/describe";
import { SummaryBody } from "./SummaryTab";
import type { useLiveSummary } from "./useLiveSummary";

const HEIGHT_KEY = "live-summary-height";
const COLLAPSED_KEY = "live-summary-collapsed";
const MIN_HEIGHT = 150;
/// The height that My Notes keeps.
const MIN_NOTES_HEIGHT = 160;
const KEY_STEP = 24;

function* passages(box: HTMLElement) {
  let heading = "";
  const seen = new Map<string, number>();
  for (const line of box.querySelectorAll("h3, p, li")) {
    const text = line.textContent ?? "";
    if (line.tagName === "H3") {
      heading = text;
      seen.clear();
    }
    const occurrence = seen.get(text) ?? 0;
    seen.set(text, occurrence + 1);
    yield { line, text, heading, occurrence };
  }
}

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

type Props = {
  view: LiveSummaryView;
  run: ReturnType<typeof useLiveSummary>["run"];
  paused: boolean;
  interrupted: boolean;
};

// A shortcut can start a recording while the main window is hidden. Only
// start the timer once the recording switch is visible.
function useVisibleRecording({ view, run }: Props) {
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
  if (view.on && paused) parts.push("Paused");
  else if (view.on && interrupted) parts.push("Recording interrupted");
  else if (view.on && !view.updating && !view.markdown && !view.unavailable && !view.error) parts.push("Waiting for the first update");
  if (view.gap) parts.push("Gap in the transcript");
  const error = failure ?? (view.on ? view.unavailable ?? view.error : null);
  if (error) parts.push(sentence(error));
  return parts.join(" · ");
}

export const LiveSummaryPane = memo(function LiveSummaryPane(props: Props) {
  const { view, run } = props;
  const { note_id, instance, on, markdown } = view;
  useVisibleRecording(props);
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

  const collapse = (next: boolean) => {
    setCollapsed(next);
    store(COLLAPSED_KEY, String(next));
  };

  const drag = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !e.isPrimary) return;
    e.preventDefault();
    const handle = e.currentTarget;
    const startY = e.clientY;
    const startHeight = pane.current?.offsetHeight || (open ? limit(height) : 0);
    const pointer = e.pointerId;
    handle.setPointerCapture(pointer);

    const target = (event: PointerEvent) => {
      const distance = startY - event.clientY;
      const wanted = startHeight + distance;
      // Leave room below minimum height to avoid collapsing by accident.
      const shut = open ? wanted < MIN_HEIGHT - KEY_STEP : distance < 6;
      return { shut, height: shut ? height : limit(wanted) };
    };
    const preview = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return;
      const next = target(event);
      setCollapsed(next.shut);
      setHeight(next.height);
    };
    const end = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return;
      handle.removeEventListener("pointermove", preview);
      handle.removeEventListener("pointerup", end);
      handle.removeEventListener("lostpointercapture", end);
      if (event.type !== "pointerup") {
        setHeight(height);
        setCollapsed(collapsed);
        return;
      }
      const next = target(event);
      collapse(next.shut);
      if (next.shut) setHeight(height);
      else resize(next.height);
    };
    handle.addEventListener("pointermove", preview);
    handle.addEventListener("pointerup", end);
    handle.addEventListener("lostpointercapture", end);
  };

  // Keep the first visible passage in place, even at the end of a draft.
  const place = useRef<{ text: string; heading: string; occurrence: number; offset: number } | null>(null);
  const remember = () => {
    const box = scroller.current;
    if (!box || !open) return;
    place.current = null;
    if (box.scrollTop <= 0) return;
    const top = box.getBoundingClientRect().top;
    for (const { line, text, heading, occurrence } of passages(box)) {
      const rect = line.getBoundingClientRect();
      if (rect.bottom > top) {
        place.current = { text, heading, occurrence, offset: rect.top - top };
        break;
      }
    }
  };
  useLayoutEffect(() => {
    const box = scroller.current;
    if (!box || !open) return;
    const anchor = place.current;
    if (anchor) {
      const matches = Array.from(passages(box)).filter((item) => item.text === anchor.text);
      const match = matches.find((item) => item.heading === anchor.heading && item.occurrence === anchor.occurrence);
      const line = match?.line ?? (matches.length === 1 ? matches[0].line : null);
      if (line) {
        box.scrollTop += line.getBoundingClientRect().top - box.getBoundingClientRect().top - anchor.offset;
      }
    }
  }, [markdown, open, height, maxHeight]);

  const message = failure?.version === view.version ? failure.message : null;
  const compactOff = !open && !on && !message;
  const status = compactOff ? "" : statusText(props, message);
  const warning = message || (on && view.error) || (!compactOff && view.gap);
  const reason = updateUnavailable(props);
  const lastUpdate = useRef(view.updated_at_ms);
  const [completed, setCompleted] = useState(false);
  useEffect(() => {
    if (view.updating || !view.on) setCompleted(false);
    else if (view.updated_at_ms != null && view.updated_at_ms !== lastUpdate.current) setCompleted(true);
    lastUpdate.current = view.updated_at_ms;
  }, [view.updating, view.on, view.updated_at_ms]);
  return (
    <section
      ref={pane}
      aria-label="Live Summary"
      className="relative flex shrink-0 flex-col rounded-t-[16px] bg-group shadow-[0_0_0_0.5px_var(--separator),0_-6px_24px_rgb(0_0_0/0.07)] dark:shadow-[0_0_0_0.5px_var(--separator),0_-6px_24px_rgb(0_0_0/0.3)]"
      style={open ? { height: limit(height) } : undefined}
    >
      {hasContent && (
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="Height of Live Summary"
          aria-valuenow={open ? limit(height) : 0}
          aria-valuetext={open ? undefined : "Collapsed"}
          aria-valuemax={maxHeight}
          aria-valuemin={0}
          tabIndex={0}
          onPointerDown={drag}
          onKeyDown={(e) => {
            if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
            e.preventDefault();
            const current = pane.current?.offsetHeight || limit(height);
            if (!open) {
              if (e.key === "ArrowUp") collapse(false);
            } else if (e.key === "ArrowDown" && current <= MIN_HEIGHT) {
              collapse(true);
            } else {
              resize(current + (e.key === "ArrowUp" ? KEY_STEP : -KEY_STEP));
            }
          }}
          className="absolute inset-x-0 -top-[10px] z-10 flex h-[24px] cursor-row-resize touch-none items-center justify-center pt-[6px] select-none rounded-t-[16px] outline-offset-[-3px] focus-visible:outline-2 focus-visible:outline-accent"
        >
          <span aria-hidden className="pointer-events-none h-[4px] w-[40px] rounded-full bg-label-tertiary" />
        </div>
      )}
      <div className={`note-column flex w-full shrink-0 items-center gap-3 pb-2 select-none ${hasContent ? "pt-3.5" : "pt-2"}`}>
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
        <Switch
          label="Live Summary"
          checked={on}
          disabledReason={on ? undefined : view.unavailable ?? undefined}
          onChange={(next) => void run(commands.setLiveSummaryOn(note_id, instance, next)).then(report)}
        />
        <p role="status" title={status} className={`min-w-0 flex-1 wrap-anywhere text-[0.85rem] ${warning ? "text-caution" : "text-label-secondary"}`}>
          {status}
          {completed && !view.updating && on && <span className="sr-only"> Live summary updated</span>}
          {view.updating && <span className="sr-only"> Updating live summary</span>}
        </p>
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
      {open && (
        <footer className="note-column flex w-full shrink-0 items-center justify-end gap-2 py-2 text-[0.85rem] text-label-secondary select-none">
          {view.updated_at_ms != null && (
            <span>
              Updated {new Date(view.updated_at_ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}
            </span>
          )}
          <span className="inline-flex shrink-0" title={reason ?? undefined}>
            <button
              type="button"
              disabled={reason !== null}
              className="rounded px-1 text-accent enabled:hover:underline outline-offset-1 focus-visible:outline-2 focus-visible:outline-accent disabled:pointer-events-none disabled:text-label-tertiary"
              onClick={() => void run(commands.updateLiveSummary(note_id, instance)).then(report)}
            >
              {view.updating ? "Updating…" : "Update now"}
            </button>
          </span>
        </footer>
      )}
    </section>
  );
});
