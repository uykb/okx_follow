import { AuthMeResponse, HealthResponse } from "@/types";

export function isOwnerUser(me?: AuthMeResponse | null): boolean {
  if (!me) return false;
  return Boolean(me.is_owner ?? me.role === "owner");
}

export function canViewOwnerSettings(me?: AuthMeResponse | null): boolean {
  return isOwnerUser(me);
}

export function canAccessMartin(me?: AuthMeResponse | null): boolean {
  return isOwnerUser(me);
}

export function shouldShowPairingBanner(me?: AuthMeResponse | null): boolean {
  return isOwnerUser(me) && Boolean(me?.pairing_mode_env_active);
}

export function shouldShowGlobalPauseBanner(me?: AuthMeResponse | null): boolean {
  return Boolean(me?.global_pause?.paused);
}

export function resolveInitialLoginMode(
  health?: HealthResponse | null
): "pairing" | "enrollment" {
  const mode = health?.boot_mode || health?.data?.boot_mode;
  const pairingOpen = Boolean(
    health?.pairing_open ?? health?.data?.pairing_open ?? mode === "setup_required"
  );
  return pairingOpen ? "pairing" : "enrollment";
}
