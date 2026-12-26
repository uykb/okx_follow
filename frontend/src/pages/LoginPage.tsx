import { useState } from "react";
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
import { AlertCircle, ArrowRight, Eye, EyeOff, Lock, Moon, Server, Sun } from "lucide-react";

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
      setErrorMsg(err.message || "口令认证失败，请检查输入");
      setIsLoading(false);
    }
  };

  return (
    <div className="min-h-[82vh] flex items-center justify-center relative px-3 overflow-hidden">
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

      <div className="glass-panel relative w-full max-w-md p-7 sm:p-8 rounded-2xl animate-modal-in">
        <button
          type="button"
          onClick={() => setShowServerConfig((v) => !v)}
          className="absolute top-4 right-4 p-2 rounded-xl text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 hover:bg-surface-hover transition-colors"
          title="配置后端服务地址"
          aria-label="配置后端服务地址"
        >
          <Server className="w-4 h-4" />
        </button>

        <div className="flex flex-col items-center text-center space-y-2.5 mb-7">
          <div className="w-14 h-14 rounded-2xl bg-black dark:bg-white flex items-center justify-center text-white dark:text-black font-extrabold text-lg tracking-tighter shadow-md ring-4 ring-black/5 dark:ring-white/10">
            OKX
          </div>
          <h1 className="text-2xl font-extrabold text-gray-900 dark:text-white tracking-tight">
            OKX Sentinel
          </h1>
          {activeHostLabel && (
            <span className="glass-pill px-2 py-0.5 rounded-full bg-surface-subtle border border-surface-border text-[11px] font-mono text-gray-500 dark:text-gray-400 max-w-full truncate">
              {activeHostLabel}
            </span>
          )}
        </div>

        {errorMsg && (
          <div className="mb-6 p-3 bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-xl flex items-center space-x-2.5 text-xs text-[#e11d48] dark:text-[#f6465d] font-medium">
            <AlertCircle className="w-4 h-4 flex-shrink-0" />
            <span>{errorMsg}</span>
          </div>
        )}

        <form onSubmit={handleSubmit} className="space-y-5">
          {showServerConfig && (
            <div className="space-y-1.5 animate-fade-in">
              <label className="block text-xs font-semibold text-gray-700 dark:text-gray-300">
                后端服务地址{nativeMode ? " *" : "（可选）"}
              </label>
              <div className="relative">
                <div className="absolute inset-y-0 left-0 pl-3.5 flex items-center pointer-events-none text-gray-400">
                  <Server className="w-4 h-4" />
                </div>
                <input
                  type="url"
                  value={apiBase}
                  onChange={(e) => setApiBase(e.target.value)}
                  placeholder="https://your-app.koyeb.app"
                  autoCapitalize="none"
                  autoCorrect="off"
                  spellCheck={false}
                  className="w-full pl-10 pr-3 py-2.5 bg-surface-subtle border border-surface-border rounded-xl text-xs text-gray-900 dark:text-white placeholder-gray-400 dark:placeholder-gray-500 focus:outline-none focus:border-black dark:focus:border-white focus:ring-2 focus:ring-black/5 dark:focus:ring-white/10 transition-all font-mono"
                />
              </div>
              <p className="text-[11px] text-gray-400 dark:text-gray-500">
                填入 Koyeb 或 VPS 地址后自动保存，切换服务器无需重装 APK。
              </p>
            </div>
          )}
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

          <button
            type="submit"
            disabled={isLoading}
            className="w-full py-2.5 px-4 bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 disabled:opacity-50 disabled:cursor-not-allowed text-white dark:text-black rounded-xl text-sm font-bold transition-all duration-200 active:scale-[0.985] flex items-center justify-center space-x-2 shadow-sm"
          >
            {isLoading ? (
              <div className="w-5 h-5 border-2 border-current/30 border-t-current rounded-full animate-spin" />
            ) : (
              <>
                <span>立即登入系统</span>
                <ArrowRight className="w-4 h-4" />
              </>
            )}
          </button>
        </form>
      </div>
    </div>
  );
}
