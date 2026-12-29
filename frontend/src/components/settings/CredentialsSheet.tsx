import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown } from "lucide-react";
import { api, buildApiUrl } from "@/lib/api";
import { ExchangeTestResponse } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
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
  const [showOkxCreds, setShowOkxCreds] = useState(false);
  const [showBinanceCreds, setShowBinanceCreds] = useState(false);
  const [exchangeTestResult, setExchangeTestResult] = useState<ExchangeTestResponse | null>(null);
  const [rotatedWebhook, setRotatedWebhook] = useState<{
    webhook_url_path: string;
    secret: string;
  } | null>(null);

  const { data: myCreds, refetch: refetchMyCreds } = useQuery({
    queryKey: ["myCredentials"],
    queryFn: api.getMyCredentials,
    enabled: open,
    retry: false,
  });

  const { data: pluginsList = [] } = useQuery({
    queryKey: ["myPlugins"],
    queryFn: api.getMyPlugins,
    enabled: open,
    retry: false,
  });
  const binanceVenuePlugin = pluginsList.find((p) => p.id === "venue.binance_futures");

  const updateCredsMutation = useMutation({
    mutationFn: api.updateMyCredentials,
    onSuccess: async () => {
      setOkxApiKeyInput("");
      setOkxSecretInput("");
      setOkxPassphraseInput("");
      setBinanceApiKeyInput("");
      setBinanceSecretInput("");
      setShowOkxCreds(false);
      setShowBinanceCreds(false);
      emitIsland({ message: "个人凭证已加密保存并即时生效", tone: "success" });
      await Promise.all([
        refetchMyCreds(),
        queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] }),
      ]);
    },
    onError: (err: Error) => {
      emitIsland({ message: `凭证保存失败: ${err.message}`, tone: "error", durationMs: 3600 });
    },
  });

  const rotateWebhookMutation = useMutation({
    mutationFn: api.rotateMyWebhook,
    onSuccess: async (res) => {
      setRotatedWebhook({
        webhook_url_path: res.webhook_url_path,
        secret: res.secret,
      });
      await refetchMyCreds();
      emitIsland({ message: "Webhook 密钥已轮换，请立即复制保存", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: `轮换失败: ${err.message}`, tone: "error" });
    },
  });

  const testExchangeMutation = useMutation({
    mutationFn: api.testMyExchange,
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
    updateCredsMutation.mutate({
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
    });
  };

  const activeWebhookPath = rotatedWebhook?.webhook_url_path || myCreds?.webhook?.webhook_url_path || "";
  const fullWebhookUrl = activeWebhookPath ? buildApiUrl(activeWebhookPath) : "";

  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title="交易所凭证"
      maxWidthClass="sm:max-w-lg"
      disabled={updateCredsMutation.isPending}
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
            disabled={updateCredsMutation.isPending}
            onClick={handleSave}
            className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold disabled:opacity-50"
          >
            {updateCredsMutation.isPending ? "保存中..." : "保存并热生效"}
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
                  {myCreds?.exchange_okx?.configured
                    ? myCreds.exchange_okx.api_key_masked || "已配置"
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
                  {myCreds?.exchange_binance?.configured
                    ? myCreds.exchange_binance.api_key_masked || "已配置"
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
                myCreds?.exchange_okx?.configured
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
                myCreds?.exchange_binance?.configured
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

        <div className="rounded-xl border border-surface-border bg-surface-subtle p-3 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span className="font-semibold text-gray-900 dark:text-white">专属 Webhook</span>
            <button
              type="button"
              disabled={rotateWebhookMutation.isPending}
              onClick={() => rotateWebhookMutation.mutate()}
              className="px-2.5 py-1 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-[11px] font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
            >
              {rotateWebhookMutation.isPending
                ? "轮换中..."
                : activeWebhookPath
                ? "轮换密钥"
                : "生成地址"}
            </button>
          </div>
          {fullWebhookUrl && (
            <div className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface">
              <span className="flex-1 min-w-0 truncate font-mono text-[11px] text-gray-700 dark:text-gray-200 select-all">
                {fullWebhookUrl}
              </span>
              <CopyActionButton
                text={fullWebhookUrl}
                iconOnly
                title="复制 Webhook 地址"
                successMessage="已复制专属 Webhook 地址"
              />
            </div>
          )}
          {rotatedWebhook?.secret && (
            <div className="rounded-lg border border-amber-300 dark:border-amber-500/40 bg-amber-50 dark:bg-amber-500/12 px-2.5 py-2 space-y-1 text-[11px]">
              <div className="font-semibold text-amber-800 dark:text-amber-300">
                新 Secret（仅本次明文显示）
              </div>
              <div className="flex items-center gap-1.5">
                <span className="flex-1 min-w-0 truncate font-mono text-amber-900 dark:text-amber-200 select-all">
                  {rotatedWebhook.secret}
                </span>
                <CopyActionButton
                  text={rotatedWebhook.secret}
                  iconOnly
                  title="复制 Secret"
                  successMessage="已复制 Webhook Secret"
                />
              </div>
            </div>
          )}
        </div>
      </div>
    </BottomSheet>
  );
}
