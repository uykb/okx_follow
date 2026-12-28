import { CheckCircle2, XCircle } from "lucide-react";
import { BottomSheet } from "@/components/BottomSheet";
import { CopyActionButton } from "@/components/motion/CopyActionButton";

export interface ServerPingResult {
  ok: boolean;
  latencyMs: number;
  serverVersion?: string;
  publicIp?: string | null;
  error?: string;
}

interface ServerConnectionSheetProps {
  open: boolean;
  onClose: () => void;
  serverUrl: string;
  onServerUrlChange: (val: string) => void;
  savingServer: boolean;
  pinging: boolean;
  pingResult: ServerPingResult | null;
  capabilities?: {
    r2_enabled?: boolean;
    copytrade_enabled?: boolean;
  };
  onPing: () => void;
  onSave: () => void;
}

export function ServerConnectionSheet({
  open,
  onClose,
  serverUrl,
  onServerUrlChange,
  savingServer,
  pinging,
  pingResult,
  capabilities,
  onPing,
  onSave,
}: ServerConnectionSheetProps) {
  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title="服务器连接"
      subtitle="配置 Koyeb 或自托管后端服务地址（Web 同域可留空）"
      disabled={savingServer}
      footer={
        <div className="flex items-center justify-end gap-2">
          <button
            type="button"
            disabled={pinging}
            onClick={onPing}
            className="px-3.5 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 transition-colors disabled:opacity-50"
          >
            {pinging ? "测速中..." : "延迟测试"}
          </button>
          <button
            type="button"
            disabled={savingServer}
            onClick={onSave}
            className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
          >
            {savingServer ? "保存中..." : "保存"}
          </button>
        </div>
      }
    >
      <div className="space-y-3.5 text-xs">
        <div className="space-y-1.5">
          <label className="block text-xs font-medium text-gray-500 dark:text-gray-400">
            Koyeb / 后端服务地址
          </label>
          <input
            type="url"
            value={serverUrl}
            onChange={(e) => onServerUrlChange(e.target.value)}
            placeholder="https://your-app.koyeb.app（Web 同域可留空）"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            className="w-full px-3 py-2.5 rounded-xl bg-surface-subtle border border-surface-border text-xs font-mono text-gray-900 dark:text-white focus:outline-none focus:border-black dark:focus:border-white transition-colors"
          />
        </div>

        {pingResult && (
          <div
            className={`rounded-xl border px-3 py-2.5 text-xs space-y-1.5 ${
              pingResult.ok
                ? "bg-[#eafaf3] border-[#a3e9cb] text-[#008a52] dark:bg-[#00c076]/12 dark:border-[#00c076]/30 dark:text-[#00c076]"
                : "bg-[#fef1f2] border-[#fed4d8] text-[#e11d48] dark:bg-[#f6465d]/12 dark:border-[#f6465d]/30 dark:text-[#f6465d]"
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 font-medium">
                {pingResult.ok ? (
                  <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
                ) : (
                  <XCircle className="w-3.5 h-3.5 shrink-0" />
                )}
                <span>
                  {pingResult.ok
                    ? `连通正常${pingResult.serverVersion ? ` · v${pingResult.serverVersion}` : ""}`
                    : `连接失败: ${pingResult.error}`}
                </span>
              </span>
              <span className="font-mono font-bold shrink-0">{pingResult.latencyMs} ms</span>
            </div>
            {pingResult.ok && (
              <div className="pt-1.5 border-t border-[#a3e9cb]/70 dark:border-[#00c076]/25 flex items-center justify-between gap-2 text-[11px]">
                <span className="font-mono truncate">
                  公网 IP: <strong>{pingResult.publicIp || "暂未获取到"}</strong>
                </span>
                {pingResult.publicIp && (
                  <CopyActionButton
                    text={pingResult.publicIp}
                    label="复制"
                    successMessage="已复制服务器公网 IP"
                    title="复制公网 IP"
                    className="px-2 py-0.5 rounded-md border border-[#a3e9cb] dark:border-[#00c076]/35 bg-white/70 dark:bg-black/25 text-[10px] font-semibold shrink-0"
                  />
                )}
              </div>
            )}
          </div>
        )}

        {capabilities && (
          <div className="pt-2 border-t border-surface-border flex flex-wrap gap-2 text-[11px]">
            {[
              { label: "R2 备份", ok: capabilities.r2_enabled },
              { label: "自动跟单", ok: capabilities.copytrade_enabled },
            ].map((cap) => (
              <span
                key={cap.label}
                className={`px-2 py-0.5 rounded-md border font-medium ${
                  cap.ok
                    ? "bg-[#eafaf3] border-[#a3e9cb] text-[#008a52] dark:bg-[#00c076]/12 dark:border-[#00c076]/30 dark:text-[#00c076]"
                    : "bg-surface-subtle border-surface-border text-gray-500 dark:text-gray-400"
                }`}
              >
                {cap.label}: {cap.ok ? "已启用" : "未配置"}
              </span>
            ))}
          </div>
        )}
      </div>
    </BottomSheet>
  );
}
