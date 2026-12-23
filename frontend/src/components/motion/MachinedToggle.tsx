interface MachinedToggleProps {
  checked: boolean;
  onChange: () => void;
  disabled?: boolean;
  title?: string;
  ariaLabel: string;
  tone?: "emerald" | "amber";
  size?: "sm" | "md";
}

export function MachinedToggle({
  checked,
  onChange,
  disabled = false,
  title,
  ariaLabel,
  tone = "emerald",
  size = "sm",
}: MachinedToggleProps) {
  const isSm = size === "sm";
  const trackSize = isSm ? "w-10 h-[22px]" : "w-12 h-[26px]";
  const thumbSize = isSm ? "w-4 h-4" : "w-5 h-5";
  const translateChecked = isSm ? "translate-x-[18px]" : "translate-x-[22px]";

  const trackTone = checked
    ? tone === "amber"
      ? "bg-amber-500/20 border-amber-400/60 dark:bg-amber-500/25 dark:border-amber-400/50"
      : "bg-[#00c076]/20 border-[#00c076]/60 dark:bg-[#00c076]/25 dark:border-[#00c076]/50"
    : "bg-gray-200/80 border-gray-300 dark:bg-[#0b0f17] dark:border-white/15";

  const ledTone = checked
    ? tone === "amber"
      ? "bg-amber-400 shadow-[0_0_6px_#fbbf24]"
      : "bg-[#00c076] shadow-[0_0_6px_#00c076]"
    : "bg-gray-400/70 dark:bg-gray-500";

  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      title={title}
      disabled={disabled}
      onClick={onChange}
      className={`relative inline-flex items-center shrink-0 rounded-full p-0.5 border transition-colors duration-200 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed shadow-[inset_0_1px_3px_rgba(0,0,0,0.22)] dark:shadow-[inset_0_1px_4px_rgba(0,0,0,0.65)] focus:outline-none focus-visible:ring-2 focus-visible:ring-black/30 dark:focus-visible:ring-white/30 ${trackSize} ${trackTone}`}
    >
      <span
        className={`motion-toggle-thumb rounded-full bg-white dark:bg-[#e5e7eb] shadow-[0_1px_3px_rgba(0,0,0,0.3)] ring-1 ring-black/5 flex items-center justify-center ${thumbSize} ${
          checked ? translateChecked : "translate-x-0"
        }`}
      >
        <span className={`w-1.5 h-1.5 rounded-full transition-colors duration-200 ${ledTone}`} />
      </span>
    </button>
  );
}
