import { ChevronDown, Smartphone, Trash2 } from "lucide-react";
import { formatGMT8DateTime } from "@/lib/date";
import { AuthSessionItem } from "@/types";

interface SessionsSectionProps {
  open: boolean;
  onToggle: () => void;
  sessions: AuthSessionItem[];
  loading: boolean;
  otherSessionsCount: number;
  revokePending: boolean;
  onRevoke: (id: number) => void;
  onConfirmLogoutOthers: () => void;
}

export function SessionsSection({
  open,
  onToggle,
  sessions,
  loading,
  otherSessionsCount,
  revokePending,
  onRevoke,
  onConfirmLogoutOthers,
}: SessionsSectionProps) {
  return (
    <section className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        className="w-full min-h-[52px] px-4 py-3 flex items-center justify-between gap-2.5 text-left hover:bg-surface-hover/50 active:bg-surface-hover transition-colors"
      >
        <div className="flex items-center gap-2.5 min-w-0">
          <span className="text-gray-700 dark:text-gray-300 shrink-0">
            <Smartphone className="w-4 h-4" />
          </span>
          <h2 className="text-sm font-bold text-gray-900 dark:text-white truncate">已登录设备</h2>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          <span className="text-[10px] font-mono text-gray-400">{sessions.length} 台</span>
          <ChevronDown
            className={`w-4 h-4 text-gray-400 transition-transform duration-200 ${
              open ? "rotate-180" : ""
            }`}
          />
        </div>
      </button>

      {open && (
        <div className="px-4 pb-4 pt-3.5 border-t border-surface-border space-y-3.5">
          {otherSessionsCount > 0 && (
            <div className="flex justify-end">
              <button
                type="button"
                onClick={onConfirmLogoutOthers}
                className="text-xs font-semibold text-[#e11d48] dark:text-[#f6465d] hover:underline"
              >
                下线其他设备
              </button>
            </div>
          )}

          {loading ? (
            <div className="text-xs text-gray-400 py-3">加载设备列表中...</div>
          ) : sessions.length === 0 ? (
            <div className="text-xs text-gray-400 py-3">暂无会话记录</div>
          ) : (
            <div className="divide-y divide-surface-border">
              {sessions.map((s) => (
                <div key={s.id} className="py-2.5 flex items-center justify-between gap-3">
                  <div className="min-w-0 space-y-0.5">
                    <div className="flex items-center gap-1.5 flex-wrap">
                      <span className="text-xs font-bold text-gray-900 dark:text-white truncate">
                        {s.device_name || s.platform || "未知设备"}
                      </span>
                      {s.is_current && (
                        <span className="px-1.5 py-0.5 rounded bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] text-[10px] font-bold">
                          当前设备
                        </span>
                      )}
                      {s.platform && (
                        <span className="px-1.5 py-0.5 rounded bg-surface-subtle border border-surface-border text-[10px] font-mono text-gray-500 dark:text-gray-400">
                          {s.platform}
                          {s.app_version ? ` v${s.app_version}` : ""}
                        </span>
                      )}
                    </div>
                    <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
                      {s.ip_addr || "-"} · {formatGMT8DateTime(s.last_seen_at || s.created_at)}
                    </div>
                  </div>
                  {!s.is_current && (
                    <button
                      type="button"
                      disabled={revokePending}
                      onClick={() => onRevoke(s.id)}
                      className="p-1.5 rounded-lg text-gray-400 hover:text-[#e11d48] dark:hover:text-[#f6465d] hover:bg-red-50 dark:hover:bg-[#f6465d]/12 transition-colors shrink-0"
                      title="下线该设备"
                      aria-label="下线该设备"
                    >
                      <Trash2 className="w-4 h-4" />
                    </button>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </section>
  );
}
