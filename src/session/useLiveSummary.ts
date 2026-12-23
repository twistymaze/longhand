import { useCallback, useEffect, useState } from "react";
import { commands, events, type LiveSummaryView, type Result } from "../bindings";

// SessionPage is keyed by note. Reads, events and command replies can arrive
// in any order, including a clear followed by a late reply from before Stop.
export function useLiveSummary(noteId: string) {
  const [view, setView] = useState<LiveSummaryView | null>(null);
  const acceptIfNewer = useCallback((next: LiveSummaryView) => {
    if (next.note_id !== noteId) return;
    setView((current) => !current || next.version > current.version ? next : current);
  }, [noteId]);

  useEffect(() => {
    let stopped = false;
    const unlisten = events.liveSummaryChanged.listen(({ payload }) => {
      if (!stopped) acceptIfNewer(payload.view);
    });
    void unlisten.then(async () => {
      if (stopped) return;
      const result = await commands.liveSummary(noteId);
      if (!stopped && result.status === "ok") acceptIfNewer(result.data);
    }).catch(() => console.error("Could not read Live Summary."));
    return () => {
      stopped = true;
      void unlisten.then((remove) => remove());
    };
  }, [noteId, acceptIfNewer]);

  const run = useCallback(async (command: Promise<Result<LiveSummaryView, string>>) => {
    const result = await command;
    if (result.status === "error") return result.error;
    acceptIfNewer(result.data);
    return null;
  }, [acceptIfNewer]);

  return { view, run };
}
