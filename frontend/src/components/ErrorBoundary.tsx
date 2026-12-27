import { Component, type ErrorInfo, type ReactNode } from "react";
import { AlertTriangle, RefreshCw, Trash2 } from "lucide-react";
import { clearQueryCache } from "@/lib/queryCache";

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  hasError: boolean;
  errorMessage: string;
}

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = {
    hasError: false,
    errorMessage: "",
  };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return {
      hasError: true,
      errorMessage: error?.message || "页面渲染时发生未知异常",
    };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error("Uncaught React render error:", error, info.componentStack);
  }

  private handleReload = () => {
    window.location.reload();
  };

  private handleResetCache = async () => {
    try {
      await clearQueryCache();
    } catch {
      // ignore storage errors
    }
    window.location.reload();
  };

  render(): ReactNode {
    if (!this.state.hasError) {
      return this.props.children;
    }

    return (
      <div className="min-h-dvh bg-background text-gray-900 dark:text-gray-100 flex items-center justify-center p-6">
        <div className="glass-panel rounded-2xl max-w-sm w-full p-6 text-center space-y-4">
          <div className="w-12 h-12 mx-auto rounded-2xl bg-[#fef1f2] dark:bg-[#f6465d]/15 text-[#f6465d] flex items-center justify-center">
            <AlertTriangle className="w-6 h-6" />
          </div>
          <div className="space-y-1.5">
            <h1 className="text-base font-bold">界面遇到了意外错误</h1>
            <p className="text-xs text-gray-500 dark:text-gray-400 break-words leading-relaxed">
              {this.state.errorMessage}
            </p>
          </div>
          <div className="space-y-2 pt-1">
            <button
              type="button"
              onClick={this.handleReload}
              className="w-full py-2.5 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-bold inline-flex items-center justify-center gap-1.5"
            >
              <RefreshCw className="w-3.5 h-3.5" />
              <span>重新加载</span>
            </button>
            <button
              type="button"
              onClick={() => void this.handleResetCache()}
              className="w-full py-2.5 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 inline-flex items-center justify-center gap-1.5"
            >
              <Trash2 className="w-3.5 h-3.5" />
              <span>清除本地缓存并重试</span>
            </button>
          </div>
        </div>
      </div>
    );
  }
}
