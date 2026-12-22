// The outline of a note: topics, bullets, and the detail of each bullet
// behind a disclosure triangle. The detail of the current bullet is open, and
// closes when another bullet becomes current. Reopening the current bullet
// restores this behavior. Closing a bullet applies only to that version.
//
// Nothing here moves or blinks: an update must not pull the user's attention
// back to the screen (U7).

import { useId, useLayoutEffect, useState } from "react";
import type { OutlineBullet, OutlineTopic } from "../bindings";

/// The choices of the user for each note, by bullet id. They are module
/// state, so a tab change keeps them.
const choices = new Map<string, Map<number, "open" | number>>();

// Keep a change detector, not the note text, after the tab closes.
function version(bullet: OutlineBullet) {
  const text = JSON.stringify([bullet.text, bullet.detail]);
  let hash = 0;
  for (let i = 0; i < text.length; i++) hash = Math.imul(hash, 31) + text.charCodeAt(i) | 0;
  return hash;
}

function Triangle({ open }: { open: boolean }) {
  return (
    <svg aria-hidden viewBox="0 0 10 10" className={`size-[9px] ${open ? "rotate-90" : ""}`}>
      <path d="M2.5 1l5.5 4-5.5 4z" fill="currentColor" />
    </svg>
  );
}

function Bullet({ bullet, open, onToggle }: { bullet: OutlineBullet; open: boolean; onToggle: () => void }) {
  const id = useId();
  if (bullet.detail.length === 0) {
    return (
      <li data-bullet={bullet.id} className="flex gap-1.5">
        <span aria-hidden className="flex h-[1.5em] w-5 shrink-0 items-center justify-center text-label-tertiary">
          <span className="size-1 rounded-full bg-current" />
        </span>
        <p className="min-w-0">{bullet.text}</p>
      </li>
    );
  }
  return (
    <li data-bullet={bullet.id} className="flex gap-1.5">
      <button
        type="button"
        aria-expanded={open}
        aria-controls={id}
        aria-labelledby={`${id}-text`}
        onClick={onToggle}
        className="flex h-[1.5em] w-5 shrink-0 items-center justify-center rounded text-label-secondary hover:bg-fill focus-visible:outline-2 focus-visible:outline-accent"
      >
        <Triangle open={open} />
      </button>
      <div className="min-w-0">
        {/* The text is a larger target for the pointer. A click that ends a
            text selection does not toggle. */}
        <p
          id={`${id}-text`}
          className="cursor-default"
          onClick={() => {
            if (window.getSelection()?.isCollapsed !== false) onToggle();
          }}
        >
          {bullet.text}
        </p>
        <div id={id} hidden={!open} className="mt-1 mb-1.5 space-y-1.5 text-label-secondary">
          {bullet.detail.map((paragraph, i) => (
            <p key={i}>{paragraph}</p>
          ))}
        </div>
      </div>
    </li>
  );
}

export function Outline({
  noteId,
  topics,
  current = null,
  onToggled,
}: {
  noteId: string;
  topics: OutlineTopic[];
  /// The bullet that the newest speech is about.
  current?: number | null;
  /// The user opened or closed a detail, so the height changed.
  onToggled?: () => void;
}) {
  const [toggles, redraw] = useState(0);
  useLayoutEffect(() => {
    if (toggles > 0) onToggled?.();
    // Only for a toggle, not for a new callback.
  }, [toggles]);
  let chosen = choices.get(noteId);
  if (!chosen) choices.set(noteId, (chosen = new Map()));
  const isOpen = (bullet: OutlineBullet) => {
    const choice = chosen.get(bullet.id);
    if (choice === "open") return true;
    return bullet.id === current && (choice === undefined || choice !== version(bullet));
  };
  return (
    <div className="space-y-4 leading-[1.5]">
      {topics.map((topic) => {
        const details = topic.bullets.filter((bullet) => bullet.detail.length > 0);
        const allOpen = details.every(isOpen);
        const action = allOpen ? "Collapse all details" : "Expand all details";
        return (
          <section key={topic.id}>
            <h3 data-topic={topic.id} className="mb-1 font-semibold">
              {details.length === 0 ? topic.title : (
                <button
                  type="button"
                  title={action}
                  aria-description={action}
                  className="rounded text-left hover:text-accent focus-visible:outline-2 focus-visible:outline-accent"
                  onClick={() => {
                    for (const bullet of details) {
                      chosen.set(bullet.id, allOpen ? version(bullet) : "open");
                    }
                    redraw((n) => n + 1);
                  }}
                >
                  {topic.title}
                </button>
              )}
            </h3>
            <ul className="space-y-1">
              {topic.bullets.map((bullet) => (
                <Bullet
                  key={bullet.id}
                  bullet={bullet}
                  open={isOpen(bullet)}
                  onToggle={() => {
                    if (isOpen(bullet)) chosen.set(bullet.id, version(bullet));
                    else if (bullet.id === current) chosen.delete(bullet.id);
                    else chosen.set(bullet.id, "open");
                    redraw((n) => n + 1);
                  }}
                />
              ))}
            </ul>
          </section>
        );
      })}
    </div>
  );
}
