import { useCallback, useEffect, useRef, useState } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { resolveInitialLoginMode } from "@/lib/role";
import { useTheme } from "@/lib/theme";
import {
  getStoredApiBase,
  isNativeApp,
  normalizeApiBase,
  setStoredApiBase,
} from "@/lib/native";
import { BottomSheet } from "@/components/BottomSheet";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
import appIconUrl from "@/assets/app-icon.png";
import {
  AlertCircle,
  ArrowRight,
  KeyRound,
  Moon,
  RefreshCw,
  Server,
  ShieldCheck,
  Sparkles,
  Sun,
} from "lucide-react";

type ServerAuthState = "unknown" | "pairing" | "enrollment" | "error";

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
  const [pairingCode, setPairingCode] = useState("");
  const [enrollmentCode, setEnrollmentCode] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const [serverState, setServerState] = useState<ServerAuthState>("unknown");
  const [serverPublicIp, setServerPublicIp] = useState<string | null>(null);
  const [checkingServer, setCheckingServer] = useState(false);
  const [isBootstrapMode, setIsBootstrapMode] = useState(false);
  const autoTriedRef = useRef(false);

  const attemptDeviceLogin = useCallback(
    async (baseUrl: string, silent: boolean) => {
      setIsLoading(true);
      if (!silent) setErrorMsg(null);
      try {
        await setStoredApiBase(baseUrl);
        await api.deviceLogin();
        await queryClient.invalidateQueries({ queryKey: ["auth", "me"] });
        navigate(from, { replace: true });
      } catch (err: any) {
        if (!silent) {
          setErrorMsg(err?.message || "本机未授权或已被替换");
        }
        setIsLoading(false);
      }
    },
    [from, navigate, queryClient]
  );

  const probeServerMode = useCallback(
    async (urlInput: string, allowAutoLogin = false) => {
      const cleaned = normalizeApiBase(urlInput);
      if (nativeMode && !cleaned) return;
      if (cleaned && !/^https?:\/\/[^/\s]+/i.test(cleaned)) return;
      setCheckingServer(true);
      setErrorMsg(null);
      try {
        const res = await api.pingHealthUrl(cleaned);
        if (!res.ok) {
          setServerState("error");
          setErrorMsg(res.error || "无法连接服务器");
          return;
        }
        const mode = res.data?.boot_mode || res.data?.data?.boot_mode;
        const initialMode = resolveInitialLoginMode(res.data);
        setIsBootstrapMode(mode === "setup_required");
        setServerPublicIp(
          res.publicIp ?? res.data?.public_ip ?? res.data?.data?.public_ip ?? null
        );
        if (initialMode === "pairing") {
          setServerState("pairing");
        } else {
          setServerState("enrollment");
          if (allowAutoLogin && !autoTriedRef.current) {
            autoTriedRef.current = true;
            void attemptDeviceLogin(cleaned, true);
          }
        }
      } finally {
        setCheckingServer(false);
      }
    },
    [attemptDeviceLogin, nativeMode]
  );

  useEffect(() => {
    void probeServerMode(apiBase, true);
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

  const handlePairSubmit = async (e: React.FormEvent) => {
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
    if (!pairingCode.trim()) {
      setErrorMsg("请输入服务端启动日志中的 8 位配对码");
      return;
    }

    setIsLoading(true);
    setErrorMsg(null);
    try {
      await setStoredApiBase(cleanedBase);
      await api.pairDevice(pairingCode.trim());
      await queryClient.invalidateQueries({ queryKey: ["auth", "me"] });
      navigate(from, { replace: true });
    } catch (err: any) {
      setErrorMsg(err?.message || "配对失败，请核对配对码");
      setIsLoading(false);
    }
  };

  const handleEnrollSubmit = async (e: React.FormEvent) => {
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
    if (!enrollmentCode.trim()) {
      setErrorMsg("请输入主管理员发放或本人生成的绑定码");
      return;
    }

    setIsLoading(true);
    setErrorMsg(null);
    try {
      await setStoredApiBase(cleanedBase);
      await api.enrollDevice(enrollmentCode.trim());
      await queryClient.invalidateQueries({ queryKey: ["auth", "me"] });
      navigate(from, { replace: true });
    } catch (err: any) {
      setErrorMsg(err?.message || "绑定失败，请核对绑定码是否有效或已过期");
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
        className="glass-surface fixed top-[calc(1rem+env(safe-area-inset-top))] right-4 p-2 rounded-xl hover:bg-surface-hover text-gray-600 dark:text-gray-300 transition-all active:scale-95 flex items-center justify-center"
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
          <img
            src={appIconUrl}
            alt="CoinSent"
            className="w-14 h-14 rounded-2xl object-cover shadow-md ring-4 ring-black/5 dark:ring-white/10"
          />
          <h1 className="text-2xl font-extrabold text-gray-900 dark:text-white tracking-tight">
            {serverState === "pairing"
              ? isBootstrapMode
                ? "首次绑定设备"
                : "重新配对设备"
              : "CoinSent"}
          </h1>
          {activeHostLabel && (
            <span className="glass-pill px-2 py-0.5 rounded-full bg-surface-subtle border border-surface-border text-[11px] font-mono text-gray-500 dark:text-gray-400 max-w-full truncate">
              {activeHostLabel}
            </span>
          )}
        </div>

        {serverState === "pairing" && serverPublicIp && (
          <div className="mb-4 p-3 rounded-xl bg-amber-50 dark:bg-amber-500/12 border border-amber-200 dark:border-amber-500/30 text-[11px] text-amber-800 dark:text-amber-300 space-y-1.5">
            <div className="flex items-center gap-1.5 font-bold">
              <Sparkles className="w-3.5 h-3.5 shrink-0" />
              <span>配对窗口已开放</span>
            </div>
            <div className="flex items-center justify-between gap-2">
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
          </div>
        )}

        {errorMsg && (
          <div className="mb-5 p-3 bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-xl flex items-center space-x-2.5 text-xs text-[#e11d48] dark:text-[#f6465d] font-medium">
            <AlertCircle className="w-4 h-4 flex-shrink-0" />
            <span>{errorMsg}</span>
          </div>
        )}

        {serverState === "pairing" ? (
          <form onSubmit={handlePairSubmit} className="space-y-4">
            <div className="space-y-1.5">
              <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
                配对校验码 (pairing_code)
              </label>
              <div className="relative">
                <KeyRound className="w-4 h-4 text-gray-400 absolute left-3.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                <input
                  type="text"
                  value={pairingCode}
                  onChange={(e) => setPairingCode(e.target.value)}
                  placeholder="8 位日志配对码"
                  autoCapitalize="characters"
                  autoCorrect="off"
                  spellCheck={false}
                  autoFocus={!nativeMode}
                  className="w-full pl-10 pr-3 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-sm font-mono uppercase text-gray-900 dark:text-white focus:outline-none focus:border-black dark:focus:border-white"
                />
              </div>
            </div>

            <button
              type="submit"
              disabled={isLoading}
              className="w-full py-2.5 px-4 bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 disabled:opacity-50 disabled:cursor-not-allowed text-white dark:text-black rounded-xl text-sm font-bold transition-all duration-200 active:scale-[0.985] flex items-center justify-center space-x-2 shadow-sm"
            >
              {isLoading ? (
                <div className="w-5 h-5 border-2 border-current/30 border-t-current rounded-full animate-spin" />
              ) : (
                <>
                  <span>绑定本机并进入</span>
                  <ArrowRight className="w-4 h-4" />
                </>
              )}
            </button>

            <button
              type="button"
              onClick={() => {
                setErrorMsg(null);
                setServerState("enrollment");
              }}
              className="w-full py-2 px-4 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 transition-colors"
            >
              我有成员绑定码 / 邀请码
            </button>
          </form>
        ) : (
          <div className="space-y-4">
            <form onSubmit={handleEnrollSubmit} className="space-y-3">
              <div className="space-y-1.5">
                <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
                  绑定码 / 邀请码
                </label>
                <div className="relative">
                  <KeyRound className="w-4 h-4 text-gray-400 absolute left-3.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                  <input
                    type="text"
                    value={enrollmentCode}
                    onChange={(e) => setEnrollmentCode(e.target.value)}
                    placeholder="输入绑定码（首次绑定或新增设备）"
                    autoCapitalize="characters"
                    autoCorrect="off"
                    spellCheck={false}
                    className="w-full pl-10 pr-3 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-sm font-mono uppercase text-gray-900 dark:text-white focus:outline-none focus:border-black dark:focus:border-white"
                  />
                </div>
              </div>

              <button
                type="submit"
                disabled={isLoading}
                className="w-full py-2.5 px-4 bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 disabled:opacity-50 text-white dark:text-black rounded-xl text-sm font-bold transition-all duration-200 active:scale-[0.985] flex items-center justify-center space-x-2 shadow-sm"
              >
                {isLoading ? (
                  <div className="w-5 h-5 border-2 border-current/30 border-t-current rounded-full animate-spin" />
                ) : (
                  <>
                    <span>使用绑定码登录</span>
                    <ArrowRight className="w-4 h-4" />
                  </>
                )}
              </button>
            </form>

            <div className="grid grid-cols-2 gap-2 pt-1 border-t border-surface-border">
              <button
                type="button"
                disabled={isLoading || checkingServer}
                onClick={() => void attemptDeviceLogin(normalizeApiBase(apiBase), false)}
                className="py-2 px-3 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-[11px] font-semibold text-gray-700 dark:text-gray-200 flex items-center justify-center gap-1.5 disabled:opacity-50"
              >
                <ShieldCheck className="w-3.5 h-3.5" />
                <span>重试设备认证</span>
              </button>

              <button
                type="button"
                disabled={checkingServer}
                onClick={() => void probeServerMode(apiBase, false)}
                className="py-2 px-3 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-[11px] font-semibold text-gray-700 dark:text-gray-200 flex items-center justify-center gap-1.5 disabled:opacity-50"
              >
                <RefreshCw className={`w-3.5 h-3.5 ${checkingServer ? "animate-spin" : ""}`} />
                <span>{checkingServer ? "检测中..." : "检测服务状态"}</span>
              </button>
            </div>
          </div>
        )}
      </div>

      <BottomSheet
        open={showServerConfig}
        onClose={() => setShowServerConfig(false)}
        title="后端服务地址"
        maxWidthClass="sm:max-w-sm"
        footer={
          <div className="flex items-center justify-end gap-2">
            <button
              type="button"
              disabled={checkingServer}
              onClick={() => void probeServerMode(apiBase, false)}
              className="px-3.5 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
            >
              {checkingServer ? "检测中..." : "检测连接"}
            </button>
            <button
              type="button"
              onClick={() => {
                void probeServerMode(apiBase, false);
                setShowServerConfig(false);
              }}
              className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:text-black dark:hover:bg-gray-200 text-white text-xs font-bold"
            >
              完成
            </button>
          </div>
        }
      >
        <div className="space-y-2">
          <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
            服务地址{nativeMode ? " *" : "（可选）"}
          </label>
          <div className="relative">
            <div className="absolute inset-y-0 left-0 pl-3.5 flex items-center pointer-events-none text-gray-400">
              <Server className="w-4 h-4" />
            </div>
            <input
              type="url"
              value={apiBase}
              onChange={(e) => setApiBase(e.target.value)}
              onBlur={() => void probeServerMode(apiBase, false)}
              placeholder="https://your-app.koyeb.app"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              className="w-full pl-10 pr-3 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-xs text-gray-900 dark:text-white placeholder-gray-400 dark:placeholder-gray-500 focus:outline-none focus:border-black dark:focus:border-white focus:ring-2 focus:ring-black/5 dark:focus:ring-white/10 transition-all font-mono"
            />
          </div>
        </div>
      </BottomSheet>
    </div>
  );
}
