import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { BatteryWarning, Bell } from "lucide-react";
import { api } from "@/lib/api";
import { AlertServiceStatus, getNativePlatform } from "@/lib/native";
import { AlertPreferences } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";

const ALERT_CATEGORIES: Array<{ key: string; label: string }> = [
  { key: "martin", label: "马丁" },
  { key: "risk", label: "风控" },
  { key: "copytrade", label: "跟单" },
  { key: "signal", label: "信号" },
  { key: "system", label: "系统" },
];

interface AlertsConfigSheetProps {
  open: boolean;
  onClose: () => void;
  native: boolean;
  isOwner?: boolean;
  alertsEnabled: boolean;
  alertStatus: AlertServiceStatus | null;
  onToggleNativeAlerts: () => void;
  onOpenBatterySettings: (mode?: "request" | "app_details") => void;
}

export function AlertsConfigSheet({
  open,
  onClose,
  native,
  isOwner = false,
  alertsEnabled,
  alertStatus,
  onToggleNativeAlerts,
  onOpenBatterySettings,
}: AlertsConfigSheetProps) {
  const queryClient = useQueryClient();
  const [alertPrefsForm, setAlertPrefsForm] = useState<AlertPreferences>({
    muted_categories: [],
    min_severity: "info",
    quiet_hours_enabled: false,
    quiet_start_hour: 23,
    quiet_end_hour: 7,
    quiet_allow_critical: true,
    bark_enabled: false,
    bark_url: "",
  });

  const { data: myAlertPrefs, refetch: refetchMyAlertPrefs } = useQuery({
    queryKey: ["myAlertPrefs"],
    queryFn: api.getMyAlertPrefs,
    enabled: open,
    retry: false,
  });

  useEffect(() => {
    if (!myAlertPrefs) return;
    setAlertPrefsForm({
      muted_categories: myAlertPrefs.muted_categories || [],
      min_severity: myAlertPrefs.min_severity || "info",
      quiet_hours_enabled: Boolean(myAlertPrefs.quiet_hours_enabled),
      quiet_start_hour: Number(myAlertPrefs.quiet_start_hour ?? 23),
      quiet_end_hour: Number(myAlertPrefs.quiet_end_hour ?? 7),
      quiet_allow_critical: myAlertPrefs.quiet_allow_critical !== false,
      bark_enabled: Boolean(myAlertPrefs.bark_enabled),
      bark_url: myAlertPrefs.bark_url ?? "",
    });
  }, [myAlertPrefs]);

  const updateSettingsMutation = useMutation({
    mutationFn: api.updateMyAlertPrefs,
    onSuccess: async () => {
      emitIsland({ message: "提醒规则已保存", tone: "success" });
      await refetchMyAlertPrefs();
    },
    onError: (err: Error) => {
      emitIsland({ message: `提醒规则保存失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const testAppAlertMutation = useMutation({
    mutationFn: api.testAppAlert,
    onSuccess: (res) => {
      emitIsland({ message: res.message || "已发送本机测试提醒", tone: "success" });
      void queryClient.invalidateQueries({ queryKey: ["appAlerts"] });
    },
    onError: (err: Error) => {
      emitIsland({ message: `本机提醒测试失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const toggleMutedCategory = (cat: string) => {
    setAlertPrefsForm((prev) => {
      const has = prev.muted_categories.includes(cat);
      return {
        ...prev,
        muted_categories: has
          ? prev.muted_categories.filter((c) => c !== cat)
          : [...prev.muted_categories, cat],
      };
    });
  };

  const isIos = getNativePlatform() === "ios";

  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title="提醒与免打扰"
      maxWidthClass="sm:max-w-lg"
      disabled={updateSettingsMutation.isPending}
      footer={
        <div className="flex items-center justify-end gap-2">
          <button
            type="button"
            disabled={testAppAlertMutation.isPending}
            onClick={() => testAppAlertMutation.mutate()}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 transition-colors disabled:opacity-50"
          >
            <Bell className={`w-3.5 h-3.5 ${testAppAlertMutation.isPending ? "animate-pulse" : ""}`} />
            <span>{testAppAlertMutation.isPending ? "发送中..." : "测试提醒"}</span>
          </button>
          <button
            type="button"
            disabled={updateSettingsMutation.isPending}
            onClick={() => updateSettingsMutation.mutate(alertPrefsForm)}
            className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
          >
            {updateSettingsMutation.isPending ? "保存中..." : "保存提醒规则"}
          </button>
        </div>
      }
    >
      <div className="space-y-4 text-xs">
        {/* Native Service Section */}
        <div className="space-y-2.5">
          <div className="text-[11px] font-semibold text-gray-400">本机提醒服务</div>
          <div className="rounded-xl bg-surface-subtle border border-surface-border px-3 py-2.5 flex items-center justify-between gap-2">
            <span className="text-xs font-semibold text-gray-700 dark:text-gray-200">
              后台实时提醒守护
            </span>
            {native ? (
              <MachinedToggle
                size="sm"
                checked={alertsEnabled}
                onChange={onToggleNativeAlerts}
                ariaLabel="切换本机后台提醒服务"
                title={alertsEnabled ? "关闭本机后台提醒" : "开启本机后台提醒"}
              />
            ) : (
              <span className="text-[11px] text-gray-400">仅 Android App</span>
            )}
          </div>

          {native && alertStatus && (
            <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 text-xs">
              <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
                <span className="text-[10px] text-gray-400 block">服务运行</span>
                <span
                  className={`font-semibold ${
                    alertStatus.running
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : "text-gray-500 dark:text-gray-400"
                  }`}
                >
                  {alertStatus.running ? "运行中" : "已停止"}
                </span>
              </div>
              <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
                <span className="text-[10px] text-gray-400 block">通知权限</span>
                <span
                  className={`font-semibold ${
                    alertStatus.permissionGranted
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : "text-[#e11d48] dark:text-[#f6465d]"
                  }`}
                >
                  {alertStatus.permissionGranted ? "已授权" : "未授权"}
                </span>
              </div>
              <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
                <span className="text-[10px] text-gray-400 block">最新 ID</span>
                <span className="font-mono font-bold text-gray-900 dark:text-white">
                  #{alertStatus.lastAlertId}
                </span>
              </div>
              <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
                <span className="text-[10px] text-gray-400 block">最近 HTTP</span>
                <span className="font-mono font-bold text-gray-900 dark:text-white">
                  {alertStatus.lastHttpCode || "-"}
                </span>
              </div>
              {!isIos && (
              <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5 col-span-2 sm:col-span-4 space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[11px] text-gray-400">电池优化白名单</span>
                  <span
                    className={`font-semibold ${
                      alertStatus.ignoringBatteryOptimizations
                        ? "text-[#008a52] dark:text-[#00c076]"
                        : "text-amber-600 dark:text-amber-400"
                    }`}
                  >
                    {alertStatus.ignoringBatteryOptimizations ? "已加入白名单" : "未忽略电池优化"}
                  </span>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  {!alertStatus.ignoringBatteryOptimizations && (
                    <button
                      type="button"
                      onClick={() => onOpenBatterySettings("request")}
                      className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-black text-white dark:bg-white dark:text-black text-[11px] font-semibold"
                    >
                      <BatteryWarning className="w-3 h-3" />
                      <span>一键加入白名单</span>
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => onOpenBatterySettings("app_details")}
                    className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-gray-700 dark:text-gray-200 text-[11px] font-semibold"
                  >
                    <span>应用详情</span>
                  </button>
                </div>
              </div>
              )}
            </div>
          )}

          {native && alertStatus?.lastError && (
            <div className="rounded-xl bg-[#fef1f2] dark:bg-[#f6465d]/12 border border-[#fed4d8] dark:border-[#f6465d]/30 px-3 py-2 text-[11px] font-mono text-[#e11d48] dark:text-[#f6465d] break-all">
              最近错误: {alertStatus.lastError}
            </div>
          )}
        </div>

        {/* Server Rules Section */}
        <div className="pt-3 border-t border-surface-border space-y-3">
          <div className="text-[11px] font-semibold text-gray-400">推送规则与免打扰</div>

          <div className="space-y-1.5">
            <span className="text-[11px] text-gray-500 dark:text-gray-400 block">最低推送级别</span>
            <div className="grid grid-cols-3 gap-1.5">
              {(
                [
                  { key: "info", label: "全部提示" },
                  { key: "warning", label: "仅告警+" },
                  { key: "critical", label: "仅紧急" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.key}
                  type="button"
                  onClick={() => setAlertPrefsForm((p) => ({ ...p, min_severity: opt.key }))}
                  className={`py-2 rounded-xl border font-semibold transition-colors ${
                    alertPrefsForm.min_severity === opt.key
                      ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                      : "bg-surface-subtle text-gray-600 dark:text-gray-300 border-surface-border hover:bg-surface-hover"
                  }`}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          <div className="space-y-1.5">
            <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
              分类静音
            </span>
            <div className="flex flex-wrap gap-1.5">
              {ALERT_CATEGORIES.filter((cat) => isOwner || cat.key !== "martin").map((cat) => {
                const muted = alertPrefsForm.muted_categories.includes(cat.key);
                return (
                  <button
                    key={cat.key}
                    type="button"
                    onClick={() => toggleMutedCategory(cat.key)}
                    className={`px-3 py-1.5 rounded-full border font-semibold transition-colors ${
                      muted
                        ? "bg-[#fef1f2] text-[#e11d48] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30 line-through"
                        : "bg-surface-subtle text-gray-700 dark:text-gray-200 border-surface-border hover:bg-surface-hover"
                    }`}
                  >
                    {muted ? `已静音 · ${cat.label}` : cat.label}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-gray-900 dark:text-white">夜间免打扰</span>
              <MachinedToggle
                size="sm"
                checked={alertPrefsForm.quiet_hours_enabled}
                onChange={() =>
                  setAlertPrefsForm((p) => ({
                    ...p,
                    quiet_hours_enabled: !p.quiet_hours_enabled,
                  }))
                }
                ariaLabel="切换夜间免打扰"
              />
            </div>

            {alertPrefsForm.quiet_hours_enabled && (
              <div className="space-y-2.5 pt-2 border-t border-surface-border">
                <div className="grid grid-cols-2 gap-2.5">
                  <label className="space-y-1">
                    <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                      开始小时 (0-23)
                    </span>
                    <input
                      type="number"
                      min={0}
                      max={23}
                      value={alertPrefsForm.quiet_start_hour}
                      onChange={(e) =>
                        setAlertPrefsForm((p) => ({
                          ...p,
                          quiet_start_hour: Math.max(0, Math.min(23, Number(e.target.value) || 0)),
                        }))
                      }
                      className="w-full px-2.5 py-1.5 rounded-lg bg-surface border border-surface-border font-mono"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                      结束小时 (0-23)
                    </span>
                    <input
                      type="number"
                      min={0}
                      max={23}
                      value={alertPrefsForm.quiet_end_hour}
                      onChange={(e) =>
                        setAlertPrefsForm((p) => ({
                          ...p,
                          quiet_end_hour: Math.max(0, Math.min(23, Number(e.target.value) || 0)),
                        }))
                      }
                      className="w-full px-2.5 py-1.5 rounded-lg bg-surface border border-surface-border font-mono"
                    />
                  </label>
                </div>
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[11px] text-gray-600 dark:text-gray-300">
                    紧急告警穿透免打扰
                  </span>
                  <MachinedToggle
                    size="sm"
                    checked={alertPrefsForm.quiet_allow_critical}
                    onChange={() =>
                      setAlertPrefsForm((p) => ({
                        ...p,
                        quiet_allow_critical: !p.quiet_allow_critical,
                      }))
                    }
                    ariaLabel="紧急告警穿透免打扰"
                  />
                </div>
              </div>
            )}
          </div>

          {isOwner && (
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-gray-900 dark:text-white">
                Bark 推送 (iOS 锁屏/后台)
              </span>
              <MachinedToggle
                size="sm"
                checked={Boolean(alertPrefsForm.bark_enabled)}
                onChange={() =>
                  setAlertPrefsForm((p) => ({
                    ...p,
                    bark_enabled: !p.bark_enabled,
                  }))
                }
                ariaLabel="切换 Bark 推送"
              />
            </div>

            {alertPrefsForm.bark_enabled && (
              <div className="space-y-2 pt-2 border-t border-surface-border">
                <label className="space-y-1 block">
                  <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                    Bark 推送地址
                  </span>
                  <input
                    type="url"
                    value={alertPrefsForm.bark_url || ""}
                    onChange={(e) =>
                      setAlertPrefsForm((p) => ({
                        ...p,
                        bark_url: e.target.value,
                      }))
                    }
                    placeholder="https://api.day.app/你的DeviceKey"
                    className="w-full px-2.5 py-1.5 rounded-lg bg-surface border border-surface-border font-mono text-xs"
                  />
                </label>
                <div className="text-[11px] text-gray-500 dark:text-gray-400">
                  需在 App Store 安装 Bark 并填入推送地址，保存后点击「测试提醒」即可验证。
                </div>
              </div>
            )}
          </div>
          )}
        </div>
      </div>
    </BottomSheet>
  );
}
