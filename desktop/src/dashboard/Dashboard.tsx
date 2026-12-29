import { useCallback, useEffect, useState } from "react";
import { api } from "../lib/api";
import type { DashboardData } from "../lib/types";
import { ExportModal, ImportModal, PairingModal, SettingsModal } from "./BackupModals";
import { Forensics } from "./Forensics";
import { NightlyBriefing } from "./NightlyBriefing";
import { SensorHealth } from "./SensorHealth";
import { SubjectsRules } from "./SubjectsRules";

type View = "briefing" | "forensics" | "subjects" | "health";

interface DashboardProps {
  dark: boolean;
  onToggleDark: () => void;
}

const NAV: { view: View; label: string; hint: string }[] = [
  { view: "briefing", label: "Nightly Briefing", hint: "Today's truth" },
  { view: "forensics", label: "Behavioral Forensics", hint: "Patterns & triggers" },
  { view: "subjects", label: "Subjects & Shelf", hint: "Rules & courses" },
  { view: "health", label: "Sensor Health", hint: "Verification & coach" },
];

function NavIcon({ view, size = 18 }: { view: View; size?: number }) {
  const common = { width: size, height: size, viewBox: "0 0 24 24", fill: "none", "aria-hidden": true as const };
  switch (view) {
    case "briefing":
      return (
        <svg {...common}>
          <path d="M4 19V9m5 10V5m5 14v-7m5 7V8" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" />
          <path d="M3 21h18" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" opacity=".5" />
        </svg>
      );
    case "forensics":
      return (
        <svg {...common}>
          <circle cx="10.5" cy="10.5" r="6.5" stroke="currentColor" strokeWidth="1.8" />
          <path d="m15.5 15.5 5 5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
          <path d="M8 11h1.5l1.2-2.4L12.4 13l1-2h1.6" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "subjects":
      return (
        <svg {...common}>
          <rect x="3.5" y="4" width="7" height="7" rx="1.6" stroke="currentColor" strokeWidth="1.7" />
          <rect x="13.5" y="4" width="7" height="4.5" rx="1.6" stroke="currentColor" strokeWidth="1.7" />
          <rect x="13.5" y="11.5" width="7" height="8.5" rx="1.6" stroke="currentColor" strokeWidth="1.7" />
          <rect x="3.5" y="14" width="7" height="6" rx="1.6" stroke="currentColor" strokeWidth="1.7" />
        </svg>
      );
    default:
      return (
        <svg {...common}>
          <path d="M12 3 5 6.2v5c0 4.4 2.9 8 7 9.3 4.1-1.3 7-4.9 7-9.3v-5L12 3Z" stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round" />
          <path d="M9 12.2h2l1 1.7 1.7-3.4 1.3 2.2h1" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
  }
}

function SunIcon() {
  return (
    <svg width="17" height="17" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <circle cx="12" cy="12" r="4.2" stroke="currentColor" strokeWidth="1.7" />
      <path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.2 5.2l1.4 1.4M17.4 17.4l1.4 1.4M18.8 5.2l-1.4 1.4M6.6 17.4l-1.4 1.4" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" />
    </svg>
  );
}

function MoonIcon() {
  return (
    <svg width="17" height="17" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path d="M20 14.5A8.2 8.2 0 0 1 9.5 4 8.5 8.5 0 1 0 20 14.5Z" stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round" />
    </svg>
  );
}

function SidebarContent({
  view,
  setView,
  onPair,
  onSettings,
  data,
}: {
  view: View;
  setView: (view: View) => void;
  onPair: () => void;
  onSettings: () => void;
  data: DashboardData;
}) {
  const autoBackup = data.settings.auto_backup_enabled !== "false";
  return (
    <div className="flex flex-col h-full">
      <div className="flex items-center gap-2.5 px-5 pt-5 pb-4">
        <div
          className="w-9 h-9 rounded-xl flex items-center justify-center font-black text-sm flex-none"
          style={{ background: "var(--focus)", color: "#04130d", boxShadow: "0 6px 18px rgba(16,185,129,.25)" }}
        >
          FL
        </div>
        <div className="min-w-0">
          <div className="font-bold tracking-tight leading-tight">FocusLedger</div>
          <div className="text-[0.75rem] font-bold tracking-[0.14em] uppercase" style={{ color: "var(--muted)" }}>
            Honesty ledger
          </div>
        </div>
      </div>

      <nav className="px-3 space-y-1" aria-label="Dashboard views">
        {NAV.map((item) => {
          const active = view === item.view;
          return (
            <button
              key={item.view}
              onClick={() => setView(item.view)}
              aria-current={active ? "page" : undefined}
              className="w-full flex items-center gap-3 px-3 py-2.5 rounded-xl text-left transition-colors focus-ring"
              style={{
                background: active ? "var(--focus-soft)" : "transparent",
                color: active ? "var(--focus)" : "var(--ink-2)",
                border: `1px solid ${active ? "rgba(16,185,129,.28)" : "transparent"}`,
              }}
            >
              <span className="flex-none"><NavIcon view={item.view} /></span>
              <span className="min-w-0">
                <span className="text-[0.82rem] font-bold block leading-tight">{item.label}</span>
                <span className="text-[0.75rem] block mt-0.5 truncate" style={{ color: "var(--muted)" }}>{item.hint}</span>
              </span>
            </button>
          );
        })}
      </nav>

      <div className="mt-auto p-3 space-y-2.5">
        <div className="rounded-2xl p-3.5" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
          <div className="flex items-center justify-between gap-2">
            <span className="text-[0.75rem] font-bold">Android companion</span>
            <span className="dot dot-live" />
          </div>
          <p className="text-[0.75rem] mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
            Pair once with a QR code. Sync over Wi-Fi or free Tailscale.
          </p>
          <button className="btn btn-sm w-full mt-2.5" onClick={onPair}>
            Pair a phone
          </button>
        </div>

        <div className="rounded-2xl p-3.5" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
          <div className="flex items-center justify-between gap-2">
            <span className="text-[0.75rem] font-bold">Uninstall-proof backup</span>
            <span className={`chip ${autoBackup ? "chip-focus" : "chip-amber"}`} style={{ fontSize: "0.58rem", padding: "0.12rem 0.42rem" }}>
              {autoBackup ? "AUTO · 4:02 AM" : "OFF"}
            </span>
          </div>
          <p className="text-[0.75rem] mt-1.5 leading-relaxed" style={{ color: "var(--muted)" }}>
            Pure CSV in Documents/FocusLedger Backups. Survives uninstalling the app.
          </p>
          <button className="btn btn-sm w-full mt-2" onClick={onSettings}>
            Backup & settings
          </button>
        </div>
        <p className="text-[0.75rem] text-center leading-relaxed px-1" style={{ color: "var(--faint)" }}>
          $0 forever · no servers · no telemetry
        </p>
      </div>
    </div>
  );
}

export function Dashboard({ dark, onToggleDark }: DashboardProps) {
  const [view, setView] = useState<View>("briefing");
  const [data, setData] = useState<DashboardData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [modal, setModal] = useState<"pair" | "export" | "import" | "settings" | null>(null);
  const [lastUpdated, setLastUpdated] = useState<number | null>(null);

  const refresh = useCallback(async () => {
    try {
      const next = await api.dashboard();
      setData(next);
      setError(null);
      setLastUpdated(Date.now());
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not load your ledger from the local server.");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const interval = window.setInterval(() => void refresh(), 12_000);
    const onVisible = () => {
      if (document.visibilityState === "visible") void refresh();
    };
    window.addEventListener("focus", onVisible);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.clearInterval(interval);
      window.removeEventListener("focus", onVisible);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [refresh]);

  if (loading && !data) {
    return (
      <div className="min-h-screen flex">
        <div className="hidden lg:block w-[236px] flex-none" style={{ background: "var(--panel)", borderRight: "1px solid var(--line)" }} />
        <div className="flex-1 p-6 space-y-4">
          <div className="skeleton h-9 w-64" />
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
            {[0, 1, 2, 3].map((index) => <div key={index} className="skeleton h-[142px]" />)}
          </div>
          <div className="skeleton h-[340px]" />
          <div className="grid gap-4 xl:grid-cols-2">
            <div className="skeleton h-[280px]" />
            <div className="skeleton h-[280px]" />
          </div>
        </div>
      </div>
    );
  }

  if (!data) {
    return (
      <div className="min-h-screen flex items-center justify-center p-6">
        <div className="card p-7 max-w-md w-full text-center" style={{ boxShadow: "var(--shadow)" }}>
          <div className="w-12 h-12 mx-auto rounded-2xl flex items-center justify-center" style={{ background: "var(--danger-soft)", color: "var(--danger)" }}>
            <svg width="24" height="24" viewBox="0 0 24 24" fill="none" aria-hidden="true">
              <path d="M12 8v5m0 3.2v.1M10.3 4.2 3.6 16a2 2 0 0 0 1.7 3h13.4a2 2 0 0 0 1.7-3L13.7 4.2a2 2 0 0 0-3.4 0Z" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </div>
          <h1 className="text-xl font-bold mt-4">The local server did not answer</h1>
          <p className="text-sm mt-2 leading-relaxed" style={{ color: "var(--muted)" }}>{error}</p>
          <button className="btn btn-primary mt-5" onClick={() => void refresh()}>Try again</button>
        </div>
      </div>
    );
  }

  return (
    <div className="min-h-screen flex" style={{ background: "var(--bg)" }}>
      {/* Desktop sidebar */}
      <aside
        className="hidden lg:flex w-[236px] flex-none flex-col sticky top-0 h-screen"
        style={{ background: "var(--panel)", borderRight: "1px solid var(--line)" }}
      >
        <SidebarContent view={view} setView={setView} onPair={() => setModal("pair")} onSettings={() => setModal("settings")} data={data} />
      </aside>

      <div className="flex-1 min-w-0 flex flex-col">
        {/* Top bar */}
        <header
          className="sticky top-0 z-30 flex flex-wrap items-center justify-between gap-2 px-4 sm:px-6 py-3"
          style={{ background: "var(--glass)", backdropFilter: "blur(14px)", borderBottom: "1px solid var(--line)" }}
        >
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="lg:hidden w-7 h-7 rounded-lg flex items-center justify-center font-black text-[0.75rem] flex-none" style={{ background: "var(--focus)", color: "#04130d" }}>FL</div>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h1 className="text-sm font-bold tracking-tight truncate">{NAV.find((item) => item.view === view)?.label}</h1>
                <span className={`chip ${data.study_active ? "chip-focus" : ""}`} style={{ fontSize: "0.62rem", padding: "0.14rem 0.5rem" }}>
                  <span className={`dot ${data.study_active ? "dot-live" : ""}`} style={{ width: 6, height: 6, background: data.study_active ? "var(--focus)" : "var(--muted)" }} />
                  {data.study_active ? "Study active" : "Monitoring"}
                </span>
              </div>
              <p className="text-[0.75rem] mono truncate" style={{ color: "var(--faint)" }}>
                {data.today} · 4 AM logical day{lastUpdated ? ` · synced ${new Date(lastUpdated).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })}` : ""}
              </p>
            </div>
          </div>

          <div className="flex items-center gap-1.5 sm:gap-2">
            <button className="btn btn-sm" onClick={() => setModal("export")}>Export</button>
            <button className="btn btn-sm" onClick={() => setModal("import")}>Import</button>
            <button className="btn btn-sm hidden sm:inline-flex" onClick={() => setModal("pair")}>Pair phone</button>
            <button
              className="btn btn-sm"
              style={{ padding: "0.38rem 0.55rem" }}
              onClick={onToggleDark}
              aria-label={dark ? "Switch to light mode" : "Switch to dark mode"}
              title={dark ? "Light mode" : "Dark mode"}
            >
              {dark ? <SunIcon /> : <MoonIcon />}
            </button>
            <button
              className="btn btn-sm"
              style={{ padding: "0.38rem 0.55rem" }}
              onClick={() => setModal("settings")}
              aria-label="Open settings"
              title="Settings"
            >
              <svg width="17" height="17" viewBox="0 0 24 24" fill="none" aria-hidden="true">
                <circle cx="12" cy="12" r="3" stroke="currentColor" strokeWidth="1.7" />
                <path d="M19.4 13.5a7.8 7.8 0 0 0 0-3l1.7-1.3-1.8-3.1-2 .8a7.9 7.9 0 0 0-2.6-1.5L14.3 3H9.7l-.4 2.4a7.9 7.9 0 0 0-2.6 1.5l-2-.8-1.8 3.1 1.7 1.3a7.8 7.8 0 0 0 0 3l-1.7 1.3 1.8 3.1 2-.8a7.9 7.9 0 0 0 2.6 1.5l.4 2.4h4.6l.4-2.4a7.9 7.9 0 0 0 2.6-1.5l2 .8 1.8-3.1-1.7-1.3Z" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" />
              </svg>
            </button>
          </div>
        </header>

        {/* Mobile tabs */}
        <nav className="lg:hidden flex gap-1.5 px-3 py-2 overflow-x-auto scroll-none snap-x" style={{ borderBottom: "1px solid var(--line)", background: "var(--panel)" }} aria-label="Dashboard views">
          {NAV.map((item) => {
            const active = view === item.view;
            return (
              <button
                key={item.view}
                onClick={() => setView(item.view)}
                className="flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-bold whitespace-nowrap snap-start shrink-0 min-h-[36px]"
                style={{
                  background: active ? "var(--focus-soft)" : "transparent",
                  color: active ? "var(--focus)" : "var(--muted)",
                  border: `1px solid ${active ? "rgba(16,185,129,.28)" : "transparent"}`,
                }}
                aria-current={active ? "page" : undefined}
              >
                <NavIcon view={item.view} size={14} />
                {item.label}
              </button>
            );
          })}
        </nav>

        {error && (
          <div className="mx-4 sm:mx-6 mt-3 rounded-xl px-3.5 py-2 text-xs flex items-center justify-between gap-3" style={{ background: "var(--coral-soft)", color: "var(--coral)", border: "1px solid rgba(249,115,22,.28)" }} role="alert">
            <span>Showing the last loaded data. Refresh failed: {error}</span>
            <button className="btn btn-sm" onClick={() => void refresh()}>Retry</button>
          </div>
        )}

        <main className="flex-1 p-4 sm:p-6 max-w-[1500px] w-full mx-auto">
          <div key={view} className="fade-up">
            {view === "briefing" && <NightlyBriefing data={data} today={data.today} dark={dark} refresh={refresh} />}
            {view === "forensics" && <Forensics data={data} today={data.today} dark={dark} />}
            {view === "subjects" && <SubjectsRules data={data} today={data.today} dark={dark} refresh={refresh} />}
            {view === "health" && <SensorHealth data={data} today={data.today} refresh={refresh} />}
          </div>
          <footer className="mt-8 pb-2 flex flex-wrap items-center justify-between gap-2 text-[0.75rem]" style={{ color: "var(--faint)" }}>
            <span>FocusLedger {data.study_active ? "is tracking locally" : "is armed and idle"} · all analytics run on this device</span>
            <span className="mono">CSV · RFC 4180 · UTC · v0.1.0</span>
          </footer>
        </main>
      </div>

      {modal === "pair" && <PairingModal onClose={() => setModal(null)} />}
      {modal === "export" && <ExportModal onClose={() => setModal(null)} onRefresh={refresh} />}
      {modal === "import" && <ImportModal onClose={() => setModal(null)} onRefresh={refresh} />}
      {modal === "settings" && <SettingsModal data={data} onClose={() => setModal(null)} onRefresh={refresh} />}
    </div>
  );
}
