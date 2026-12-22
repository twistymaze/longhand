// The live outline below My Notes while a note records (R10 to R16 of the
// live outline plan): a sheet that comes up from the bottom of the page. The height and the collapsed state apply to the next
// note too. A collapsed outline continues to update; the switch turns the
// updates off. A tidy-up can replace each item, so it shows only when the
// reader is at the end of the outline, or the pane is collapsed.

import { memo, type PointerEvent as ReactPointerEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { EndpointView, OutlineView_Serialize as OutlineView } from "../bindings";
import { Outline } from "./Outline";
import { sentence } from "../processing/describe";
import { destination } from "./ProcessingStatus";
import { ScrollToBottom } from "./ScrollToBottom";

const HEIGHT_KEY = "outline-height";
const COLLAPSED_KEY = "outline-collapsed";
const MIN_HEIGHT = 110;
/// The height that My Notes keeps.
const MIN_NOTES = 160;
const KEY_STEP = 24;
/// The reader is at the end when less than this is below the view.
const END_SLACK_PX = 24;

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
    console.error("The outline pane could not keep its size:", e);
  }
}

function OutlineIcon({ on }: { on: boolean }) {
  return (
    <svg aria-hidden viewBox="0 0 14 14" className={`size-[13px] shrink-0 ${on ? "text-accent" : "text-label-tertiary"}`}>
      <path d="M1.5 3h11M4.5 7h8M4.5 11h5.5" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
    </svg>
  );
}

