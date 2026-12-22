// The button over the end of a view that the reader scrolled away from. It
// has no layout height: it floats over the text at the bottom of the view.

function DownArrow() {
  return (
    <svg aria-hidden viewBox="0 0 12 12" className="size-[11px]">
      <path d="M6 1.5v8.5M2 6.5L6 10.5l4-4" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/// `className` sets the distance from the bottom, such as `bottom-4`.
export function ScrollToBottom({ className, onClick }: { className: string; onClick: () => void }) {
  return (
    <div className={`pointer-events-none sticky flex h-0 items-end justify-center ${className}`}>
      <button
        type="button"
        onClick={onClick}
        className="pointer-events-auto flex items-center gap-1.5 rounded-full bg-group px-3 py-1 text-[0.85rem] text-label shadow-[0_0_0_0.5px_var(--separator),0_2px_8px_rgb(0_0_0/0.12)] hover:bg-[linear-gradient(var(--row-hover),var(--row-hover))] active:bg-[linear-gradient(var(--fill-pressed),var(--fill-pressed))] outline-offset-1 focus-visible:outline-2 focus-visible:outline-accent dark:shadow-[0_0_0_0.5px_var(--separator),0_2px_8px_rgb(0_0_0/0.4)]"
      >
        <DownArrow />
        Scroll to bottom
      </button>
    </div>
  );
}
