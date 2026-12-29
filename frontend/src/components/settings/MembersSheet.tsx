import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ChevronDown,
  KeyRound,
  PauseCircle,
  PlayCircle,
  Plus,
  Smartphone,
  Trash2,
  UserPlus,
} from "lucide-react";
import { api } from "@/lib/api";
import { formatGMT8DateTime } from "@/lib/date";
import { AdminUserCard, EnrollmentCodeResponse } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";

interface MembersSheetProps {
  open: boolean;
  onClose: () => void;
}

function parseOptionalInt(raw: string): number | null {
  const t = raw.trim();
  if (!t) return null;
  const n = Number(t);
  return Number.isFinite(n) && n >= 1 ? Math.round(n) : null;
}

export function MembersSheet({ open, onClose }: MembersSheetProps) {
  const queryClient = useQueryClient();
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [showCreateForm, setShowCreateForm] = useState(false);
  const [newName, setNewName] = useState("");
  const [newQuotaTraders, setNewQuotaTraders] = useState("");
  const [newQuotaMartin, setNewQuotaMartin] = useState("");
  const [newQuotaAlerts, setNewQuotaAlerts] = useState("");
  const [newQuotaDevices, setNewQuotaDevices] = useState("");
  const [issuedCode, setIssuedCode] = useState<{
    label: string;
    code: EnrollmentCodeResponse;
  } | null>(null);

  // Per-expanded-member quota edit drafts
  const [qTraders, setQTraders] = useState("");
  const [qMartin, setQMartin] = useState("");
  const [qAlerts, setQAlerts] = useState("");
  const [qDevices, setQDevices] = useState("");
  const [confirmAction, setConfirmAction] = useState<"suspend" | "delete" | null>(null);

  const { data, isLoading, refetch } = useQuery({
    queryKey: ["adminUsers"],
    queryFn: api.listAdminUsers,
    enabled: open,
  });

  const { data: memberDevicesData, refetch: refetchDevices } = useQuery({
    queryKey: ["adminMemberDevices", expandedId],
    queryFn: () => api.listAdminMemberDevices(expandedId!),
    enabled: open && Boolean(expandedId),
  });

  const createMutation = useMutation({
    mutationFn: () =>
      api.createAdminMember({
        display_name: newName.trim(),
        quota_max_traders: parseOptionalInt(newQuotaTraders),
        quota_max_martin_slots: parseOptionalInt(newQuotaMartin),
        quota_max_price_alerts: parseOptionalInt(newQuotaAlerts),
        quota_max_devices: parseOptionalInt(newQuotaDevices),
      }),
    onSuccess: async (res) => {
      setIssuedCode({
        label: `${res.user.display_name}（24 小时首次绑定码）`,
        code: {
          enrollment_code: res.enrollment_code,
          expires_at: res.expires_at,
          purpose: res.purpose,
        },
      });
      setNewName("");
      setNewQuotaTraders("");
      setNewQuotaMartin("");
      setNewQuotaAlerts("");
      setNewQuotaDevices("");
      setShowCreateForm(false);
      await refetch();
      emitIsland({ message: "成员已创建，请立即复制绑定码", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "创建失败", tone: "error" });
    },
  });

  const updateQuotaMutation = useMutation({
    mutationFn: (userId: string) =>
      api.updateAdminMember(userId, {
        quota_max_traders: parseOptionalInt(qTraders),
        quota_max_martin_slots: parseOptionalInt(qMartin),
        quota_max_price_alerts: parseOptionalInt(qAlerts),
        quota_max_devices: parseOptionalInt(qDevices),
      }),
    onSuccess: async () => {
      await refetch();
      emitIsland({ message: "配额已更新", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "更新失败", tone: "error" });
    },
  });

  const recoveryMutation = useMutation({
    mutationFn: (u: AdminUserCard) =>
      api.issueAdminRecoveryCode(u.id).then((code) => ({ u, code })),
    onSuccess: ({ u, code }) => {
      setIssuedCode({
        label: `${u.display_name}（24 小时恢复绑定码）`,
        code,
      });
      emitIsland({ message: "已生成恢复绑定码", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "生成失败", tone: "error" });
    },
  });

  const suspendMutation = useMutation({
    mutationFn: api.suspendAdminMember,
    onSuccess: async () => {
      setConfirmAction(null);
      await refetch();
      emitIsland({ message: "成员已停用（未强平交易所持仓）", tone: "warning" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "停用失败", tone: "error" });
    },
  });

  const resumeMutation = useMutation({
    mutationFn: api.resumeAdminMember,
    onSuccess: async () => {
      await refetch();
      emitIsland({ message: "成员已恢复", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "恢复失败", tone: "error" });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: api.deleteAdminMember,
    onSuccess: async () => {
      setConfirmAction(null);
      setExpandedId(null);
      await refetch();
      void queryClient.invalidateQueries({ queryKey: ["adminUsers"] });
      emitIsland({ message: "成员已删除（未强平交易所持仓）", tone: "warning" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "删除失败", tone: "error" });
    },
  });

  const revokeDeviceMutation = useMutation({
    mutationFn: ({ userId, deviceId }: { userId: string; deviceId: string }) =>
      api.revokeAdminMemberDevice(userId, deviceId),
    onSuccess: async () => {
      await Promise.all([refetchDevices(), refetch()]);
      emitIsland({ message: "已吊销成员设备", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "吊销失败", tone: "error" });
    },
  });

  const toggleExpand = (u: AdminUserCard) => {
    setConfirmAction(null);
    if (expandedId === u.id) {
      setExpandedId(null);
      return;
    }
    setExpandedId(u.id);
    setQTraders(u.quotas.max_traders != null ? String(u.quotas.max_traders) : "");
    setQMartin(u.quotas.max_martin_slots != null ? String(u.quotas.max_martin_slots) : "");
    setQAlerts(u.quotas.max_price_alerts != null ? String(u.quotas.max_price_alerts) : "");
    setQDevices(u.quotas.max_devices != null ? String(u.quotas.max_devices) : "");
  };

  const users = data?.users || [];
  const defaults = data?.default_quotas;
  const memberDevices = memberDevicesData?.devices || [];

  return (
    <BottomSheet
      open={open}
      onClose={() => {
        setIssuedCode(null);
        setConfirmAction(null);
        onClose();
      }}
      title="成员与配额管理"
      subtitle={data ? `共 ${users.length} 个账号` : undefined}
      maxWidthClass="sm:max-w-lg"
    >
      <div className="space-y-3 text-xs">
        {issuedCode && (
          <div className="rounded-xl border border-[#a3e9cb] dark:border-[#00c076]/35 bg-[#eafaf3] dark:bg-[#00c076]/12 p-3 space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 font-bold text-[#008a52] dark:text-[#00c076]">
                <KeyRound className="w-3.5 h-3.5" />
                <span>{issuedCode.label}</span>
              </span>
              <CopyActionButton
                text={issuedCode.code.enrollment_code}
                label="复制"
                successMessage="已复制绑定码"
                className="px-2 py-0.5 rounded border border-[#a3e9cb] dark:border-[#00c076]/40 bg-white/80 dark:bg-black/25 text-[10px] font-semibold"
              />
            </div>
            <div className="font-mono text-base font-extrabold tracking-widest text-gray-900 dark:text-white select-all">
              {issuedCode.code.enrollment_code}
            </div>
            <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
              到期: {formatGMT8DateTime(issuedCode.code.expires_at)}
            </div>
          </div>
        )}

        <div className="flex justify-end">
          <button
            type="button"
            onClick={() => setShowCreateForm((v) => !v)}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black font-semibold"
          >
            {showCreateForm ? <Plus className="w-3.5 h-3.5 rotate-45" /> : <UserPlus className="w-3.5 h-3.5" />}
            <span>{showCreateForm ? "收起" : "新增成员"}</span>
          </button>
        </div>

        {showCreateForm && (
          <div className="rounded-xl border border-surface-border bg-surface-subtle p-3 space-y-2.5">
            <input
              type="text"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              placeholder="成员显示名称 *"
              className="w-full px-3 py-2 rounded-lg border border-surface-border bg-surface text-xs text-gray-900 dark:text-white"
            />
            <div className="grid grid-cols-2 gap-2">
              <input
                type="number"
                min={1}
                value={newQuotaTraders}
                onChange={(e) => setNewQuotaTraders(e.target.value)}
                placeholder={`交易员上限 (${defaults?.max_traders ?? 20})`}
                className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
              />
              <input
                type="number"
                min={1}
                value={newQuotaMartin}
                onChange={(e) => setNewQuotaMartin(e.target.value)}
                placeholder={`马丁槽位 (${defaults?.max_martin_slots ?? 5})`}
                className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
              />
              <input
                type="number"
                min={1}
                value={newQuotaAlerts}
                onChange={(e) => setNewQuotaAlerts(e.target.value)}
                placeholder={`价格警报 (${defaults?.max_price_alerts ?? 50})`}
                className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
              />
              <input
                type="number"
                min={1}
                value={newQuotaDevices}
                onChange={(e) => setNewQuotaDevices(e.target.value)}
                placeholder={`设备上限 (${defaults?.max_devices ?? 5})`}
                className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
              />
            </div>
            <div className="flex justify-end">
              <button
                type="button"
                disabled={createMutation.isPending || !newName.trim()}
                onClick={() => createMutation.mutate()}
                className="px-3.5 py-1.5 rounded-lg bg-black dark:bg-white text-white dark:text-black font-semibold disabled:opacity-50"
              >
                {createMutation.isPending ? "创建中..." : "创建并生成邀请码"}
              </button>
            </div>
          </div>
        )}

        {isLoading ? (
          <div className="py-5 text-center text-gray-400">加载中...</div>
        ) : (
          <div className="space-y-2">
            {users.map((u) => {
              const isExpanded = expandedId === u.id;
              const isOwnerRow = u.role === "owner";
              const isSuspended = u.status === "suspended";
              return (
                <div
                  key={u.id}
                  className="rounded-xl border border-surface-border bg-surface-subtle p-3 space-y-2.5"
                >
                  <button
                    type="button"
                    onClick={() => !isOwnerRow && toggleExpand(u)}
                    className={`w-full text-left flex items-center justify-between gap-2 ${
                      isOwnerRow ? "cursor-default" : "cursor-pointer"
                    }`}
                  >
                    <div className="min-w-0 space-y-1">
                      <div className="flex items-center gap-1.5 flex-wrap">
                        <span className="font-bold text-gray-900 dark:text-white truncate">
                          {u.display_name}
                        </span>
                        <span
                          className={`px-1.5 py-0.5 rounded-full text-[10px] font-semibold ${
                            isOwnerRow
                              ? "bg-indigo-50 text-indigo-700 dark:bg-indigo-500/15 dark:text-indigo-300"
                              : isSuspended
                              ? "bg-[#fef1f2] text-[#e11d48] dark:bg-[#f6465d]/15 dark:text-[#f6465d]"
                              : "bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076]"
                          }`}
                        >
                          {isOwnerRow ? "主管理员" : isSuspended ? "已停用" : "正常"}
                        </span>
                      </div>
                      <div className="text-[10px] font-mono text-gray-500 dark:text-gray-400 flex flex-wrap gap-x-2.5 gap-y-0.5">
                        <span>设备 {u.summary.active_devices}/{u.quotas.effective_max_devices}</span>
                        <span>订阅 {u.summary.trader_subscriptions}/{u.quotas.effective_max_traders}</span>
                        <span>跟单持仓 {u.summary.active_copy_positions}</span>
                        <span>马丁 {u.summary.active_martin_slots}</span>
                        {u.summary.unread_error_alerts > 0 && (
                          <span className="text-[#e11d48] dark:text-[#f6465d]">
                            异常告警 {u.summary.unread_error_alerts}
                          </span>
                        )}
                      </div>
                    </div>
                    {!isOwnerRow && (
                      <ChevronDown
                        className={`w-4 h-4 text-gray-400 shrink-0 transition-transform ${
                          isExpanded ? "rotate-180" : ""
                        }`}
                      />
                    )}
                  </button>

                  {isExpanded && !isOwnerRow && (
                    <div className="pt-2.5 border-t border-surface-border space-y-3">
                      <div className="space-y-1.5">
                        <div className="text-[11px] font-semibold text-gray-500 dark:text-gray-400">
                          配额覆盖（留空用全局默认）
                        </div>
                        <div className="grid grid-cols-2 gap-2">
                          <input
                            type="number"
                            min={1}
                            value={qTraders}
                            onChange={(e) => setQTraders(e.target.value)}
                            placeholder={`交易员 (${defaults?.max_traders ?? 20})`}
                            className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
                          />
                          <input
                            type="number"
                            min={1}
                            value={qMartin}
                            onChange={(e) => setQMartin(e.target.value)}
                            placeholder={`马丁 (${defaults?.max_martin_slots ?? 5})`}
                            className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
                          />
                          <input
                            type="number"
                            min={1}
                            value={qAlerts}
                            onChange={(e) => setQAlerts(e.target.value)}
                            placeholder={`警报 (${defaults?.max_price_alerts ?? 50})`}
                            className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
                          />
                          <input
                            type="number"
                            min={1}
                            value={qDevices}
                            onChange={(e) => setQDevices(e.target.value)}
                            placeholder={`设备 (${defaults?.max_devices ?? 5})`}
                            className="px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
                          />
                        </div>
                        <div className="flex justify-end">
                          <button
                            type="button"
                            disabled={updateQuotaMutation.isPending}
                            onClick={() => updateQuotaMutation.mutate(u.id)}
                            className="px-3 py-1 rounded-lg bg-black dark:bg-white text-white dark:text-black text-[11px] font-semibold disabled:opacity-50"
                          >
                            保存配额
                          </button>
                        </div>
                      </div>

                      <div className="space-y-1.5">
                        <div className="text-[11px] font-semibold text-gray-500 dark:text-gray-400">
                          已绑定设备 ({memberDevices.length})
                        </div>
                        {memberDevices.length === 0 ? (
                          <div className="text-[11px] text-gray-400">暂无活跃设备</div>
                        ) : (
                          memberDevices.map((d) => (
                            <div
                              key={d.id}
                              className="flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface"
                            >
                              <div className="flex items-center gap-1.5 min-w-0 font-mono text-[10px]">
                                <Smartphone className="w-3.5 h-3.5 text-gray-400 shrink-0" />
                                <span className="truncate">
                                  {d.device_name || d.platform || d.fingerprint}
                                </span>
                              </div>
                              <button
                                type="button"
                                disabled={revokeDeviceMutation.isPending}
                                onClick={() =>
                                  revokeDeviceMutation.mutate({ userId: u.id, deviceId: d.id })
                                }
                                className="text-[10px] font-semibold text-[#e11d48] dark:text-[#f6465d] shrink-0"
                              >
                                吊销
                              </button>
                            </div>
                          ))
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-2 pt-1 border-t border-surface-border">
                        <button
                          type="button"
                          disabled={recoveryMutation.isPending}
                          onClick={() => recoveryMutation.mutate(u)}
                          className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-[11px] font-semibold text-gray-700 dark:text-gray-200"
                        >
                          <KeyRound className="w-3 h-3" />
                          <span>恢复绑定码</span>
                        </button>

                        {isSuspended ? (
                          <button
                            type="button"
                            disabled={resumeMutation.isPending}
                            onClick={() => resumeMutation.mutate(u.id)}
                            className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] text-[11px] font-semibold"
                          >
                            <PlayCircle className="w-3 h-3" />
                            <span>恢复成员</span>
                          </button>
                        ) : (
                          <button
                            type="button"
                            onClick={() =>
                              setConfirmAction(confirmAction === "suspend" ? null : "suspend")
                            }
                            className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-amber-300 dark:border-amber-500/40 bg-amber-50 dark:bg-amber-500/12 text-amber-800 dark:text-amber-300 text-[11px] font-semibold"
                          >
                            <PauseCircle className="w-3 h-3" />
                            <span>停用</span>
                          </button>
                        )}

                        <button
                          type="button"
                          onClick={() =>
                            setConfirmAction(confirmAction === "delete" ? null : "delete")
                          }
                          className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 text-[#e11d48] dark:text-[#f6465d] text-[11px] font-semibold"
                        >
                          <Trash2 className="w-3 h-3" />
                          <span>删除</span>
                        </button>
                      </div>

                      {confirmAction === "suspend" && (
                        <div className="rounded-lg border border-amber-300 dark:border-amber-500/40 bg-amber-50 dark:bg-amber-500/12 p-2.5 space-y-2">
                          <div className="text-[11px] font-semibold text-amber-800 dark:text-amber-300">
                            停用仅停止该成员的自动化任务并吊销会话，不会强平交易所持仓。
                          </div>
                          <SlideToConfirm
                            danger
                            label="向右滑动停用该成员"
                            confirmedLabel="停用中..."
                            isPending={suspendMutation.isPending}
                            resetKey={`suspend-${u.id}`}
                            onConfirm={() => suspendMutation.mutate(u.id)}
                          />
                        </div>
                      )}

                      {confirmAction === "delete" && (
                        <div className="rounded-lg border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 p-2.5 space-y-2">
                          <div className="text-[11px] font-semibold text-[#e11d48] dark:text-[#f6465d]">
                            删除仅清除本地记录并停止自动化，不会强平交易所持仓。
                          </div>
                          <SlideToConfirm
                            danger
                            label="向右滑动删除该成员"
                            confirmedLabel="删除中..."
                            isPending={deleteMutation.isPending}
                            resetKey={`delete-${u.id}`}
                            onConfirm={() => deleteMutation.mutate(u.id)}
                          />
                        </div>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </BottomSheet>
  );
}
