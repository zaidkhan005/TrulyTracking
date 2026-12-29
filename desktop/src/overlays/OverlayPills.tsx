import { useCallback, useEffect, useRef, useState } from "react";
import { api, IS_TAURI } from "../lib/api";
import type { RuleLabel } from "../lib/types";
import { shortSubject } from "../lib/format";

type OverlayKind = "classify" | "study" | "distraction" | "youtube" | "burnout";

async function closeOverlay() {
  if (IS_TAURI) {
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      await getCurrentWindow().close();
      return;
    } catch {
      // fall through to hiding in a browser tab
    }
  }
  document.body.innerHTML = "";
}

function PillShell({
  children,
  tone = "default",
}: {
  children: React.ReactNode;
  tone?: "default" | "focus" | "coral" | "amber";
}) {
  const accent =
    tone === "focus"
      ? "var(--focus)"
      : tone === "coral"
        ? "var(--coral)"
        : tone === "amber"
          ? "var(--amber)"
          : "var(--ink)";
  return (
    <div className="overlay-root">
      <div
        className="overlay-pill"
        style={{ borderTop: `2px solid ${accent}` }}
        data-tauri-drag-region
      >
        {children}
      </div>
    </div>
  );
}

function ClassifyPill({ subject, subjectType, onDone }: { subject: string; subjectType: "domain" | "app"; onDone: () => void }) {
  const [saving, setSaving] = useState<RuleLabel | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [remaining, setRemaining] = useState(10);
  const doneRef = useRef(false);

  const finish = useCallback(() => {
    if (doneRef.current) return;
    doneRef.current = true;
    onDone();
  }, [onDone]);

  useEffect(() => {
    const tick = window.setInterval(() => setRemaining((value) => Math.max(0, value - 1)), 1000);
    const fade = window.setTimeout(() => finish(), 10_000);
    return () => {
      window.clearInterval(tick);
      window.clearTimeout(fade);
    };
  }, [finish]);

  async function choose(label: RuleLabel) {
    setSaving(label);
    setError(null);
    try {
      await api.classify(subject, subjectType, label, 0);
      finish();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save this rule.");
      setSaving(null);
    }
  }

  const labels: RuleLabel[] = ["Study", "Utility", "Distraction", "Ignore"];
  const chipClass: Record<RuleLabel, string> = {
    Study: "chip-focus",
    Utility: "",
    Distraction: "chip-danger",
    Ignore: "",
  };

  return (
    <PillShell tone="focus">
      <div className="flex items-start justify-between gap-2">
        <div>
          <p className="text-[0.75rem] font-bold tracking-[0.14em] uppercase" style={{ color: "var(--focus)" }}>
            Just-in-time rulebook
          </p>
          <p className="text-sm font-semibold mt-1 leading-snug">
            First time seeing <span className="mono" style={{ color: "var(--focus)" }}>{shortSubject(subject)}</span> — how should I count it?
          </p>
        </div>
        <span className="mono text-[0.75rem] faint flex-none">{remaining}s</span>
      </div>
      <div className="flex flex-wrap gap-2 mt-3">
        {labels.map((label) => (
          <button
            key={label}
            className={`btn btn-sm ${label === "Study" ? "btn-primary" : ""} focus-ring`}
            onClick={() => void choose(label)}
            disabled={saving !== null}
          >
            {saving === label ? "Saving…" : label}
          </button>
        ))}
      </div>
      <div className="flex flex-wrap gap-1.5 mt-3">
        {labels.map((label) => (
          <span key={label} className={`chip ${chipClass[label]}`} style={{ fontSize: "0.62rem" }}>
            {label}
          </span>
        ))}
      </div>
      {error && (
        <p className="text-xs mt-2" style={{ color: "var(--danger)" }} role="alert">
          {error}
        </p>
      )}
      <p className="text-[0.75rem] mt-2.5 leading-relaxed" style={{ color: "var(--faint)" }}>
        Saving adds one rule and never asks again. If this fades, it moves to the Nightly Briefing cleanup tray.
      </p>
    </PillShell>
  );
}