/// A smaller and quieter switch than the one in Settings: the recording page
/// must not draw attention.
function SheetSwitch({ checked, disabled, onChange }: { checked: boolean; disabled: boolean; onChange: (next: boolean) => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-label="Live Outline"
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative h-[16px] w-[28px] shrink-0 rounded-full transition-colors duration-150 before:absolute before:-inset-2 ${
        checked ? "bg-label-secondary" : "bg-fill-pressed"
      } outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-40`}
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

function Destination({ endpoint }: { endpoint: EndpointView }) {
  return (
    <>
      Sends the transcript to {destination(endpoint)}
      {!endpoint.encrypted && <span className="text-caution">, unencrypted</span>}
    </>
  );
}

const clock = (ms: number) => new Date(ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });

/// The line that shows in place of the outline, or null.
function emptyLine(view: OutlineView): string | null {
  if (view.topics.length > 0) return null;
  return view.live?.catching_up
    ? "Reading what was said so far…"
    : "The outline shows here after a minute or two of conversation.";
}

export const OutlinePane = memo(function OutlinePane({
  noteId,
  view,
  onSwitch,
  onUpdateNow,
}: {
  noteId: string;
  view: OutlineView;
  /// Resolves to the error, or null.
  onSwitch: (on: boolean) => Promise<string | null>;
  onUpdateNow: () => Promise<string | null>;
}) {
  const pane = useRef<HTMLElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const [height, setHeight] = useState<number>(() => Number(stored(HEIGHT_KEY)) || 260);
  const [collapsed, setCollapsed] = useState(() => stored(COLLAPSED_KEY) === "true");
  const [failure, setFailure] = useState<string | null>(null);
  // The view that shows. It is `view`, except for a tidy-up that waits.
  const [shown, setShown] = useState(view);
  const [away, setAway] = useState(false);

  const live = view.live;
  const on = live !== null && live.on && live.unavailable === null;
  // With the outline off, only an outline that exists has content to show.
  const hasContent = on || view.topics.length > 0;
  const open = hasContent && !collapsed;

  const limit = useCallback((wanted: number) => {
    const room = pane.current?.parentElement?.clientHeight ?? 0;
    const max = room > 0 ? Math.max(MIN_HEIGHT, room - MIN_NOTES) : Infinity;
    return Math.round(Math.min(max, Math.max(MIN_HEIGHT, wanted)));
  }, []);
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

  // The first visible line and its offset, and whether the end shows, as the
  // reader left them.
  const place = useRef<{ key: string; top: number } | "end" | null>("end");
  useEffect(() => {
    if (view.tidies !== shown.tidies && open && place.current !== "end") return;
    setShown(view);
  }, [view, shown.tidies, open]);
  const keepPlace = () => {
    const box = scroller.current;
    if (!box) return;
    if (box.scrollHeight - box.scrollTop - box.clientHeight < END_SLACK_PX) {
      place.current = "end";
      setAway(false);
      if (shown !== view) setShown(view);
      return;
    }
    setAway(true);
    const top = box.getBoundingClientRect().top;
    const first = [...box.querySelectorAll<HTMLElement>("[data-bullet], [data-topic]")].find(
      (el) => el.getBoundingClientRect().bottom > top,
    );
    place.current = first
      ? {
          key: first.dataset.bullet ? `[data-bullet="${first.dataset.bullet}"]` : `[data-topic="${first.dataset.topic}"]`,
          top: first.getBoundingClientRect().top - top,
        }
      : null;
  };
  useLayoutEffect(() => {
    const box = scroller.current;
    if (!box || !place.current) return;
    if (place.current === "end") {
      box.scrollTop = box.scrollHeight;
      return;
    }
    const line = box.querySelector(place.current.key);
    if (line) box.scrollTop += line.getBoundingClientRect().top - box.getBoundingClientRect().top - place.current.top;
  }, [shown, open]);

  const toEnd = () => {
    place.current = "end";
    setAway(false);
    setShown(view);
    const box = scroller.current;
    if (box) box.scrollTop = box.scrollHeight;
  };

  if (!live) return null;
  const message = live.unavailable ?? failure ?? (live.error ? `Live Outline can’t update. ${sentence(live.error)}` : null);
  const endpoint = live.unavailable === null ? live.endpoint : null;
  return (
    <section
      ref={pane}
      aria-label="Live Outline"
      className="relative flex shrink-0 flex-col rounded-t-[16px] bg-group shadow-[0_0_0_0.5px_var(--separator),0_-6px_24px_rgb(0_0_0/0.07)] dark:shadow-[0_0_0_0.5px_var(--separator),0_-6px_24px_rgb(0_0_0/0.3)]"
      // The page can be lower than the stored height.
      style={open ? { height, maxHeight: `calc(100% - ${MIN_NOTES}px)`, minHeight: MIN_HEIGHT } : undefined}
    >
      {open && (
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="Height of the outline"
          aria-valuenow={height}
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
          <OutlineIcon on={on} />
          Live Outline
        </button>
        <p role="status" className={`min-w-0 flex-1 truncate text-[0.85rem] ${live.error || failure ? "text-caution" : "text-label-secondary"}`} title={message ?? undefined}>
          {/* The user sees where the text goes before the outline is on. */}
          {message ?? (endpoint && (!on || (!open && !endpoint.encrypted)) && <Destination endpoint={endpoint} />)}
        </p>
        <SheetSwitch checked={on} disabled={live.unavailable !== null} onChange={(next) => void onSwitch(next).then(setFailure)} />
      </div>
      {open && (
        <div ref={scroller} onScroll={keepPlace} className="min-h-0 flex-1 overflow-y-auto select-text">
          <div className="note-column pt-1 pb-3">
            {emptyLine(shown) ? (
              <p className="text-label-secondary">{emptyLine(shown)}</p>
            ) : (
              <Outline noteId={noteId} topics={shown.topics} current={shown.current} onToggled={keepPlace} />
            )}
          </div>
          {away && <ScrollToBottom className="bottom-3" onClick={toEnd} />}
        </div>
      )}
      {open && on && (
        <div className="note-column flex w-full shrink-0 items-center gap-2 pt-1 pb-2 text-[0.85rem] text-label-secondary select-none">
          <p className="min-w-0 flex-1 truncate">
            {endpoint && <Destination endpoint={endpoint} />}
          </p>
          {live.updated_at_ms !== null && <span className="shrink-0 tabular-nums">Updated {clock(live.updated_at_ms)}</span>}
          <button
            type="button"
            disabled={live.updating}
            onClick={() => void onUpdateNow().then(setFailure)}
            className="shrink-0 rounded px-1 text-accent enabled:hover:underline outline-offset-1 focus-visible:outline-2 focus-visible:outline-accent disabled:text-label-tertiary"
          >
            {live.updating ? "Updating…" : "Update now"}
          </button>
        </div>
      )}
    </section>
  );
});
