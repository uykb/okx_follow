import { useCallback, useEffect, useState } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { useTheme } from "@/lib/theme";
import {
  getStoredApiBase,
  isNativeApp,
  normalizeApiBase,
  setStoredApiBase,
} from "@/lib/native";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
import {
  AlertCircle,
  ArrowRight,
  Eye,
  EyeOff,
  KeyRound,
  Lock,
  Moon,
  Server,
  Sparkles,
  Sun,
} from "lucide-react";

export function LoginPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [searchParams] = useSearchParams();
  const from = searchParams.get("from") || "/";
  const { theme, toggleTheme } = useTheme();
  const nativeMode = isNativeApp();

  const [apiBase, setApiBase] = useState(() => getStoredApiBase());
  const [showServerConfig, setShowServerConfig] = useState(
    () => nativeMode && !getStoredApiBase()
  );
  const [password, setPassword] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [isLoading, setIsLoading] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  // First-run setup mode detection
  const [setupRequired, setSetupRequired] = useState(false);
  const [serverPublicIp, setServerPublicIp] = useState<string | null>(null);
  const [checkingServer, setCheckingServer] = useState(false);
  const [setupCode, setSetupCode] = useState("");
  const [newAdminPassword, setNewAdminPassword] = useState("");
  const [okxKey, setOkxKey] = useState("");
  const [okxSecret, setOkxSecret] = useState("");
  const [okxPassphrase, setOkxPassphrase] = useState("");
  const [bnKey, setBnKey] = useState("");
  const [bnSecret, setBnSecret] = useState("");

  const probeServerMode = useCallback(async (urlInput: string) => {
    const cleaned = normalizeApiBase(urlInput);
    if (nativeMode && !cleaned) return;
    if (cleaned && !/^https?:\/\/[^/\s]+/i.test(cleaned)) return;
    setCheckingServer(true);
    try {
      const res = await api.pingHealthUrl(cleaned);
      if (res.ok) {
        const mode = res.data?.boot_mode || res.data?.data?.boot_mode;
        setSetupRequired(mode === "setup_required");
        setServerPublicIp(res.publicIp ?? res.data?.public_ip ?? res.data?.data?.public_ip ?? null);
      }
    } finally {
      setCheckingServer(false);
    }
  }, [nativeMode]);

  useEffect(() => {
    void probeServerMode(apiBase);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const activeHostLabel = (() => {
    const cleaned = normalizeApiBase(apiBase);
    if (!cleaned) return "";
    try {
      return new URL(cleaned).host;
    } catch {
      return cleaned;
    }
  })();

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleanedBase = normalizeApiBase(apiBase);
    if (nativeMode && !cleanedBase) {
      setShowServerConfig(true);
      setErrorMsg("请先填写后端服务地址（例如 https://xxx.koyeb.app）");
      return;
    }
    if (cleanedBase && !/^https?:\/\/[^/\s]+/i.test(cleanedBase)) {
      setShowServerConfig(true);
      setErrorMsg("服务端地址格式无效，须以 http:// 或 https:// 开头");
      return;
    }

    if (setupRequired) {
      if (!setupCode.trim()) {
        setErrorMsg("请输入 Koyeb 启动日志中的初始化校验码");
        return;
      }
      if (newAdminPassword.trim().length < 8) {
        setErrorMsg("管理员密码长度至少为 8 位");
        return;
      }
      setIsLoading(true);
      setErrorMsg(null);
      try {
        await setStoredApiBase(cleanedBase);
        await api.bootstrap({
          setup_code: setupCode.trim(),
          admin_password: newAdminPassword.trim(),
          okx_api_key: okxKey.trim() || undefined,
          okx_secret_key: okxSecret.trim() || undefined,
          okx_passphrase: okxPassphrase.trim() || undefined,
          binance_api_key: bnKey.trim() || undefined,
          binance_secret_key: bnSecret.trim() || undefined,
        });
        queryClient.setQueryData(["auth", "me"], { authenticated: true });
        navigate(from, { replace: true });
      } catch (err: any) {
        setErrorMsg(err.message || "初始化失败，请核对校验码");
        setIsLoading(false);
      }
      return;
    }

    if (!password.trim()) {
      setErrorMsg("请输入管理认证口令");
      return;
    }

    setIsLoading(true);
    setErrorMsg(null);

    try {
      await setStoredApiBase(cleanedBase);
      await api.login(password.trim());
      queryClient.setQueryData(["auth", "me"], { authenticated: true });
      navigate(from, { replace: true });
    } catch (err: any) {
      if (err?.status === 503) {
        setSetupRequired(true);
        void probeServerMode(cleanedBase);
      }
      setErrorMsg(err.message || "口令认证失败，请检查输入");
      setIsLoading(false);
    }
  };

  return (
    <div className="min-h-[82vh] flex items-center justify-center relative px-3 py-6 overflow-hidden">
      <div
        className="pointer-events-none absolute inset-0 glass-login-grid opacity-80"
        aria-hidden="true"
      />
      <div
        className="pointer-events-none absolute inset-x-0 top-8 mx-auto h-64 max-w-lg rounded-full bg-gradient-to-tr from-[#00c076]/12 via-transparent to-indigo-500/12 blur-3xl"
        aria-hidden="true"
      />
      <button
        onClick={toggleTheme}
        type="button"
        className="glass-surface fixed top-4 right-4 p-2 rounded-xl hover:bg-surface-hover text-gray-600 dark:text-gray-300 transition-all active:scale-95 flex items-center justify-center"
        title={theme === "dark" ? "切换为浅色风格" : "切换为深色风格"}
        aria-label="切换主题风格"
      >
        {theme === "dark" ? (
          <Sun className="w-4 h-4 text-amber-400" />
        ) : (
          <Moon className="w-4 h-4" />
        )}
      </button>

      <div className="glass-panel relative w-full max-w-md p-6 sm:p-8 rounded-2xl animate-modal-in">
        <button
          type="button"
          onClick={() => setShowServerConfig((v) => !v)}
          className="absolute top-4 right-4 p-2 rounded-xl text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 hover:bg-surface-hover transition-colors"
          title="配置后端服务地址"
          aria-label="配置后端服务地址"
        >
          <Server className="w-4 h-4" />
        </button>

        <div className="flex flex-col items-center text-center space-y-2.5 mb-6">
          <div className="w-14 h-14 rounded-2xl bg-black dark:bg-white flex items-center justify-center text-white dark:text-black font-extrabold text-lg tracking-tighter shadow-md ring-4 ring-black/5 dark:ring-white/10">
            OKX
          </div>
          <h1 className="text-2xl font-extrabold text-gray-900 dark:text-white tracking-tight">
            {setupRequired ? "首次初始化服务器" : "OKX Sentinel"}
          </h1>
          {activeHostLabel && (
            <span className="glass-pill px-2 py-0.5 rounded-full bg-surface-subtle border border-surface-border text-[11px] font-mono text-gray-500 dark:text-gray-400 max-w-full truncate">
              {activeHostLabel}
            </span>
          )}
        </div>

        {setupRequired && (
          <div className="mb-4 p-3 rounded-xl bg-amber-50 dark:bg-amber-500/12 border border-amber-200 dark:border-amber-500/30 text-[11px] text-amber-800 dark:text-amber-300 space-y-1.5">
            <div className="flex items-center gap-1.5 font-bold">
              <Sparkles className="w-3.5 h-3.5 shrink-0" />
              <span>检测到全新数据库，请先完成初始化（仅需一次）</span>
            </div>
            <p className="leading-relaxed">
              请在 Koyeb 启动日志中查找 <code className="font-mono font-bold">setup_code</code>，并设置管理员登录密码。交易所 API 可留空，稍后在设置页录入。
            </p>
            {serverPublicIp && (
              <div className="pt-1 border-t border-amber-200/70 dark:border-amber-500/25 flex items-center justify-between gap-2">
                <span className="font-mono">
                  公网 IP: <strong>{serverPublicIp}</strong>
                </span>
                <CopyActionButton
                  text={serverPublicIp}
                  label="复制"
                  successMessage="已复制服务器公网 IP"
                  className="px-2 py-0.5 rounded border border-amber-300 dark:border-amber-500/40 bg-white/70 dark:bg-black/25 text-[10px] font-semibold"
                />
              </div>
            )}
          </div>
        )}

        {errorMsg && (
          <div className="mb-5 p-3 bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-xl flex items-center space-x-2.5 text-xs text-[#e11d48] dark:text-[#f6465d] font-medium">
            <AlertCircle className="w-4 h-4 flex-shrink-0" />
            <span>{errorMsg}</span>
          </div>
        )}

        <form onSubmit={handleSubmit} className="space-y-4">
          {showServerConfig && (
            <div className="space-y-1.5 animate-fade-in">
              <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
                后端服务地址{nativeMode ? " *" : "（可选）"}
              </label>
              <div className="flex gap-2">
                <div className="relative flex-1">
                  <div className="absolute inset-y-0 left-0 pl-3.5 flex items-center pointer-events-none text-gray-400">
                    <Server className="w-4 h-4" />
                  </div>
                  <input
                    type="url"
                    value={apiBase}
                    onChange={(e) => setApiBase(e.target.value)}
                    onBlur={() => void probeServerMode(apiBase)}
                    placeholder="https://your-app.koyeb.app"
                    autoCapitalize="none"
                    autoCorrect="off"
                    spellCheck={false}
                    className="w-full pl-10 pr-3 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-xs text-gray-900 dark:text-white placeholder-gray-400 dark:placeholder-gray-500 focus:outline-none focus:border-black dark:focus:border-white focus:ring-2 focus:ring-black/5 dark:focus:ring-white/10 transition-all font-mono"
                  />
                </div>
                <button
                  type="button"
                  disabled={checkingServer}
                  onClick={() => void probeServerMode(apiBase)}
                  className="px-3 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-[11px] font-semibold text-gray-600 dark:text-gray-300 shrink-0 disabled:opacity-50"
                >
                  {checkingServer ? "检测中" : "检测"}
                </button>
              </div>
              <p className="text-[11px] text-gray-400 dark:text-gray-500">
                填入 Koyeb 或 VPS 地址后自动保存，切换服务器无需重装 APK。
              </p>
            </div>
          )}

          {setupRequired ? (
            <div className="space-y-3">
              <div className="space-y-1">
                <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
                  初始化校验码 (setup_code) *
                </label>
                <div className="relative">
                  <KeyRound className="w-4 h-4 text-gray-400 absolute left-3.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                  <input
                    type="text"
                    value={setupCode}
                    onChange={(e) => setSetupCode(e.target.value)}
                    placeholder="8 位日志校验码"
                    autoCapitalize="characters"
                    autoCorrect="off"
                    className="w-full pl-10 pr-3 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-sm font-mono uppercase text-gray-900 dark:text-white focus:outline-none focus:border-black dark:focus:border-white"
                  />
                </div>
              </div>

              <div className="space-y-1">
                <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
                  设置管理员密码（至少 8 位）*
                </label>
                <div className="relative">
                  <Lock className="w-4 h-4 text-gray-400 absolute left-3.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                  <input
                    type={showPassword ? "text" : "password"}
                    value={newAdminPassword}
                    onChange={(e) => setNewAdminPassword(e.target.value)}
                    placeholder="设置强密码..."
                    className="w-full pl-10 pr-10 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-sm font-mono text-gray-900 dark:text-white focus:outline-none focus:border-black dark:focus:border-white"
                  />
                  <button
                    type="button"
                    onClick={() => setShowPassword(!showPassword)}
                    className="absolute inset-y-0 right-0 pr-3.5 flex items-center text-gray-400 hover:text-gray-700 dark:hover:text-gray-200"
                  >
                    {showPassword ? <EyeOff className="w-4 h-4" /> : <Eye className="w-4 h-4" />}
                  </button>
                </div>
              </div>

              <div className="pt-2 border-t border-surface-border space-y-2">
                <p className="text-[11px] font-semibold text-gray-500 dark:text-gray-400">
                  可选：立即填入交易所 API（也可初始化后在设置页录入）
                </p>
                <div className="grid grid-cols-1 gap-2">
                  <input
                    type="text"
                    value={okxKey}
                    onChange={(e) => setOkxKey(e.target.value)}
                    placeholder="OKX API Key（可选）"
                    className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-xl text-xs font-mono text-gray-900 dark:text-white"
                  />
                  <input
                    type="password"
                    value={okxSecret}
                    onChange={(e) => setOkxSecret(e.target.value)}
                    placeholder="OKX Secret Key（可选）"
                    className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-xl text-xs font-mono text-gray-900 dark:text-white"
                  />
                  <input
                    type="password"
                    value={okxPassphrase}
                    onChange={(e) => setOkxPassphrase(e.target.value)}
                    placeholder="OKX Passphrase（可选）"
                    className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-xl text-xs font-mono text-gray-900 dark:text-white"
                  />
                  <input
                    type="text"
                    value={bnKey}
                    onChange={(e) => setBnKey(e.target.value)}
                    placeholder="币安合约 API Key（可选，严禁提现权限）"
                    className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-xl text-xs font-mono text-gray-900 dark:text-white"
                  />
                  <input
                    type="password"
                    value={bnSecret}
                    onChange={(e) => setBnSecret(e.target.value)}
                    placeholder="币安合约 Secret Key（可选）"
                    className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-xl text-xs font-mono text-gray-900 dark:text-white"
                  />
                </div>
              </div>
            </div>
          ) : (
            <div className="space-y-1.5">
              <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
                管理员访问口令
              </label>
              <div className="relative">
                <div className="absolute inset-y-0 left-0 pl-3.5 flex items-center pointer-events-none text-gray-400">
                  <Lock className="w-4 h-4" />
                </div>
                <input
                  type={showPassword ? "text" : "password"}
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder="请输入管理员口令..."
                  autoFocus={!nativeMode}
                  className="w-full pl-10 pr-10 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-sm text-gray-900 dark:text-white placeholder-gray-400 dark:placeholder-gray-500 focus:outline-none focus:border-black dark:focus:border-white focus:ring-2 focus:ring-black/5 dark:focus:ring-white/10 transition-all font-mono"
                />
                <button
                  type="button"
                  onClick={() => setShowPassword(!showPassword)}
                  className="absolute inset-y-0 right-0 pr-3.5 flex items-center text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 transition-colors"
                >
                  {showPassword ? <EyeOff className="w-4 h-4" /> : <Eye className="w-4 h-4" />}
                </button>
              </div>
            </div>
          )}

          <button
            type="submit"
            disabled={isLoading}
            className="w-full py-2.5 px-4 bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 disabled:opacity-50 disabled:cursor-not-allowed text-white dark:text-black rounded-xl text-sm font-bold transition-all duration-200 active:scale-[0.985] flex items-center justify-center space-x-2 shadow-sm"
          >
            {isLoading ? (
              <div className="w-5 h-5 border-2 border-current/30 border-t-current rounded-full animate-spin" />
            ) : (
              <>
                <span>{setupRequired ? "完成初始化并登入" : "立即登入系统"}</span>
                <ArrowRight className="w-4 h-4" />
              </>
            )}
          </button>
        </form>
      </div>
    </div>
  );
}
