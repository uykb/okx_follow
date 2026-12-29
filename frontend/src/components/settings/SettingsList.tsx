import { ChevronRight } from "lucide-react";
import { MachinedToggle } from "@/components/motion/MachinedToggle";

export function SettingsGroup({
  title,
  children,
}: {
  title?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="space-y-1.5">
      {title && (
        <div className="px-1.5 text-[11px] font-semibold tracking-wide text-gray-400 dark:text-gray-500">
          {title}
        </div>
      )}
      <div className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden divide-y divide-surface-border">
        {children}
      </div>
    </div>
  );
}

export function SettingsRow({
  icon,
  title,
  subtitle,
  badge,
  onClick,
}: {
  icon: React.ReactNode;
  title: string;
  subtitle?: string;
  badge?: React.ReactNode;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="w-full min-h-[52px] px-3.5 py-2.5 flex items-center justify-between gap-3 text-left hover:bg-surface-hover/50 active:bg-surface-hover transition-colors"
    >
      <div className="flex items-center gap-3 min-w-0">
        <span className="w-8 h-8 rounded-xl bg-surface-subtle border border-surface-border text-gray-700 dark:text-gray-200 flex items-center justify-center shrink-0">
          {icon}
        </span>
        <div className="min-w-0">
          <div className="text-sm font-semibold text-gray-900 dark:text-white truncate leading-snug">
            {title}
          </div>
          {subtitle && (
            <div className="text-[11px] text-gray-400 dark:text-gray-500 truncate leading-tight mt-0.5">
              {subtitle}
            </div>
          )}
        </div>
      </div>
      <div className="flex items-center gap-2 shrink-0">
        {badge}
        <ChevronRight className="w-4 h-4 text-gray-400" />
      </div>
    </button>
  );
}

export function SettingsToggleRow({
  icon,
  title,
  subtitle,
  checked,
  disabled = false,
  onChange,
  ariaLabel,
}: {
  icon: React.ReactNode;
  title: string;
  subtitle?: string;
  checked: boolean;
  disabled?: boolean;
  onChange: () => void;
  ariaLabel: string;
}) {
  return (
    <div className="w-full min-h-[54px] px-3.5 py-2.5 flex items-center justify-between gap-3">
      <div className="flex items-center gap-3 min-w-0">
        <span className="w-8 h-8 rounded-xl bg-surface-subtle border border-surface-border text-gray-700 dark:text-gray-200 flex items-center justify-center shrink-0">
          {icon}
        </span>
        <div className="min-w-0">
          <div className="text-sm font-semibold text-gray-900 dark:text-white truncate leading-snug">
            {title}
          </div>
          {subtitle && (
            <div className="text-[11px] text-gray-400 dark:text-gray-500 truncate leading-tight mt-0.5">
              {subtitle}
            </div>
          )}
        </div>
      </div>
      <div className="shrink-0">
        <MachinedToggle
          size="sm"
          checked={checked}
          disabled={disabled}
          onChange={onChange}
          ariaLabel={ariaLabel}
        />
      </div>
    </div>
  );
}

export function SettingsSplitRow({
  children,
}: {
  children: React.ReactNode;
}) {
  return <div className="grid grid-cols-2">{children}</div>;
}

export function SettingsIconToggleItem({
  icon,
  title,
  subtitle,
  checked,
  disabled = false,
  onChange,
  ariaLabel,
}: {
  icon: React.ReactNode;
  title: string;
  subtitle?: string;
  checked: boolean;
  disabled?: boolean;
  onChange: () => void;
  ariaLabel: string;
}) {
  const isActive = checked && !disabled;

  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      disabled={disabled}
      onClick={onChange}
      className="w-full min-h-[52px] px-3 sm:px-3.5 py-2.5 flex items-center gap-2.5 sm:gap-3 text-left hover:bg-surface-hover/50 active:bg-surface-hover transition-colors disabled:opacity-60 disabled:cursor-not-allowed disabled:hover:bg-transparent focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-black/20 dark:focus-visible:ring-white/25"
    >
      <span
        className={`w-8 h-8 rounded-xl border flex items-center justify-center shrink-0 transition-colors ${
          isActive
            ? "bg-[#eafaf3] border-[#a3e9cb] text-[#008a52] dark:bg-[#00c076]/15 dark:border-[#00c076]/30 dark:text-[#00c076]"
            : "bg-surface-subtle border-surface-border text-gray-400 dark:text-gray-500"
        }`}
      >
        {icon}
      </span>
      <div className="min-w-0 flex-1">
        <div className="text-[13px] sm:text-sm font-semibold text-gray-900 dark:text-white truncate leading-snug">
          {title}
        </div>
        {subtitle && (
          <div className="text-[10px] sm:text-[11px] text-gray-400 dark:text-gray-500 truncate leading-tight mt-0.5">
            {subtitle}
          </div>
        )}
      </div>
    </button>
  );
}
