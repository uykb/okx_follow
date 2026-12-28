import { RotateCcw, Trash2 } from "lucide-react";
import { BottomSheet } from "@/components/BottomSheet";
import { formatGMT8ShortDate } from "@/lib/date";
import { DeadOutboxJob } from "@/types";

interface DeadJobsSheetProps {
  open: boolean;
  onClose: () => void;
  deadJobs?: DeadOutboxJob[];
  fallbackCount?: number;
  loading: boolean;
  busy: boolean;
  onRetry: (id: number) => void;
  onDismiss: (id: number) => void;
}

export function DeadJobsSheet({
  open,
  onClose,
  deadJobs,
  fallbackCount,
  loading,
  busy,
  onRetry,
  onDismiss,
}: DeadJobsSheetProps) {
  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title={`死信队列 (${deadJobs?.length ?? fallbackCount ?? 0})`}
      maxWidthClass="sm:max-w-lg"
    >
      {loading ? (
        <div className="py-6 text-center text-xs text-gray-400">加载中...</div>
      ) : !deadJobs || deadJobs.length === 0 ? (
        <div className="py-6 text-center text-xs text-gray-400">暂无死信任务</div>
      ) : (
        <div className="space-y-3">
          {deadJobs.map((job) => (
            <div
              key={job.id}
              className="rounded-xl border border-surface-border bg-surface-subtle p-3 space-y-2 text-xs"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-1.5 flex-wrap">
                  <span className="font-mono font-bold text-gray-500 dark:text-gray-400">
                    #{job.id}
                  </span>
                  <span className="px-1.5 py-0.5 rounded bg-surface border border-surface-border font-mono font-semibold text-gray-800 dark:text-gray-200">
                    {job.job_type}
                  </span>
                  <span className="font-mono text-[11px] text-gray-400">
                    {job.attempts}/{job.max_attempts}
                  </span>
                </div>
                <span className="font-mono text-[10px] text-gray-400">
                  {formatGMT8ShortDate(job.updated_at)}
                </span>
              </div>
              {job.last_error && (
                <p className="font-mono text-[11px] text-[#e11d48] dark:text-[#f6465d] break-all leading-relaxed bg-[#fef1f2] dark:bg-[#f6465d]/10 border border-[#fed4d8] dark:border-[#f6465d]/25 rounded-lg p-2">
                  {job.last_error}
                </p>
              )}
              <div className="flex items-center justify-end gap-2 pt-1">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onDismiss(job.id)}
                  className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-gray-700 dark:text-gray-200 font-semibold disabled:opacity-50"
                >
                  <Trash2 className="w-3.5 h-3.5" />
                  <span>忽略</span>
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onRetry(job.id)}
                  className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black font-semibold disabled:opacity-50"
                >
                  <RotateCcw className="w-3.5 h-3.5" />
                  <span>重试</span>
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
    </BottomSheet>
  );
}
