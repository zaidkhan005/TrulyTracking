import { useEffect, useMemo, useRef, useState } from "react";
import { api, ApiError } from "../lib/api";
import type { AutoScanResult, BackupCandidate } from "../lib/types";
import { formatDateLabel, formatMinutes } from "../lib/format";

const CANONICAL = [
  "focusledger_daily_receipts.csv",
  "focusledger_intervals.csv",
  "focusledger_site_rules.csv",
  "focusledger_course_shelf.csv",
];

const PRIVACY_FALLBACK =
  "Auto-Scan NEVER reads your photos, messages, or personal files. It only looks for FocusLedger CSV backups inside FocusLedger's own backup folder, your paired device on local Wi-Fi, or app-only Google Drive backups.";

type Step = "used" | "backup" | "restore";
type ScanState = "idle" | "scanning" | "done" | "error";

interface OnboardingProps {
  onComplete: () => void;
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...Array.from(bytes.subarray(i, i + chunk)));
  }
  return btoa(binary);
}

function StepDots({ step }: { step: Step }) {
  const order: Step[] = ["used", "backup", "restore"];
  const index = order.indexOf(step);
  return (
    <div className="flex items-center gap-2" aria-label={`Step ${index + 1} of 3`}>
      {order.map((item, i) => (
        <span
          key={item}
          className="h-1.5 rounded-full transition-all"
          style={{
            width: i === index ? 28 : 10,
            background: i <= index ? "var(--focus)" : "var(--line-strong)",
          }}
        />
      ))}
    </div>
  );
}

