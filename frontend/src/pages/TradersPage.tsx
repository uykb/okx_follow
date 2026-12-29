import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { isOwnerUser } from "@/lib/role";
import { useSseAwareInterval } from "@/lib/useStateDeltaSync";
import { readClipboardText } from "@/lib/native";
import {
  AlertCircle,
  ClipboardPaste,
  Clock,
  Plus,
  RefreshCw,
  Star,
  Trash2,
} from "lucide-react";
import { AuthMeResponse, Trader, TraderCreatePayload } from "@/types";
import { formatGMT8DateTime } from "@/lib/date";
import { formatTraderRuleSizingBadge } from "@/lib/copySizing";
import { BottomSheet } from "@/components/BottomSheet";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import { TraderRuleSheet } from "@/components/copytrade/TraderRuleSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { CopyActionButton } from "@/components/motion/CopyActionButton";

export function TradersPage() {
  const queryClient = useQueryClient();
  const tradersInterval = useSseAwareInterval({
    fallbackMs: 5_000,
    connectedMs: 60_000,
  });
  const [isModalOpen, setIsModalOpen] = useState(false);
  const [pendingDeleteTrader, setPendingDeleteTrader] = useState<Trader | null>(null);
  const [editingRuleTrader, setEditingRuleTrader] = useState<Trader | null>(null);
  const [formError, setFormError] = useState<string | null>(null);

  const [formData, setFormData] = useState<TraderCreatePayload>({
    exchange: "okx",
    unique_code: "",
    nick_name: "",
  });

  const { data: meData } = useQuery<AuthMeResponse>({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    staleTime: 60_000,
  });
  const isOwner = isOwnerUser(meData);

  const { data: tradersData, isLoading } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 100 }),
    refetchInterval: tradersInterval,
  });

  const { data: featuredData } = useQuery({
    queryKey: ["featuredTraders"],
    queryFn: api.getFeaturedTraders,
    refetchInterval: tradersInterval,
  });

  const featuredItems = featuredData?.items || [];
  const featuredIds = new Set(featuredItems.map((f) => f.id));

  const toggleFeaturedMutation = useMutation({
    mutationFn: ({ traderId, featured }: { traderId: number; featured: boolean }) =>
      featured ? api.removeFeaturedTrader(traderId) : api.addFeaturedTrader(traderId),
    onSuccess: (_, vars) => {
      void queryClient.invalidateQueries({ queryKey: ["featuredTraders"] });
      emitIsland({
        message: vars.featured ? "已取消精选交易员" : "已设为精选交易员",
        tone: "success",
        durationMs: 1400,
      });
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "操作失败", tone: "error" });
    },
  });

  const createMutation = useMutation({
    mutationFn: api.createTrader,
    onSuccess: (created) => {
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      queryClient.invalidateQueries({ queryKey: ["featuredTraders"] });
      setIsModalOpen(false);
      setFormData({ exchange: "okx", unique_code: "", nick_name: "" });
      setFormError(null);
      emitIsland({
        message: `已添加监控: ${created.nick_name || created.unique_code}`,
        tone: "success",
      });
    },
    onError: (err: any) => {
      if (err?.isNetworkError) {
        queryClient.invalidateQueries({ queryKey: ["traders"] });
      }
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

  const followMutation = useMutation({
    mutationFn: (traderId: number) => api.setCopyTradeTarget(traderId, true),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] });
      queryClient.invalidateQueries({ queryKey: ["copytradeRisk"] });
      emitIsland({ message: "已加入跟单", tone: "success", durationMs: 1400 });
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "操作失败", tone: "error" });
    },
  });

  const handlePasteFromClipboard = async () => {
    try {
      const text = (await readClipboardText()).trim();
      if (!text) {
        emitIsland({ message: "剪贴板为空", tone: "warning", durationMs: 1600 });
        return;
      }
      setFormData((prev) => ({ ...prev, unique_code: text }));
      setFormError(null);
      emitIsland({ message: "已从剪贴板填入交易员链接/代码", tone: "success", durationMs: 1800 });
    } catch (err: any) {
      if (err?.message === "UNSUPPORTED") {
        emitIsland({ message: "当前环境不支持一键读取剪贴板，请手动粘贴", tone: "warning" });
      } else {
        emitIsland({ message: "无法读取剪贴板，请检查权限或手动粘贴", tone: "warning" });
      }
    }
  };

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

      {featuredItems.length > 0 && (
        <section className="bg-surface rounded-xl border border-surface-border p-3.5 space-y-2.5 shadow-sm">
          <div className="flex items-center gap-1.5 text-xs font-bold text-gray-900 dark:text-white">
            <Star className="w-3.5 h-3.5 text-amber-500 fill-amber-500" />
            <span>精选交易员</span>
          </div>
          <div className="flex flex-wrap gap-2">
            {featuredItems.map((f) => (
              <div
                key={f.id}
                className="flex items-center gap-2 px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface-subtle text-xs"
              >
                <span className="font-semibold text-gray-900 dark:text-white">
                  {f.nick_name || f.unique_code}
                </span>
                <span className="px-1 py-0.5 rounded text-[9px] font-mono uppercase bg-surface border border-surface-border text-gray-500">
                  {f.exchange === "binance_lead" ? "BN" : f.exchange}
                </span>
                {f.subscribed ? (
                  <span className="text-[10px] font-semibold text-[#008a52] dark:text-[#00c076]">
                    已订阅
                  </span>
                ) : (
                  <button
                    type="button"
                    disabled={createMutation.isPending}
                    onClick={() =>
                      createMutation.mutate({
                        exchange: f.exchange,
                        unique_code: f.unique_code,
                        nick_name: f.nick_name,
                      })
                    }
                    className="px-2 py-0.5 rounded-md bg-black dark:bg-white text-white dark:text-black text-[10px] font-semibold disabled:opacity-50"
                  >
                    订阅
                  </button>
                )}
              </div>
            ))}
          </div>
        </section>
      )}

      {/* Unified Responsive Cards */}
      <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
        {isLoading ? (
          <div className="md:col-span-2 bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            加载交易员中...
          </div>
        ) : traders.length === 0 ? (
          <div className="md:col-span-2 bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            暂无监控记录，点击上方按钮新增。
          </div>
        ) : (
          traders.map((t) => (
            <div
              key={t.id}
              className="bg-surface rounded-xl border border-surface-border p-4 shadow-sm space-y-3"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="font-mono text-xs font-bold text-gray-400">
                      #{t.slot_no ?? t.id}
                    </span>
                    <span className="text-base font-bold text-gray-900 dark:text-white truncate">
                      {t.nick_name || (
                        <span className="text-gray-400 italic font-normal">未命名交易员</span>
                      )}
                    </span>
                  </div>
                  <div className="flex items-center gap-1.5 mt-1 flex-wrap">
                    <span className="px-1.5 py-0.5 rounded text-[10px] font-mono uppercase bg-surface-hover text-gray-600 dark:text-gray-300 border border-surface-border">
                      {t.exchange === "binance_lead" ? "BINANCE" : t.exchange}
                    </span>
                    {t.source_mode === "shadow_ledger" && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-[#eef2ff] text-[#4f46e5] border border-[#c7d2fe] dark:bg-indigo-500/15 dark:text-indigo-300 dark:border-indigo-500/30">
                        推演
                      </span>
                    )}
                    {t.source_mode === "drift" && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-amber-50 text-amber-700 border border-amber-300 dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30">
                        漂移
                      </span>
                    )}
                    <span className="text-[11px] font-mono text-gray-500 dark:text-gray-400 break-all select-all">
                      {t.unique_code}
                    </span>
                    <CopyActionButton
                      text={t.unique_code}
                      iconOnly
                      title="复制交易员代码"
                      successMessage="已复制交易员代码"
                    />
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
                  <div className="flex items-center gap-1.5 flex-wrap">
                    {t.poll_tier === "burst" && t.effective_poll_interval != null ? (
                      <span className="px-1.5 py-0.5 rounded-full text-[10px] font-mono font-semibold bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30">
                        极速 {t.effective_poll_interval}s
                      </span>
                    ) : t.poll_tier === "eco" && t.effective_poll_interval != null ? (
                      <span className="px-1.5 py-0.5 rounded-full text-[10px] font-mono bg-surface-subtle text-gray-500 dark:text-gray-400 border border-surface-border">
                        节能 {t.effective_poll_interval}s
                      </span>
                    ) : (
                      <span className="font-mono font-semibold text-gray-700 dark:text-gray-300">
                        自适应 {t.effective_poll_interval ?? t.poll_interval}s
                      </span>
                    )}
                    {t.detected_equity_usd && (
                      <span className="px-1.5 py-0.5 rounded-full text-[10px] font-mono bg-surface-subtle text-gray-600 dark:text-gray-300 border border-surface-border">
                        权益 {Number(t.detected_equity_usd).toLocaleString("en-US", { maximumFractionDigits: 0 })} U
                      </span>
                    )}
                  </div>
                </div>
                <div>
                  <span className="text-gray-400 block text-[11px]">最后心跳 (GMT+8)</span>
                  <span className="font-mono text-gray-600 dark:text-gray-400 flex items-center gap-1">
                    <Clock className="w-3 h-3 text-gray-400 shrink-0" />
                    <span className="truncate">{formatGMT8DateTime(t.last_polled_at, "待触发")}</span>
                  </span>
                </div>
              </div>

              <div className="flex items-center justify-between gap-2 pt-2 border-t border-surface-border">
                <div className="flex items-center gap-1.5 min-w-0 flex-wrap">
                  {t.is_copy_target ? (
                    <button
                      type="button"
                      onClick={() => setEditingRuleTrader(t)}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30 text-[11px] font-semibold transition-colors hover:opacity-90"
                    >
                      <span>跟单中</span>
                      {(() => {
                        const badge = formatTraderRuleSizingBadge(t.copy_rule);
                        return badge ? <span className="font-mono">{badge}</span> : null;
                      })()}
                      {t.copy_rule?.enabled && t.copy_rule.reverse_copy && <span>反向</span>}
                      {t.copy_rule?.enabled && t.copy_rule.take_profit_pct != null && (
                        <span className="font-mono">TP{t.copy_rule.take_profit_pct}%</span>
                      )}
                    </button>
                  ) : (
                    <button
                      type="button"
                      disabled={followMutation.isPending}
                      onClick={() => followMutation.mutate(t.id)}
                      className="inline-flex items-center px-2.5 py-1 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-700 dark:text-gray-200 text-[11px] font-semibold transition-colors disabled:opacity-50"
                    >
                      跟单
                    </button>
                  )}
                </div>
                <div className="flex items-center gap-2 shrink-0">
                  {isOwner && (
                    <button
                      type="button"
                      onClick={() =>
                        toggleFeaturedMutation.mutate({
                          traderId: t.id,
                          featured: featuredIds.has(t.id),
                        })
                      }
                      disabled={toggleFeaturedMutation.isPending}
                      title={featuredIds.has(t.id) ? "取消精选" : "设为精选"}
                      aria-label={featuredIds.has(t.id) ? "取消精选" : "设为精选"}
                      className={`p-2 rounded-lg transition-colors ${
                        featuredIds.has(t.id)
                          ? "bg-amber-50 dark:bg-amber-500/15 text-amber-600 dark:text-amber-400"
                          : "bg-surface-hover text-gray-500 dark:text-gray-400 hover:text-amber-600"
                      }`}
                    >
                      <Star
                        className={`w-4 h-4 ${
                          featuredIds.has(t.id) ? "fill-amber-500 text-amber-500" : ""
                        }`}
                      />
                    </button>
                  )}
                  <button
                    onClick={() => syncMutation.mutate(t.id)}
                    disabled={syncMutation.isPending}
                    title="立即触发单次同步"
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
            </div>
          ))
        )}
      </div>

      <BottomSheet
        open={isModalOpen}
        onClose={() => setIsModalOpen(false)}
        title="添加监控交易员"
        disabled={createMutation.isPending}
      >
        <div className="space-y-4">
          {formError && (
            <div className="p-3 bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-lg text-[#e11d48] dark:text-[#f6465d] text-xs flex items-center gap-2">
              <AlertCircle className="w-4 h-4 shrink-0" />
              <span>{formError}</span>
            </div>
          )}

          <form onSubmit={handleSubmit} className="space-y-4 text-sm">
            <div className="grid grid-cols-3 gap-1.5">
              {(
                [
                  { id: "okx", label: "OKX" },
                  { id: "hyperliquid", label: "Hyperliquid" },
                  { id: "binance_lead", label: "Binance" },
                ] as const
              ).map((ex) => (
                <button
                  key={ex.id}
                  type="button"
                  onClick={() => setFormData({ ...formData, exchange: ex.id })}
                  className={`py-2 rounded-lg text-xs font-semibold border transition-colors ${
                    formData.exchange === ex.id
                      ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                      : "bg-surface-subtle text-gray-600 dark:text-gray-300 border-surface-border"
                  }`}
                >
                  {ex.label}
                </button>
              ))}
            </div>

            <div>
              <div className="flex items-center justify-between gap-2 mb-1">
                <label className="block text-gray-700 dark:text-gray-300 text-xs font-semibold">
                  {formData.exchange === "hyperliquid"
                    ? "钱包地址"
                    : formData.exchange === "binance_lead"
                    ? "Portfolio ID / 链接"
                    : "交易员代码 / 链接"}{" "}
                  <span className="text-red-500">*</span>
                </label>
                <button
                  type="button"
                  onClick={() => void handlePasteFromClipboard()}
                  className="inline-flex items-center gap-1 px-2 py-1 rounded-lg bg-surface-subtle hover:bg-surface-hover border border-surface-border text-[11px] font-semibold text-gray-700 dark:text-gray-200 transition-colors active:scale-95"
                >
                  <ClipboardPaste className="w-3 h-3" />
                  <span>粘贴</span>
                </button>
              </div>
              <input
                type="text"
                required
                placeholder={
                  formData.exchange === "hyperliquid"
                    ? "0x..."
                    : formData.exchange === "binance_lead"
                    ? "portfolioId 或带单详情链接"
                    : "uniqueCode / authorId / 分享链接"
                }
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
                placeholder="留空则自动拉取官方昵称"
                value={formData.nick_name}
                onChange={(e) => setFormData({ ...formData, nick_name: e.target.value })}
                className="w-full px-3 py-2 bg-surface-subtle border border-surface-border rounded-lg text-gray-900 dark:text-white text-xs placeholder:text-gray-400 dark:placeholder:text-gray-500 focus:outline-none focus:border-black dark:focus:border-white transition-colors"
              />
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
      </BottomSheet>

      <ConfirmSheet
        open={Boolean(pendingDeleteTrader)}
        onClose={() => setPendingDeleteTrader(null)}
        title="确认移除交易员"
        icon={<Trash2 className="w-5 h-5" />}
        danger
        confirmLabel="确认移除"
        pendingLabel="移除中..."
        isPending={deleteMutation.isPending}
        error={
          deleteMutation.isError
            ? (deleteMutation.error as Error)?.message || "移除失败，请重试"
            : null
        }
        maxWidthClass="sm:max-w-sm"
        description={
          pendingDeleteTrader && (
            <>
              确定移除{" "}
              <span className="font-mono font-semibold text-gray-900 dark:text-white">
                {pendingDeleteTrader.nick_name || pendingDeleteTrader.unique_code}
              </span>{" "}
              吗？移除后将立即停止对其{" "}
              {pendingDeleteTrader.exchange === "binance_lead"
                ? "BINANCE"
                : pendingDeleteTrader.exchange.toUpperCase()}{" "}
              仓位的轮询监控。
            </>
          )
        }
        onConfirm={() => {
          if (pendingDeleteTrader) deleteMutation.mutate(pendingDeleteTrader.id);
        }}
      />

      <TraderRuleSheet
        open={Boolean(editingRuleTrader)}
        onClose={() => setEditingRuleTrader(null)}
        trader={editingRuleTrader}
      />
    </div>
  );
}
