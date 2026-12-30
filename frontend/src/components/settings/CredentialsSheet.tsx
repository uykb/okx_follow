import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown } from "lucide-react";
import { api, buildApiUrl } from "@/lib/api";
import { canAccessMartin } from "@/lib/role";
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
  const [hlWalletInput, setHlWalletInput] = useState("");
  const [hlPrivateKeyInput, setHlPrivateKeyInput] = useState("");
  const [hlVaultInput, setHlVaultInput] = useState("");
  const [showOkxCreds, setShowOkxCreds] = useState(false);
  const [showBinanceCreds, setShowBinanceCreds] = useState(false);
  const [showHlCreds, setShowHlCreds] = useState(false);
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
  const { data: meData } = useQuery({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    staleTime: 60_000,
    enabled: open,
    retry: false,
  });
  const showMartin = canAccessMartin(meData);
  const binanceVenuePlugin = pluginsList.find((p) => p.id === "venue.binance_futures");
  const okxVenuePlugin = pluginsList.find((p) => p.id === "venue.okx_swap");
  const hlVenuePlugin = pluginsList.find((p) => p.id === "venue.hyperliquid");
  const routerVenuePlugin = pluginsList.find((p) => p.id === "venue.router");

  const shortAddr = (addr?: string) =>
    addr && addr.length > 12 ? `${addr.slice(0, 6)}…${addr.slice(-4)}` : addr || "";

  const updateCredsMutation = useMutation({
    mutationFn: api.updateMyCredentials,
    onSuccess: async () => {
      setOkxApiKeyInput("");
      setOkxSecretInput("");
      setOkxPassphraseInput("");
      setBinanceApiKeyInput("");
      setBinanceSecretInput("");
      setHlWalletInput("");
      setHlPrivateKeyInput("");
      setHlVaultInput("");
      setShowOkxCreds(false);
      setShowBinanceCreds(false);
      setShowHlCreds(false);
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
      if (res.hyperliquid?.agent_authorized === false) {
        emitIsland({ message: "警告：Hyperliquid API 私钥未授权", tone: "warning", durationMs: 3600 });
      } else if (res.okx?.ok || res.binance?.ok || res.hyperliquid?.ok) {
        const modeHint = res.binance?.ok
          ? res.binance.dual_position_mode
            ? "（币安：双向持仓）"
            : "（币安：单向持仓）"
          : "";
        emitIsland({ message: `交易所连通性检测完成${modeHint}`, tone: "success", durationMs: 2600 });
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
      hyperliquid_wallet_address: hlWalletInput.trim() || undefined,
      hyperliquid_private_key: hlPrivateKeyInput.trim() || undefined,
      hyperliquid_vault_address: hlVaultInput.trim() || undefined,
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
      exchange_hyperliquid:
        hlWalletInput.trim() || hlPrivateKeyInput.trim() || hlVaultInput.trim()
          ? {
              wallet_address: hlWalletInput.trim() || undefined,
              private_key: hlPrivateKeyInput.trim() || undefined,
              vault_address: hlVaultInput.trim() || undefined,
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
        <div className="grid grid-cols-3 gap-1.5">
          <button
            type="button"
            aria-expanded={showOkxCreds}
            onClick={() => setShowOkxCreds((v) => !v)}
            className={`rounded-xl border p-2 text-left transition-colors flex items-center justify-between gap-1 ${
              showOkxCreds
                ? "bg-surface border-black dark:border-white ring-1 ring-black/10 dark:ring-white/15"
                : "bg-surface-subtle border-surface-border hover:bg-surface-hover"
            }`}
          >
            <div className="flex items-center gap-1.5 min-w-0">
              <span className="w-6 h-6 rounded-lg bg-black dark:bg-white text-white dark:text-black text-[8px] font-extrabold tracking-tight flex items-center justify-center shrink-0">
                OKX
              </span>
              <div className="min-w-0">
                <span className="text-[10px] text-gray-400 block leading-tight">OKX</span>
                <span className="font-mono font-semibold text-gray-900 dark:text-white truncate block text-[10px]">
                  {myCreds?.exchange_okx?.configured ? "已配置" : "未配置"}
                </span>
              </div>
            </div>
            <ChevronDown
              className={`w-3 h-3 text-gray-400 shrink-0 transition-transform duration-200 ${
                showOkxCreds ? "rotate-180" : ""
              }`}
            />
          </button>

          <button
            type="button"
            aria-expanded={showBinanceCreds}
            onClick={() => setShowBinanceCreds((v) => !v)}
            className={`rounded-xl border p-2 text-left transition-colors flex items-center justify-between gap-1 ${
              showBinanceCreds
                ? "bg-surface border-black dark:border-white ring-1 ring-black/10 dark:ring-white/15"
                : "bg-surface-subtle border-surface-border hover:bg-surface-hover"
            }`}
          >
            <div className="flex items-center gap-1.5 min-w-0">
              <span className="w-6 h-6 rounded-lg bg-[#f0b90b] text-black text-[8px] font-extrabold tracking-tight flex items-center justify-center shrink-0">
                BN
              </span>
              <div className="min-w-0">
                <span className="text-[10px] text-gray-400 block leading-tight">币安</span>
                <span className="font-mono font-semibold text-gray-900 dark:text-white truncate block text-[10px]">
                  {myCreds?.exchange_binance?.configured ? "已配置" : "未配置"}
                </span>
              </div>
            </div>
            <ChevronDown
              className={`w-3 h-3 text-gray-400 shrink-0 transition-transform duration-200 ${
                showBinanceCreds ? "rotate-180" : ""
              }`}
            />
          </button>

          <button
            type="button"
            aria-expanded={showHlCreds}
            onClick={() => setShowHlCreds((v) => !v)}
            className={`rounded-xl border p-2 text-left transition-colors flex items-center justify-between gap-1 ${
              showHlCreds
                ? "bg-surface border-black dark:border-white ring-1 ring-black/10 dark:ring-white/15"
                : "bg-surface-subtle border-surface-border hover:bg-surface-hover"
            }`}
          >
            <div className="flex items-center gap-1.5 min-w-0">
              <span className="w-6 h-6 rounded-lg bg-[#164e44] text-[#97fce4] text-[8px] font-extrabold tracking-tight flex items-center justify-center shrink-0">
                HL
              </span>
              <div className="min-w-0">
                <span className="text-[10px] text-gray-400 block leading-tight">HL</span>
                <span className="font-mono font-semibold text-gray-900 dark:text-white truncate block text-[10px]">
                  {myCreds?.exchange_hyperliquid?.configured ? "已配置" : "未配置"}
                </span>
              </div>
            </div>
            <ChevronDown
              className={`w-3 h-3 text-gray-400 shrink-0 transition-transform duration-200 ${
                showHlCreds ? "rotate-180" : ""
              }`}
            />
          </button>
        </div>

        {showOkxCreds && (
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2 animate-fade-in">
            <div className="font-semibold text-gray-900 dark:text-white">
              OKX 合约凭证（实盘跟单 + 信号采集）
            </div>
            <input
              type="text"
              value={okxApiKeyInput}
              onChange={(e) => setOkxApiKeyInput(e.target.value)}
              placeholder={
                myCreds?.exchange_okx?.configured
                  ? `OKX API Key（当前 ${myCreds.exchange_okx.api_key_masked || "已配置"}，留空保持）`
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
            {okxVenuePlugin && (
              <div className="pt-2 border-t border-surface-border">
                <PluginSchemaForm plugin={okxVenuePlugin} />
              </div>
            )}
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
                  ? `Binance API Key（当前 ${myCreds.exchange_binance.api_key_masked || "已配置"}，留空保持）`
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
            {showMartin && binanceVenuePlugin && (
              <div className="pt-2 border-t border-surface-border">
                <PluginSchemaForm plugin={binanceVenuePlugin} />
              </div>
            )}
          </div>
        )}

        {showHlCreds && (
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2 animate-fade-in">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-gray-900 dark:text-white">
                Hyperliquid 凭证（API Wallet）
              </span>
              {myCreds?.exchange_hyperliquid?.configured && (
                <button
                  type="button"
                  disabled={updateCredsMutation.isPending}
                  onClick={() =>
                    updateCredsMutation.mutate({
                      exchange_hyperliquid: { clear_credentials: true },
                    })
                  }
                  className="text-[11px] font-semibold text-[#e11d48] dark:text-[#f6465d]"
                >
                  清除
                </button>
              )}
            </div>
            <input
              type="text"
              value={hlWalletInput}
              onChange={(e) => setHlWalletInput(e.target.value)}
              placeholder={
                myCreds?.exchange_hyperliquid?.wallet_address
                  ? `主钱包（当前 ${shortAddr(myCreds.exchange_hyperliquid.wallet_address)}，留空保持）`
                  : "主钱包地址 0x...（留空默认用签名地址）"
              }
              className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
            />
            <input
              type="password"
              value={hlPrivateKeyInput}
              onChange={(e) => setHlPrivateKeyInput(e.target.value)}
              placeholder={
                myCreds?.exchange_hyperliquid?.configured
                  ? `API 私钥（当前 ${myCreds.exchange_hyperliquid.private_key_masked || "已配置"}，留空保持）`
                  : "API 钱包私钥（0x + 64位十六进制）"
              }
              className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
            />
            <input
              type="text"
              value={hlVaultInput}
              onChange={(e) => setHlVaultInput(e.target.value)}
              placeholder={
                myCreds?.exchange_hyperliquid?.vault_address
                  ? `Vault（当前 ${shortAddr(myCreds.exchange_hyperliquid.vault_address)}，留空保持）`
                  : "Vault / 子账户地址 0x...（选填）"
              }
              className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
            />
            {myCreds?.exchange_hyperliquid?.signer_address && (
              <div className="text-[10px] font-mono text-gray-500 dark:text-gray-400">
                签名地址: {shortAddr(myCreds.exchange_hyperliquid.signer_address)}
              </div>
            )}
            {hlVenuePlugin && (
              <div className="pt-2 border-t border-surface-border">
                <PluginSchemaForm plugin={hlVenuePlugin} />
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
              {exchangeTestResult.okx?.balance_usdt
                ? ` (${exchangeTestResult.okx.balance_usdt} U)`
                : ""}
              {exchangeTestResult.okx?.pos_mode ? ` [${exchangeTestResult.okx.pos_mode}]` : ""}
            </div>
            <div
              className={
                exchangeTestResult.binance?.ok
                  ? "text-[#008a52] dark:text-[#00c076]"
                  : "text-gray-500 dark:text-gray-400"
              }
            >
              Binance: {exchangeTestResult.binance?.message}
              {exchangeTestResult.binance?.balance_usdt
                ? ` (余额 ${exchangeTestResult.binance.balance_usdt} U)`
                : ""}
            </div>
            {exchangeTestResult.hyperliquid && (
              <div
                className={
                  exchangeTestResult.hyperliquid.agent_authorized === false
                    ? "text-amber-600 dark:text-amber-400 font-bold"
                    : exchangeTestResult.hyperliquid.ok
                    ? "text-[#008a52] dark:text-[#00c076]"
                    : "text-gray-500 dark:text-gray-400"
                }
              >
                HL: {exchangeTestResult.hyperliquid.message}
                {exchangeTestResult.hyperliquid.account_value_usd
                  ? ` (${exchangeTestResult.hyperliquid.account_value_usd} U)`
                  : ""}
              </div>
            )}
          </div>
        )}

        {routerVenuePlugin && (
          <div className="rounded-xl border border-surface-border bg-surface-subtle p-3 space-y-2">
            <div className="font-semibold text-gray-900 dark:text-white">实盘执行路由</div>
            <PluginSchemaForm plugin={routerVenuePlugin} />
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