function ShieldIcon({ size = 22 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path
        d="M12 3 4.5 6v5.2c0 4.6 3.1 8.4 7.5 9.8 4.4-1.4 7.5-5.2 7.5-9.8V6L12 3Z"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinejoin="round"
      />
      <path d="m8.7 12.1 2.2 2.2 4.4-4.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export function Onboarding({ onComplete }: OnboardingProps) {
  const [step, setStep] = useState<Step>("used");
  const [scanState, setScanState] = useState<ScanState>("idle");
  const [scan, setScan] = useState<AutoScanResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busyPath, setBusyPath] = useState<string | null>(null);
  const [restoreResult, setRestoreResult] = useState<string | null>(null);
  const [manualOpen, setManualOpen] = useState(false);
  const folderInputRef = useRef<HTMLInputElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  const privacyPledge = scan?.privacy_pledge ?? PRIVACY_FALLBACK;
  const candidates = useMemo(() => scan?.candidates ?? [], [scan]);

  useEffect(() => {
    if (step !== "restore" || scanState !== "idle") return;
    let cancelled = false;
    setScanState("scanning");
    setError(null);
    api
      .autoScan()
      .then((result) => {
        if (cancelled) return;
        setScan(result);
        setScanState("done");
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setError(err instanceof Error ? err.message : "Auto-Scan failed.");
        setScanState("error");
      });
    return () => {
      cancelled = true;
    };
  }, [step, scanState]);

  function finishFresh() {
    localStorage.setItem("focusledger.onboarding.v1", "complete");
    onComplete();
  }

  async function restoreCandidate(candidate: BackupCandidate) {
    setBusyPath(candidate.path);
    setError(null);
    try {
      const result = await api.restore(candidate.path);
      setRestoreResult(
        `${result.intervals_inserted ?? 0} intervals and ${result.summaries_written ?? 0} study days restored from ${candidate.date}.`,
      );
      window.setTimeout(() => {
        localStorage.setItem("focusledger.onboarding.v1", "complete");
        onComplete();
      }, 900);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Restore failed.");
    } finally {
      setBusyPath(null);
    }
  }

  async function restoreChosenFiles(fileList: FileList | null) {
    if (!fileList || fileList.length === 0) return;
    const chosen = Array.from(fileList).filter((file) => CANONICAL.includes(file.name));
    if (chosen.length === 0) {
      setError("That selection has no focusledger_*.csv files. No other file was opened.");
      return;
    }
    setBusyPath("__files__");
    setError(null);
    try {
      const encoded: Record<string, string> = {};
      for (const file of chosen) {
        encoded[file.name] = bytesToBase64(new Uint8Array(await file.arrayBuffer()));
      }
      const result = await api.importFiles(encoded, false);
      setRestoreResult(
        `Restored ${result.files_imported} CSV file${result.files_imported === 1 ? "" : "s"} with Smart Merge. Your local data was kept where it was newer.`,
      );
      window.setTimeout(() => {
        localStorage.setItem("focusledger.onboarding.v1", "complete");
        onComplete();
      }, 1100);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Restore failed.");
    } finally {
      setBusyPath(null);
    }
  }

  return (
    <div className="min-h-screen grid-noise flex items-center justify-center p-4 sm:p-8">
      <div className="w-full max-w-3xl fade-up">
        <div className="flex items-center justify-between mb-5 px-1">
          <div className="flex items-center gap-2.5">
            <div
              className="w-8 h-8 rounded-xl flex items-center justify-center"
              style={{ background: "var(--focus-soft)", color: "var(--focus)" }}
            >
              <ShieldIcon size={18} />
            </div>
            <span className="font-bold tracking-tight text-lg">FocusLedger</span>
            <span className="chip" style={{ padding: "0.1rem 0.45rem", fontSize: "0.65rem" }}>
              LOCAL-FIRST
            </span>
          </div>
          <StepDots step={step} />
        </div>

        <div className="card p-6 sm:p-9" style={{ boxShadow: "var(--shadow)" }}>
          {step === "used" && (
            <div className="fade-up">
              <p className="text-xs font-bold tracking-[0.18em] uppercase" style={{ color: "var(--focus)" }}>
                Welcome
              </p>
              <h1 className="text-3xl sm:text-4xl font-bold tracking-tight mt-3">
                Have you used this app before?
              </h1>
              <p className="mt-3 text-sm sm:text-base leading-relaxed" style={{ color: "var(--muted)" }}>
                FocusLedger keeps your honesty ledger on this device. If you used it before, we will look only
                inside FocusLedger's own CSV backups so you do not lose your rules, receipts, or course shelf.
              </p>
              <div className="mt-7 grid gap-3 sm:grid-cols-2">
                <button
                  className="btn btn-primary focus-ring h-14 text-base"
                  onClick={() => setStep("backup")}
                  autoFocus
                >
                  Yes, I've used it before
                </button>
                <button className="btn focus-ring h-14 text-base" onClick={finishFresh}>
                  No, I'm new
                </button>
              </div>
              <p className="mt-5 text-xs" style={{ color: "var(--faint)" }}>
                Nothing leaves this device. No account is required.
              </p>
            </div>
          )}

          {step === "backup" && (
            <div className="fade-up">
              <p className="text-xs font-bold tracking-[0.18em] uppercase" style={{ color: "var(--focus)" }}>
                Recovery
              </p>
              <h1 className="text-3xl sm:text-4xl font-bold tracking-tight mt-3">
                Do you have backup data?
              </h1>
              <p className="mt-3 text-sm sm:text-base leading-relaxed" style={{ color: "var(--muted)" }}>
                FocusLedger backups are plain CSV folders named by date. If you have one on this computer, a
                paired phone, or your app-only Google Drive folder, choose restore. Otherwise begin with a clean
                ledger.
              </p>
              <div className="mt-7 grid gap-3 sm:grid-cols-2">
                <button
                  className="btn btn-primary focus-ring h-14 text-base"
                  onClick={() => setStep("restore")}
                  autoFocus
                >
                  Yes, restore my backup
                </button>
                <button className="btn focus-ring h-14 text-base" onClick={finishFresh}>
                  Start fresh instead
                </button>
              </div>
              <button className="btn btn-ghost btn-sm mt-5" onClick={() => setStep("used")}>
                ← Back
              </button>
            </div>
          )}

          {step === "restore" && (
            <div className="fade-up">
              <div className="flex items-start justify-between gap-3">
                <div>
                  <p className="text-xs font-bold tracking-[0.18em] uppercase" style={{ color: "var(--focus)" }}>
                    Restore hub
                  </p>
                  <h1 className="text-3xl font-bold tracking-tight mt-2">Bring your ledger back</h1>
                </div>
                <button className="btn btn-ghost btn-sm" onClick={() => setStep("backup")}>
                  ← Back
                </button>
              </div>

              <div
                className="mt-5 rounded-2xl p-4 sm:p-5 flex gap-3.5 items-start"
                style={{
                  background: "var(--focus-soft)",
                  border: "1px solid rgba(16, 185, 129, 0.3)",
                }}
              >
                <div
                  className="mt-0.5 w-9 h-9 rounded-xl flex items-center justify-center flex-none"
                  style={{ background: "var(--focus)", color: "#04130d" }}
                >
                  <ShieldIcon size={20} />
                </div>
                <div>
                  <h2 className="font-bold" style={{ color: "var(--focus)" }}>
                    Your Privacy Is Secured
                  </h2>
                  <p className="mt-1 text-sm leading-relaxed" style={{ color: "var(--ink-2)" }}>
                    {privacyPledge}
                  </p>
                </div>
              </div>

              <div className="mt-5 grid gap-3 sm:grid-cols-2">
                <button
                  className="btn focus-ring h-12"
                  onClick={() => {
                    setScanState("idle");
                    setScan(null);
                    setError(null);
                  }}
                  disabled={scanState === "scanning"}
                >
                  {scanState === "scanning" ? "Scanning FocusLedger folders…" : "Auto-Scan for Backups"}
                </button>
                <button className="btn focus-ring h-12" onClick={() => setManualOpen((open) => !open)}>
                  Select Backup Manually
                </button>
              </div>
              <input
                ref={folderInputRef}
                type="file"
                multiple
                className="hidden"
                aria-label="Choose backup folder"
                // webkitdirectory lets the user pick a whole folder in browsers/WebViews.
                {...({ webkitdirectory: "", directory: "" } as Record<string, string>)}
                onChange={(event) => {
                  void restoreChosenFiles(event.target.files);
                  event.target.value = "";
                }}
              />
              <input
                ref={fileInputRef}
                type="file"
                multiple
                accept=".csv,text/csv"
                className="hidden"
                aria-label="Choose one or more FocusLedger CSV files"
                onChange={(event) => {
                  void restoreChosenFiles(event.target.files);
                  event.target.value = "";
                }}
              />

              {manualOpen && (
                <div className="card-soft p-4 mt-3 fade-up">
                  <p className="text-sm font-semibold">Pick the backup folder or a single CSV</p>
                  <p className="text-xs mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
                    Only files named <span className="mono">focusledger_*.csv</span> are read. Everything else in
                    the folder is ignored. On Android, the same step uses the system folder picker (SAF).
                  </p>
                  <div className="flex flex-wrap gap-2 mt-3">
                    <button className="btn btn-sm" onClick={() => folderInputRef.current?.click()}>
                      Choose backup folder
                    </button>
                    <button className="btn btn-sm" onClick={() => fileInputRef.current?.click()}>
                      Choose a single CSV
                    </button>
                  </div>
                </div>
              )}

              {error && (
                <div
                  className="mt-4 rounded-xl p-3 text-sm"
                  style={{ background: "var(--danger-soft)", color: "var(--danger)", border: "1px solid rgba(239,68,68,.3)" }}
                  role="alert"
                >
                  {error}
                </div>
              )}

              {restoreResult && (
                <div
                  className="mt-4 rounded-xl p-3 text-sm"
                  style={{ background: "var(--focus-soft)", color: "var(--focus)", border: "1px solid rgba(16,185,129,.3)" }}
                  role="status"
                >
                  {restoreResult}
                </div>
              )}

              {scanState === "scanning" && (
                <div className="mt-5 space-y-2">
                  {[0, 1].map((i) => (
                    <div key={i} className="skeleton h-16" />
                  ))}
                  <p className="text-xs muted">Looking only inside FocusLedger's own backup folders…</p>
                </div>
              )}

              {scanState === "done" && candidates.length === 0 && (
                <div className="card-soft p-5 mt-5 text-center">
                  <p className="font-semibold">No local backup found</p>
                  <p className="text-sm mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
                    FocusLedger looked in its own backup folder
                    {scan?.scanned_roots?.[0] ? (
                      <>
                        {" "}
                        (<span className="mono text-xs">{scan.scanned_roots[0]}</span>)
                      </>
                    ) : null}
                    . If your backup is on a paired phone or Google Drive, select it manually above. Otherwise
                    start fresh.
                  </p>
                  <div className="flex flex-wrap justify-center gap-2 mt-4">
                    <button className="btn btn-sm" onClick={() => setScanState("idle")}>
                      Scan again
                    </button>
                    <button className="btn btn-primary btn-sm" onClick={finishFresh}>
                      Start fresh
                    </button>
                  </div>
                </div>
              )}

              {scanState === "done" && candidates.length > 0 && (
                <div className="mt-5">
                  <div className="flex items-center justify-between mb-2">
                    <p className="text-sm font-semibold">
                      {candidates.length} valid backup{candidates.length === 1 ? "" : "s"} found
                    </p>
                    <span className="text-xs muted mono">{scan?.duration_ms ?? 0} ms</span>
                  </div>
                  <div className="space-y-2">
                    {candidates.map((candidate) => (
                      <div
                        key={candidate.path}
                        className="card-soft p-3.5 flex flex-col sm:flex-row sm:items-center gap-3 justify-between"
                      >
                        <div className="min-w-0">
                          <div className="flex items-center gap-2 flex-wrap">
                            <span className="font-semibold">{formatDateLabel(candidate.date)}</span>
                            <span className="chip chip-focus">{candidate.source}</span>
                            {candidate.folder_name && (
                              <span className="text-xs muted mono truncate">{candidate.folder_name}</span>
                            )}
                          </div>
                          <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs mt-1.5" style={{ color: "var(--muted)" }}>
                            <span>
                              <strong className="tnum" style={{ color: "var(--ink)" }}>{candidate.study_days_logged}</strong> study days
                            </span>
                            <span>
                              <strong className="tnum" style={{ color: "var(--ink)" }}>{candidate.intervals_count}</strong> intervals
                            </span>
                            <span>
                              <strong className="tnum" style={{ color: "var(--ink)" }}>{candidate.rules_count}</strong> rules
                            </span>
                            <span>
                              <strong className="tnum" style={{ color: "var(--ink)" }}>{candidate.course_count}</strong> courses
                            </span>
                          </div>
                        </div>
                        <button
                          className="btn btn-primary shrink-0"
                          onClick={() => void restoreCandidate(candidate)}
                          disabled={busyPath !== null}
                        >
                          {busyPath === candidate.path ? "Restoring…" : "Restore this backup"}
                        </button>
                      </div>
                    ))}
                  </div>
                  <p className="text-xs mt-3" style={{ color: "var(--faint)" }}>
                    Restore uses Smart Merge: rows with the same key are deduplicated, newer rules win, and
                    overlapping intervals are merged before summaries are recalculated.
                  </p>
                </div>
              )}

              {scanState === "done" && (
                <div className="mt-5 pt-4 flex flex-wrap items-center justify-between gap-2" style={{ borderTop: "1px solid var(--line)" }}>
                  <span className="text-xs" style={{ color: "var(--muted)" }}>
                    {formatMinutes(0) === "0m" ? "Your backup is read-only until you press Restore." : ""}
                  </span>
                  <button className="btn btn-ghost btn-sm" onClick={finishFresh}>
                    Start fresh instead →
                  </button>
                </div>
              )}
            </div>
          )}
        </div>

        <p className="text-center text-xs mt-4" style={{ color: "var(--faint)" }}>
          FocusLedger never sells data, never uploads personal files, and never needs a subscription.
        </p>
      </div>
    </div>
  );
}

export { ApiError };
