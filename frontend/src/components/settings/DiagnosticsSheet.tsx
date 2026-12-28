import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CloudUpload, FileDown, History, RefreshCw } from "lucide-react";
import { api } from "@/lib/api";
import { formatGMT8DateTime } from "@/lib/date";
import { confirmBiometricIfEnabled, DiagnosticsSummaryResult } from "@/lib/native";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";
import { PluginSchemaForm } from "@/plugins/PluginSchemaForm";

function formatUptime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) return "-";
  const d = Math.floor(sec / 86400);
  const h = Math.floor((sec % 86400) / 3600);
  const m = Math.floor((sec % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

function formatBytes(bytes: number | null | undefined): string {
  if (!bytes || bytes <= 0) return "-";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

interface DiagnosticsSheetProps {
  open: boolean;
  onClose: () => void;
  native: boolean;
  diagSummary: DiagnosticsSummaryResult | null;
  exportingDiag: boolean;
  onExportDiagnostics: () => void;
}

export function DiagnosticsSheet({
  open,
  onClose,
  native,
  diagSummary,
  exportingDiag,
  onExportDiagnostics,
}: DiagnosticsSheetProps) {
  const qc = useQueryClient();
  const [confirmOverwriteOpen, setConfirmOverwriteOpen] = useState(false);
  const [rollbackKey, setRollbackKey] = useState<string | null>(null);

  const {
    data: diagnostics,
    isFetching: fetchingDiagnostics,
    refetch: refetchDiagnostics,
  } = useQuery({
    queryKey: ["systemDiagnostics"],
    queryFn: api.getSystemDiagnostics,
    enabled: open,
    retry: false,
  });

  const r2Enabled = Boolean(diagnostics?.r2_backup?.enabled);
  const { data: backups, isFetching: fetchingBackups } = useQuery({
    queryKey: ["r2Snapshots"],
    queryFn: api.getR2Snapshots,
    enabled: open && r2Enabled,
  });
  const { data: pluginsList = [] } = useQuery({
    queryKey: ["plugins"],
    queryFn: api.getPlugins,
    enabled: open && r2Enabled,
  });
  const r2PitrPlugin = pluginsList.find((p) => p.id === "backup.r2_pitr");

  const manualBackupMutation = useMutation({
    mutationFn: (forceOverwrite: boolean = false) => api.triggerManualBackup(forceOverwrite),
    onSuccess: async (res) => {
      setConfirmOverwriteOpen(false);
      emitIsland({
        message: res.synced ? "R2 备份同步完成" : "当前数据无变化或未启用 R2",
        tone: res.synced ? "success" : "info",
      });
      await refetchDiagnostics();
    },
    onError: (err: Error) => {
      setConfirmOverwriteOpen(false);
      emitIsland({ message: `R2 同步失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const rollbackMutation = useMutation({
    mutationFn: async (key: string) => {
      const auth = await confirmBiometricIfEnabled("回滚 R2 快照", "验证身份以恢复数据库快照");
      if (!auth.authenticated) throw new Error("已取消验证");
      return api.rollbackR2Snapshot(key);
    },
    onSuccess: () => {
      setRollbackKey(null);
      void qc.invalidateQueries({ refetchType: "active" });
      emitIsland({ message: "快照回滚完成", tone: "success", durationMs: 2200 });
    },
    onError: (err: Error) => {
      setRollbackKey(null);
      if (err.message !== "已取消验证") {
        emitIsland({ message: err.message || "回滚失败", tone: "error" });
      }
    },
  });

  return (
    <BottomSheet
      open={open}
      onClose={() => {
        setConfirmOverwriteOpen(false);
        setRollbackKey(null);
        onClose();
      }}
      title="系统诊断与 R2 备份"
      subtitle={
        diagnostics?.r2_backup?.enabled
          ? `R2 已同步 ${diagnostics.r2_backup.sync_count} 次`
          : "查看运行状态、数据库计数与云端快照"
      }
      maxWidthClass="sm:max-w-lg"
      disabled={manualBackupMutation.isPending || rollbackMutation.isPending}
    >
      <div className="space-y-3.5 text-xs">
        <div className="flex items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={manualBackupMutation.isPending}
              onClick={() => manualBackupMutation.mutate(false)}
              className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
            >
              <CloudUpload
                className={`w-3.5 h-3.5 ${manualBackupMutation.isPending ? "animate-pulse" : ""}`}
              />
              <span>{manualBackupMutation.isPending ? "同步中..." : "立即同步 R2"}</span>
            </button>

            {native && (
              <button
                type="button"
                disabled={exportingDiag}
                onClick={onExportDiagnostics}
                className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-800 dark:text-gray-100 transition-colors disabled:opacity-50"
              >
                <FileDown className="w-3.5 h-3.5" />
                <span>{exportingDiag ? "导出中..." : "导出诊断日志"}</span>
              </button>
            )}
          </div>

          <button
            type="button"
            disabled={fetchingDiagnostics}
            onClick={() => void refetchDiagnostics()}
            className="p-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-600 dark:text-gray-300 shrink-0"
            aria-label="刷新系统诊断"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${fetchingDiagnostics ? "animate-spin" : ""}`} />
          </button>
        </div>

        <div className="grid grid-cols-2 sm:grid-cols-3 gap-2 text-xs">
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[11px] text-gray-400 block">运行时长</span>
            <span className="font-mono font-bold text-gray-900 dark:text-white">
              {diagnostics ? formatUptime(diagnostics.uptime_sec) : "-"}
            </span>
          </div>
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[11px] text-gray-400 block">OKX WS</span>
            <span
              className={`font-semibold ${
                diagnostics?.okx_ws?.connected
                  ? "text-[#008a52] dark:text-[#00c076]"
                  : "text-gray-500 dark:text-gray-400"
              }`}
            >
              {diagnostics?.okx_ws
                ? diagnostics.okx_ws.connected
                  ? `在线 (${diagnostics.okx_ws.subscribed_count})`
                  : "未连接"
                : "-"}
            </span>
          </div>
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[11px] text-gray-400 block">R2 备份</span>
            <span className="font-mono font-semibold text-gray-900 dark:text-white">
              {diagnostics?.r2_backup?.enabled
                ? `已同步 ${diagnostics.r2_backup.sync_count} 次`
                : "未启用"}
            </span>
          </div>
        </div>

        {diagnostics?.db_counts && (
          <div className="grid grid-cols-3 sm:grid-cols-6 gap-1.5 text-[11px] font-mono">
            {[
              { label: "提醒", val: diagnostics.db_counts.app_notifications },
              { label: "事件", val: diagnostics.db_counts.position_events },
              { label: "跟单仓", val: diagnostics.db_counts.copy_trade_positions },
              { label: "待补", val: diagnostics.db_counts.outbox_pending },
              { label: "死信", val: diagnostics.db_counts.outbox_dead },
              { label: "会话", val: diagnostics.db_counts.active_sessions },
            ].map((item) => (
              <div
                key={item.label}
                className="rounded-lg bg-surface-subtle border border-surface-border px-2 py-1.5 text-center"
              >
                <div className="text-[10px] text-gray-400">{item.label}</div>
                <div className="font-bold text-gray-900 dark:text-white">{item.val}</div>
              </div>
            ))}
          </div>
        )}

        {diagnostics?.r2_backup?.last_sync_at && (
          <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
            上次备份：{formatGMT8DateTime(diagnostics.r2_backup.last_sync_at)} ·{" "}
            {formatBytes(diagnostics.r2_backup.last_sync_bytes)}
          </div>
        )}

        {native && diagSummary && (
          <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
            本机日志：{diagSummary.logLines} 行 · 崩溃记录：{diagSummary.crashCount}
          </div>
        )}

        {diagnostics?.r2_backup?.conflict_detected && (
          <div className="rounded-xl bg-amber-50 dark:bg-amber-500/15 border border-amber-300 dark:border-amber-500/40 px-3 py-2.5 text-xs text-amber-900 dark:text-amber-200 space-y-2.5">
            <div className="flex items-start gap-2 font-bold">
              <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5 text-amber-600 dark:text-amber-400" />
              <span>R2 冲突 (HTTP 412)</span>
            </div>
            {confirmOverwriteOpen ? (
              <div className="space-y-2">
                <p className="text-[11px] text-amber-800 dark:text-amber-200/90 leading-relaxed">
                  将忽略远端 ETag 冲突检测，用当前运行中的 SQLite 快照直接覆盖 Cloudflare R2 中的 app.db。
                </p>
                <SlideToConfirm
                  danger
                  label="向右滑动强制覆写 R2"
                  confirmedLabel="正在覆盖 R2..."
                  isPending={manualBackupMutation.isPending}
                  resetKey="r2-force-overwrite"
                  onConfirm={() => manualBackupMutation.mutate(true)}
                />
                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={manualBackupMutation.isPending}
                    onClick={() => setConfirmOverwriteOpen(false)}
                    className="px-3 py-1.5 rounded-lg border border-amber-300/70 dark:border-amber-500/40 text-[11px] font-semibold"
                  >
                    取消
                  </button>
                </div>
              </div>
            ) : (
              <button
                type="button"
                onClick={() => setConfirmOverwriteOpen(true)}
                className="px-3 py-1.5 rounded-lg bg-amber-600 hover:bg-amber-700 text-white text-[11px] font-bold"
              >
                强制覆写 R2
              </button>
            )}
          </div>
        )}

        {diagnostics?.r2_backup?.last_error && (
          <div className="rounded-xl bg-[#fef1f2] dark:bg-[#f6465d]/12 border border-[#fed4d8] dark:border-[#f6465d]/30 px-3 py-2 text-[11px] font-mono text-[#e11d48] dark:text-[#f6465d] break-all">
            R2 错误: {diagnostics.r2_backup.last_error}
          </div>
        )}

        {r2Enabled && (
          <div className="pt-2.5 border-t border-surface-border space-y-2.5">
            {r2PitrPlugin && (
              <div className="rounded-xl border border-surface-border bg-surface-subtle/60 p-3">
                <PluginSchemaForm plugin={r2PitrPlugin} showToggle />
              </div>
            )}
            <div className="flex items-center justify-between text-xs font-semibold text-gray-900 dark:text-white">
              <span className="inline-flex items-center gap-1.5">
                <History className="w-3.5 h-3.5" />
                <span>版本快照</span>
              </span>
              <span className="text-[11px] font-mono text-gray-400">
                {fetchingBackups ? "..." : `${backups?.items?.length ?? 0}`}
              </span>
            </div>
            {backups && backups.items.length > 0 && (
              <div className="divide-y divide-surface-border rounded-xl border border-surface-border overflow-hidden">
                {backups.items.slice(0, 8).map((snap) => {
                  const isConfirming = rollbackKey === snap.key;
                  return (
                    <div key={snap.key} className="bg-surface-subtle/50 text-[11px] font-mono">
                      <div className="px-3 py-2 flex items-center justify-between gap-2">
                        <div className="min-w-0 flex items-center gap-2">
                          <span className="truncate text-gray-800 dark:text-gray-100">
                            {snap.last_modified
                              ? formatGMT8DateTime(snap.last_modified)
                              : snap.name}
                          </span>
                          <span className="text-gray-400 shrink-0">
                            {formatBytes(snap.size_bytes)}
                          </span>
                          {snap.compressed && (
                            <span className="px-1 py-0.5 rounded text-[9px] bg-surface border border-surface-border text-gray-500 shrink-0">
                              GZ
                            </span>
                          )}
                        </div>
                        <button
                          type="button"
                          disabled={rollbackMutation.isPending}
                          onClick={() => setRollbackKey(isConfirming ? null : snap.key)}
                          className="px-2 py-1 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-[11px] font-sans font-semibold text-gray-800 dark:text-gray-100 shrink-0"
                        >
                          {isConfirming ? "收起" : "回滚"}
                        </button>
                      </div>
                      {isConfirming && (
                        <div className="px-3 py-2 border-t border-[#fed4d8] dark:border-[#f6465d]/30 bg-[#fef1f2]/80 dark:bg-[#f6465d]/10 flex items-center justify-between gap-2 font-sans">
                          <span className="text-[11px] text-[#e11d48] dark:text-[#f6465d] truncate">
                            确认恢复快照？
                          </span>
                          <div className="flex items-center gap-1.5 shrink-0">
                            <button
                              type="button"
                              disabled={rollbackMutation.isPending}
                              onClick={() => setRollbackKey(null)}
                              className="px-2.5 py-1 rounded-lg border border-surface-border bg-surface text-[11px] font-semibold text-gray-700 dark:text-gray-200"
                            >
                              取消
                            </button>
                            <button
                              type="button"
                              disabled={rollbackMutation.isPending}
                              onClick={() => rollbackMutation.mutate(snap.key)}
                              className="px-2.5 py-1 rounded-lg bg-[#e11d48] hover:bg-[#be123c] text-white text-[11px] font-bold disabled:opacity-50"
                            >
                              {rollbackMutation.isPending ? "回滚中..." : "确认回滚"}
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>
    </BottomSheet>
  );
}
