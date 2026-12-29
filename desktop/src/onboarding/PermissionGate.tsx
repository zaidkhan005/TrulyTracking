import { useEffect, useState } from "react";
import { api, downloadEmergencyBackup } from "../lib/api";
import type { PermissionReport, PermissionRequirement } from "../lib/types";

interface PermissionGateProps {
  report: PermissionReport | null;
  /** Error returned by the last polls, if the daemon is unreachable. */
  unreachable?: string | null;
  onRefresh: () => Promise<void>;
}

function LockIcon() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <rect x="5" y="10.5" width="14" height="10" rx="2.5" stroke="currentColor" strokeWidth="1.7" />
      <path d="M8 10.5V8a4 4 0 0 1 8 0v2.5" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" />
      <circle cx="12" cy="15.5" r="1.3" fill="currentColor" />
    </svg>
  );
}

function CheckIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path d="m5 12.5 4.3 4.3L19 7" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function RequirementCard({
  requirement,
  index,
  onRequested,
  onRelaunch,
}: {
  requirement: PermissionRequirement;
  index: number;
  onRequested: () => Promise<void>;
  onRelaunch: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);

  async function grant() {
    setBusy(true);
    setLocalError(null);
    try {
      await api.requestPermission(requirement.id);
      await onRequested();
    } catch (error) {
      setLocalError(error instanceof Error ? error.message : "Could not open this permission prompt.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div
      className="rounded-2xl p-4 sm:p-5 transition-colors"
      style={{
        background: requirement.granted ? "var(--focus-soft)" : "var(--panel-2)",
        border: `1px solid ${requirement.granted ? "rgba(16,185,129,.32)" : "var(--line)"}`,
      }}
    >
      <div className="flex items-start gap-3.5">
        <div
          className="w-8 h-8 rounded-full flex items-center justify-center flex-none text-xs font-bold mono"
          style={{
            background: requirement.granted ? "var(--focus)" : "var(--panel-3)",
            color: requirement.granted ? "#04130d" : "var(--muted)",
            border: requirement.granted ? "none" : "1px solid var(--line-strong)",
          }}
        >
          {requirement.granted ? <CheckIcon /> : index + 1}
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="font-bold text-[0.98rem]">{requirement.title}</h3>
            {requirement.granted ? (
              <span className="chip chip-focus">Granted</span>
            ) : (
              <span className="chip">Required</span>
            )}
          </div>

          {/* Explain-first: both cards are always visible before the OS prompt button. */}
          <div className="grid gap-2.5 sm:grid-cols-2 mt-3">
            <div className="rounded-xl p-3" style={{ background: "var(--panel)", border: "1px solid var(--line)" }}>
              <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase" style={{ color: "var(--muted)" }}>
                Why it's needed
              </p>
              <p className="text-[0.82rem] leading-relaxed mt-1" style={{ color: "var(--ink-2)" }}>
                {requirement.why_needed}
              </p>
            </div>
            <div
              className="rounded-xl p-3"
              style={{ background: "var(--panel)", border: "1px solid var(--line)" }}
            >
              <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase" style={{ color: "var(--focus)" }}>
                Privacy guarantee
              </p>
              <p className="text-[0.82rem] leading-relaxed mt-1" style={{ color: "var(--ink-2)" }}>
                {requirement.privacy_promise}
              </p>
            </div>
          </div>

          {!requirement.granted && (
            <div className="mt-3 flex flex-wrap items-center gap-2">
              <button className="btn btn-primary focus-ring" onClick={() => void grant()} disabled={busy}>
                {busy ? "Waiting for the OS…" : `${requirement.action_label} →`}
              </button>
              {requirement.needs_relaunch && (
                <button className="btn focus-ring" onClick={() => void onRelaunch()}>
                  Relaunch to Verify
                </button>
              )}
              <span className="text-xs" style={{ color: "var(--faint)" }}>
                FocusLedger checks the OS automatically after you return.
              </span>
            </div>
          )}

          {requirement.granted && requirement.needs_relaunch && (
            <div className="mt-3">
              <button className="btn focus-ring btn-sm" onClick={() => void onRelaunch()}>
                Relaunch to Verify
              </button>
            </div>
          )}

          {localError && (
            <p className="text-xs mt-2" style={{ color: "var(--danger)" }} role="alert">
              {localError}
            </p>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * Non-dismissible explain-first permission gate. There is no close button, no
 * skip, and no way to reach the dashboard until every required grant is live.
 * The emergency CSV export stays available so data is never held hostage.
 */
export function PermissionGate({ report, unreachable, onRefresh }: PermissionGateProps) {
  const [refreshing, setRefreshing] = useState(false);
  const [exportState, setExportState] = useState<"idle" | "busy" | "done" | "error">("idle");
  const [exportMessage, setExportMessage] = useState<string | null>(null);

  // Swallow Escape and other dismissal keys while locked.
  useEffect(() => {
    const swallow = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
      }
    };
    window.addEventListener("keydown", swallow, true);
    return () => window.removeEventListener("keydown", swallow, true);
  }, []);

  async function refresh() {
    setRefreshing(true);
    try {
      await onRefresh();
    } finally {
      setRefreshing(false);
    }
  }

  async function relaunch() {
    try {
      await api.relaunch();
    } catch (error) {
      setExportMessage(error instanceof Error ? error.message : "Relaunch failed.");
    }
  }

  async function emergencyExport() {
    setExportState("busy");
    setExportMessage(null);
    try {
      const names = await downloadEmergencyBackup();
      setExportState("done");
      setExportMessage(`Emergency CSV backup prepared: ${names.length} files downloaded.`);
    } catch (error) {
      setExportState("error");
      setExportMessage(error instanceof Error ? error.message : "Emergency export failed.");
    }
  }

  if (!report) {
    return (
      <div className="fixed inset-0 z-50 flex items-center justify-center p-5" style={{ background: "var(--glass)", backdropFilter: "blur(14px)" }}>
        <div className="card p-7 max-w-md w-full text-center" style={{ boxShadow: "var(--shadow)" }}>
          <div
            className="w-11 h-11 mx-auto rounded-2xl flex items-center justify-center"
            style={{ background: "var(--amber-soft)", color: "var(--amber)" }}
          >
            <LockIcon />
          </div>
          <h1 className="text-xl font-bold mt-4">Connecting to the local sensor…</h1>
          <p className="text-sm mt-2" style={{ color: "var(--muted)" }}>
            {unreachable ?? "FocusLedger is checking its local daemon on port 4321."}
          </p>
          <button className="btn mt-5" onClick={() => void refresh()} disabled={refreshing}>
            {refreshing ? "Checking…" : "Check again"}
          </button>
        </div>
      </div>
    );
  }

  const grantedCount = report.requirements.filter((req) => req.granted).length;
  const total = report.requirements.length;
  const isLinux = report.platform === "linux";

  return (
    <div
      className="fixed inset-0 z-50 overflow-y-auto scroll-thin"
      style={{ background: "var(--glass)", backdropFilter: "blur(16px)" }}
      role="dialog"
      aria-modal="true"
      aria-label="Required permissions"
    >
      <div className="min-h-full flex items-start sm:items-center justify-center p-3 sm:p-6">
        <div className="card w-full max-w-3xl overflow-hidden fade-up" style={{ boxShadow: "var(--shadow)" }}>
          <div
            className="px-5 sm:px-8 pt-6 sm:pt-8 pb-5"
            style={{
              background:
                "radial-gradient(120% 120% at 0% 0%, var(--focus-soft) 0%, transparent 55%), var(--panel)",
              borderBottom: "1px solid var(--line)",
            }}
          >
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="flex items-start gap-3">
                <div
                  className="w-10 h-10 rounded-2xl flex items-center justify-center flex-none"
                  style={{ background: "var(--focus-soft)", color: "var(--focus)" }}
                >
                  <LockIcon />
                </div>
                <div>
                  <p className="text-[0.75rem] font-bold tracking-[0.2em] uppercase" style={{ color: "var(--focus)" }}>
                    Hard permission gate · {report.platform}
                  </p>
                  <h1 className="text-2xl sm:text-[1.7rem] font-bold tracking-tight mt-1">
                    Grant access to unlock your ledger
                  </h1>
                </div>
              </div>
              <span className="chip mono">
                {grantedCount}/{total} granted
              </span>
            </div>
            <p className="text-sm leading-relaxed mt-3.5" style={{ color: "var(--muted)" }}>
              Tracking and the dashboard stay locked until every permission below is granted. Each card explains
              why it is needed and what FocusLedger promises before any system prompt opens.
            </p>
            <div className="h-1.5 rounded-full mt-4 overflow-hidden" style={{ background: "var(--panel-3)" }}>
              <div
                className="h-full rounded-full transition-all duration-500"
                style={{ width: `${total === 0 ? 0 : (grantedCount / total) * 100}%`, background: "var(--focus)" }}
              />
            </div>
            {isLinux && (
              <p className="text-xs mt-3" style={{ color: "var(--amber)" }}>
                Linux is a development preview. Start the local server with
                <span className="mono"> FOCUSLEDGER_DEV_BYPASS_PERMISSIONS=1 </span>
                to preview the unlocked UI. Shipped builds target macOS, Windows, and Android.
              </p>
            )}
            {unreachable && (
              <p className="text-xs mt-2" style={{ color: "var(--danger)" }} role="alert">
                {unreachable}
              </p>
            )}
          </div>

          <div className="p-4 sm:p-6 space-y-3 max-h-[62vh] overflow-y-auto scroll-thin">
            {report.requirements.map((requirement, index) => (
              <RequirementCard
                key={requirement.id}
                requirement={requirement}
                index={index}
                onRequested={refresh}
                onRelaunch={relaunch}
              />
            ))}
          </div>

          <div
            className="px-4 sm:px-7 py-4 flex flex-col sm:flex-row sm:items-center gap-3 justify-between"
            style={{ background: "var(--panel-2)", borderTop: "1px solid var(--line)" }}
          >
            <div className="min-w-0">
              <button
                className="btn btn-ghost btn-sm underline decoration-dotted underline-offset-4"
                style={{ color: "var(--focus)" }}
                onClick={() => void emergencyExport()}
                disabled={exportState === "busy"}
              >
                {exportState === "busy" ? "Preparing emergency backup…" : "Export Emergency CSV Backup"}
              </button>
              <p className="text-[0.75rem] mt-1 leading-relaxed" style={{ color: "var(--faint)" }}>
                {exportMessage ??
                  "Your data is never held hostage. This writes the four canonical FocusLedger CSVs and nothing else."}
              </p>
            </div>
            <div className="flex items-center gap-2 flex-none">
              <button className="btn btn-sm" onClick={() => void refresh()} disabled={refreshing}>
                {refreshing ? "Checking…" : "Check permissions"}
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
