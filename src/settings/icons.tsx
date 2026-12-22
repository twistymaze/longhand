// Small line icons in the style of SF Symbols, for Home and the Settings
// sidebar. Each icon draws on a 16-unit grid with the current text colour.

import type { ReactNode } from "react";
import "./branding.css";

function Icon({ children, className = "size-4" }: { children: ReactNode; className?: string }) {
  return (
    <svg
      aria-hidden
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.3}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={`shrink-0 ${className}`}
    >
      {children}
    </svg>
  );
}

type IconProps = { className?: string };

/// The transparent in-app emblem, from the same mark as the desktop icons.
export function AppIcon({ className = "size-7" }: IconProps) {
  return <span aria-hidden className={`app-brand shrink-0 ${className}`}>
    <span className="app-brand-frame" />
    <span className="app-brand-mark" />
  </span>;
}

export const PlusIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M8 3.5v9M3.5 8h9" strokeWidth={1.6} />
  </Icon>
);

/// A page with lines of text: one note.
export const NoteIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M4.5 1.75h4.75l2.75 2.75v8.25a1.5 1.5 0 0 1-1.5 1.5h-6a1.5 1.5 0 0 1-1.5-1.5v-9.5a1.5 1.5 0 0 1 1.5-1.5Z" />
    <path d="M9 1.9v2.85h2.85M5.5 8h5M5.5 10.5h3.5" />
  </Icon>
);

/// Four bars of different heights: sound.
export const WaveformIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M3 6.5v3M6 4v8M9 2.5v11M12 5.5v5" strokeWidth={1.6} />
  </Icon>
);

export const ChevronIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="m6 3.5 4.5 4.5L6 12.5" strokeWidth={1.5} />
  </Icon>
);

export const MoreIcon = ({ className }: IconProps) => (
  <svg aria-hidden viewBox="0 0 16 16" className={`shrink-0 ${className ?? "size-4"}`}>
    <circle cx="3.5" cy="8" r="1.25" fill="currentColor" />
    <circle cx="8" cy="8" r="1.25" fill="currentColor" />
    <circle cx="12.5" cy="8" r="1.25" fill="currentColor" />
  </svg>
);

export const CautionIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M7.13 2.5a1 1 0 0 1 1.74 0l5.4 9.5a1 1 0 0 1-.87 1.5H2.6a1 1 0 0 1-.87-1.5Z" />
    <path d="M8 6.25v3M8 11.25v.01" strokeWidth={1.5} />
  </Icon>
);

/// Sliders: general settings.
export const SlidersIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M2.5 4.5h6M11.5 4.5h2M2.5 11.5h2M7.5 11.5h6" />
    <circle cx="10" cy="4.5" r="1.5" />
    <circle cx="6" cy="11.5" r="1.5" />
  </Icon>
);

/// A gear with eight teeth: Settings.
export const GearIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M12.95 6.77L14.51 6.92L14.51 9.08L12.95 9.23L12.37 10.63L13.37 11.84L11.84 13.37L10.63 12.37L9.23 12.95L9.08 14.51L6.92 14.51L6.77 12.95L5.37 12.37L4.16 13.37L2.63 11.84L3.63 10.63L3.05 9.23L1.49 9.08L1.49 6.92L3.05 6.77L3.63 5.37L2.63 4.16L4.16 2.63L5.37 3.63L6.77 3.05L6.92 1.49L9.08 1.49L9.23 3.05L10.63 3.63L11.84 2.63L13.37 4.16L12.37 5.37Z" />
    <circle cx="8" cy="8" r="2" />
  </Icon>
);

/// A microphone on a stand: the Recording pane.
export const MicrophoneIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <rect x="5.75" y="1.75" width="4.5" height="8" rx="2.25" />
    <path d="M3.5 7.75a4.5 4.5 0 0 0 9 0M8 12.25v2M5.75 14.25h4.5" />
  </Icon>
);

