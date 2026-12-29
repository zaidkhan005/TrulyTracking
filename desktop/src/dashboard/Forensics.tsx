import { useMemo, useState } from "react";
import { EChart } from "../components/EChart";
import type { DashboardData } from "../lib/types";
import { COLORS, formatMinutes } from "../lib/format";
import {
  computeAttention,
  computeBurnout,
  computeHeatmap,
  computeLeakageSankey,
  rangeEndMs,
  rangeStartMs,
} from "./analytics";
import {
  attentionHistogramOption,
  burnoutRadarOption,
  heatmapOption,
  pickupCurveOption,
  sankeyOption,
  themeFor,
} from "./chartOptions";

interface ForensicsProps {
  data: DashboardData;
  today: string;
  dark: boolean;
}

type RangeKey = "7" | "30" | "90" | "all";

function rangeButtonLabel(key: RangeKey): string {
  return key === "all" ? "All" : `${key}D`;
}

export function Forensics({ data, today, dark }: ForensicsProps) {
  const [range, setRange] = useState<RangeKey>("30");
  const theme = useMemo(() => themeFor(dark), [dark]);

  const bounds = useMemo(() => {
    const cutoff = data.cutoff_hour;
    const endMs = rangeEndMs(today, cutoff);
    if (range !== "all") {
      const days = Number(range);
      return { startMs: rangeStartMs(today, cutoff, days), endMs };
    }
    const earliest = data.intervals.reduce((min, interval) => Math.min(min, interval.start_utc), endMs - 90 * 86400000);
    return { startMs: Math.min(earliest, rangeStartMs(today, cutoff, 90)), endMs };
  }, [data, today, range]);

  const rangeDays = Math.max(1, Math.min(365, Math.ceil((bounds.endMs - bounds.startMs) / 86400000)));
  const heat = useMemo(() => computeHeatmap(data, bounds.startMs, bounds.endMs), [data, bounds]);
  const attention = useMemo(() => computeAttention(data, bounds.startMs, bounds.endMs), [data, bounds]);
  const sankey = useMemo(() => computeLeakageSankey(data, bounds.startMs, bounds.endMs), [data, bounds]);
  const burnout = useMemo(() => computeBurnout(data, today), [data, today]);

  const heatOption = useMemo(() => heatmapOption(heat, theme), [heat, theme]);
  const histOption = useMemo(() => attentionHistogramOption(attention, theme), [attention, theme]);
  const pickupOption = useMemo(() => pickupCurveOption(attention, theme), [attention, theme]);
  const sankeyChart = useMemo(() => sankeyOption(sankey, theme), [sankey, theme]);
  const radarChart = useMemo(() => burnoutRadarOption(burnout, theme), [burnout, theme]);

  const topTrigger = [...sankey.links].sort((a, b) => b.value - a.value)[0];

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h1 className="text-2xl font-bold tracking-tight">Behavioral Forensics</h1>
          <p className="text-sm mt-0.5" style={{ color: "var(--muted)" }}>
            Patterns, not willpower. Every number below is computed from your own intervals.
          </p>
        </div>
        <div className="flex rounded-xl p-1" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }} role="tablist" aria-label="Analysis range">
          {(["7", "30", "90", "all"] as RangeKey[]).map((key) => (
            <button
              key={key}
              role="tab"
              aria-selected={range === key}
              className="px-3 py-1.5 rounded-lg text-xs font-bold transition-colors"
              style={{
                background: range === key ? "var(--panel)" : "transparent",
                color: range === key ? "var(--ink)" : "var(--muted)",
                boxShadow: range === key ? "0 1px 4px rgba(0,0,0,.15)" : "none",
              }}
              onClick={() => setRange(key)}
            >
              {rangeButtonLabel(key)}
            </button>
          ))}
        </div>
      </div>

      <section className="card p-4 sm:p-5">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div>
            <h2 className="font-bold">Biological Focus Density · 7 × 24</h2>
            <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
              When your brain actually focuses, by weekday and local hour. Empty cells mean no desk time was tracked, not zero focus.
            </p>
          </div>
          <span className="chip mono">{rangeDays} days</span>
        </div>
        <div className="h-[300px] sm:h-[340px] mt-3">
          <EChart option={heatOption} ariaLabel="Seven by twenty-four focus density heatmap" />
        </div>
      </section>

      <div className="grid gap-4 xl:grid-cols-2">
        <section className="card p-4 sm:p-5">
          <div className="flex items-start justify-between gap-2">
            <div>
              <h2 className="font-bold">Attention Span & Pickup Decay</h2>
              <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                Session lengths and the first phone pickup after a study block starts. Glances alone never deduct; phone leakage does.
              </p>
            </div>
            <span className="chip chip-coral mono">
              median {attention.medianPickupMin === null ? "—" : `${attention.medianPickupMin.toFixed(0)}m`}
            </span>
          </div>
          <div className="grid gap-3 sm:grid-cols-2 mt-3">
            <div>
              <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase mb-1" style={{ color: "var(--muted)" }}>
                Session length histogram
              </p>
              <div className="h-[190px]">
                <EChart option={histOption} ariaLabel="Study session length histogram" />
              </div>
            </div>
            <div>
              <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase mb-1" style={{ color: "var(--muted)" }}>
                Pickup-free survival curve
              </p>
              <div className="h-[190px]">
                <EChart option={pickupOption} ariaLabel="Percentage of sessions without a phone pickup over time" />
              </div>
            </div>
          </div>
          <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs mt-3" style={{ color: "var(--muted)" }}>
            <span>
              <strong className="mono" style={{ color: "var(--ink)" }}>{attention.sessionCount}</strong> study sessions
            </span>
            <span>
              First pickup measured up to 60 minutes after a session ends, so a short break does not hide a habit.
            </span>
          </div>
        </section>

        <section className="card p-4 sm:p-5">
          <div className="flex items-start justify-between gap-2">
            <div>
              <h2 className="font-bold">Leakage Sankey · Trigger Map</h2>
              <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                The study activity immediately before each distraction (within 20 minutes) flowing to what pulled you away.
              </p>
            </div>
            <span className="chip mono">{sankey.totalLeaks} leaks</span>
          </div>
          {sankey.links.length === 0 ? (
            <div className="h-[250px] flex items-center justify-center text-center px-4">
              <div>
                <p className="font-semibold text-sm">No leakage episodes in this range.</p>
                <p className="text-xs mt-1.5 leading-relaxed max-w-xs mx-auto" style={{ color: "var(--muted)" }}>
                  When distraction or phone leakage appears, this map shows which study activity most often came right before it.
                </p>
              </div>
            </div>
          ) : (
            <div className="h-[250px] mt-2">
              <EChart option={sankeyChart} ariaLabel="Leakage trigger Sankey diagram" />
            </div>
          )}
          {topTrigger && (
            <p className="text-xs mt-2 leading-relaxed" style={{ color: "var(--muted)" }}>
              Strongest trigger: <strong style={{ color: "var(--ink)" }}>{topTrigger.source}</strong> →{" "}
              <strong style={{ color: "var(--coral)" }}>{topTrigger.target}</strong> ({topTrigger.value} episode{topTrigger.value === 1 ? "" : "s"})
            </p>
          )}
        </section>
      </div>

      <div className="grid gap-4 xl:grid-cols-[1fr_1.1fr]">
        <section className="card p-4 sm:p-5">
          <h2 className="font-bold">Burnout Radar · 30-Day Windows</h2>
          <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
            Compares the last 30 days with the 30 before that. High desk load with falling density and low energy is the early warning.
          </p>
          <div className="h-[310px] mt-1">
            <EChart option={radarChart} ariaLabel="Burnout radar comparing last 30 days with previous 30 days" />
          </div>
          <p className="text-[0.75rem] leading-relaxed" style={{ color: "var(--faint)" }}>
            Last 30 days: {burnout.currentLabel}. Previous: {burnout.previousLabel}.
          </p>
        </section>

        <section className="card p-4 sm:p-5">
          <h2 className="font-bold">Load vs. Recovery</h2>
          <p className="text-xs mt-0.5" style={{ color: "var(--muted)" }}>
            Averages per active desk day in the last 30 days.
          </p>
          <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5 mt-4">
            {[
              { label: "Avg desk time", value: formatMinutes(burnout.currentAvgDeskMin), color: COLORS.rest },
              { label: "Avg focus density", value: `${burnout.currentAvgDensity.toFixed(1)}%`, color: COLORS.focus },
              { label: "Avg away breaks", value: formatMinutes(burnout.currentAwayMin), color: "#38BDF8" },
              ...burnout.energyCounts.map((item) => ({
                label: item.tag,
                value: String(item.count),
                color:
                  item.tag === "High Energy"
                    ? COLORS.focus
                    : item.tag === "Tired"
                      ? COLORS.amber
                      : item.tag === "Burned Out"
                        ? COLORS.danger
                        : item.tag === "Steady"
                          ? "#38BDF8"
                          : COLORS.muted,
              })),
            ].map((item) => (
              <div key={item.label} className="rounded-xl p-3" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
                <div className="flex items-center gap-1.5 text-[0.75rem]" style={{ color: "var(--muted)" }}>
                  <span className="dot" style={{ background: item.color, width: 6, height: 6 }} />
                  {item.label}
                </div>
                <div className="mono text-xl font-bold mt-1">{item.value}</div>
              </div>
            ))}
          </div>
          <div className="rounded-xl p-3.5 mt-4 text-xs leading-relaxed" style={{ background: "var(--panel-2)", border: "1px solid var(--line)", color: "var(--muted)" }}>
            <strong style={{ color: "var(--ink)" }}>How to read this:</strong> the radar is descriptive, not diagnostic.
            If desk load climbs while density and energy fall, the honest response is an earlier break or a lighter planned day — not more grind.
          </div>
        </section>
      </div>
    </div>
  );
}
