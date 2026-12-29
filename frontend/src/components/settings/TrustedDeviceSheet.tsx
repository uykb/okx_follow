import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, RefreshCw, ShieldCheck, Unlink } from "lucide-react";
import { api } from "@/lib/api";
import { clearQueryCache } from "@/lib/queryCache";
import { formatGMT8DateTime } from "@/lib/date";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";

interface TrustedDeviceSheetProps {
  open: boolean;
  onClose: () => void;
}

export function TrustedDeviceSheet({ open, onClose }: TrustedDeviceSheetProps) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [confirmUnbindOpen, setConfirmUnbindOpen] = useState(false);

  const { data, isLoading, refetch } = useQuery({
    queryKey: ["trustedDevice"],
    queryFn: api.getTrustedDevice,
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

  const unbindMutation = useMutation({
    mutationFn: api.unbindTrustedDevice,
    onSuccess: async () => {
      setConfirmUnbindOpen(false);
      await clearQueryCache();
      queryClient.clear();
      onClose();
      navigate("/login", { replace: true });
    },
    onError: (err: Error) => {
      emitIsland({ message: `解绑失败: ${err.message}`, tone: "error" });
    },
  });

  const device = data?.device;
  const session = data?.current_session;

  return (
    <BottomSheet
      open={open}
      onClose={() => {
        setConfirmUnbindOpen(false);
        onClose();
      }}
      title="受信任设备"
      disabled={rotateMutation.isPending || unbindMutation.isPending}
    >
      <div className="space-y-3.5 text-xs">
        {data?.pairing_mode_env_active && (
          <div className="rounded-xl border border-amber-300 dark:border-amber-500/40 bg-amber-50 dark:bg-amber-500/15 px-3 py-2 flex items-center gap-2 text-amber-900 dark:text-amber-200">
            <AlertTriangle className="w-4 h-4 shrink-0 text-amber-600 dark:text-amber-400" />
            <span className="font-semibold">
              PAIRING_MODE 仍处于开启状态，配对后请及时移除
            </span>
          </div>
        )}

        {isLoading ? (
          <div className="text-xs text-gray-400 py-4 text-center">加载中...</div>
        ) : !device ? (
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 text-gray-500 dark:text-gray-400 text-center">
            {data?.enrollment_required ? "等待当前设备自动绑定硬件密钥" : "尚未绑定受信任设备"}
          </div>
        ) : (
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3.5 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <div className="inline-flex items-center gap-2 min-w-0">
                <ShieldCheck className="w-4 h-4 text-[#008a52] dark:text-[#00c076] shrink-0" />
                <span className="text-sm font-bold text-gray-900 dark:text-white truncate">
                  {device.device_name || device.platform || "受信任设备"}
                </span>
              </div>
              {device.platform && (
                <span className="px-1.5 py-0.5 rounded bg-surface border border-surface-border text-[10px] font-mono text-gray-500 dark:text-gray-400 shrink-0">
                  {device.platform}
                  {device.app_version ? ` v${device.app_version}` : ""}
                </span>
              )}
            </div>

            <div className="grid grid-cols-2 gap-2.5 pt-2 border-t border-surface-border text-[11px]">
              <div>
                <span className="text-gray-400 block">公钥指纹</span>
                <span className="font-mono font-semibold text-gray-800 dark:text-gray-100">
                  {device.fingerprint}
                </span>
              </div>
              <div>
                <span className="text-gray-400 block">绑定时间</span>
                <span className="font-mono text-gray-700 dark:text-gray-300">
                  {formatGMT8DateTime(device.bound_at)}
                </span>
              </div>
              {session && (
                <>
                  <div>
                    <span className="text-gray-400 block">当前 IP</span>
                    <span className="font-mono text-gray-700 dark:text-gray-300">
                      {session.ip_addr || "-"}
                    </span>
                  </div>
                  <div>
                    <span className="text-gray-400 block">会话到期</span>
                    <span className="font-mono text-gray-700 dark:text-gray-300">
                      {formatGMT8DateTime(session.expires_at)}
                    </span>
                  </div>
                </>
              )}
            </div>
          </div>
        )}

        <div className="space-y-2 pt-1">
          <button
            type="button"
            disabled={rotateMutation.isPending || unbindMutation.isPending}
            onClick={() => rotateMutation.mutate()}
            className="w-full py-2.5 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-900 dark:text-white inline-flex items-center justify-center gap-1.5 disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${rotateMutation.isPending ? "animate-spin" : ""}`} />
            <span>{rotateMutation.isPending ? "轮换中..." : "轮换会话"}</span>
          </button>

          {confirmUnbindOpen ? (
            <div className="rounded-xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 p-3 space-y-2.5">
              <div className="text-[11px] text-[#e11d48] dark:text-[#f6465d] font-semibold leading-relaxed">
                解绑后将吊销会话并清除本地密钥，须通过服务端配对码重新绑定。
              </div>
              <SlideToConfirm
                danger
                label="向右滑动解除本机绑定"
                confirmedLabel="正在解绑..."
                isPending={unbindMutation.isPending}
                resetKey="unbind-trusted-device"
                onConfirm={() => unbindMutation.mutate()}
              />
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={unbindMutation.isPending}
                  onClick={() => setConfirmUnbindOpen(false)}
                  className="px-3 py-1.5 rounded-lg border border-surface-border bg-surface text-[11px] font-semibold text-gray-700 dark:text-gray-200"
                >
                  取消
                </button>
              </div>
            </div>
          ) : (
            <button
              type="button"
              disabled={unbindMutation.isPending}
              onClick={() => setConfirmUnbindOpen(true)}
              className="w-full py-2.5 rounded-xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 hover:bg-[#fee2e5] dark:hover:bg-[#f6465d]/20 text-[#e11d48] dark:text-[#f6465d] text-xs font-bold inline-flex items-center justify-center gap-1.5 transition-colors disabled:opacity-50"
            >
              <Unlink className="w-3.5 h-3.5" />
              <span>解除本机绑定</span>
            </button>
          )}
        </div>
      </div>
    </BottomSheet>
  );
}
