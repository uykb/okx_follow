import { AlertTriangle, ChevronDown, CloudUpload, Database, FileDown, RefreshCw } from "lucide-react";
import { formatGMT8DateTime } from "@/lib/date";
import { DiagnosticsSummaryResult } from "@/lib/native";
import { SystemDiagnostics } from "@/types";

interface DiagnosticsSectionProps {
  open: boolean;
  onToggle: () => void;
  native: boolean;
  diagnostics?: SystemDiagnostics;
  fetchingDiagnostics: boolean;
  onRefresh: () => void;
  diagSummary: DiagnosticsSummaryResult | null;
  manualBackupPending: boolean;
  onManualBackup: () => void;
  onConfirmForceOverwrite: () => void;
  exportingDiag: boolean;
  onExportDiagnostics: () => void;
  formatUptime: (sec: number) => string;
  formatBytes: (bytes: number | null | undefined) => string;
}

export function DiagnosticsSection({
  open,
  onToggle,
  native,
  diagnostics,
  fetchingDiagnostics,
  onRefresh,
  diagSummary,
  manualBackupPending,
  onManualBackup,
  onConfirmForceOverwrite,
  exportingDiag,
  onExportDiagnostics,
  formatUptime,
  formatBytes,
}: DiagnosticsSectionProps) {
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
            <Database className="w-4 h-4" />
          </span>
          <h2 className="text-sm font-bold text-gray-900 dark:text-white truncate">
            系统诊断与 R2 备份
          </h2>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          <span className="text-[10px] font-mono text-gray-400">
            {diagnostics?.r2_backup?.enabled
              ? `R2 · ${diagnostics.r2_backup.sync_count}`
              : "R2 未启"}
          </span>
          <ChevronDown
            className={`w-4 h-4 text-gray-400 transition-transform duration-200 ${
              open ? "rotate-180" : ""
            }`}
          />
        </div>
      </button>

      {open && (
        <div className="px-4 pb-4 pt-3.5 border-t border-surface-border space-y-3.5">
          <div className="flex items-center justify-end">
            <button
              type="button"
              disabled={fetchingDiagnostics}
              onClick={onRefresh}
              className="p-1.5 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-600 dark:text-gray-300"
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

          {diagnostics?.r2_backup?.conflict_detected && (
            <div className="rounded-xl bg-amber-50 dark:bg-amber-500/15 border border-amber-300 dark:border-amber-500/40 px-3 py-2.5 text-xs text-amber-900 dark:text-amber-200 space-y-2">
              <div className="flex items-start gap-2 font-bold">
                <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5 text-amber-600 dark:text-amber-400" />
                <span>R2 冲突 (HTTP 412)</span>
              </div>
              <button
                type="button"
                onClick={onConfirmForceOverwrite}
                className="px-3 py-1.5 rounded-lg bg-amber-600 hover:bg-amber-700 text-white text-[11px] font-bold"
              >
                强制覆写 R2
              </button>
            </div>
          )}

          {diagnostics?.r2_backup?.last_error && (
            <div className="rounded-xl bg-[#fef1f2] dark:bg-[#f6465d]/12 border border-[#fed4d8] dark:border-[#f6465d]/30 px-3 py-2 text-[11px] font-mono text-[#e11d48] dark:text-[#f6465d] break-all">
              R2 错误: {diagnostics.r2_backup.last_error}
            </div>
          )}

          {native && diagSummary && (
            <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
              本机日志：{diagSummary.logLines} 行 · 崩溃记录：{diagSummary.crashCount}
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={manualBackupPending}
              onClick={onManualBackup}
              className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
            >
              <CloudUpload
                className={`w-3.5 h-3.5 ${manualBackupPending ? "animate-pulse" : ""}`}
              />
              <span>{manualBackupPending ? "同步中..." : "立即同步 R2"}</span>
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
        </div>
      )}
    </section>
  );
}
