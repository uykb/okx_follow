import { useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { Trash2 } from "lucide-react";
import { api } from "@/lib/api";
import { formatGMT8DateTime } from "@/lib/date";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";

interface SessionsSheetProps {
  open: boolean;
  onClose: () => void;
}

export function SessionsSheet({ open, onClose }: SessionsSheetProps) {
  const [confirmLogoutOthers, setConfirmLogoutOthers] = useState(false);

  const {
    data: sessionsData,
    isLoading,
    refetch,
  } = useQuery({
    queryKey: ["authSessions"],
    queryFn: api.getAuthSessions,
    enabled: open,
    retry: false,
  });

  const revokeSessionMutation = useMutation({
    mutationFn: (id: number) => api.revokeAuthSession(id),
    onSuccess: async () => {
      emitIsland({ message: "已下线该设备", tone: "success" });
      await refetch();
    },
    onError: (err: Error) => {
      emitIsland({ message: `操作失败: ${err.message}`, tone: "error" });
    },
  });

  const logoutOthersMutation = useMutation({
    mutationFn: () => api.logoutAllSessions(false),
    onSuccess: async (res) => {
      setConfirmLogoutOthers(false);
      emitIsland({
        message: `已下线其他 ${res.revoked_count} 台设备`,
        tone: "success",
      });
      await refetch();
    },
    onError: (err: Error) => {
      setConfirmLogoutOthers(false);
      emitIsland({ message: `操作失败: ${err.message}`, tone: "error" });
    },
  });

  const sessions = sessionsData?.items || [];
  const otherSessionsCount = sessions.filter((s) => !s.is_current).length;

  return (
    <BottomSheet
      open={open}
      onClose={() => {
        setConfirmLogoutOthers(false);
        onClose();
      }}
      title="已登录设备"
      subtitle={`共 ${sessions.length} 台活跃会话`}
      disabled={logoutOthersMutation.isPending}
    >
      <div className="space-y-3">
        {otherSessionsCount > 0 &&
          (confirmLogoutOthers ? (
            <div className="rounded-xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 px-3 py-2.5 flex items-center justify-between gap-2 text-xs">
              <span className="text-[#e11d48] dark:text-[#f6465d] font-semibold">
                撤销其余 {otherSessionsCount} 台设备？
              </span>
              <div className="flex items-center gap-1.5 shrink-0">
                <button
                  type="button"
                  disabled={logoutOthersMutation.isPending}
                  onClick={() => setConfirmLogoutOthers(false)}
                  className="px-2.5 py-1 rounded-lg border border-surface-border bg-surface text-gray-700 dark:text-gray-200 font-semibold"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={logoutOthersMutation.isPending}
                  onClick={() => logoutOthersMutation.mutate()}
                  className="px-2.5 py-1 rounded-lg bg-[#e11d48] hover:bg-[#be123c] text-white font-bold disabled:opacity-50"
                >
                  {logoutOthersMutation.isPending ? "处理中..." : "确认下线"}
                </button>
              </div>
            </div>
          ) : (
            <div className="flex justify-end">
              <button
                type="button"
                onClick={() => setConfirmLogoutOthers(true)}
                className="text-xs font-semibold text-[#e11d48] dark:text-[#f6465d] hover:underline"
              >
                下线其他设备 ({otherSessionsCount})
              </button>
            </div>
          ))}

        {isLoading ? (
          <div className="text-xs text-gray-400 py-4 text-center">加载设备列表中...</div>
        ) : sessions.length === 0 ? (
          <div className="text-xs text-gray-400 py-4 text-center">暂无会话记录</div>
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
                    disabled={revokeSessionMutation.isPending}
                    onClick={() => revokeSessionMutation.mutate(s.id)}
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
    </BottomSheet>
  );
}
