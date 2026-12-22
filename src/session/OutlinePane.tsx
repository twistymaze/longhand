// The live outline below My Notes while a note records (R10 to R16 of the
// live outline plan). A splitter sets the height, and the pane collapses to
// its bar. The height and the collapsed state apply to the next note too.
// A collapsed outline continues to update; the switch turns the updates off.
//
// The outline scrolls in its own area. A reader who is at the end stays at
// the end, as in the live transcript. A reader who scrolled up keeps the
// first visible line in its place, and a button scrolls to the end. A
// tidy-up gives the items new ids, so it waits until the reader is at the
// end, or the pane is collapsed.

import { type PointerEvent as ReactPointerEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { OutlineView_Serialize as OutlineView } from "../bindings";
import { Switch } from "../settings/ui";
import { DownArrow } from "./LiveTranscript";
import { Outline } from "./Outline";
import { destination } from "./ProcessingStatus";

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

function Chevron({ up }: { up: boolean }) {
  return (
    <svg aria-hidden viewBox="0 0 12 12" className={`size-[11px] ${up ? "rotate-180" : ""}`}>
      <path d="M2 4l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/// The line that shows in place of the outline, or null.
function emptyLine(view: OutlineView): string | null {
  if (view.topics.length > 0) return null;
  return view.live?.catching_up
    ? "Reading what was said so far…"
    : "The outline shows here after a minute or two of conversation.";
}

export function OutlinePane({
  noteId,
  view,
  onSwitch,
}: {
  noteId: string;
  view: OutlineView;
  /// Resolves to the error, or null.
  onSwitch: (on: boolean) => Promise<string | null>;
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
  const message = live.unavailable ?? failure ?? (live.error ? `The outline can’t update. ${live.error}` : null);
  const endpoint = live.unavailable === null ? live.endpoint : null;
  return (
    <section
      ref={pane}
      aria-label="Outline"
      className="relative flex shrink-0 flex-col border-t border-separator bg-pane"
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
          className="absolute inset-x-0 -top-[4px] z-10 h-[8px] cursor-row-resize outline-offset-[-3px] focus-visible:outline-2 focus-visible:outline-accent"
        />
      )}
      <div className="note-column flex w-full shrink-0 items-center gap-2.5 py-1.5 select-none">
        <button
          type="button"
          disabled={!hasContent}
          aria-expanded={open}
          onClick={() => collapse(!collapsed)}
          className="-ml-1.5 flex items-center gap-1.5 rounded-md px-1.5 py-[3px] font-semibold enabled:hover:bg-fill outline-offset-1 focus-visible:outline-2 focus-visible:outline-accent"
        >
          {hasContent && <Chevron up={!open} />}
          Outline
        </button>
        <p role="status" className={`min-w-0 flex-1 truncate text-[0.85rem] ${live.error || failure ? "text-caution" : "text-label-secondary"}`} title={message ?? undefined}>
          {message ??
            (endpoint && (
              <>
                Sends the transcript to {destination(endpoint)}
                {!endpoint.encrypted && <span className="text-caution">, unencrypted</span>}
              </>
            ))}
        </p>
        <Switch
          label="Live outline"
          checked={on}
          disabled={live.unavailable !== null}
          onChange={(next) => void onSwitch(next).then(setFailure)}
        />
      </div>
      {open && (
        <div
          ref={scroller}
          onScroll={keepPlace}
          className="min-h-0 flex-1 overflow-y-auto select-text"
        >
          <div className="note-column pt-1 pb-4">
            {emptyLine(shown) ? (
              <p className="text-label-secondary">{emptyLine(shown)}</p>
            ) : (
              <Outline noteId={noteId} topics={shown.topics} current={shown.current} />
            )}
          </div>
          {away && (
            // No layout height: the button floats over the text at the
            // bottom of the view.
            <div className="pointer-events-none sticky bottom-3 flex h-0 items-end justify-center">
              <button
                type="button"
                onClick={toEnd}
                className="pointer-events-auto flex items-center gap-1.5 rounded-full bg-group px-3 py-1 text-[0.85rem] text-label shadow-[0_0_0_0.5px_var(--separator),0_2px_8px_rgb(0_0_0/0.12)] hover:bg-[linear-gradient(var(--row-hover),var(--row-hover))] active:bg-[linear-gradient(var(--fill-pressed),var(--fill-pressed))] outline-offset-1 focus-visible:outline-2 focus-visible:outline-accent dark:shadow-[0_0_0_0.5px_var(--separator),0_2px_8px_rgb(0_0_0/0.4)]"
              >
                <DownArrow />
                Scroll to bottom
              </button>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