function StudyAutoStartPill({ subject, onDone }: { subject: string; onDone: () => void }) {
  const [count, setCount] = useState(3);
  const doneRef = useRef(false);
  const finish = useCallback(() => {
    if (doneRef.current) return;
    doneRef.current = true;
    onDone();
  }, [onDone]);

  useEffect(() => {
    const timer = window.setInterval(() => {
      setCount((value) => {
        if (value <= 1) {
          window.clearInterval(timer);
          window.setTimeout(finish, 250);
          return 0;
        }
        return value - 1;
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [finish]);

  return (
    <PillShell tone="focus">
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-3 min-w-0">
          <div
            className="w-10 h-10 rounded-full flex items-center justify-center mono font-bold text-base flex-none"
            style={{ background: "var(--focus-soft)", color: "var(--focus)", border: "2px solid var(--focus)" }}
          >
            {count}
          </div>
          <div className="min-w-0">
            <p className="text-sm font-semibold truncate">Locking in {shortSubject(subject)}…</p>
            <p className="text-[0.75rem] mt-0.5" style={{ color: "var(--muted)" }}>
              Study session starts automatically. No click needed.
            </p>
          </div>
        </div>
        <button className="btn btn-sm focus-ring" onClick={finish}>
          Just browsing
        </button>
      </div>
    </PillShell>
  );
}

function DistractionSpeedBump({ subject, onDone }: { subject: string; onDone: () => void }) {
  const [remaining, setRemaining] = useState(10);
  const [chosen, setChosen] = useState<string | null>(null);
  const [remainingBreak, setRemainingBreak] = useState(600);
  const doneRef = useRef(false);
  const finish = useCallback(() => {
    if (doneRef.current) return;
    doneRef.current = true;
    onDone();
  }, [onDone]);

  useEffect(() => {
    if (chosen) return;
    const tick = window.setInterval(() => setRemaining((value) => Math.max(0, value - 1)), 1000);
    const auto = window.setTimeout(() => finish(), 10_000);
    return () => {
      window.clearInterval(tick);
      window.clearTimeout(auto);
    };
  }, [chosen, finish]);

  useEffect(() => {
    if (chosen !== "break") return;
    const tick = window.setInterval(() => setRemainingBreak((value) => Math.max(0, value - 1)), 1000);
    return () => window.clearInterval(tick);
  }, [chosen]);

  if (chosen === "break") {
    const minutes = Math.floor(remainingBreak / 60);
    const seconds = remainingBreak % 60;
    return (
      <PillShell tone="default">
        <p className="text-[0.75rem] font-bold tracking-[0.14em] uppercase" style={{ color: "var(--rest)" }}>
          Intentional break
        </p>
        <p className="text-sm font-semibold mt-1">Rest is part of the ledger. No guilt.</p>
        <div className="mono text-3xl font-bold mt-2" style={{ color: "var(--rest)" }}>
          {minutes}:{seconds.toString().padStart(2, "0")}
        </div>
        <button className="btn btn-primary btn-sm mt-3" onClick={finish}>
          Back to work early
        </button>
      </PillShell>
    );
  }

  return (
    <PillShell tone="coral">
      <div className="flex items-start justify-between gap-2">
        <div>
          <p className="text-[0.75rem] font-bold tracking-[0.14em] uppercase" style={{ color: "var(--coral)" }}>
            Distraction speed bump
          </p>
          <p className="text-sm font-semibold mt-1 leading-snug">
            You opened <span className="mono">{shortSubject(subject)}</span> during a study block.
          </p>
          <p className="text-[0.75rem] mt-1" style={{ color: "var(--muted)" }}>
            Choose on purpose. The timer keeps your honesty ledger accurate.
          </p>
        </div>
        <span className="mono text-[0.75rem] faint flex-none">{remaining}s</span>
      </div>
      <div className="flex flex-wrap gap-2 mt-3">
        <button className="btn btn-sm focus-ring" onClick={() => setChosen("break")}>
          Start 10m Intentional Break
        </button>
        <button className="btn btn-primary btn-sm focus-ring" onClick={finish}>
          Back to Work
        </button>
      </div>
    </PillShell>
  );
}

function YouTubeRescuePill({ url, browser, onDone }: { url: string; browser: string | null; onDone: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);

  async function rescue() {
    setBusy(true);
    setError(null);
    try {
      setStatus("Saving to your course shelf…");
      const result = await api.rescue(url, browser, true);
      setStatus(result.closed_original ? "Original tab closed. Opening Clean Player…" : "Opening Clean Player…");
      window.setTimeout(() => {
        window.location.href = result.study_url;
      }, 350);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not rescue this video.");
      setBusy(false);
      setStatus(null);
    }
  }

  return (
    <PillShell tone="coral">
      <p className="text-[0.75rem] font-bold tracking-[0.14em] uppercase" style={{ color: "var(--coral)" }}>
        YouTube quarantine
      </p>
      <p className="text-sm font-semibold mt-1 leading-snug">
        Study video detected in your browser. Keep the lecture, lose the feed.
      </p>
      <p className="text-[0.75rem] mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
        The Clean Player has no search bar, no sidebar, no comments, and no Shorts. Your study timer pauses
        until you choose.
      </p>
      <div className="flex flex-wrap gap-2 mt-3">
        <button className="btn btn-primary btn-sm focus-ring" onClick={() => void rescue()} disabled={busy}>
          {busy ? "Rescuing…" : "Open in Clean Player & Save"}
        </button>
        <button className="btn btn-sm focus-ring" onClick={onDone} disabled={busy}>
          Just browsing
        </button>
      </div>
      {status && (
        <p className="text-xs mt-2" style={{ color: "var(--focus)" }} role="status">
          {status}
        </p>
      )}
      {error && (
        <p className="text-xs mt-2" style={{ color: "var(--danger)" }} role="alert">
          {error}
        </p>
      )}
    </PillShell>
  );
}

function BurnoutToast({ onDone }: { onDone: () => void }) {
  const doneRef = useRef(false);
  const finish = useCallback(() => {
    if (doneRef.current) return;
    doneRef.current = true;
    onDone();
  }, [onDone]);
  useEffect(() => {
    const timer = window.setTimeout(finish, 12_000);
    return () => window.clearTimeout(timer);
  }, [finish]);
  return (
    <PillShell tone="amber">
      <p className="text-[0.75rem] font-bold tracking-[0.14em] uppercase" style={{ color: "var(--amber)" }}>
        Anti-burnout guardrail
      </p>
      <p className="text-sm font-semibold mt-1">90 minutes without an away break.</p>
      <p className="text-[0.78rem] mt-1" style={{ color: "var(--muted)" }}>
        Stand up, look far away, and take five. The ledger counts rest as intentional, not lost.
      </p>
      <div className="flex gap-2 mt-3">
        <button className="btn btn-primary btn-sm" onClick={finish}>
          Take a 5-minute break
        </button>
        <button className="btn btn-sm" onClick={finish}>
          Not now
        </button>
      </div>
    </PillShell>
  );
}

/**
 * Tauri overlay windows load the SPA with `?overlay=<kind>&...`. Only the pill
 * is rendered, on a transparent, borderless, non-focus-stealing WebView.
 */
export function OverlayApp() {
  const params = new URLSearchParams(window.location.search);
  const kind = (params.get("overlay") ?? "classify") as OverlayKind;
  const subject = params.get("subject") ?? "docs.google.com";
  const subjectType = params.get("type") === "app" ? "app" : "domain";
  const url = params.get("url") ?? "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
  const browser = params.get("browser");
  const onDone = useCallback(() => void closeOverlay(), []);

  switch (kind) {
    case "study":
      return <StudyAutoStartPill subject={subject} onDone={onDone} />;
    case "distraction":
      return <DistractionSpeedBump subject={subject} onDone={onDone} />;
    case "youtube":
      return <YouTubeRescuePill url={url} browser={browser} onDone={onDone} />;
    case "burnout":
      return <BurnoutToast onDone={onDone} />;
    case "classify":
    default:
      return <ClassifyPill subject={subject} subjectType={subjectType} onDone={onDone} />;
  }
}
