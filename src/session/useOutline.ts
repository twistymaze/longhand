// The outline of one note: the live outline while the note records, else the
// saved one. The hook reads it when the page opens, and then follows the
// events for the note.

import { useCallback, useEffect, useState } from "react";
import { commands, events, type OutlineView_Serialize as OutlineView } from "../bindings";

const none: OutlineView = { topics: [], current: null, tidies: 0, end_missing: false, markdown: "", live: null };

/// `synced` moves when a sync changed the folder of the note.
export function useOutline(noteId: string, synced: number) {
  const [view, setView] = useState<OutlineView>(none);

  useEffect(() => {
    let stopped = false;
    // An event is newer than a read that started before it.
    let changes = 0;
    const read = async () => {
      const before = changes;
      try {
        const result = await commands.noteOutline(noteId);
        if (stopped || before !== changes) return;
        if (result.status === "ok") setView(result.data);
        else console.error("The outline could not be read:", result.error);
      } catch (e) {
        console.error("The outline could not be read:", e);
      }
    };
    const unlisten = events.outlineChanged.listen(({ payload }) => {
      if (payload.note_id !== noteId) return;
      changes++;
      setView(payload.view as OutlineView);
    });
    // The read starts after the listener, so no change comes between them.
    void unlisten.then(read);
    return () => {
      stopped = true;
      void unlisten.then((f) => f());
    };
  }, [noteId, synced]);

  const setOn = useCallback(
    async (on: boolean) => {
      const result = await commands.setLiveOutline(noteId, on);
      if (result.status === "ok") setView(result.data);
      return result.status === "ok" ? null : result.error;
    },
    [noteId],
  );
  const updateNow = useCallback(async () => {
    const result = await commands.updateLiveOutline(noteId);
    if (result.status === "ok") setView(result.data);
    return result.status === "ok" ? null : result.error;
  }, [noteId]);
  return { view, setOn, updateNow };
}
