import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown } from "lucide-react";
import { api } from "@/lib/api";
import { ExchangeTestResponse } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { PluginSchemaForm } from "@/plugins/PluginSchemaForm";

interface CredentialsSheetProps {
  open: boolean;
  onClose: () => void;
}

export function CredentialsSheet({ open, onClose }: CredentialsSheetProps) {
  const queryClient = useQueryClient();
  const [okxApiKeyInput, setOkxApiKeyInput] = useState("");
  const [okxSecretInput, setOkxSecretInput] = useState("");
  const [okxPassphraseInput, setOkxPassphraseInput] = useState("");
  const [binanceApiKeyInput, setBinanceApiKeyInput] = useState("");
  const [binanceSecretInput, setBinanceSecretInput] = useState("");
  const [currentPwdInput, setCurrentPwdInput] = useState("");
  const [newAdminPwdInput, setNewAdminPwdInput] = useState("");
  const [showOkxCreds, setShowOkxCreds] = useState(false);
  const [showBinanceCreds, setShowBinanceCreds] = useState(false);
  const [showPasswordEdit, setShowPasswordEdit] = useState(false);
  const [exchangeTestResult, setExchangeTestResult] = useState<ExchangeTestResponse | null>(null);

  const { data: systemConfig, refetch: refetchSystemConfig } = useQuery({
    queryKey: ["systemConfig"],
    queryFn: api.getSystemConfig,
    enabled: open,
    retry: false,
  });

  const { data: pluginsList = [] } = useQuery({
    queryKey: ["plugins"],
    queryFn: api.getPlugins,
    enabled: open,
    retry: false,
  });
  const binanceVenuePlugin = pluginsList.find((p) => p.id === "venue.binance_futures");

  const updateSystemConfigMutation = useMutation({
    mutationFn: api.updateSystemConfig,
    onSuccess: async (res) => {
      setOkxApiKeyInput("");
      setOkxSecretInput("");
      setOkxPassphraseInput("");
      setBinanceApiKeyInput("");
      setBinanceSecretInput("");
      setCurrentPwdInput("");
      setNewAdminPwdInput("");
      setShowOkxCreds(false);
      setShowBinanceCreds(false);
      setShowPasswordEdit(false);
      if (res.dual_position_mode === true) {
        emitIsland({
          message: "配置已热生效，但检测到币安双向持仓模式 (Hedge)，请改为单向持仓",
          tone: "warning",
          durationMs: 4200,
        });
      } else if (res.r2_sync_warning) {
        emitIsland({
          message: `配置已热生效（R2 同步警告: ${res.r2_sync_warning}）`,
          tone: "warning",
          durationMs: 4200,
        });
      } else {
        emitIsland({ message: "配置已保存并即时热生效", tone: "success" });
      }
      await Promise.all([
        refetchSystemConfig(),
        queryClient.invalidateQueries({ queryKey: ["systemDiagnostics"] }),
        queryClient.invalidateQueries({ queryKey: ["health"] }),
        queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] }),
      ]);
    },
    onError: (err: Error) => {
      emitIsland({ message: `配置保存失败: ${err.message}`, tone: "error", durationMs: 3600 });
    },
  });

  const testExchangeMutation = useMutation({
    mutationFn: api.testExchangeConfig,
    onSuccess: (res) => {
      setExchangeTestResult(res);
      if (res.binance?.dual_position_mode) {
        emitIsland({ message: "警告：币安当前为双向持仓模式", tone: "warning", durationMs: 3600 });
      } else if (res.okx?.ok || res.binance?.ok) {
        emitIsland({ message: "交易所连通性检测完成", tone: "success" });
      } else {
        emitIsland({ message: "检测完成，请查看结果提示", tone: "warning" });
      }
    },
    onError: (err: Error) => {
      emitIsland({ message: `测试失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const handleTest = () => {
    testExchangeMutation.mutate({
      okx_api_key: okxApiKeyInput.trim() || undefined,
      okx_secret_key: okxSecretInput.trim() || undefined,
      okx_passphrase: okxPassphraseInput.trim() || undefined,
      binance_api_key: binanceApiKeyInput.trim() || undefined,
      binance_secret_key: binanceSecretInput.trim() || undefined,
    });
  };

  const handleSave = () => {
    updateSystemConfigMutation.mutate({
      exchange_okx:
        okxApiKeyInput.trim() || okxSecretInput.trim() || okxPassphraseInput.trim()
          ? {
              api_key: okxApiKeyInput.trim() || undefined,
              secret_key: okxSecretInput.trim() || undefined,
              passphrase: okxPassphraseInput.trim() || undefined,
            }
          : undefined,
      exchange_binance:
        binanceApiKeyInput.trim() || binanceSecretInput.trim()
          ? {
              api_key: binanceApiKeyInput.trim() || undefined,
              secret_key: binanceSecretInput.trim() || undefined,
            }
          : undefined,
      password_change: newAdminPwdInput.trim()
        ? {
            current_password: currentPwdInput.trim(),
            new_admin_password: newAdminPwdInput.trim(),
          }
        : undefined,
    });
  };

  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title="交易所凭证与密码"
      subtitle="保存后即时热生效，留空字段保持原值"
      maxWidthClass="sm:max-w-lg"
      disabled={updateSystemConfigMutation.isPending}
      footer={
        <div className="flex flex-wrap items-center justify-end gap-2">
          <button
            type="button"
            disabled={testExchangeMutation.isPending}
            onClick={handleTest}
            className="px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
          >
            {testExchangeMutation.isPending ? "检测中..." : "测试连通与持仓模式"}
          </button>
          <button
            type="button"
            disabled={updateSystemConfigMutation.isPending}
            onClick={handleSave}
            className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold disabled:opacity-50"
          >
            {updateSystemConfigMutation.isPending ? "保存中..." : "保存并热生效"}
          </button>
        </div>
      }
    >
      <div className="space-y-3 text-xs">
        <div className="grid grid-cols-2 gap-2">
          <button
            type="button"
            aria-expanded={showOkxCreds}
            onClick={() => setShowOkxCreds((v) => !v)}
            className={`rounded-xl border p-2.5 text-left transition-colors flex items-center justify-between gap-2 ${
              showOkxCreds
                ? "bg-surface border-black dark:border-white ring-1 ring-black/10 dark:ring-white/15"
                : "bg-surface-subtle border-surface-border hover:bg-surface-hover"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0">
              <span className="w-7 h-7 rounded-lg bg-black dark:bg-white text-white dark:text-black text-[9px] font-extrabold tracking-tight flex items-center justify-center shrink-0">
                OKX
              </span>
              <div className="min-w-0">
                <span className="text-[10px] text-gray-400 block leading-tight">OKX API</span>
                <span className="font-mono font-semibold text-gray-900 dark:text-white truncate block text-[11px]">
                  {systemConfig?.exchange_okx?.has_credentials
                    ? systemConfig.exchange_okx.api_key_masked || "已配置"
                    : "未配置"}
                </span>
              </div>
            </div>
            <ChevronDown
              className={`w-3.5 h-3.5 text-gray-400 shrink-0 transition-transform duration-200 ${
                showOkxCreds ? "rotate-180" : ""
              }`}
            />
          </button>

          <button
            type="button"
            aria-expanded={showBinanceCreds}
            onClick={() => setShowBinanceCreds((v) => !v)}
            className={`rounded-xl border p-2.5 text-left transition-colors flex items-center justify-between gap-2 ${
              showBinanceCreds
                ? "bg-surface border-black dark:border-white ring-1 ring-black/10 dark:ring-white/15"
                : "bg-surface-subtle border-surface-border hover:bg-surface-hover"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0">
              <span className="w-7 h-7 rounded-lg bg-[#f0b90b] text-black text-[9px] font-extrabold tracking-tight flex items-center justify-center shrink-0">
                BN
              </span>
              <div className="min-w-0">
                <span className="text-[10px] text-gray-400 block leading-tight">币安合约</span>
                <span className="font-mono font-semibold text-gray-900 dark:text-white truncate block text-[11px]">
                  {systemConfig?.exchange_binance?.has_credentials
                    ? systemConfig.exchange_binance.api_key_masked || "已配置"
                    : "未配置"}
                </span>
              </div>
            </div>
            <ChevronDown
              className={`w-3.5 h-3.5 text-gray-400 shrink-0 transition-transform duration-200 ${
                showBinanceCreds ? "rotate-180" : ""
              }`}
            />
          </button>
        </div>

        {showOkxCreds && (
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2 animate-fade-in">
            <div className="font-semibold text-gray-900 dark:text-white">OKX 凭证（仅需只读）</div>
            <input
              type="text"
              value={okxApiKeyInput}
              onChange={(e) => setOkxApiKeyInput(e.target.value)}
              placeholder={
                systemConfig?.exchange_okx?.has_credentials
                  ? "OKX API Key（留空保持原值）"
                  : "OKX API Key"
              }
              className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
            />
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
              <input
                type="password"
                value={okxSecretInput}
                onChange={(e) => setOkxSecretInput(e.target.value)}
                placeholder="Secret Key（留空保持原值）"
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
              <input
                type="password"
                value={okxPassphraseInput}
                onChange={(e) => setOkxPassphraseInput(e.target.value)}
                placeholder="Passphrase（留空保持原值）"
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
            </div>
          </div>
        )}

        {showBinanceCreds && (
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2 animate-fade-in">
            <div className="font-semibold text-gray-900 dark:text-white">
              币安合约凭证（禁开提现 + 绑白名单 IP）
            </div>
            <input
              type="text"
              value={binanceApiKeyInput}
              onChange={(e) => setBinanceApiKeyInput(e.target.value)}
              placeholder={
                systemConfig?.exchange_binance?.has_credentials
                  ? "Binance API Key（留空保持原值）"
                  : "Binance API Key"
              }
              className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
            />
            <input
              type="password"
              value={binanceSecretInput}
              onChange={(e) => setBinanceSecretInput(e.target.value)}
              placeholder="Binance Secret Key（留空保持原值）"
              className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
            />
            {binanceVenuePlugin && (
              <div className="pt-2 border-t border-surface-border">
                <PluginSchemaForm plugin={binanceVenuePlugin} />
              </div>
            )}
          </div>
        )}

        <div className="rounded-xl bg-surface-subtle border border-surface-border overflow-hidden">
          <button
            type="button"
            aria-expanded={showPasswordEdit}
            onClick={() => setShowPasswordEdit((v) => !v)}
            className="w-full px-3 py-2.5 flex items-center justify-between gap-2 text-left hover:bg-surface-hover transition-colors"
          >
            <span className="font-semibold text-gray-900 dark:text-white">修改管理员密码</span>
            <ChevronDown
              className={`w-3.5 h-3.5 text-gray-400 shrink-0 transition-transform duration-200 ${
                showPasswordEdit ? "rotate-180" : ""
              }`}
            />
          </button>
          {showPasswordEdit && (
            <div className="px-3 pb-3 pt-2 grid grid-cols-1 sm:grid-cols-2 gap-2 border-t border-surface-border/70 animate-fade-in">
              <input
                type="password"
                value={currentPwdInput}
                onChange={(e) => setCurrentPwdInput(e.target.value)}
                placeholder="当前管理员密码"
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
              <input
                type="password"
                value={newAdminPwdInput}
                onChange={(e) => setNewAdminPwdInput(e.target.value)}
                placeholder="新密码（至少 8 位）"
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
            </div>
          )}
        </div>

        {exchangeTestResult && (
          <div className="rounded-xl border border-surface-border bg-surface-subtle p-2.5 text-[11px] space-y-1 font-mono">
            <div
              className={
                exchangeTestResult.okx?.ok
                  ? "text-[#008a52] dark:text-[#00c076]"
                  : "text-gray-500 dark:text-gray-400"
              }
            >
              OKX: {exchangeTestResult.okx?.message}
            </div>
            <div
              className={
                exchangeTestResult.binance?.dual_position_mode
                  ? "text-amber-600 dark:text-amber-400 font-bold"
                  : exchangeTestResult.binance?.ok
                  ? "text-[#008a52] dark:text-[#00c076]"
                  : "text-gray-500 dark:text-gray-400"
              }
            >
              Binance: {exchangeTestResult.binance?.message}
              {exchangeTestResult.binance?.balance_usdt
                ? ` (余额 ${exchangeTestResult.binance.balance_usdt} U)`
                : ""}
            </div>
          </div>
        )}
      </div>
    </BottomSheet>
  );
}
