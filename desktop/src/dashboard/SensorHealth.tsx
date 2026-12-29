import { useMemo, useState } from "react";
import { api } from "../lib/api";
import type { DashboardData, RuleLabel, SiteRule } from "../lib/types";
import { COLORS, formatMinutes, shortSubject } from "../lib/format";
import {
  computeCoachInsights,
  computeSensorHealth,
  rangeEndMs,
  rangeStartMs,
} from "./analytics";

interface SensorHealthProps {
  data: DashboardData;
  today: string;
  refresh: () => Promise<void>;
}

const TONE_STYLES: Record<string, { bg: string; border: string; dot: string }> = {
  focus: { bg: "var(--focus-soft)", border: "rgba(16,185,129,.28)", dot: COLORS.focus },
  coral: { bg: "var(--coral-soft)", border: "rgba(249,115,22,.28)", dot: COLORS.coral },
  amber: { bg: "var(--amber-soft)", border: "rgba(245,158,11,.3)", dot: COLORS.amber },
  neutral: { bg: "var(--panel-2)", border: "var(--line)", dot: COLORS.rest },
};

function RuleRow({ rule, onSaved }: { rule: SiteRule; onSaved: (rule: SiteRule) => Promise<void> }) {
  const [label, setLabel] = useState<RuleLabel>(rule.label);
  const [cap, setCap] = useState(String(rule.soft_cap_min_per_hr));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const dirty = label !== rule.label || Number(cap) !== rule.soft_cap_min_per_hr;

  async function save() {
    const capValue = Number(cap);
    if (!Number.isFinite(capValue) || capValue < 0 || !Number.isInteger(capValue)) {
      setError("Soft cap must be a whole number of minutes (0 or more).");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const response = await api.classify(rule.rule_key, rule.rule_type, label, capValue);
      const saved = response.rules.find((item) => item.rule_key === rule.rule_key) ?? response.rule;
      setLabel(saved.label);
      setCap(String(saved.soft_cap_min_per_hr));
      await onSaved(saved);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save this rule.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <tr>
      <td className="min-w-[120px] sm:min-w-[160px]">
        <div className="font-semibold mono text-xs break-all">{rule.rule_key}</div>
        <div className="flex items-center gap-1.5 mt-1">
          <span className="chip" style={{ fontSize: "0.6rem", padding: "0.1rem 0.4rem" }}>{rule.rule_type}</span>
          {rule.locked && <span className="chip chip-danger" style={{ fontSize: "0.6rem", padding: "0.1rem 0.4rem" }}>Permanently locked</span>}
        </div>
        {error && <p className="text-[0.75rem] mt-1" style={{ color: "var(--danger)" }}>{error}</p>}
      </td>
      <td>
        <select
          className="select"
          style={{ minWidth: 104, padding: "0.35rem 1.7rem 0.35rem 0.55rem", fontSize: "0.78rem" }}
          value={label}
          disabled={rule.locked || busy}
          onChange={(event) => setLabel(event.target.value as RuleLabel)}
          aria-label={`Label for ${rule.rule_key}`}
        >
          {(["Study", "Utility", "Distraction", "Ignore"] as RuleLabel[]).map((option) => (
            <option key={option} value={option}>{option}</option>
          ))}
        </select>
      </td>
      <td>
        <input
          className="input mono"
          style={{ width: 68, padding: "0.35rem 0.45rem", fontSize: "0.78rem" }}
          type="number"
          min={0}
          max={1440}
          value={cap}
          disabled={rule.locked || label !== "Utility" || busy}
          onChange={(event) => setCap(event.target.value)}
          aria-label={`Soft cap per hour for ${rule.rule_key}`}
          title={label !== "Utility" ? "Soft caps apply to Utility rules only" : "Minutes allowed per clock hour before overflow counts as leakage"}
        />
      </td>
      <td>
        <button className="btn btn-sm" onClick={() => void save()} disabled={rule.locked || busy || !dirty}>
          {busy ? "Saving…" : dirty ? "Save" : rule.locked ? "Locked" : "Saved"}
        </button>
      </td>
    </tr>
  );
}

export function SensorHealth({ data, today, refresh }: SensorHealthProps) {
  const [range, setRange] = useState<7 | 30 | 90>(30);
  const [query, setQuery] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const [backupBusy, setBackupBusy] = useState(false);

  const bounds = useMemo(
    () => ({
      startMs: rangeStartMs(today, data.cutoff_hour, range),
      endMs: rangeEndMs(today, data.cutoff_hour),
    }),
    [data.cutoff_hour, range, today],
  );
  const health = useMemo(() => computeSensorHealth(data, bounds.startMs, bounds.endMs), [data, bounds]);
  const insights = useMemo(() => computeCoachInsights(data, today, range), [data, today, range]);

  const filteredRules = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return data.rules;
    return data.rules.filter(
      (rule) =>
        rule.rule_key.toLowerCase().includes(needle) ||
        rule.label.toLowerCase().includes(needle) ||
        rule.rule_type.toLowerCase().includes(needle),
    );
  }, [data.rules, query]);

  const verifiedColor = COLORS.focus;
  const backfillColor = "#38BDF8";
  const offlineColor = COLORS.offline;

  async function backupNow() {
    setBackupBusy(true);
    setMessage(null);
    try {
      const result = await api.backupNow();
      setMessage(`Local CSV backup written to ${result.folder}. Older folders were pruned to 7 daily + 4 weekly.`);
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "Local backup failed.");
    } finally {
      setBackupBusy(false);
    }
  }

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h1 className="text-2xl font-bold tracking-tight">Sensor Health & Insights</h1>
          <p className="text-sm mt-0.5" style={{ color: "var(--muted)" }}>
            How the ledger was verified, what your rules say, and deterministic coaching from your own data.
          </p>
        </div>
        <div className="flex items-center gap-2">
          <div className="flex rounded-xl p-1" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }} role="tablist" aria-label="Health range">
            {([7, 30, 90] as const).map((days) => (
              <button
                key={days}
                role="tab"
                aria-selected={range === days}
                className="px-3 py-1.5 rounded-lg text-xs font-bold"
                style={{
                  background: range === days ? "var(--panel)" : "transparent",
                  color: range === days ? "var(--ink)" : "var(--muted)",
                }}
                onClick={() => setRange(days)}
              >
                {days}D
              </button>
            ))}
          </div>
          <button className="btn btn-sm" onClick={() => void backupNow()} disabled={backupBusy}>
            {backupBusy ? "Backing up…" : "Back up CSV now"}
          </button>
        </div>
      </div>

      {message && (
        <div
          className="rounded-xl px-3.5 py-2.5 text-xs leading-relaxed"
          style={{ background: "var(--panel-2)", border: "1px solid var(--line)", color: "var(--muted)" }}
          role="status"
        >
          {message}
        </div>
      )}

      {/* Verification bar */}
      <section className="card p-4 sm:p-5">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div>
            <h2 className="font-bold">Live vs. Backfill vs. Offline Verification</h2>
            <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
              Live OS readings and OS UsageStats backfill are verified evidence. Sensor offline time is hatched gray and never counted as focus.
            </p>
          </div>
          <span className="chip chip-focus mono">{health.verifiedPct.toFixed(1)}% live verified</span>
        </div>

        <div className="h-4 rounded-full overflow-hidden flex mt-4" style={{ background: "var(--panel-3)" }} role="img" aria-label="Sensor verification breakdown">
          {health.liveMin > 0 && <div style={{ width: `${health.verifiedPct}%`, background: verifiedColor }} title={`Live ${formatMinutes(health.liveMin)}`} />}
          {health.backfillMin > 0 && <div style={{ width: `${health.backfillPct}%`, background: backfillColor }} title={`Backfill ${formatMinutes(health.backfillMin)}`} />}
          {health.offlineMin > 0 && (
            <div
              style={{
                width: `${health.offlinePct}%`,
                background: `repeating-linear-gradient(135deg, ${offlineColor} 0 4px, #1E293B 4px 8px)`,
              }}
              title={`Offline ${formatMinutes(health.offlineMin)}`}
            />
          )}
        </div>
        <div className="grid gap-2.5 sm:grid-cols-3 mt-4">
          {[
            { label: "Live desktop + camera", minutes: health.liveMin, pct: health.verifiedPct, count: health.liveIntervalCount, color: verifiedColor },
            { label: "OS backfill / phone", minutes: health.backfillMin, pct: health.backfillPct, count: health.backfillIntervalCount, color: backfillColor },
            { label: "Sensor offline", minutes: health.offlineMin, pct: health.offlinePct, count: health.offlineIntervalCount, color: offlineColor },
          ].map((item) => (
            <div key={item.label} className="rounded-xl p-3.5" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
              <div className="flex items-center gap-2 text-[0.75rem] font-semibold" style={{ color: "var(--muted)" }}>
                <span className="dot" style={{ background: item.color }} />
                {item.label}
              </div>
              <div className="flex items-end justify-between gap-2 mt-2">
                <span className="mono text-xl font-bold">{formatMinutes(item.minutes)}</span>
                <span className="mono text-xs" style={{ color: "var(--muted)" }}>{item.pct.toFixed(1)}%</span>
              </div>
              <div className="text-[0.75rem] mt-1 mono" style={{ color: "var(--faint)" }}>
                {item.count} interval{item.count === 1 ? "" : "s"} in {range} days
              </div>
            </div>
          ))}
        </div>
      </section>

      <div className="grid gap-4 xl:grid-cols-[1.05fr_1fr]">
        {/* Rulebook editor */}
        <section className="card p-4 sm:p-5 min-w-0">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div>
              <h2 className="font-bold">Rulebook Editor</h2>
              <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                Rules apply immediately and summaries re-reconcile. YouTube is permanently locked as Distraction; no backup or edit can unlock it.
              </p>
            </div>
            <span className="chip mono">{filteredRules.length} / {data.rules.length}</span>
          </div>
          <div className="relative mt-3">
            <input
              className="input"
              style={{ paddingLeft: "2rem" }}
              placeholder="Search domains, apps, labels…"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              aria-label="Search rulebook"
            />
            <svg
              width="15"
              height="15"
              viewBox="0 0 24 24"
              fill="none"
              className="absolute left-3 top-1/2 -translate-y-1/2"
              style={{ color: "var(--muted)" }}
              aria-hidden="true"
            >
              <circle cx="11" cy="11" r="6.5" stroke="currentColor" strokeWidth="1.8" />
              <path d="m16 16 4.5 4.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
            </svg>
          </div>
          <div className="mt-3 max-h-[430px] overflow-y-auto overflow-x-auto scroll-thin" style={{ border: "1px solid var(--line)", borderRadius: 12 }}>
            <table className="clean">
              <thead>
                <tr>
                  <th>Rule</th>
                  <th>Label</th>
                  <th>Cap / hr</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {filteredRules.map((rule) => (
                  <RuleRow key={`${rule.rule_key}:${rule.updated_utc}:${rule.label}:${rule.soft_cap_min_per_hr}`} rule={rule} onSaved={() => refresh()} />
                ))}
                {filteredRules.length === 0 && (
                  <tr>
                    <td colSpan={4} className="text-center py-6" style={{ color: "var(--muted)" }}>
                      No rule matches “{query}”.
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
          <p className="text-[0.75rem] mt-2 leading-relaxed" style={{ color: "var(--faint)" }}>
            Untagged domains are queued for the 20-second just-in-time pill and the Nightly Briefing cleanup tray. Soft caps apply per local clock hour.
          </p>
        </section>

        {/* Coach insights */}
        <section className="card p-4 sm:p-5 min-w-0">
          <div className="flex items-start justify-between gap-2">
            <div>
              <h2 className="font-bold">Coach Insights</h2>
              <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                Deterministic calculations over your own ledger. No cloud AI, no guesswork, no generic advice.
              </p>
            </div>
            <span className="chip">SQL + local math</span>
          </div>
          <div className="mt-3 space-y-2.5">
            {insights.map((insight, index) => {
              const tone = TONE_STYLES[insight.tone] ?? TONE_STYLES.neutral;
              return (
                <article
                  key={`${insight.title}-${index}`}
                  className="rounded-xl p-3.5"
                  style={{ background: tone.bg, border: `1px solid ${tone.border}` }}
                >
                  <div className="flex items-start gap-2.5">
                    <span className="dot mt-1.5" style={{ background: tone.dot }} />
                    <div className="min-w-0">
                      <h3 className="text-sm font-bold leading-snug">{insight.title}</h3>
                      <p className="text-xs mt-1 leading-relaxed" style={{ color: "var(--ink-2)" }}>
                        {insight.detail}
                      </p>
                    </div>
                  </div>
                </article>
              );
            })}
          </div>
          <div className="rounded-xl p-3 mt-3 text-[0.75rem] leading-relaxed" style={{ background: "var(--panel-2)", border: "1px solid var(--line)", color: "var(--muted)" }}>
            <strong style={{ color: "var(--ink)" }}>Data boundary:</strong> {shortSubject("FocusLedger")} runs every calculation on this device. No study data is sent to any AI service.
          </div>
        </section>
      </div>
    </div>
  );
}
