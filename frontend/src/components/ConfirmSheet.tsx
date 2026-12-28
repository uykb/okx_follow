import { useEffect, useState } from "react";
import { AlertCircle, AlertTriangle } from "lucide-react";
import { BottomSheet } from "@/components/BottomSheet";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";

export interface ConfirmSheetAction {
  label: string;
  meta?: string;
  danger?: boolean;
  disabled?: boolean;
  onClick: () => void;
}

interface ConfirmSheetProps {
  open: boolean;
  onClose: () => void;
  title: string;
  subtitle?: string;
  description?: React.ReactNode;
  icon?: React.ReactNode;
  danger?: boolean;
  requireCheckbox?: string;
  useSlideToConfirm?: boolean;
  slideLabel?: string;
  slideConfirmedLabel?: string;
  resetKey?: string | number;
  confirmLabel?: string;
  cancelLabel?: string;
  pendingLabel?: string;
  isPending?: boolean;
  error?: string | null;
  onConfirm?: () => void;
  actions?: ConfirmSheetAction[];
  maxWidthClass?: string;
}

export function ConfirmSheet({
  open,
  onClose,
  title,
  subtitle,
  description,
  icon,
  danger = false,
  requireCheckbox,
  useSlideToConfirm = false,
  slideLabel = "向右滑动确认执行",
  slideConfirmedLabel = "正在执行...",
  resetKey,
  confirmLabel = "确认",
  cancelLabel = "取消",
  pendingLabel = "执行中...",
  isPending = false,
  error,
  onConfirm,
  actions,
  maxWidthClass = "sm:max-w-md",
}: ConfirmSheetProps) {
  const [checked, setChecked] = useState(false);

  useEffect(() => {
    setChecked(false);
  }, [open, resetKey]);

  const blockedByCheckbox = Boolean(requireCheckbox) && !checked;

  return (
    <BottomSheet
      open={open}
      onClose={() => {
        if (!isPending) onClose();
      }}
      title={title}
      subtitle={subtitle}
      disabled={isPending}
      maxWidthClass={maxWidthClass}
    >
      {actions && actions.length > 0 ? (
        <div className="space-y-2.5 pt-1">
          {actions.map((act) => (
            <button
              key={act.label}
              type="button"
              disabled={isPending || act.disabled}
              onClick={act.onClick}
              className={`w-full py-2.5 px-4 rounded-xl text-xs font-bold flex items-center justify-between transition-colors disabled:opacity-40 ${
                act.danger
                  ? "bg-[#e11d48] hover:bg-[#be123c] text-white"
                  : "border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-900 dark:text-white"
              }`}
            >
              <span>{act.label}</span>
              {act.meta && (
                <span
                  className={`font-mono ${
                    act.danger ? "text-white/85" : "text-gray-500 dark:text-gray-400"
                  }`}
                >
                  {act.meta}
                </span>
              )}
            </button>
          ))}
          <button
            type="button"
            disabled={isPending}
            onClick={onClose}
            className="w-full py-2.5 rounded-xl bg-surface-hover text-gray-600 dark:text-gray-300 text-xs font-semibold transition-colors disabled:opacity-40"
          >
            {cancelLabel}
          </button>
        </div>
      ) : (
        <div className="space-y-4">
          {description && (
            <div className="flex items-start gap-3.5">
              <div
                className={`w-10 h-10 rounded-full flex items-center justify-center shrink-0 ${
                  danger
                    ? "bg-[#fef1f2] text-[#f6465d] dark:bg-[#f6465d]/15"
                    : "bg-amber-50 text-amber-500 dark:bg-amber-500/15"
                }`}
              >
                {icon ?? <AlertTriangle className="w-5 h-5" />}
              </div>
              <div className="text-xs leading-relaxed text-gray-600 dark:text-gray-300 pt-1 break-words min-w-0">
                {description}
              </div>
            </div>
          )}

          {requireCheckbox && (
            <label className="flex items-start gap-2 rounded-lg border border-[#fed4d8] bg-[#fef1f2] dark:bg-[#f6465d]/10 dark:border-[#f6465d]/30 p-3 text-xs text-[#e11d48] dark:text-[#f6465d] cursor-pointer">
              <input
                type="checkbox"
                checked={checked}
                onChange={(e) => setChecked(e.target.checked)}
                className="mt-0.5 rounded border-[#f6465d]"
              />
              <span className="font-medium select-none">{requireCheckbox}</span>
            </label>
          )}

          {error && (
            <div className="p-2.5 bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-lg text-[#e11d48] dark:text-[#f6465d] text-xs flex items-center gap-2">
              <AlertCircle className="w-4 h-4 shrink-0" />
              <span>{error}</span>
            </div>
          )}

          {useSlideToConfirm ? (
            <div className="space-y-2.5 pt-1">
              <SlideToConfirm
                danger={danger}
                label={slideLabel}
                confirmedLabel={slideConfirmedLabel}
                disabled={isPending || blockedByCheckbox}
                isPending={isPending}
                resetKey={resetKey ?? (open ? "open" : "closed")}
                onConfirm={() => onConfirm?.()}
              />
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={isPending}
                  onClick={onClose}
                  className="px-3.5 py-1.5 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
                >
                  {cancelLabel}
                </button>
              </div>
            </div>
          ) : (
            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                type="button"
                disabled={isPending}
                onClick={onClose}
                className="px-4 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 transition-colors disabled:opacity-50"
              >
                {cancelLabel}
              </button>
              <button
                type="button"
                disabled={isPending || blockedByCheckbox}
                onClick={() => onConfirm?.()}
                className={`px-4 py-2 rounded-xl text-xs font-bold text-white transition-colors disabled:opacity-50 ${
                  danger
                    ? "bg-[#e11d48] hover:bg-[#be123c] dark:bg-[#f6465d] dark:hover:bg-[#e11d48]"
                    : "bg-black hover:bg-neutral-800 dark:bg-white dark:text-black dark:hover:bg-gray-200"
                }`}
              >
                {isPending ? pendingLabel : confirmLabel}
              </button>
            </div>
          )}
        </div>
      )}
    </BottomSheet>
  );
}
