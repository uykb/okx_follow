import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import {
  AlertCircle,
  Clock,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import { Trader, TraderCreatePayload } from "@/types";
import { formatGMT8DateTime, formatGMT8Time } from "@/lib/date";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { CopyActionButton } from "@/components/motion/CopyActionButton";

export function TradersPage() {
  const queryClient = useQueryClient();
  const [isModalOpen, setIsModalOpen] = useState(false);
  const [pendingDeleteTrader, setPendingDeleteTrader] = useState<Trader | null>(null);
  const [formError, setFormError] = useState<string | null>(null);

  const [formData, setFormData] = useState<TraderCreatePayload>({
    exchange: "okx",
    unique_code: "",
    nick_name: "",
    poll_interval: 3,
  });

  const { data: tradersData, isLoading } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 50 }),
    refetchInterval: 3000,
  });

  useEffect(() => {
    if (!isModalOpen && !pendingDeleteTrader) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (pendingDeleteTrader && !deleteMutation.isPending) {
        setPendingDeleteTrader(null);
      } else if (isModalOpen && !createMutation.isPending) {
        setIsModalOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isModalOpen, pendingDeleteTrader]);

  const createMutation = useMutation({
    mutationFn: api.createTrader,
    onSuccess: (created) => {
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      setIsModalOpen(false);
      setFormData({ exchange: "okx", unique_code: "", nick_name: "", poll_interval: 3 });
      setFormError(null);
      emitIsland({
        message: `已添加监控: ${created.nick_name || created.unique_code}`,
        tone: "success",
      });
    },
    onError: (err: any) => {
      setFormError(err.message || "添加失败，请检查交易员唯一码或链接是否有效");
    },
  });

  const updateMutation = useMutation({
    mutationFn: ({ id, is_active }: { id: number; is_active: boolean }) =>
      api.updateTrader(id, { is_active }),
    onSuccess: (updated) => {
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      emitIsland({
        message: updated.is_active
          ? `已开启 ${updated.nick_name || updated.unique_code} 监控`
          : `已暂停 ${updated.nick_name || updated.unique_code} 监控`,
        tone: updated.is_active ? "success" : "warning",
        durationMs: 1800,
      });
    },
    onError: (err: any) => {
      emitIsland({ message: err.message || "状态切换失败", tone: "error" });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: api.deleteTrader,
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      setPendingDeleteTrader(null);
      emitIsland({ message: "已移除交易员监控", tone: "warning" });
    },
    onError: (err: any) => {
      emitIsland({ message: err.message || "移除失败", tone: "error" });
    },
  });

  const syncMutation = useMutation({
    mutationFn: api.syncTrader,
    onSuccess: (res) => {
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      queryClient.invalidateQueries({ queryKey: ["recentEvents"] });
      emitIsland({
        message: `同步完成：捕获 ${res.changes_detected} 条仓位变动`,
        tone: "success",
      });
    },
    onError: (err: any) => {
      emitIsland({ message: err.message || "同步失败", tone: "error" });
    },
  });

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!formData.unique_code.trim()) {
      setFormError("请输入交易员 uniqueCode、authorId 或 OKX 分享链接");
      return;
    }
    createMutation.mutate(formData);
  };

  const traders = tradersData?.items || [];

  return (
    <div className="space-y-4 md:space-y-6">
      <div className="flex justify-end">
        <button
          onClick={() => {
            setFormError(null);
            setIsModalOpen(true);
          }}
          className="flex items-center justify-center space-x-1.5 px-3.5 py-2 bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black rounded-xl text-xs font-semibold transition-all shadow-sm"
        >
          <Plus className="w-4 h-4" />
          <span>添加交易员</span>
        </button>
      </div>

      {/* Mobile Cards */}
      <div className="md:hidden space-y-3">
        {isLoading ? (
          <div className="bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            加载交易员中...
          </div>
        ) : traders.length === 0 ? (
          <div className="bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            暂无监控记录，点击上方按钮新增。
          </div>
        ) : (
          traders.map((t) => (
            <div
              key={t.id}
              className="bg-surface rounded-xl border border-surface-border p-4 shadow-sm space-y-3"
            >
              <div className="flex items-start justify-between gap-2">
                <div>
                  <div className="flex items-center gap-2">
                    <span className="font-mono text-xs font-bold text-gray-400">#{t.id}</span>
                    <span className="text-base font-bold text-gray-900 dark:text-white">
                      {t.nick_name || (
                        <span className="text-gray-400 italic font-normal">未命名交易员</span>
                      )}
                    </span>
                  </div>
                  <div className="flex items-center gap-1.5 mt-1">
                    <span className="px-1.5 py-0.5 rounded text-[10px] font-mono uppercase bg-surface-hover text-gray-600 dark:text-gray-300 border border-surface-border">
                      {t.exchange}
                    </span>
                    <span className="text-[11px] font-mono text-gray-500 dark:text-gray-400 break-all select-all">
                      {t.unique_code}
                    </span>
                  </div>
                </div>

                <MachinedToggle
                  size="sm"
                  checked={t.is_active}
                  disabled={updateMutation.isPending}
                  onChange={() => updateMutation.mutate({ id: t.id, is_active: !t.is_active })}
                  title={t.is_active ? "监控中（点击暂停）" : "已暂停（点击开启）"}
                  ariaLabel={t.is_active ? "暂停监控" : "开启监控"}
                />
              </div>

              <div className="grid grid-cols-2 gap-2 pt-2 border-t border-surface-border text-xs">
                <div>
                  <span className="text-gray-400 block text-[11px]">轮询频率</span>
                  <span className="font-mono font-semibold text-gray-700 dark:text-gray-300">
                    {t.poll_interval} 秒/次
                  </span>
                </div>
                <div>
                  <span className="text-gray-400 block text-[11px]">最新心跳 (GMT+8)</span>
                  <span className="font-mono text-gray-600 dark:text-gray-400 flex items-center gap-1">
                    <Clock className="w-3 h-3 text-gray-400" />
                    {formatGMT8Time(t.last_polled_at)}
                  </span>
                </div>
              </div>

              <div className="flex items-center justify-end gap-2 pt-2 border-t border-surface-border">
                <button
                  onClick={() => syncMutation.mutate(t.id)}
                  disabled={syncMutation.isPending}
                  title="立即同步"
                  aria-label="立即同步"
                  className="p-2 rounded-lg bg-surface-hover hover:bg-gray-200 dark:hover:bg-[#2a303c] text-gray-700 dark:text-gray-200 transition-colors"
                >
                  <RefreshCw
                    className={`w-4 h-4 ${syncMutation.isPending ? "animate-spin" : ""}`}
                  />
                </button>
                <button
                  onClick={() => setPendingDeleteTrader(t)}
                  title="移除监控"
                  aria-label="移除监控"
                  className="p-2 rounded-lg bg-red-50 dark:bg-[#f6465d]/15 hover:bg-red-100 dark:hover:bg-[#f6465d]/25 text-red-600 dark:text-[#f6465d] transition-colors"
                >
                  <Trash2 className="w-4 h-4" />
                </button>
              </div>
            </div>
          ))
        )}
      </div>

      {/* Desktop Table */}
      <div className="hidden md:block bg-surface rounded-xl border border-surface-border shadow-sm overflow-hidden">
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="bg-surface-subtle text-gray-500 dark:text-gray-400 text-xs font-semibold uppercase tracking-wider border-b border-surface-border">
              <tr>
                <th className="p-4">ID</th>
                <th className="p-4">交易员 / 别名</th>
                <th className="p-4">交易所</th>
                <th className="p-4">OKX UniqueCode / ID</th>
                <th className="p-4">轮询周期</th>
                <th className="p-4">活跃监控</th>
                <th className="p-4">最后心跳 (GMT+8)</th>
                <th className="p-4 text-right">操作</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-surface-border">
              {isLoading ? (
                <tr>
                  <td colSpan={8} className="p-8 text-center text-gray-500 dark:text-gray-400">
                    加载中...
                  </td>
                </tr>
              ) : traders.length === 0 ? (
                <tr>
                  <td colSpan={8} className="p-8 text-center text-gray-500 dark:text-gray-400">
                    暂无监控记录，点击右上角新增。
                  </td>
                </tr>
              ) : (
                traders.map((t) => (
                  <tr key={t.id} className="hover:bg-surface-hover/70 transition-colors">
                    <td className="p-4 font-mono text-gray-500 dark:text-gray-400 font-semibold">
                      #{t.id}
                    </td>
                    <td className="p-4 font-bold text-gray-900 dark:text-white">
                      {t.nick_name || <span className="text-gray-400 italic">未命名</span>}
                    </td>
                    <td className="p-4">
                      <span className="px-2 py-0.5 rounded text-[11px] font-mono uppercase bg-surface-hover text-gray-700 dark:text-gray-300 border border-surface-border font-medium">
                        {t.exchange}
                      </span>
                    </td>
                    <td className="p-4 font-mono text-gray-700 dark:text-gray-300 font-medium">
                      <div className="inline-flex items-center gap-1.5">
                        <span>{t.unique_code}</span>
                        <CopyActionButton
                          text={t.unique_code}
                          iconOnly
                          title="复制交易员代码"
                          successMessage="已复制交易员代码"
                        />
                      </div>
                    </td>
                    <td className="p-4 font-mono text-gray-600 dark:text-gray-400">
                      {t.poll_interval} 秒
                    </td>
                    <td className="p-4">
                      <MachinedToggle
                        size="sm"
                        checked={t.is_active}
                        disabled={updateMutation.isPending}
                        onChange={() => updateMutation.mutate({ id: t.id, is_active: !t.is_active })}
                        title={t.is_active ? "监控中（点击暂停）" : "已暂停（点击开启）"}
                        ariaLabel={t.is_active ? "暂停监控" : "开启监控"}
                      />
                    </td>
                    <td className="p-4 text-xs font-mono text-gray-500 dark:text-gray-400">
                      {formatGMT8DateTime(t.last_polled_at, "待触发")}
                    </td>
                    <td className="p-4 text-right space-x-1">
                      <button
                        onClick={() => syncMutation.mutate(t.id)}
                        disabled={syncMutation.isPending}
                        title="立即触发单次同步"
                        className="p-1.5 rounded-lg hover:bg-surface-hover text-gray-600 dark:text-gray-400 hover:text-black dark:hover:text-white transition-colors"
                      >
                        <RefreshCw
                          className={`w-4 h-4 ${syncMutation.isPending ? "animate-spin" : ""}`}
                        />
                      </button>
                      <button
                        onClick={() => setPendingDeleteTrader(t)}
                        title="移除监控"
                        className="p-1.5 rounded-lg hover:bg-red-50 dark:hover:bg-[#f6465d]/15 text-gray-400 hover:text-red-600 dark:hover:text-[#f6465d] transition-colors"
                      >
                        <Trash2 className="w-4 h-4" />
                      </button>
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>

      {isModalOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm p-4"
          onClick={() => !createMutation.isPending && setIsModalOpen(false)}
        >
          <div
            className="glass-panel animate-modal-in rounded-2xl max-w-md w-full p-5 md:p-6 space-y-4 max-h-[90vh] overflow-y-auto"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between pb-2 border-b border-surface-border">
              <h2 className="text-base font-bold text-gray-900 dark:text-white">
                添加 OKX 监控交易员
              </h2>
              <button
                type="button"
                disabled={createMutation.isPending}
                onClick={() => setIsModalOpen(false)}
                className="text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 transition-colors p-1 disabled:opacity-40"
              >
                <X className="w-5 h-5" />
              </button>
            </div>

            {formError && (
              <div className="p-3 bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-lg text-[#e11d48] dark:text-[#f6465d] text-xs flex items-center gap-2">
                <AlertCircle className="w-4 h-4 shrink-0" />
                <span>{formError}</span>
              </div>
            )}

            <form onSubmit={handleSubmit} className="space-y-4 text-sm">
              <div>
                <label className="block text-gray-700 dark:text-gray-300 text-xs font-semibold mb-1">
                  OKX 交易员代码 / 主页分享链接 <span className="text-red-500">*</span>
                </label>
                <input
                  type="text"
                  required
                  placeholder="支持 uniqueCode、authorId、实盘短链 (oyidl.co) 或 okx:// 链接"
                  value={formData.unique_code}
                  onChange={(e) => setFormData({ ...formData, unique_code: e.target.value })}
                  className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-lg text-gray-900 dark:text-white font-mono text-xs placeholder:text-gray-400 dark:placeholder:text-gray-500 focus:outline-none focus:border-black dark:focus:border-white transition-colors"
                />
              </div>

              <div>
                <label className="block text-gray-700 dark:text-gray-300 text-xs font-semibold mb-1">
                  交易员别名 / 备注昵称 (选填)
                </label>
                <input
                  type="text"
                  placeholder="留空则自动从 OKX 拉取官方昵称"
                  value={formData.nick_name}
                  onChange={(e) => setFormData({ ...formData, nick_name: e.target.value })}
                  className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-lg text-gray-900 dark:text-white text-xs placeholder:text-gray-400 dark:placeholder:text-gray-500 focus:outline-none focus:border-black dark:focus:border-white transition-colors"
                />
              </div>

              <div>
                <label className="block text-gray-700 dark:text-gray-300 text-xs font-semibold mb-1">
                  独立轮询间隔 (2~60 秒)
                </label>
                <input
                  type="number"
                  min={2}
                  max={60}
                  value={formData.poll_interval}
                  onChange={(e) =>
                    setFormData({ ...formData, poll_interval: parseInt(e.target.value) || 3 })
                  }
                  className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-lg text-gray-900 dark:text-white font-mono text-xs focus:outline-none focus:border-black dark:focus:border-white transition-colors"
                />
                <div className="flex items-center gap-1.5 mt-2">
                  {[2, 3, 5, 10].map((sec) => (
                    <button
                      key={sec}
                      type="button"
                      onClick={() => setFormData({ ...formData, poll_interval: sec })}
                      className={`px-2.5 py-1 rounded-md text-[11px] font-mono font-semibold border transition-colors ${
                        formData.poll_interval === sec
                          ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                          : "bg-surface-subtle border-surface-border text-gray-600 dark:text-gray-300 hover:bg-surface-hover"
                      }`}
                    >
                      {sec}s
                    </button>
                  ))}
                </div>
              </div>

              <div className="flex items-center justify-end space-x-2 pt-3 border-t border-surface-border">
                <button
                  type="button"
                  onClick={() => setIsModalOpen(false)}
                  className="px-4 py-2 rounded-lg bg-surface-hover hover:bg-gray-200 dark:hover:bg-[#2a303c] text-gray-700 dark:text-gray-300 font-medium text-xs transition-colors"
                >
                  取消
                </button>
                <button
                  type="submit"
                  disabled={createMutation.isPending}
                  className="px-4 py-2 rounded-lg bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black font-semibold text-xs shadow-sm transition-colors disabled:opacity-50"
                >
                  {createMutation.isPending ? "校验中..." : "确认添加"}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      {pendingDeleteTrader && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm p-4"
          onClick={() => !deleteMutation.isPending && setPendingDeleteTrader(null)}
        >
          <div
            className="glass-panel rounded-2xl max-w-sm w-full p-5 space-y-4 animate-modal-in"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-start gap-3">
              <div className="w-10 h-10 rounded-xl bg-red-50 dark:bg-[#f6465d]/15 text-red-600 dark:text-[#f6465d] flex items-center justify-center shrink-0">
                <Trash2 className="w-5 h-5" />
              </div>
              <div className="space-y-1 min-w-0">
                <h3 className="text-base font-bold text-gray-900 dark:text-white">
                  确认移除交易员
                </h3>
                <p className="text-xs text-gray-600 dark:text-gray-300 leading-relaxed break-words">
                  确定移除{" "}
                  <span className="font-mono font-semibold text-gray-900 dark:text-white">
                    {pendingDeleteTrader.nick_name || pendingDeleteTrader.unique_code}
                  </span>{" "}
                  吗？移除后将立即停止对其 OKX 仓位的轮询监控。
                </p>
              </div>
            </div>

            {deleteMutation.isError && (
              <div className="p-2.5 bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-lg text-[#e11d48] dark:text-[#f6465d] text-xs flex items-center gap-2">
                <AlertCircle className="w-4 h-4 shrink-0" />
                <span>{(deleteMutation.error as Error)?.message || "移除失败，请重试"}</span>
              </div>
            )}

            <div className="flex items-center justify-end gap-2 pt-2 border-t border-surface-border">
              <button
                type="button"
                disabled={deleteMutation.isPending}
                onClick={() => setPendingDeleteTrader(null)}
                className="px-4 py-2 rounded-lg bg-surface-hover hover:bg-gray-200 dark:hover:bg-[#2a303c] text-gray-700 dark:text-gray-300 font-medium text-xs transition-colors disabled:opacity-50"
              >
                取消
              </button>
              <button
                type="button"
                disabled={deleteMutation.isPending}
                onClick={() => deleteMutation.mutate(pendingDeleteTrader.id)}
                className="px-4 py-2 rounded-lg bg-[#e11d48] hover:bg-[#be123c] dark:bg-[#f6465d] dark:hover:bg-[#e11d48] text-white font-semibold text-xs shadow-sm transition-colors disabled:opacity-50"
              >
                {deleteMutation.isPending ? "移除中..." : "确认移除"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
