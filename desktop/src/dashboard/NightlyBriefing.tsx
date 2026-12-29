import { useEffect, useMemo, useState } from "react";
import { EChart } from "../components/EChart";
import { api } from "../lib/api";
import type { DashboardData, EnergyTag, RuleLabel } from "../lib/types";
import {
  CATEGORY_COLOR,
  CATEGORY_LABEL,
  COLORS,
  addDays,
  formatClock,
  formatDateLabel,
  formatMinutes,
  localHour,
  shortSubject,
} from "../lib/format";
import {
  blocksAtMinute,
  buildTapeData,
  summaryFor,
  summaryWindow,
  tapeTimeToMs,
  untaggedSubjects,
} from "./analytics";
import {
  densityGaugeOption,
  sparklineOption,
  themeFor,
  truthTapeOption,
  waterfallOption,
} from "./chartOptions";

interface NightlyBriefingProps {
  data: DashboardData;
  today: string;
  dark: boolean;
  refresh: () => Promise<void>;
}

const ENERGY_TAGS: EnergyTag[] = ["High Energy", "Steady", "Tired", "Burned Out"];
const ENERGY_TONE: Record<EnergyTag, string> = {
  "High Energy": "chip-focus",
  Steady: "",
  Tired: "chip-amber",
  "Burned Out": "chip-danger",
};

function VitalCard({
  label,
  children,
  accent = "var(--focus)",
}: {
  label: string;
  children: React.ReactNode;
  accent?: string;
}) {
  return (
    <div className="card p-4 sm:p-5 relative overflow-hidden min-h-[142px]">
      <div className="absolute left-0 top-0 bottom-0 w-[3px]" style={{ background: accent, opacity: 0.85 }} />
      <p className="text-[0.75rem] font-bold tracking-[0.14em] uppercase" style={{ color: "var(--muted)" }}>
        {label}
      </p>
      {children}
    </div>
  );
}

