// The saved transcript (R16, R18). Consecutive turns of one speaker show
// under one label, each paragraph as its own block. A paragraph's time
// shows while the pointer is on it. A resume shows as a marker with its
// date and time, and a pause as a marker with its length. The tab opens
// at the end, where a reader who returns to a session usually continues.

import { useLayoutEffect, useRef } from "react";
import type { DocLine_Serialize as DocLine } from "../bindings";
import { speakerCount } from "../home/group";
import { formatPosition } from "../lib/timeline";
import { Marker } from "./Marker";

type Turn = Extract<DocLine, { kind: "turn" }>;

type Part =
  | { kind: "speaker"; speaker: number | null; turns: Turn[] }
  | { kind: "marker"; label: string; dashed?: boolean }
  | { kind: "text"; text: string };

/// "35:48", or "4:02:03" with hours.
export function formatClock(ms: number): string {
  const secs = Math.floor(Math.max(0, ms) / 1000);
  const h = Math.floor(secs / 3600);
  const m = Math.floor(secs / 60) % 60;
  const s = (secs % 60).toString().padStart(2, "0");
  return h > 0 ? `${h}:${m.toString().padStart(2, "0")}:${s}` : `${m}:${s}`;
}

/// "Resumed 30 Sep, 10:02", with the year when it is not this year.
export function resumedLabel(iso: string, now: Date = new Date()): string {
  const at = new Date(iso);
  const date = at.toLocaleDateString(undefined, {
    day: "numeric",
    month: "short",
    year: at.getFullYear() === now.getFullYear() ? undefined : "numeric",
  });
  const time = at.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return `Resumed ${date}, ${time}`;
}

/// "Paused · 15 min": the length of a pause in whole minutes, at least 1.
export function pausedLabel(ms: number): string {
  return `Paused · ${Math.max(1, Math.round(ms / 60_000))} min`;
}

/// The lines in groups: the turns of one speaker until another speaks or
/// a marker comes.
function parts(lines: DocLine[]): Part[] {
  const out: Part[] = [];
  for (const line of lines) {
    if (line.kind === "turn") {
      const last = out[out.length - 1];
      if (last?.kind === "speaker" && last.speaker === line.speaker) last.turns.push(line);
      else out.push({ kind: "speaker", speaker: line.speaker, turns: [line] });
    } else if (line.kind === "gap") {
      out.push({
        kind: "marker",
        label: line.wall_start ? resumedLabel(line.wall_start) : `Not recorded for ${formatClock(line.duration_ms)}`,
      });
    } else if (line.kind === "pause") {
      out.push({ kind: "marker", label: pausedLabel(line.duration_ms), dashed: true });
    } else if (line.kind === "text") {
      // A line in free text, for example from an agent, has no time (KTD7).
      out.push({ kind: "text", text: line.text });
    } else {
      out.push({ kind: "marker", label: `Silence for ${formatClock(line.duration_ms)}` });
    }
  }
  return out;
}

function speakerRecognitionWasOff(markdown: string): boolean {
  for (const raw of markdown.split("\n")) {
    const line = raw.trimEnd();
    if (line.startsWith("- [")) break;
    if (line === "> Speaker recognition was off for this transcript.") return true;
  }
  return false;
}

export function TranscriptTab({
  lines,
  hasSpeakers,
  foundSpeakers,
  durationMs,
  transcriptMarkdown,
}: {
  lines: DocLine[];
  hasSpeakers: boolean;
  foundSpeakers: number | null;
  durationMs: number;
  transcriptMarkdown: string;
}) {
  const end = useRef<HTMLDivElement>(null);
  // Once, when the tab opens: a later change must not move the reader. The
  // effect returns nothing: Chromium returns a Promise from scrollIntoView,
  // and React would call that value as the cleanup.
  useLayoutEffect(() => {
    end.current?.scrollIntoView({ block: "end" });
  }, []);

  const header = [speakerCount(foundSpeakers), formatClock(durationMs)].filter(Boolean).join(" · ");

  return (
    <div>
      <p className="text-[0.85rem] text-label-secondary">{header}</p>
      {!hasSpeakers && (
        <p className="mt-2 text-[0.85rem] text-label-secondary">
          {speakerRecognitionWasOff(transcriptMarkdown)
            ? "Speaker recognition was off for this note."
            : "Speaker separation failed for this note, so the transcript has no speaker marks."}
        </p>
      )}
      {lines.length === 0 && <p className="mt-4 text-label-tertiary">Nothing was transcribed.</p>}
      {parts(lines).map((part, i) =>
        part.kind === "marker" ? (
          <Marker key={i} label={part.label} dashed={part.dashed} />
        ) : part.kind === "text" ? (
          <div key={i} className="grid grid-cols-[4.5rem_1fr] py-1">
            <span aria-hidden />
            <p className="leading-[1.55]">{part.text}</p>
          </div>
        ) : (
          <section key={i} className="mt-5">
            {part.speaker !== null && (
              <h3 className="mb-1 pl-[4.5rem] text-[0.85rem] font-semibold text-label-secondary">
                Speaker {part.speaker}
              </h3>
            )}
            {part.turns.map((turn, j) => {
              const time = formatPosition(turn.position_ms);
              return (
                <div key={j} className="group grid grid-cols-[4.5rem_1fr] py-1">
                  <span
                    aria-hidden
                    className="pt-[0.2rem] text-[0.8rem] text-label-tertiary tabular-nums opacity-0 group-hover:opacity-100"
                  >
                    {time}
                  </span>
                  <p className="leading-[1.55]">{turn.text}</p>
                </div>
              );
            })}
          </section>
        ),
      )}
      <div ref={end} className="h-6" />
    </div>
  );
}
