// The Settings window (R2, KTD3): a sidebar of panes on the left and the
// selected pane on the right, as in a standard macOS settings window. It
// holds settings only; the notes are in the main window.

import { Activity, type KeyboardEvent, type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { commands, events, type DownloadUpdate, type Readiness_Serialize as Readiness, type Settings_Serialize as Settings } from "../bindings";
import { DestinationPicker } from "./DestinationPicker";
import { ProviderForm } from "./ProviderForm";
import { Background } from "./Background";
import { Prompts } from "./Prompts";
import { AppIcon, ChipIcon, FolderIcon, InfoIcon, MicrophoneIcon, PersonIcon, PromptsIcon, SlidersIcon, SparkleIcon, TagIcon, TranscriptIcon } from "./icons";
import { About } from "./About";
import { type Actions, Models } from "./Models";
import { RecordingPane } from "./Recording";
import { filesReadOnlyReason, readOnlyReason } from "./shared";
import { type PaneId, StatusPane } from "./Status";
import { outstandingItems, type SetupItemId } from "./setup";
import { TypesAndTags } from "./TypesAndTags";
import { ErrorText, Pane, type Tone } from "./ui";
import { useAppSettings, useRecognitionDefaultsSave } from "./useAppSettings";

type PaneEntry = { id: PaneId; label: string; icon: ReactNode };
/// Panes with a common name in the sidebar. The group has no page: a click
/// on its name opens its first pane (R26 of the Live Summary plan).
type PaneGroup = { group: string; icon: ReactNode; panes: PaneEntry[] };

const sections: { label: string; entries: (PaneEntry | PaneGroup)[] }[] = [
  {
    label: "Settings",
    entries: [
      { id: "status", label: "General", icon: <SlidersIcon /> },
      { id: "destination", label: "Storage", icon: <FolderIcon /> },
      { id: "provider", label: "AI Provider", icon: <ChipIcon /> },
      { id: "recording", label: "Recording", icon: <MicrophoneIcon /> },
      { id: "recognition", label: "Transcription", icon: <TranscriptIcon /> },
      { id: "types", label: "Types and Tags", icon: <TagIcon /> },
      {
        group: "Prompts",
        icon: <PromptsIcon />,
        panes: [
          { id: "background", label: "Background", icon: <PersonIcon /> },
          { id: "summarization", label: "Summaries", icon: <SparkleIcon /> },
        ],
      },
    ],
  },
  {
    label: "About",
    entries: [{ id: "about", label: "About", icon: <InfoIcon /> }],
  },
];

export const paneOrder = sections.flatMap((s) => s.entries.flatMap((e) => ("group" in e ? e.panes.map((p) => p.id) : [e.id])));

/// The mark of one pane in the sidebar (R5, R10). General follows the
/// setup list: caution when a recording cannot start, neutral when only
/// other items are outstanding. The other marks read the same items, so a
/// mark and the General list cannot disagree.
export function paneTone(id: PaneId, readiness: Readiness, settings: Settings): Tone | null {
  const items = outstandingItems(readiness, settings);
  const has = (item: SetupItemId) => items.some((i) => i.id === item);
  switch (id) {
    case "status":
      if (!readiness.armed) return "caution";
      return items.length > 0 ? "neutral" : null;
    case "recording":
      return readiness.armed ? null : "caution";
    case "destination":
      return has("storage") ? "caution" : null;
    case "provider":
      return has("provider") ? "neutral" : null;
    case "background":
    case "summarization":
      return null;
    case "types":
      return null;
    case "recognition":
      return has("models") ? "neutral" : null;
    case "about":
      return null;
  }
}

const badgeClass: Record<Tone, string> = {
  positive: "bg-positive",
  caution: "bg-caution",
  negative: "bg-negative",
  neutral: "bg-label-tertiary",
};

/// The pane that a new Settings window shows first: the `pane` query of its
/// URL (KTD10), or General.
export function initialPane(search: string): PaneId {
  const asked = new URLSearchParams(search).get("pane");
  return paneOrder.find((id) => id === asked) ?? "status";
}

// Mount an editor on its first visit. Hiding it runs its save cleanup but
// keeps its drafts and save queue for the next visit.
function PromptPane({ active, children }: { active: boolean; children: ReactNode }) {
  const [visited, setVisited] = useState(active);
  useEffect(() => {
    if (active) setVisited(true);
  }, [active]);
  if (!active && !visited) return null;
  return <Activity mode={active ? "visible" : "hidden"}>{children}</Activity>;
}

export function SettingsWindow() {
  const [pane, setPane] = useState<PaneId>(() => initialPane(window.location.search));
  const { settings, readiness, models, error, refresh } = useAppSettings();
  const defaults = useRecognitionDefaultsSave(refresh);
  const [live, setLive] = useState<Record<string, DownloadUpdate>>({});
  const nav = useRef<HTMLDivElement>(null);
  const main = useRef<HTMLElement>(null);

  useEffect(() => {
    const unlisten = events.modelDownloadEvent.listen(({ payload }) => {
      setLive((l) => ({ ...l, [payload.model_id]: payload.update }));
    });
    return () => {
      void unlisten.then((f) => f());
    };
  }, []);

  const onSettings = useCallback(
    () => {
      // Another pane can save before this command returns. Read current settings.
      void refresh();
    },
    [refresh],
  );

  // A new pane, and a page that opens in a pane, start at their top.
  const toTop = useCallback(() => main.current?.scrollTo({ top: 0 }), []);
  const show = useCallback(
    (id: PaneId) => {
      setPane(id);
      toTop();
    },
    [toTop],
  );

  // A link in another window asks this open window for a pane (KTD10).
  useEffect(() => {
    const unlisten = events.settingsPaneRequested.listen(({ payload }) => show(payload.pane));
    return () => {
      void unlisten.then((f) => f());
    };
  }, [show]);

  const actions: Actions = {
    cancel: () => void commands.cancelModelDownloads(),
    refresh,
  };

  // The up and down arrows move through the panes, as in a sidebar.
  const onNavKey = (e: KeyboardEvent) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const at = paneOrder.indexOf(pane);
    const next = paneOrder[Math.min(paneOrder.length - 1, Math.max(0, at + (e.key === "ArrowDown" ? 1 : -1)))];
    show(next);
    requestAnimationFrame(() => nav.current?.querySelector<HTMLElement>(`[data-pane="${next}"]`)?.focus());
  };

  if (!settings || !readiness) {
    return <div className="h-screen bg-pane pt-3">{error && <ErrorText>{error}</ErrorText>}</div>;
  }

  const tab = (p: PaneEntry, nested = false) => {
    const tone = paneTone(p.id, readiness, settings);
    const selected = pane === p.id;
    return (
      <button
        key={p.id}
        type="button"
        role="tab"
        data-pane={p.id}
        aria-selected={selected}
        tabIndex={selected ? 0 : -1}
        onClick={() => show(p.id)}
        className={`mb-px flex w-full items-center gap-2.5 rounded-[7px] py-[5px] pr-2 text-left ${nested ? "pl-7" : "pl-2"} ${
          selected ? "bg-sidebar-selected font-medium text-label" : "text-label hover:bg-row-hover"
        } outline-offset-0 focus-visible:outline-2 focus-visible:outline-accent`}
      >
        <span className={selected ? "text-accent" : "text-label-secondary"}>{p.icon}</span>
        <span className="settings-tab-label min-w-0 flex-1 truncate">{p.label}</span>
        {tone && <span aria-hidden className={`size-[7px] shrink-0 rounded-full ${badgeClass[tone]}`} />}
        {tone && <span className="sr-only">needs attention</span>}
      </button>
    );
  };

  return (
    <div className="flex h-screen bg-pane">
      <div className="settings-navigation flex min-h-0 w-[30%] max-w-[13.5rem] min-w-0 shrink-0 flex-col border-r border-separator bg-sidebar select-none">
        <div className="settings-brand flex shrink-0 flex-wrap items-center gap-2 px-4 pt-4 pb-3">
          <AppIcon className="size-7 shrink-0" />
          <span className="min-w-0 [overflow-wrap:anywhere] text-[0.95rem] font-semibold tracking-[-0.01em]">Longhand</span>
        </div>
        <div
          ref={nav}
          role="tablist"
          aria-label="Settings"
          aria-orientation="vertical"
          onKeyDown={onNavKey}
          className="min-h-0 flex-1 overflow-y-auto px-2.5 pb-3"
        >
          {sections.map((section) => (
            <div key={section.label} role="presentation" className="pt-2">
              <div
                role="presentation"
                className="px-2 pt-1.5 pb-1 text-[0.7rem] font-semibold tracking-[0.07em] text-label-tertiary uppercase"
              >
                {section.label}
              </div>
              {section.entries.map((entry) =>
                "group" in entry ? (
                  <div key={entry.group} role="group" aria-label={entry.group}>
                    {/* The three tabs are the controls for the keyboard and
                        for assistive technology. */}
                    <button
                      type="button"
                      aria-hidden
                      tabIndex={-1}
                      onClick={() => show(entry.panes[0].id)}
                      className="mb-px flex w-full items-center gap-2.5 rounded-[7px] px-2 py-[5px] text-left text-label hover:bg-row-hover"
                    >
                      <span className="text-label-secondary">{entry.icon}</span>
                      <span className="settings-tab-label min-w-0 flex-1 truncate">{entry.group}</span>
                    </button>
                    {entry.panes.map((p) => tab(p, true))}
                  </div>
                ) : (
                  tab(entry)
                ),
              )}
            </div>
          ))}
        </div>
      </div>

      <main ref={main} role="tabpanel" className="min-h-0 min-w-0 flex-1 overflow-y-auto">
        {error && (
          <div className="pt-3">
            <ErrorText>{error}</ErrorText>
          </div>
        )}
        <div>
          {pane === "status" && <StatusPane readiness={readiness} settings={settings} onSettings={onSettings} onRefresh={refresh} onNavigate={show} />}
          {pane === "recording" && <RecordingPane settings={settings} onSettings={onSettings} readiness={readiness} onRefresh={refresh} />}
          {pane === "destination" && (
            <DestinationPicker settings={settings} status={readiness.destination} onSettings={onSettings} />
          )}
          {pane === "types" && <TypesAndTags livePrompt={settings.default_live_prompt_id} liveDefault={settings.live_summary} readOnly={readOnlyReason(settings)} onPage={toTop} />}
          {pane === "provider" && <ProviderForm settings={settings} onSettings={onSettings} />}
          <PromptPane active={pane === "background"}>
            <Pane title="Background">
              <Background settings={settings} onSettings={onSettings} />
            </Pane>
          </PromptPane>
          <PromptPane active={pane === "summarization"}>
            <Prompts
              onSettings={onSettings}
              readOnly={filesReadOnlyReason(settings)}
              settingsReadOnly={readOnlyReason(settings)}
              onPage={toTop}
            />
          </PromptPane>
          {pane === "recognition" && (
            <Models models={models} live={live} actions={actions} settings={settings} defaults={defaults} />
          )}
          {pane === "about" && <About models={models} />}
        </div>
      </main>
    </div>
  );
}