export function NightlyBriefing({ data, today, dark, refresh }: NightlyBriefingProps) {
  const [selectedDate, setSelectedDate] = useState(today);
  const [hover, setHover] = useState<{ minute: number; x: number } | null>(null);
  const [peeked, setPeeked] = useState(false);
  const [energyBusy, setEnergyBusy] = useState(false);
  const [busySubject, setBusySubject] = useState<string | null>(null);
  const [amnestyOpen, setAmnestyOpen] = useState(false);
  const [amnestyMin, setAmnestyMin] = useState("20");
  const [amnestyReason, setAmnestyReason] = useState("");
  const [amnestyBusy, setAmnestyBusy] = useState(false);
  const [trayError, setTrayError] = useState<string | null>(null);

  useEffect(() => {
    if (selectedDate > today) setSelectedDate(today);
  }, [today, selectedDate]);

  useEffect(() => {
    setPeeked(false);
    setHover(null);
  }, [selectedDate]);

  const theme = useMemo(() => themeFor(dark), [dark]);
  const summary = useMemo(() => summaryFor(data, selectedDate), [data, selectedDate]);
  const week = useMemo(() => summaryWindow(data, selectedDate, 7), [data, selectedDate]);
  const tape = useMemo(() => buildTapeData(data, selectedDate, CATEGORY_COLOR), [data, selectedDate]);
  const untagged = useMemo(() => untaggedSubjects(data, selectedDate), [data, selectedDate]);

  const sparkOption = useMemo(
    () => sparklineOption(week.map((row) => row.true_net_focus_min), COLORS.focus),
    [week],
  );
  const gaugeOption = useMemo(() => densityGaugeOption(summary.focus_density_pct, theme), [summary.focus_density_pct, theme]);
  const waterfall = useMemo(() => waterfallOption(summary, theme), [summary, theme]);
  const tapeOption = useMemo(() => truthTapeOption(tape, theme), [tape, theme]);

  const locked =
    data.settings.daytime_lock === "true" && selectedDate === data.today && !peeked;
  const leakage = summary.phone_leakage_min + summary.site_leakage_min;
  const hoverMinutes = hover ? (hover.x >= 0 ? hover.minute : null) : null;
  const hoveredBlocks = hoverMinutes === null ? [] : blocksAtMinute(tape, hoverMinutes);
  const hoveredMs = hoverMinutes === null ? 0 : tapeTimeToMs(tape, hoverMinutes);

  async function chooseEnergy(tag: EnergyTag) {
    setEnergyBusy(true);
    setTrayError(null);
    try {
      const next = summary.energy_tag === tag ? null : tag;
      await api.energy(selectedDate, next);
      await refresh();
    } catch (error) {
      setTrayError(error instanceof Error ? error.message : "Could not save the energy tag.");
    } finally {
      setEnergyBusy(false);
    }
  }

  async function classify(subject: string, label: RuleLabel) {
    setBusySubject(`${subject}:${label}`);
    setTrayError(null);
    try {
      const type = subject.includes(".") && !subject.includes(" ") ? "domain" : "app";
      await api.classify(subject, type, label, 0);
      await refresh();
    } catch (error) {
      setTrayError(error instanceof Error ? error.message : "Could not save this rule.");
    } finally {
      setBusySubject(null);
    }
  }

  async function submitAmnesty() {
    const minutes = Number(amnestyMin);
    if (!Number.isFinite(minutes) || minutes <= 0 || minutes > 1440) {
      setTrayError("Enter an amnesty between 1 and 1440 minutes.");
      return;
    }
    if (!amnestyReason.trim()) {
      setTrayError("Add a short reason so future-you remembers why.");
      return;
    }
    setAmnestyBusy(true);
    setTrayError(null);
    try {
      await api.amnesty(selectedDate, minutes, amnestyReason.trim());
      setAmnestyOpen(false);
      setAmnestyReason("");
      await refresh();
    } catch (error) {
      setTrayError(error instanceof Error ? error.message : "Could not record amnesty.");
    } finally {
      setAmnestyBusy(false);
    }
  }

  return (
    <div className="space-y-4">
      {/* Date navigation */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-2xl font-bold tracking-tight">Nightly Briefing</h1>
          <p className="text-sm mt-0.5" style={{ color: "var(--muted)" }}>
            Your logical study day runs 4:00 AM to 3:59 AM. Nothing here judges you; it only tells the truth.
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button className="btn btn-sm" onClick={() => setSelectedDate((date) => addDays(date, -1))} aria-label="Previous day">
            ←
          </button>
          <input
            type="date"
            className="input mono"
            style={{ width: 150, padding: "0.4rem 0.6rem" }}
            value={selectedDate}
            max={today}
            onChange={(event) => event.target.value && setSelectedDate(event.target.value)}
            aria-label="Study date"
          />
          <button
            className="btn btn-sm"
            onClick={() => setSelectedDate((date) => addDays(date, 1))}
            disabled={selectedDate >= today}
            aria-label="Next day"
          >
            →
          </button>
          {selectedDate !== today && (
            <button className="btn btn-sm btn-primary" onClick={() => setSelectedDate(today)}>
              Today
            </button>
          )}
        </div>
      </div>

      <div className="relative">
        <div className="space-y-4" style={locked ? { filter: "blur(14px)", pointerEvents: "none", userSelect: "none" } : undefined} aria-hidden={locked}>
          {/* 4 vital signs */}
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
            <VitalCard label="True Net Focus" accent={COLORS.focus}>
              <div className="flex items-end justify-between gap-2 mt-2">
                <div>
                  <div className="mono text-3xl sm:text-[2rem] font-bold leading-none" style={{ color: "var(--focus)" }}>
                    {formatMinutes(summary.true_net_focus_min)}
                  </div>
                  <p className="text-[0.75rem] mt-2" style={{ color: "var(--muted)" }}>
                    {formatDateLabel(selectedDate)} · 7-day trend
                  </p>
                </div>
                <div className="w-24 h-11 flex-none">
                  <EChart option={sparkOption} ariaLabel="Seven day true net focus trend" />
                </div>
              </div>
              <div className="mt-3 flex items-center gap-2 text-[0.75rem]" style={{ color: "var(--muted)" }}>
                <span className="chip chip-focus">4-color truth</span>
                <span className="mono">7D avg {formatMinutes(week.reduce((s, r) => s + r.true_net_focus_min, 0) / 7)}</span>
              </div>
            </VitalCard>

            <VitalCard label="Focus Density" accent="#38BDF8">
              <div className="flex items-center justify-between gap-2 mt-1">
                <div>
                  <div className="mono text-3xl font-bold leading-none">
                    {summary.focus_density_pct.toFixed(1)}%
                  </div>
                  <p className="text-[0.75rem] mt-2 leading-relaxed" style={{ color: "var(--muted)" }}>
                    True focus ÷ gross desk time
                  </p>
                  <p className="mono text-[0.75rem] mt-1" style={{ color: "var(--faint)" }}>
                    {formatMinutes(summary.true_net_focus_min)} / {formatMinutes(summary.gross_desk_min)}
                  </p>
                </div>
                <div className="w-28 h-24 flex-none -my-2">
                  <EChart option={gaugeOption} ariaLabel={`Focus density ${summary.focus_density_pct.toFixed(1)} percent`} />
                </div>
              </div>
            </VitalCard>

            <VitalCard label="Longest Unbroken Flow" accent="#34D399">
              <div className="mono text-3xl font-bold leading-none mt-2">
                {formatMinutes(summary.longest_flow_min)}
              </div>
              <p className="text-[0.75rem] mt-2 leading-relaxed" style={{ color: "var(--muted)" }}>
                Uninterrupted study without a break, phone leak, or split attention.
              </p>
              <div className="flex gap-1.5 mt-3">
                {week.map((row) => {
                  const max = Math.max(1, ...week.map((r) => r.longest_flow_min));
                  return (
                    <div
                      key={row.study_date}
                      className="flex-1 rounded-sm"
                      title={`${row.study_date}: ${formatMinutes(row.longest_flow_min)}`}
                      style={{
                        height: 8 + (row.longest_flow_min / max) * 20,
                        background: row.study_date === selectedDate ? COLORS.focus : "var(--line-strong)",
                        opacity: row.study_date === selectedDate ? 1 : 0.8,
                      }}
                    />
                  );
                })}
              </div>
            </VitalCard>

            <VitalCard label="Leakage & Phone Glances" accent={COLORS.coral}>
              <div className="flex items-end gap-2 mt-2">
                <span className="mono text-3xl font-bold leading-none" style={{ color: leakage > 0 ? "var(--coral)" : "var(--ink)" }}>
                  {formatMinutes(leakage)}
                </span>
                <span className="text-[0.75rem] mb-1" style={{ color: "var(--muted)" }}>
                  lost to leakage
                </span>
              </div>
              <div className="grid grid-cols-2 gap-2 mt-3 text-[0.75rem]">
                <div className="rounded-lg px-2.5 py-2" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
                  <div className="mono font-bold text-base">{Math.round(summary.phone_leakage_min)}m</div>
                  <div style={{ color: "var(--muted)" }}>phone leakage</div>
                </div>
                <div className="rounded-lg px-2.5 py-2" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
                  <div className="mono font-bold text-base">{Math.round(summary.site_leakage_min)}m</div>
                  <div style={{ color: "var(--muted)" }}>site leakage</div>
                </div>
              </div>
              <div className="flex items-center justify-between mt-2 text-[0.75rem]" style={{ color: "var(--muted)" }}>
                <span>Zero-deduction glances</span>
                <span className="mono font-bold" style={{ color: "var(--ink)" }}>
                  {summary.phone_glances} pickups
                </span>
              </div>
            </VitalCard>
          </div>

          {/* Truth Tape */}
          <section className="card p-4 sm:p-5">
            <div className="flex flex-wrap items-start justify-between gap-2 mb-2">
              <div>
                <h2 className="font-bold">Truth Tape</h2>
                <p className="text-xs mt-0.5" style={{ color: "var(--muted)" }}>
                  24-hour dual-track timeline (4 AM → 3:59 AM). Zoom with the slider or scroll wheel. Hover to scrub.
                </p>
              </div>
              <div className="flex flex-wrap gap-1.5">
                {tape.categories.length === 0 ? (
                  <span className="chip">No intervals</span>
                ) : (
                  tape.categories.map((category) => (
                    <span key={category.name} className="chip" style={{ borderColor: `${category.color}55` }}>
                      <span className="dot" style={{ background: category.color, width: 7, height: 7 }} />
                      {CATEGORY_LABEL[category.name]}
                    </span>
                  ))
                )}
              </div>
            </div>

            <div className="relative flex gap-3">
              {/* Fixed track labels keep the two rows readable at any width. */}
              <div className="hidden sm:flex flex-col justify-center gap-12 w-[104px] flex-none pt-3 pb-14 pointer-events-none">
                <div>
                  <div className="text-xs font-bold">Desktop</div>
                  <div className="text-[0.75rem]" style={{ color: "var(--muted)" }}>Camera + window sensor</div>
                </div>
                <div>
                  <div className="text-xs font-bold">Phone</div>
                  <div className="text-[0.75rem]" style={{ color: "var(--muted)" }}>UsageStats mirror</div>
                </div>
              </div>
              <div className="relative flex-1 min-w-0 h-[270px]">
                <EChart
                  option={tapeOption}
                  ariaLabel="Truth Tape: desktop and phone intervals across the logical day"
                  onZrMove={(offsetX, offsetY, chart) => {
                    if (offsetX < 0 || offsetY < 0) {
                      setHover(null);
                      return;
                    }
                    try {
                      const converted = chart.convertFromPixel({ xAxisIndex: 0 }, [offsetX, offsetY]);
                      const minute = Array.isArray(converted) ? Number(converted[0]) : Number(converted);
                      const x = (converted as unknown as number[] | number) && chart.convertToPixel({ xAxisIndex: 0 }, [minute, 0]);
                      const px = Array.isArray(x) ? Number(x[0]) : Number(x);
                      const plotLeft = Number.isFinite(px) ? px : offsetX;
                      const dayEndPx = Number(chart.convertToPixel({ xAxisIndex: 0 }, [(tape.dayEndMs - tape.dayStartMs) / 60000, 0]) as unknown as number[] | number);
                      const rightEdge = Array.isArray(dayEndPx) ? Number(dayEndPx[0]) : Number(dayEndPx);
                      const leftEdgeRaw = chart.convertToPixel({ xAxisIndex: 0 }, [0, 0]) as unknown as number[] | number;
                      const leftEdge = Array.isArray(leftEdgeRaw) ? Number(leftEdgeRaw[0]) : Number(leftEdgeRaw);
                      if (plotLeft < leftEdge - 2 || plotLeft > rightEdge + 2) {
                        setHover(null);
                        return;
                      }
                      setHover({ minute: Math.max(0, Math.min(minute, (tape.dayEndMs - tape.dayStartMs) / 60000)), x: plotLeft });
                    } catch {
                      setHover(null);
                    }
                  }}
                />
                {hover && (
                  <div className="truth-hover-line" style={{ left: hover.x, top: 20, bottom: 58 }} />
                )}
              </div>
            </div>

            {/* Video-scrubber readout */}
            <div
              className="mt-2 rounded-xl px-3.5 py-2.5 min-h-[54px] flex flex-wrap items-center gap-x-4 gap-y-1.5"
              style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}
              aria-live="polite"
            >
              {hoverMinutes === null ? (
                <p className="text-xs" style={{ color: "var(--muted)" }}>
                  Scrub across the tape to inspect the exact app, title, camera state, and phone app at any minute.
                </p>
              ) : (
                <>
                  <span className="mono text-sm font-bold">{formatClock(hoveredMs)}</span>
                  {hoveredBlocks.length === 0 ? (
                    <span className="text-xs" style={{ color: "var(--muted)" }}>
                      No tracked activity at this minute.
                    </span>
                  ) : (
                    hoveredBlocks.map((block) => (
                      <span key={`${block.interval.interval_id}-${block.track}`} className="flex items-center gap-2 min-w-0">
                        <span className="dot" style={{ background: block.color }} />
                        <span className="text-xs font-semibold">{CATEGORY_LABEL[block.interval.category]}</span>
                        <span className="mono text-xs" style={{ color: "var(--muted)" }}>
                          {shortSubject(block.interval.app_or_domain)}
                        </span>
                        {block.interval.window_title && (
                          <span className="text-xs truncate max-w-[260px]" style={{ color: "var(--faint)" }}>
                            “{block.interval.window_title}”
                          </span>
                        )}
                        <span className="chip" style={{ fontSize: "0.62rem" }}>
                          {block.track === 0 ? "Desktop" : "Phone"}
                        </span>
                      </span>
                    ))
                  )}
                </>
              )}
            </div>
          </section>

          <div className="grid gap-4 xl:grid-cols-[1.15fr_1fr]">
            {/* Focus Waterfall */}
            <section className="card p-4 sm:p-5">
              <div className="flex items-start justify-between gap-2">
                <div>
                  <h2 className="font-bold">Focus Waterfall</h2>
                  <p className="text-xs mt-0.5" style={{ color: "var(--muted)" }}>
                    Gross → −Breaks → −Leakage → True Net Focus. No raw durations are ever summed twice.
                  </p>
                </div>
                <span className="chip mono">{summary.focus_density_pct.toFixed(1)}% dense</span>
              </div>
              <div className="h-[230px] mt-2">
                <EChart option={waterfall} ariaLabel="Focus waterfall from gross desk time to true net focus" />
              </div>
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 mt-1">
                {[
                  { label: "Away breaks", value: summary.away_breaks_min, color: COLORS.rest },
                  { label: "Phone leak", value: summary.phone_leakage_min, color: COLORS.coral },
                  { label: "Site leak", value: summary.site_leakage_min, color: COLORS.danger },
                  { label: "Sensor offline", value: summary.sensor_offline_min, color: COLORS.offline },
                ].map((item) => (
                  <div key={item.label} className="rounded-lg px-2.5 py-2" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
                    <div className="flex items-center gap-1.5 text-[0.75rem]" style={{ color: "var(--muted)" }}>
                      <span className="dot" style={{ background: item.color, width: 6, height: 6 }} />
                      {item.label}
                    </div>
                    <div className="mono text-sm font-bold mt-0.5">{formatMinutes(item.value)}</div>
                  </div>
                ))}
              </div>
            </section>

            {/* 5-second wrap-up tray */}
            <section className="card p-4 sm:p-5">
              <div className="flex items-start justify-between gap-2">
                <div>
                  <h2 className="font-bold">5-Second Wrap-Up</h2>
                  <p className="text-xs mt-0.5" style={{ color: "var(--muted)" }}>
                    Close the day honestly. One tap each. No essays.
                  </p>
                </div>
                <span className="chip mono">{formatDateLabel(selectedDate)}</span>
              </div>

              <div className="mt-4">
                <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase" style={{ color: "var(--muted)" }}>
                  1 · Untagged cleanup tray
                </p>
                {untagged.length === 0 ? (
                  <p className="text-xs mt-2" style={{ color: "var(--faint)" }}>
                    Every domain and app from the last 7 days has a rule. Nothing queued.
                  </p>
                ) : (
                  <div className="space-y-2 mt-2 max-h-[188px] overflow-y-auto scroll-thin pr-1">
                    {untagged.slice(0, 8).map((subject) => (
                      <div
                        key={subject}
                        className="rounded-xl p-2.5 flex flex-col sm:flex-row sm:items-center gap-2 justify-between"
                        style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}
                      >
                        <span className="mono text-xs font-semibold truncate" title={subject}>
                          {subject}
                        </span>
                        <div className="flex gap-1 flex-wrap">
                          {(["Study", "Utility", "Distraction", "Ignore"] as RuleLabel[]).map((label) => (
                            <button
                              key={label}
                              className={`btn btn-sm ${label === "Study" ? "btn-primary" : ""}`}
                              style={{ padding: "0.24rem 0.5rem", fontSize: "0.68rem" }}
                              disabled={busySubject !== null}
                              onClick={() => void classify(subject, label)}
                            >
                              {busySubject === `${subject}:${label}` ? "…" : label}
                            </button>
                          ))}
                        </div>
                      </div>
                    ))}
                    {untagged.length > 8 && (
                      <p className="text-[0.75rem]" style={{ color: "var(--faint)" }}>
                        + {untagged.length - 8} more in the Rulebook tab.
                      </p>
                    )}
                  </div>
                )}
              </div>

              <div className="mt-4">
                <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase" style={{ color: "var(--muted)" }}>
                  2 · Energy tag
                </p>
                <div className="flex flex-wrap gap-2 mt-2">
                  {ENERGY_TAGS.map((tag) => {
                    const active = summary.energy_tag === tag;
                    return (
                      <button
                        key={tag}
                        className={`btn btn-sm ${active ? "btn-primary" : ""}`}
                        onClick={() => void chooseEnergy(tag)}
                        disabled={energyBusy}
                        aria-pressed={active}
                      >
                        {tag}
                      </button>
                    );
                  })}
                </div>
                {summary.energy_tag && (
                  <p className="text-[0.75rem] mt-2" style={{ color: "var(--muted)" }}>
                    Saved as <span className={`chip ${ENERGY_TONE[summary.energy_tag]}`}>{summary.energy_tag}</span>. Click again to clear.
                  </p>
                )}
              </div>

              <div className="mt-4 pt-4" style={{ borderTop: "1px solid var(--line)" }}>
                <div className="flex items-center justify-between gap-2">
                  <div>
                    <p className="text-[0.75rem] font-bold tracking-[0.12em] uppercase" style={{ color: "var(--muted)" }}>
                      3 · Amnesty
                    </p>
                    <p className="text-[0.75rem] mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
                      Once per rolling 7 days, forgive real-life disruption honestly. Flow is never faked.
                    </p>
                  </div>
                  <button
                    className="btn btn-sm flex-none"
                    onClick={() => setAmnestyOpen((open) => !open)}
                    disabled={data.amnesty_recent}
                    title={data.amnesty_recent ? "Already used in the last 7 days" : undefined}
                  >
                    {data.amnesty_recent ? "Used this week" : "Use Amnesty"}
                  </button>
                </div>
                {amnestyOpen && !data.amnesty_recent && (
                  <div className="mt-3 rounded-xl p-3 fade-up" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
                    <div className="grid grid-cols-[100px_1fr] gap-2">
                      <input
                        className="input mono"
                        type="number"
                        min={1}
                        max={1440}
                        value={amnestyMin}
                        onChange={(event) => setAmnestyMin(event.target.value)}
                        aria-label="Amnesty minutes"
                      />
                      <input
                        className="input"
                        placeholder="Why was the day disrupted?"
                        value={amnestyReason}
                        onChange={(event) => setAmnestyReason(event.target.value)}
                        maxLength={140}
                        aria-label="Amnesty reason"
                      />
                    </div>
                    <div className="flex justify-end gap-2 mt-2">
                      <button className="btn btn-sm btn-ghost" onClick={() => setAmnestyOpen(false)}>
                        Cancel
                      </button>
                      <button className="btn btn-sm btn-primary" onClick={() => void submitAmnesty()} disabled={amnestyBusy}>
                        {amnestyBusy ? "Recording…" : "Apply Amnesty"}
                      </button>
                    </div>
                  </div>
                )}
              </div>

              {trayError && (
                <p className="text-xs mt-3" style={{ color: "var(--danger)" }} role="alert">
                  {trayError}
                </p>
              )}
            </section>
          </div>
        </div>

        {locked && (
          <div className="absolute inset-0 z-20 flex items-start justify-center pt-8 sm:pt-16 px-4">
            <div className="card p-7 max-w-md w-full text-center fade-up" style={{ boxShadow: "var(--shadow)", background: "var(--panel)" }}>
              <div
                className="w-12 h-12 mx-auto rounded-2xl flex items-center justify-center"
                style={{ background: "var(--amber-soft)", color: "var(--amber)" }}
              >
                <svg width="24" height="24" viewBox="0 0 24 24" fill="none" aria-hidden="true">
                  <path d="M7 11V8a5 5 0 0 1 10 0v3" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
                  <rect x="5" y="10.5" width="14" height="10" rx="2.5" stroke="currentColor" strokeWidth="1.8" />
                </svg>
              </div>
              <h2 className="text-xl font-bold mt-4">Daytime Lock is on</h2>
              <p className="text-sm mt-2 leading-relaxed" style={{ color: "var(--muted)" }}>
                Today's analytics stay blurred until the day ends. Live tracking still works quietly in the tray.
                You can peek if you need to, but the ledger will remember.
              </p>
              <button className="btn btn-primary mt-5" onClick={() => setPeeked(true)}>
                Peek Anyway
              </button>
              <p className="text-[0.75rem] mt-3" style={{ color: "var(--faint)" }}>
                Peek resets when you switch days or reload.
              </p>
            </div>
          </div>
        )}
      </div>

      {summary.gross_desk_min === 0 && summary.phone_glances === 0 && !locked && (
        <div className="card-soft p-4 text-sm flex flex-wrap items-center gap-2" style={{ color: "var(--muted)" }}>
          <span className="dot" style={{ background: "var(--line-strong)" }} />
          No tracked desk time on {formatDateLabel(selectedDate)}. A day off is data too — it is not a broken streak.
        </div>
      )}
    </div>
  );
}
