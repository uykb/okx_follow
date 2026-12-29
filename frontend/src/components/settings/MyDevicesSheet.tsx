import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  KeyRound,
  LogOut,
  Plus,
  RefreshCw,
  ShieldCheck,
  Smartphone,
  Trash2,
} from "lucide-react";
import { api } from "@/lib/api";
import { shouldShowPairingBanner } from "@/lib/role";
import { formatGMT8DateTime } from "@/lib/date";
import { AuthMeResponse, EnrollmentCodeResponse } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";

interface MyDevicesSheetProps {
  open: boolean;
  onClose: () => void;
}

export function MyDevicesSheet({ open, onClose }: MyDevicesSheetProps) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [confirmLogoutOpen, setConfirmLogoutOpen] = useState(false);
  const [confirmRevokeId, setConfirmRevokeId] = useState<string | null>(null);
  const [linkCode, setLinkCode] = useState<EnrollmentCodeResponse | null>(null);

  const me = queryClient.getQueryData<AuthMeResponse>(["auth", "me"]);

  const { data, isLoading, refetch } = useQuery({
    queryKey: ["myDevices"],
    queryFn: api.listMyDevices,
    enabled: open,
  });

  const rotateMutation = useMutation({
    mutationFn: api.rotateDeviceSession,
    onSuccess: async () => {
      emitIsland({ message: "会话已轮换", tone: "success" });
      await refetch();
    },
    onError: (err: Error) => {
      emitIsland({ message: `轮换失败: ${err.message}`, tone: "error" });
    },
  });

  const linkCodeMutation = useMutation({
    mutationFn: api.createSelfLinkCode,
    onSuccess: (res) => {
      setLinkCode(res);
      emitIsland({ message: "已生成 10 分钟设备绑定码", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "生成失败", tone: "error" });
    },
  });

  const revokeMutation = useMutation({
    mutationFn: api.revokeMyDevice,
    onSuccess: async () => {
      setConfirmRevokeId(null);
      emitIsland({ message: "已吊销该设备授权", tone: "success" });
      await refetch();
    },
    onError: (err: Error) => {
      emitIsland({ message: `吊销失败: ${err.message}`, tone: "error" });
    },
  });

  const logoutMutation = useMutation({
    mutationFn: () => api.logoutCurrentDevice(false),
    onSuccess: async () => {
      setConfirmLogoutOpen(false);
      queryClient.clear();
      onClose();
      navigate("/login", { replace: true });
    },
    onError: async (err: Error) => {
      emitIsland({ message: `登出时网络异常: ${err.message}`, tone: "warning" });
      queryClient.clear();
      onClose();
      navigate("/login", { replace: true });
    },
  });

  const devices = data?.devices || [];
  const maxDevices = data?.max_devices ?? me?.quotas?.max_devices ?? 5;
  const busy =
    rotateMutation.isPending ||
    linkCodeMutation.isPending ||
    revokeMutation.isPending ||
    logoutMutation.isPending;

  return (
    <BottomSheet
      open={open}
      onClose={() => {
        setConfirmLogoutOpen(false);
        setConfirmRevokeId(null);
        setLinkCode(null);
        onClose();
      }}
      title="我的设备与登出"
      subtitle={data ? `已绑定 ${devices.length} / ${maxDevices} 台设备` : undefined}
      disabled={busy}
      maxWidthClass="sm:max-w-lg"
    >
      <div className="space-y-3.5 text-xs">
        {shouldShowPairingBanner(me) && (
          <div className="rounded-xl border border-amber-300 dark:border-amber-500/40 bg-amber-50 dark:bg-amber-500/15 px-3 py-2 flex items-center gap-2 text-amber-900 dark:text-amber-200">
            <AlertTriangle className="w-4 h-4 shrink-0 text-amber-600 dark:text-amber-400" />
            <span className="font-semibold">
              PAIRING_MODE 仍处于开启状态，配对后请及时移除
            </span>
          </div>
        )}

        {linkCode && (
          <div className="rounded-xl border border-[#a3e9cb] dark:border-[#00c076]/35 bg-[#eafaf3] dark:bg-[#00c076]/12 p-3 space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 font-bold text-[#008a52] dark:text-[#00c076]">
                <KeyRound className="w-3.5 h-3.5" />
                <span>新设备绑定码（10 分钟单次有效）</span>
              </span>
              <CopyActionButton
                text={linkCode.enrollment_code}
                label="复制"
                successMessage="已复制新设备绑定码"
                className="px-2 py-0.5 rounded border border-[#a3e9cb] dark:border-[#00c076]/40 bg-white/80 dark:bg-black/25 text-[10px] font-semibold"
              />
            </div>
            <div className="font-mono text-base font-extrabold tracking-widest text-gray-900 dark:text-white select-all">
              {linkCode.enrollment_code}
            </div>
            <div className="text-[11px] text-gray-500 dark:text-gray-400 font-mono">
              到期: {formatGMT8DateTime(linkCode.expires_at)}
            </div>
          </div>
        )}

        <div className="space-y-2">
          {isLoading ? (
            <div className="py-5 text-center text-gray-400">加载中...</div>
          ) : devices.length === 0 ? (
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 text-gray-500 dark:text-gray-400 text-center">
              暂无已绑定设备
            </div>
          ) : (
            devices.map((dev) => {
              const isConfirming = confirmRevokeId === dev.id;
              return (
                <div
                  key={dev.id}
                  className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      {dev.is_current ? (
                        <ShieldCheck className="w-4 h-4 text-[#008a52] dark:text-[#00c076] shrink-0" />
                      ) : (
                        <Smartphone className="w-4 h-4 text-gray-400 shrink-0" />
                      )}
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 flex-wrap">
                          <span className="font-bold text-gray-900 dark:text-white truncate">
                            {dev.device_name || dev.platform || "受信任设备"}
                          </span>
                          {dev.is_current && (
                            <span className="px-1.5 py-0.5 rounded-full bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] text-[10px] font-semibold">
                              当前设备
                            </span>
                          )}
                        </div>
                        <div className="text-[10px] font-mono text-gray-500 dark:text-gray-400 truncate">
                          {dev.platform || "-"}
                          {dev.app_version ? ` v${dev.app_version}` : ""} · {dev.fingerprint}
                        </div>
                      </div>
                    </div>
                    {!dev.is_current && !isConfirming && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => setConfirmRevokeId(dev.id)}
                        className="p-1.5 rounded-lg border border-surface-border bg-surface hover:bg-red-50 dark:hover:bg-[#f6465d]/15 text-gray-500 hover:text-red-600 dark:hover:text-[#f6465d] transition-colors shrink-0"
                        title="吊销该设备"
                        aria-label="吊销该设备"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    )}
                  </div>

                  <div className="grid grid-cols-2 gap-2 text-[10px] text-gray-500 dark:text-gray-400 font-mono">
                    <div>绑定: {formatGMT8DateTime(dev.bound_at)}</div>
                    <div>活跃: {formatGMT8DateTime(dev.last_seen_at, "-")}</div>
                  </div>

                  {isConfirming && (
                    <div className="rounded-lg border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 p-2.5 flex items-center justify-between gap-2">
                      <span className="text-[11px] font-semibold text-[#e11d48] dark:text-[#f6465d]">
                        确认吊销该设备？其会话将立即失效
                      </span>
                      <div className="flex items-center gap-1.5 shrink-0">
                        <button
                          type="button"
                          onClick={() => setConfirmRevokeId(null)}
                          className="px-2 py-1 rounded-md border border-surface-border bg-surface text-[11px] font-semibold text-gray-700 dark:text-gray-200"
                        >
                          取消
                        </button>
                        <button
                          type="button"
                          disabled={revokeMutation.isPending}
                          onClick={() => revokeMutation.mutate(dev.id)}
                          className="px-2.5 py-1 rounded-md bg-[#e11d48] text-white text-[11px] font-semibold disabled:opacity-50"
                        >
                          吊销
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>

        <div className="grid grid-cols-2 gap-2 pt-1">
          <button
            type="button"
            disabled={busy || devices.length >= maxDevices}
            onClick={() => linkCodeMutation.mutate()}
            className="py-2.5 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold inline-flex items-center justify-center gap-1.5 disabled:opacity-50"
          >
            <Plus className="w-3.5 h-3.5" />
            <span>{linkCodeMutation.isPending ? "生成中..." : "新增设备绑定码"}</span>
          </button>

          <button
            type="button"
            disabled={busy}
            onClick={() => rotateMutation.mutate()}
            className="py-2.5 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-900 dark:text-white inline-flex items-center justify-center gap-1.5 disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${rotateMutation.isPending ? "animate-spin" : ""}`} />
            <span>{rotateMutation.isPending ? "轮换中..." : "轮换会话"}</span>
          </button>
        </div>

        <div className="pt-1 border-t border-surface-border">
          {confirmLogoutOpen ? (
            <div className="rounded-xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 p-3 space-y-2.5">
              <div className="text-[11px] text-[#e11d48] dark:text-[#f6465d] font-semibold leading-relaxed">
                退出登录将清除本机令牌、本地缓存与提醒游标；不会影响其他已绑定设备或后台监控。
              </div>
              <SlideToConfirm
                danger
                label="向右滑动退出本机登录"
                confirmedLabel="正在退出..."
                isPending={logoutMutation.isPending}
                resetKey="logout-current-device"
                onConfirm={() => logoutMutation.mutate()}
              />
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={logoutMutation.isPending}
                  onClick={() => setConfirmLogoutOpen(false)}
                  className="px-3 py-1.5 rounded-lg border border-surface-border bg-surface text-[11px] font-semibold text-gray-700 dark:text-gray-200"
                >
                  取消
                </button>
              </div>
            </div>
          ) : (
            <button
              type="button"
              disabled={busy}
              onClick={() => setConfirmLogoutOpen(true)}
              className="w-full py-2.5 rounded-xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 hover:bg-[#fee2e5] dark:hover:bg-[#f6465d]/20 text-[#e11d48] dark:text-[#f6465d] text-xs font-bold inline-flex items-center justify-center gap-1.5 transition-colors disabled:opacity-50"
            >
              <LogOut className="w-3.5 h-3.5" />
              <span>退出本机登录</span>
            </button>
          )}
        </div>
      </div>
    </BottomSheet>
  );
}
