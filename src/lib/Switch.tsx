// An on/off switch after the macOS switch. The knob moves to its new side
// with no overshoot, and without motion when the user asks for reduced
// motion.
export function Switch({
  label,
  checked,
  disabled,
  disabledReason,
  onChange,
}: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  disabledReason?: string;
  onChange: (next: boolean) => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-label={label}
      aria-checked={checked}
      disabled={disabled || !!disabledReason}
      title={disabledReason}
      aria-description={disabledReason}
      onClick={() => onChange(!checked)}
      className={`relative h-[18px] w-[32px] shrink-0 rounded-full transition-colors duration-150 select-none ${
        checked ? "bg-accent" : "bg-fill-pressed"
      } outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-40`}
    >
      <span
        aria-hidden
        className={`absolute top-[2px] left-[2px] size-[14px] rounded-full bg-white shadow-[0_0.5px_1.5px_rgb(0_0_0/0.3)] transition-transform duration-150 ease-[cubic-bezier(0.23,1,0.32,1)] motion-reduce:transition-none ${
          checked ? "translate-x-[14px]" : ""
        }`}
      />
    </button>
  );
}