export const FolderIcon =({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M1.75 4.25a1.5 1.5 0 0 1 1.5-1.5h2.8l1.5 1.5h5.2a1.5 1.5 0 0 1 1.5 1.5v5.75a1.5 1.5 0 0 1-1.5 1.5h-9.5a1.5 1.5 0 0 1-1.5-1.5Z" />
    <path d="M1.75 6.5h12.5" />
  </Icon>
);

/// A sparkle: summaries that a model writes.
export const SparkleIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M7 1.75c.4 2.9 1.6 4.1 4.5 4.5-2.9.4-4.1 1.6-4.5 4.5-.4-2.9-1.6-4.1-4.5-4.5 2.9-.4 4.1-1.6 4.5-4.5Z" />
    <path d="M12.25 9.75c.2 1.35.65 1.8 2 2-1.35.2-1.8.65-2 2-.2-1.35-.65-1.8-2-2 1.35-.2 1.8-.65 2-2Z" />
  </Icon>
);

/// A speech bubble with lines: transcription.
export const TranscriptIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M3.25 2.25h9.5a1.5 1.5 0 0 1 1.5 1.5v6a1.5 1.5 0 0 1-1.5 1.5H8l-3 2.5v-2.5H3.25a1.5 1.5 0 0 1-1.5-1.5v-6a1.5 1.5 0 0 1 1.5-1.5Z" />
    <path d="M4.75 5.5h6.5M4.75 8h4" />
  </Icon>
);

/// A tag with a hole: the Types and Tags pane.
export const TagIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M2 3.25v3.6a1.5 1.5 0 0 0 .44 1.06l5.4 5.4a1.25 1.25 0 0 0 1.77 0l3.6-3.6a1.25 1.25 0 0 0 0-1.77l-5.4-5.4A1.5 1.5 0 0 0 6.75 2h-3.5A1.25 1.25 0 0 0 2 3.25Z" />
    <circle cx="5.25" cy="5.25" r="1" />
  </Icon>
);

/// A check mark: the selected item in a list.
export const CheckIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="m3.25 8.5 3 3 6.5-7" strokeWidth={1.8} />
  </Icon>
);

/// A circle with an "i": the About pane.
export const InfoIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <circle cx="8" cy="8" r="6" />
    <path d="M8 7.25v3.75" strokeWidth={1.5} />
    <path d="M8 5v.01" strokeWidth={1.8} />
  </Icon>
);

/// An arrow up and to the right: the link opens outside the app.
export const ExternalIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M5.5 10.5 10.5 5.5M6.5 5.5h4v4" strokeWidth={1.5} />
  </Icon>
);

/// A chip with pins: the AI Provider pane, for the model that writes the
/// summaries.
export const ChipIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <rect x="4" y="4" width="8" height="8" rx="1.5" />
    <rect x="6.5" y="6.5" width="3" height="3" rx="0.5" />
    <path d="M6.25 1.75V4M9.75 1.75V4M6.25 12v2.25M9.75 12v2.25M1.75 6.25H4M1.75 9.75H4M12 6.25h2.25M12 9.75h2.25" />
  </Icon>
);

/// A page of text with a folded corner: the prompts.
export const PromptsIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M9.5 1.75H4.25a1.5 1.5 0 0 0-1.5 1.5v9.5a1.5 1.5 0 0 0 1.5 1.5h7.5a1.5 1.5 0 0 0 1.5-1.5V5.5Z" />
    <path d="M9.5 1.75V5.5h3.75M5.5 8.5h5M5.5 11h3" />
  </Icon>
);

/// A person: the Background, which is about the user.
export const PersonIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <circle cx="8" cy="5.25" r="2.75" />
    <path d="M2.75 13.75a5.25 5.25 0 0 1 10.5 0" />
  </Icon>
);

/// A list with an indented level: the live outline.
export const OutlineIcon = ({ className }: IconProps) => (
  <Icon className={className}>
    <path d="M2.25 3.5h.01M5 3.5h8.75M4.75 8h.01M7.5 8h6.25M4.75 12.5h.01M7.5 12.5h6.25" strokeWidth={1.5} />
  </Icon>
);
