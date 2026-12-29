import { useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { api, downloadEmergencyBackup, type DriveStatus } from "../lib/api";
import type { DashboardData, ImportSummary, PairingOffer } from "../lib/types";

const CANONICAL = [
  "focusledger_daily_receipts.csv",
  "focusledger_intervals.csv",
  "focusledger_site_rules.csv",
  "focusledger_course_shelf.csv",
];

function Modal({
  title,
  subtitle,
  onClose,
  children,
  maxWidth = 560,
}: {
  title: string;
  subtitle?: string;
  onClose: () => void;
  children: React.ReactNode;
  maxWidth?: number;
}) {
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center p-4 overflow-y-auto"
      style={{ background: "rgba(3,6,10,.66)", backdropFilter: "blur(8px)" }}
      role="dialog"
      aria-modal="true"
      aria-label={title}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className="card w-full my-auto overflow-hidden fade-up"
        style={{ maxWidth, boxShadow: "var(--shadow)" }}
      >
        <div className="flex items-start justify-between gap-3 px-5 sm:px-6 pt-5 pb-4" style={{ borderBottom: "1px solid var(--line)" }}>
          <div>
            <h2 className="text-lg font-bold tracking-tight">{title}</h2>
            {subtitle && (
              <p className="text-xs mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
                {subtitle}
              </p>
            )}
          </div>
          <button className="btn btn-ghost btn-sm" onClick={onClose} aria-label="Close dialog" style={{ fontSize: "1rem", padding: "0.2rem 0.5rem" }}>
            ✕
          </button>
        </div>
        <div className="p-5 sm:p-6">{children}</div>
      </div>
    </div>
  );
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...Array.from(bytes.subarray(i, i + chunk)));
  }
  return btoa(binary);
}

