import { useEffect, useRef, useState } from "react";
import { Check, Copy } from "lucide-react";
import { emitIsland } from "@/components/motion/DynamicIsland";

interface CopyActionButtonProps {
  text: string;
  label?: string;
  successMessage?: string;
  title?: string;
  className?: string;
  iconOnly?: boolean;
}

export function CopyActionButton({
  text,
  label = "复制",
  successMessage = "已复制到剪贴板",
  title = "点击复制",
  className = "",
  iconOnly = false,
}: CopyActionButtonProps) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const handleCopy = async (e: React.MouseEvent<HTMLButtonElement>) => {
    e.stopPropagation();
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
      } else {
        const ta = document.createElement("textarea");
        ta.value = text;
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        document.body.removeChild(ta);
      }
      setCopied(true);
      emitIsland({ message: successMessage, tone: "success", durationMs: 1500 });
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
      timerRef.current = window.setTimeout(() => setCopied(false), 1600);
    } catch {
      emitIsland({ message: "复制失败，请手动复制", tone: "error", durationMs: 2000 });
    }
  };

  return (
    <button
      type="button"
      onClick={handleCopy}
      title={title}
      aria-label={title}
      className={`inline-flex items-center justify-center gap-1 rounded-lg border transition-all active:scale-95 ${
        copied
          ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
          : "bg-surface-subtle hover:bg-surface-hover text-gray-500 hover:text-gray-900 dark:text-gray-400 dark:hover:text-white border-surface-border"
      } ${iconOnly ? "p-1" : "px-2.5 py-1 text-xs font-semibold"} ${className}`}
    >
      {copied ? (
        <Check className="w-3.5 h-3.5 shrink-0" />
      ) : (
        <Copy className="w-3.5 h-3.5 shrink-0" />
      )}
      {!iconOnly && <span>{copied ? "已复制" : label}</span>}
    </button>
  );
}
