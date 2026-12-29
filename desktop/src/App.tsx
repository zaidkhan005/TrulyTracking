import { useCallback, useEffect, useState } from "react";
import { api } from "./lib/api";
import type { PermissionReport } from "./lib/types";
import { Dashboard } from "./dashboard/Dashboard";
import { Onboarding } from "./onboarding/Onboarding";
import { PermissionGate } from "./onboarding/PermissionGate";
import { OverlayApp } from "./overlays/OverlayPills";
import { CleanPlayer } from "./player/CleanPlayer";

const ONBOARDING_KEY = "focusledger.onboarding.v1";
const THEME_KEY = "focusledger.theme.v1";

function initialDark(): boolean {
  try {
    const saved = localStorage.getItem(THEME_KEY);
    if (saved === "light") return false;
    if (saved === "dark") return true;
  } catch {
    /* private mode */
  }
  return true;
}

/**
 * Root router. The Clean Player and overlay pills are separate entry points
 * loaded by the local Axum server / Tauri overlay windows. The main window
 * runs onboarding first, then the non-dismissible permission gate, then the
 * dashboard. A permission watchdog re-locks the UI if any grant is revoked.
 */
export function App() {
  const overlayKind = new URLSearchParams(window.location.search).get("overlay");
  const isPlayer = window.location.pathname.startsWith("/study");
  const isOverlay = overlayKind !== null;

  const [dark, setDark] = useState(initialDark);
  const [onboarded, setOnboarded] = useState(() => {
    try {
      return localStorage.getItem(ONBOARDING_KEY) === "complete";
    } catch {
      return false;
    }
  });
  const [report, setReport] = useState<PermissionReport | null>(null);
  const [unreachable, setUnreachable] = useState<string | null>(null);
  const [checkedOnce, setCheckedOnce] = useState(false);

  useEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
    try {
      localStorage.setItem(THEME_KEY, dark ? "dark" : "light");
    } catch {
      /* ignore */
    }
  }, [dark]);

  // Overlay mode must have a transparent document background.
  useEffect(() => {
    document.body.classList.toggle("overlay-mode", isOverlay);
    return () => document.body.classList.remove("overlay-mode");
  }, [isOverlay]);

  const refreshPermissions = useCallback(async () => {
    try {
      const next = await api.permissions();
      setReport(next);
      setUnreachable(null);
    } catch (error) {
      setUnreachable(error instanceof Error ? error.message : "The local FocusLedger daemon is not reachable.");
    } finally {
      setCheckedOnce(true);
    }
  }, []);

  useEffect(() => {
    if (!onboarded || isPlayer || isOverlay) return;
    void refreshPermissions();
    // Live verification: poll while the app is open, including behind the gate.
    const interval = window.setInterval(() => void refreshPermissions(), 1600);
    // Watchdog re-check on every foreground/wake/unlock signal.
    const recheck = () => {
      if (document.visibilityState === "visible") void refreshPermissions();
    };
    window.addEventListener("focus", recheck);
    window.addEventListener("online", recheck);
    document.addEventListener("visibilitychange", recheck);
    return () => {
      window.clearInterval(interval);
      window.removeEventListener("focus", recheck);
      window.removeEventListener("online", recheck);
      document.removeEventListener("visibilitychange", recheck);
    };
  }, [onboarded, isPlayer, isOverlay, refreshPermissions]);

  if (isPlayer) return <CleanPlayer />;
  if (isOverlay) return <OverlayApp />;

  if (!onboarded) {
    return (
      <Onboarding
        onComplete={() => {
          setOnboarded(true);
          setCheckedOnce(false);
          void refreshPermissions();
        }}
      />
    );
  }

  // Hard gate: tracking and dashboard remain inaccessible until every grant is live.
  if (!report || !report.tracking_allowed) {
    return (
      <PermissionGate
        report={report}
        unreachable={checkedOnce && !report ? unreachable : null}
        onRefresh={refreshPermissions}
      />
    );
  }

  return <Dashboard dark={dark} onToggleDark={() => setDark((value) => !value)} />;
}