function DriveCard(
  props:
    | { kind: "export"; onDone: (message: string) => void }
    | { kind: "import"; onDone: (report: ImportSummary & { folder: string }) => void | Promise<void> },
) {
  const [status, setStatus] = useState<DriveStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function refresh() {
    try {
      setStatus(await api.driveStatus());
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not read Google Drive status.");
    }
  }

  useEffect(() => {
    void refresh();
  }, []);

  useEffect(() => {
    if (!waiting) return;
    const timer = window.setInterval(() => {
      void api
        .driveStatus()
        .then((next) => {
          setStatus(next);
          if (next.connected) {
            setWaiting(false);
            setBusy(false);
          }
        })
        .catch(() => undefined);
    }, 2000);
    const stop = window.setTimeout(() => {
      setWaiting(false);
      setBusy(false);
      setError("Google Drive sign-in was not completed. Try again.");
    }, 150000);
    return () => {
      window.clearInterval(timer);
      window.clearTimeout(stop);
    };
  }, [waiting]);

  async function connect() {
    setBusy(true);
    setError(null);
    try {
      const { auth_url } = await api.driveConnect();
      window.open(auth_url, "_blank", "noopener,noreferrer");
      setWaiting(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not start Google sign-in.");
      setBusy(false);
    }
  }

  async function run() {
    setBusy(true);
    setError(null);
    try {
      if (props.kind === "export") {
        const result = await api.driveBackup();
        props.onDone(`Uploaded ${result.files.length} CSV files to Google Drive at /${result.folder}.`);
      } else {
        const result = await api.driveRestore();
        await props.onDone(result);
      }
      await refresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Google Drive request failed.");
    } finally {
      setBusy(false);
    }
  }

  const configured = Boolean(status?.configured);
  const connected = Boolean(status?.connected);
  const chip = !status
    ? "Checking…"
    : !configured
      ? "Not configured"
      : connected
        ? "Connected"
        : waiting
          ? "Waiting for Google sign-in…"
          : "Not connected";

  return (
    <div className="card-soft p-4 flex items-start gap-3" style={{ opacity: configured ? 1 : 0.75 }}>
      <span
        className="w-10 h-10 rounded-xl flex items-center justify-center flex-none"
        style={{ background: configured ? "var(--focus-soft)" : "var(--panel-3)", color: configured ? "var(--focus)" : "var(--muted)" }}
      >
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <path d="M8.5 18.5h7.2a4.3 4.3 0 0 0 .6-8.56A6 6 0 0 0 5.1 8.2a5 5 0 0 0 3.4 10.3Z" stroke="currentColor" strokeWidth="1.7" strokeLinejoin="round" />
        </svg>
      </span>
      <span className="min-w-0 flex-1">
        <span className="font-bold text-sm block">
          {props.kind === "export" ? "Export to Google Drive" : "Import from Google Drive"}
        </span>
        <span className="text-xs block mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
          Uses only the non-sensitive <span className="mono">drive.file</span> scope and writes to{" "}
          <span className="mono">/{status?.folder ?? "FocusLedger Backups"}/YYYY-MM-DD/</span>.{" "}
          {props.kind === "export"
            ? "Wi-Fi only. Local CSV export works without Drive."
            : "Restores the newest day folder with Smart Merge after full validation."}
        </span>
        <div className="flex flex-wrap items-center gap-2 mt-2.5">
          <span className="chip">{chip}</span>
          {configured && !connected && (
            <button className="btn btn-sm" onClick={() => void connect()} disabled={busy}>
              {waiting ? "Open sign-in again" : "Connect Google Drive"}
            </button>
          )}
          {connected && (
            <button
              className={props.kind === "export" ? "btn btn-primary btn-sm" : "btn btn-sm"}
              onClick={() => void run()}
              disabled={busy}
            >
              {busy
                ? "Working…"
                : props.kind === "export"
                  ? "Back up to Google Drive"
                  : "Restore from Google Drive (Smart Merge)"}
            </button>
          )}
          {connected && (
            <button
              className="btn btn-ghost btn-sm"
              onClick={() => void api.driveDisconnect().then(refresh)}
              disabled={busy}
            >
              Disconnect
            </button>
          )}
        </div>
        {!configured && status && (
          <span className="text-[0.75rem] block mt-1.5 leading-relaxed" style={{ color: "var(--faint)" }}>
            Set <span className="mono">FOCUSLEDGER_GOOGLE_CLIENT_ID</span> in the desktop build to enable
            Google Drive. Until then, use the local CSV options.
          </span>
        )}
        {error && (
          <span className="text-xs block mt-1.5" role="alert" style={{ color: "var(--danger)" }}>
            {error}
          </span>
        )}
      </span>
    </div>
  );
}

export function PairingModal({ onClose }: { onClose: () => void }) {
  const [offer, setOffer] = useState<PairingOffer | null>(null);
  const [qrPayload, setQrPayload] = useState<Record<string, unknown> | null>(null);
  const [qrDataUrl, setQrDataUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [now, setNow] = useState(Date.now());

  async function createOffer() {
    setLoading(true);
    setError(null);
    setQrDataUrl(null);
    try {
      const response = await api.pairNew();
      setOffer(response.offer);
      setQrPayload(response.qr_payload);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not create a pairing code.");
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    void createOffer();
  }, []);

  useEffect(() => {
    if (!qrPayload) return;
    let cancelled = false;
    QRCode.toDataURL(JSON.stringify(qrPayload), {
      width: 272,
      margin: 1,
      errorCorrectionLevel: "M",
      color: { dark: "#0B0D10", light: "#FFFFFF" },
    })
      .then((url) => {
        if (!cancelled) setQrDataUrl(url);
      })
      .catch(() => {
        if (!cancelled) setError("Could not render the pairing QR code.");
      });
    return () => {
      cancelled = true;
    };
  }, [qrPayload]);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  const secondsLeft = offer ? Math.max(0, Math.floor((offer.expires_utc_ms - now) / 1000)) : 0;
  const expired = Boolean(offer) && secondsLeft <= 0;

  return (
    <Modal
      title="Pair an Android device"
      subtitle="Scan once. The phone stores a 256-bit X-Focus-Token and remembers this desktop permanently."
      onClose={onClose}
      maxWidth={560}
    >
      {loading && (
        <div className="flex flex-col items-center py-8">
          <div className="skeleton w-[272px] h-[272px]" />
          <p className="text-xs mt-4" style={{ color: "var(--muted)" }}>Creating a fresh pairing code…</p>
        </div>
      )}
      {error && (
        <div className="rounded-xl p-3 text-sm" style={{ background: "var(--danger-soft)", color: "var(--danger)" }} role="alert">
          {error}
          <button className="btn btn-sm ml-3" onClick={() => void createOffer()}>Try again</button>
        </div>
      )}
      {!loading && offer && qrDataUrl && (
        <div className="grid gap-5 sm:grid-cols-[272px_1fr] items-start">
          <div className="relative mx-auto rounded-2xl overflow-hidden bg-white p-2" style={{ width: 288, height: 288 }}>
            <img src={qrDataUrl} width={272} height={272} alt="QR code containing the FocusLedger pairing offer" className="block" draggable={false} />
            {expired && (
              <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 bg-white/92 p-4 text-center" style={{ color: "#0B0D10" }}>
                <span className="font-bold text-sm">Pairing code expired</span>
                <button className="btn btn-primary btn-sm" onClick={() => void createOffer()}>Generate a new code</button>
              </div>
            )}
          </div>
          <div className="min-w-0 space-y-3">
            <div className="rounded-xl p-3" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
              <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase" style={{ color: "var(--muted)" }}>On Android</p>
              <ol className="text-xs mt-1.5 space-y-1.5 leading-relaxed list-decimal pl-4" style={{ color: "var(--ink-2)" }}>
                <li>Finish the permission gate on the phone.</li>
                <li>Open <strong>Settings → Pair with desktop</strong>.</li>
                <li>Scan this QR code on the same Wi-Fi.</li>
              </ol>
            </div>
            <dl className="text-[0.75rem] space-y-1.5">
              <div className="flex justify-between gap-2">
                <dt style={{ color: "var(--muted)" }}>Device ID</dt>
                <dd className="mono truncate">{offer.device_id}</dd>
              </div>
              <div className="flex justify-between gap-2">
                <dt style={{ color: "var(--muted)" }}>Local (mDNS)</dt>
                <dd className="mono truncate">{offer.mdns_host ?? "unavailable"}</dd>
              </div>
              <div className="flex justify-between gap-2">
                <dt style={{ color: "var(--muted)" }}>Tailscale IP</dt>
                <dd className="mono truncate">{offer.tailscale_ip ?? "not detected"}</dd>
              </div>
              <div className="flex justify-between gap-2">
                <dt style={{ color: "var(--muted)" }}>Port</dt>
                <dd className="mono">{offer.port}</dd>
              </div>
              <div className="flex justify-between gap-2">
                <dt style={{ color: "var(--muted)" }}>Token</dt>
                <dd className="mono">{offer.token.slice(0, 6)}…{offer.token.slice(-6)}</dd>
              </div>
            </dl>
            <div className="flex items-center justify-between gap-2">
              <span className="chip mono" style={{ color: expired ? "var(--coral)" : "var(--muted)" }}>
                {expired ? "Expired" : `Expires in ${Math.floor(secondsLeft / 60)}:${String(secondsLeft % 60).padStart(2, "0")}`}
              </span>
              <button className="btn btn-sm" onClick={() => void createOffer()} disabled={loading}>
                New code
              </button>
            </div>
          </div>
        </div>
      )}
      <p className="text-[0.75rem] mt-4 leading-relaxed" style={{ color: "var(--faint)" }}>
        The QR carries the pairing token, so do not screenshot it or share it. It expires after 10 minutes and works once.
        Away from home, install free Tailscale on both devices; FocusLedger uses the Tailscale IP automatically.
      </p>
    </Modal>
  );
}

export function ExportModal({ onClose, onRefresh }: { onClose: () => void; onRefresh: () => Promise<void> }) {
  const [busy, setBusy] = useState<"device" | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function exportDevice() {
    setBusy("device");
    setError(null);
    setMessage("Writing an uninstall-proof folder, then preparing your CSV downloads…");
    try {
      const backup = await api.backupNow();
      const names = await downloadEmergencyBackup();
      setMessage(`Saved 4 CSV files to ${backup.folder} and downloaded ${names.length} files. Smart Merge can restore them on any Mac, Windows PC, or phone.`);
      await onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Export failed.");
      setMessage(null);
    } finally {
      setBusy(null);
    }
  }

  return (
    <Modal
      title="Export Data"
      subtitle="Pure CSV only: UTF-8 with BOM, RFC 4180 quoting, ISO-8601 UTC timestamps, formula-injection safe. No binary archive."
      onClose={onClose}
    >
      <div className="space-y-3">
        <button className="card-soft p-4 w-full text-left flex items-start gap-3 focus-ring" onClick={() => void exportDevice()} disabled={busy !== null} style={{ cursor: busy ? "wait" : "pointer" }}>
          <span className="w-10 h-10 rounded-xl flex items-center justify-center flex-none" style={{ background: "var(--focus-soft)", color: "var(--focus)" }}>
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
              <path d="M12 15V4m0 0L8 8m4-4 4 4M5 14v3.5A2.5 2.5 0 0 0 7.5 20h9a2.5 2.5 0 0 0 2.5-2.5V14" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </span>
          <span className="min-w-0">
            <span className="font-bold text-sm block">Export to Mac / Windows / Phone</span>
            <span className="text-xs block mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
              One tap writes the four canonical CSVs to <span className="mono">Documents/FocusLedger Backups/YYYY-MM-DD/</span> and saves a copy to this device for transfer to another Mac, Windows PC, or phone. Paired phones can also pull the same CSV set over Wi-Fi or Tailscale.
            </span>
          </span>
        </button>

        <DriveCard kind="export" onDone={setMessage} />

        {message && (
          <p className="rounded-xl p-3 text-xs leading-relaxed" style={{ background: "var(--focus-soft)", color: "var(--focus)" }} role="status">
            {message}
          </p>
        )}
        {error && (
          <p className="rounded-xl p-3 text-xs leading-relaxed" style={{ background: "var(--danger-soft)", color: "var(--danger)" }} role="alert">
            {error}
          </p>
        )}
        <p className="text-[0.75rem] leading-relaxed" style={{ color: "var(--faint)" }}>
          Automatic backup is pre-enabled and runs daily at 4:02 AM plus before any update: local uninstall-proof folder (7 daily + 4 weekly), paired-device mirror, and app-only Drive when connected.
        </p>
      </div>
    </Modal>
  );
}

export function ImportModal({ onClose, onRefresh }: { onClose: () => void; onRefresh: () => Promise<void> }) {
  const [mode, setMode] = useState<"smart" | "replace">("smart");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [report, setReport] = useState<ImportSummary | null>(null);
  const folderRef = useRef<HTMLInputElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  async function handleFiles(fileList: FileList | null) {
    if (!fileList || fileList.length === 0) return;
    const chosen = Array.from(fileList).filter((file) => CANONICAL.includes(file.name));
    if (chosen.length === 0) {
      setError("No focusledger_*.csv file was selected. Nothing was read or changed.");
      return;
    }
    setBusy(true);
    setError(null);
    setReport(null);
    try {
      const encoded: Record<string, string> = {};
      for (const file of chosen) {
        if (file.size > 128 * 1024 * 1024) throw new Error(`${file.name} is too large (limit 128 MB per CSV).`);
        encoded[file.name] = bytesToBase64(new Uint8Array(await file.arrayBuffer()));
      }
      const result = await api.importFiles(encoded, mode === "replace");
      setReport(result);
      await onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Import failed. Nothing was changed.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      title="Import Data"
      subtitle="Every row is validated in memory before SQLite is touched. Invalid files change nothing."
      onClose={onClose}
      maxWidth={600}
    >
      <div className="space-y-3">
        <div className="grid sm:grid-cols-2 gap-2.5">
          <label
            className="rounded-xl p-3 flex items-start gap-2.5 cursor-pointer"
            style={{ background: mode === "smart" ? "var(--focus-soft)" : "var(--panel-2)", border: `1px solid ${mode === "smart" ? "rgba(16,185,129,.35)" : "var(--line)"}` }}
          >
            <input type="radio" name="import-mode" checked={mode === "smart"} onChange={() => setMode("smart")} className="mt-1" />
            <span>
              <span className="text-sm font-bold block">Smart Merge <span className="chip chip-focus ml-1" style={{ fontSize: "0.6rem" }}>Default</span></span>
              <span className="text-xs block mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
                Deduplicates by key, newest updated rule/course wins, overlapping identical intervals are union-merged, and touched days re-reconcile. Locked YouTube rules stay locked.
              </span>
            </span>
          </label>
          <label
            className="rounded-xl p-3 flex items-start gap-2.5 cursor-pointer"
            style={{ background: mode === "replace" ? "var(--coral-soft)" : "var(--panel-2)", border: `1px solid ${mode === "replace" ? "rgba(249,115,22,.35)" : "var(--line)"}` }}
          >
            <input type="radio" name="import-mode" checked={mode === "replace"} onChange={() => setMode("replace")} className="mt-1" />
            <span>
              <span className="text-sm font-bold block">Full Replace</span>
              <span className="text-xs block mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
                Replaces the tables in the selected CSVs after writing an automatic SQLite rollback snapshot to <span className="mono">backups/focus.db.pre-import-*.bak</span>.
              </span>
            </span>
          </label>
        </div>

        <button
          className="card-soft p-4 w-full text-left flex items-start gap-3 focus-ring"
          onClick={() => folderRef.current?.click()}
          disabled={busy}
          style={{ cursor: busy ? "wait" : "pointer" }}
        >
          <span className="w-10 h-10 rounded-xl flex items-center justify-center flex-none" style={{ background: "var(--focus-soft)", color: "var(--focus)" }}>
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
              <path d="M12 4v11m0 0-4-4m4 4 4-4M5 15.5V18a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-2.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </span>
          <span className="min-w-0">
            <span className="font-bold text-sm block">{busy ? "Validating and importing…" : "Import from Mac / Windows / Phone"}</span>
            <span className="text-xs block mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
              Choose a backup folder (for example <span className="mono">FocusLedger Backups/2026-01-10</span>) or any single <span className="mono">focusledger_*.csv</span> file. Other files in the folder are ignored and never opened.
            </span>
          </span>
        </button>
        <div className="flex flex-wrap gap-2">
          <button className="btn btn-sm" onClick={() => folderRef.current?.click()} disabled={busy}>Choose backup folder</button>
          <button className="btn btn-sm" onClick={() => fileRef.current?.click()} disabled={busy}>Choose a single CSV</button>
        </div>
        <input
          ref={folderRef}
          type="file"
          multiple
          className="hidden"
          aria-label="Choose backup folder to import"
          {...({ webkitdirectory: "", directory: "" } as Record<string, string>)}
          onChange={(event) => {
            void handleFiles(event.target.files);
            event.target.value = "";
          }}
        />
        <input
          ref={fileRef}
          type="file"
          multiple
          accept=".csv,text/csv"
          className="hidden"
          aria-label="Choose FocusLedger CSV files to import"
          onChange={(event) => {
            void handleFiles(event.target.files);
            event.target.value = "";
          }}
        />

        <DriveCard
          kind="import"
          onDone={async (result) => {
            setError(null);
            setReport(result);
            await onRefresh();
          }}
        />

        {error && (
          <p className="rounded-xl p-3 text-xs leading-relaxed" style={{ background: "var(--danger-soft)", color: "var(--danger)" }} role="alert">
            {error}
          </p>
        )}
        {report && (
          <div className="rounded-xl p-3.5 text-xs leading-relaxed" style={{ background: "var(--focus-soft)", color: "var(--ink-2)", border: "1px solid rgba(16,185,129,.28)" }} role="status">
            <p className="font-bold" style={{ color: "var(--focus)" }}>
              Import complete · {report.mode === "full_replace" ? "Full Replace" : "Smart Merge"} · {report.files_imported} file{report.files_imported === 1 ? "" : "s"}
            </p>
            <p className="mt-1">
              Intervals inserted {report.intervals_inserted ?? 0}, coalesced {report.intervals_coalesced ?? 0}; rules added {report.rules_inserted ?? 0}, updated {report.rules_updated ?? 0}; courses added {report.shelf_inserted ?? 0}, updated {report.shelf_updated ?? 0}; summaries written {report.summaries_written ?? 0}.
            </p>
            {report.snapshot_path && (
              <p className="mono text-[0.75rem] mt-1 break-all" style={{ color: "var(--muted)" }}>Rollback snapshot: {report.snapshot_path}</p>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}

export function SettingsModal({
  data,
  onClose,
  onRefresh,
}: {
  data: DashboardData;
  onClose: () => void;
  onRefresh: () => Promise<void>;
}) {
  const [daytimeLock, setDaytimeLock] = useState(data.settings.daytime_lock === "true");
  const [autoBackup, setAutoBackup] = useState(data.settings.auto_backup_enabled !== "false");
  const [deskPaper, setDeskPaper] = useState(data.settings.desk_paper_mode === "true");
  const [cutoff, setCutoff] = useState(Number(data.settings.logical_day_cutoff_hour ?? data.cutoff_hour));
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  async function save() {
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      await api.settings({
        daytime_lock: String(daytimeLock),
        auto_backup_enabled: String(autoBackup),
        desk_paper_mode: String(deskPaper),
        logical_day_cutoff_hour: String(cutoff),
      });
      await onRefresh();
      setMessage("Settings saved locally.");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save settings.");
    } finally {
      setBusy(false);
    }
  }

  const Toggle = ({ checked, onChange, label, hint }: { checked: boolean; onChange: (value: boolean) => void; label: string; hint: string }) => (
    <label className="flex items-start justify-between gap-4 cursor-pointer">
      <span>
        <span className="text-sm font-semibold block">{label}</span>
        <span className="text-xs block mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>{hint}</span>
      </span>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        aria-label={label}
        onClick={() => onChange(!checked)}
        className="relative w-11 h-6 rounded-full flex-none transition-colors mt-0.5"
        style={{ background: checked ? "var(--focus)" : "var(--line-strong)" }}
      >
        <span
          className="absolute top-0.5 w-5 h-5 rounded-full bg-white transition-all"
          style={{ left: checked ? 22 : 2, boxShadow: "0 1px 3px rgba(0,0,0,.3)" }}
        />
      </button>
    </label>
  );

  return (
    <Modal title="Settings" subtitle="Everything is stored in local SQLite. No account, no telemetry, no cloud dependency." onClose={onClose} maxWidth={580}>
      <div className="space-y-4">
        <div className="card-soft p-4 space-y-4">
          <Toggle
            checked={daytimeLock}
            onChange={setDaytimeLock}
            label="Daytime Lock curtain"
            hint="Blur today's analytics until the day ends. Live tracking keeps running; [Peek Anyway] is always available."
          />
          <div className="h-px" style={{ background: "var(--line)" }} />
          <Toggle
            checked={autoBackup}
            onChange={setAutoBackup}
            label="Pre-enabled daily CSV auto-backup"
            hint="Runs at 4:02 AM and before every update to Documents/FocusLedger Backups (7 daily + 4 weekly). Backups survive uninstall."
          />
          <div className="h-px" style={{ background: "var(--line)" }} />
          <Toggle
            checked={deskPaper}
            onChange={setDeskPaper}
            label="Desk Paper Mode"
            hint="Treats physical notebook study as true focus and keeps the OS awake while the camera is dimmed."
          />
          <div className="h-px" style={{ background: "var(--line)" }} />
          <label className="flex items-center justify-between gap-4">
            <span>
              <span className="text-sm font-semibold block">Logical day cutoff</span>
              <span className="text-xs block mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                The hour when a new study day begins. Default is 4 AM, so late-night study stays on the day it started.
              </span>
            </span>
            <select className="select mono" style={{ width: 98 }} value={cutoff} onChange={(event) => setCutoff(Number(event.target.value))} aria-label="Logical day cutoff hour">
              {Array.from({ length: 13 }, (_, hour) => (
                <option key={hour} value={hour}>{String(hour).padStart(2, "0")}:00</option>
              ))}
            </select>
          </label>
        </div>

        <div className="rounded-xl p-3.5 text-xs leading-relaxed" style={{ background: "var(--panel-2)", border: "1px solid var(--line)", color: "var(--muted)" }}>
          <strong style={{ color: "var(--ink)" }}>Uninstall-proof backups:</strong>{" "}
          <span className="mono">Documents/FocusLedger Backups/YYYY-MM-DD/</span> on macOS, Windows, and Android (via the system folder picker, never All Files Access). Changing the cutoff re-labels future logical days; existing receipts keep their saved study date.
        </div>

        {message && <p className="text-xs" style={{ color: "var(--focus)" }} role="status">{message}</p>}
        {error && <p className="text-xs" style={{ color: "var(--danger)" }} role="alert">{error}</p>}
        <div className="flex justify-end gap-2">
          <button className="btn" onClick={onClose}>Close</button>
          <button className="btn btn-primary" onClick={() => void save()} disabled={busy}>
            {busy ? "Saving…" : "Save settings"}
          </button>
        </div>
      </div>
    </Modal>
  );
}
