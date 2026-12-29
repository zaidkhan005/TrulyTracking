import { useMemo, useState } from "react";
import { EChart } from "../components/EChart";
import { api } from "../lib/api";
import type { DashboardData } from "../lib/types";
import {
  COLORS,
  formatClock,
  formatDateLabel,
  formatMinutes,
  percent,
  shortSubject,
} from "../lib/format";
import {
  computeRollingWeek,
  computeSoftCaps,
  computeSubjectStats,
  findRule,
  isFocusCategory,
  rangeEndMs,
  rangeStartMs,
} from "./analytics";
import { themeFor, treemapOption } from "./chartOptions";

interface SubjectsRulesProps {
  data: DashboardData;
  today: string;
  dark: boolean;
  refresh: () => Promise<void>;
}

export function SubjectsRules({ data, today, dark, refresh }: SubjectsRulesProps) {
  const [selected, setSelected] = useState<string | null>(null);
  const [resuming, setResuming] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const theme = useMemo(() => themeFor(dark), [dark]);

  const week = useMemo(() => computeRollingWeek(data, today), [data, today]);
  const bounds = useMemo(() => {
    const endMs = rangeEndMs(today, data.cutoff_hour);
    return { startMs: rangeStartMs(today, data.cutoff_hour, 7), endMs };
  }, [data.cutoff_hour, today]);
  const stats = useMemo(() => computeSubjectStats(data, bounds.startMs, bounds.endMs), [data, bounds]);
  const softCaps = useMemo(() => computeSoftCaps(data, today), [data, today]);
  const treemap = useMemo(() => treemapOption(stats, theme), [stats, theme]);

  const selectedStat = selected ? stats.find((stat) => stat.subject === selected) ?? null : null;
  const selectedSessions = useMemo(() => {
    if (!selected) return [];
    return data.intervals
      .filter(
        (interval) =>
          interval.end_utc > bounds.startMs &&
          interval.start_utc < bounds.endMs &&
          shortSubject(interval.app_or_domain) === selected,
      )
      .sort((a, b) => b.start_utc - a.start_utc)
      .slice(0, 8);
  }, [data.intervals, selected, bounds]);

  const maxDayFocus = Math.max(1, ...week.days.map((day) => day.focusMin));

  async function resume(id: string) {
    setResuming(id);
    setMessage(null);
    try {
      const result = await api.resumeCourse(id);
      const opened = window.open(result.study_url, "_blank", "noopener,noreferrer");
      if (!opened) {
        window.location.href = result.study_url;
      }
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "Could not open the Clean Player.");
    } finally {
      setResuming(null);
    }
  }

  const totalFocus = stats.reduce((sum, stat) => sum + stat.focusMin, 0);

  return (
    <div className="space-y-4">
      <div>
        <h1 className="text-2xl font-bold tracking-tight">Subjects, Rules & Course Shelf</h1>
        <p className="text-sm mt-0.5" style={{ color: "var(--muted)" }}>
          A rolling seven-day view. Planned rest days are not counted as misses, and there are no fragile streaks to protect.
        </p>
      </div>

      {/* Rolling 7-day target */}
      <section className="card p-4 sm:p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h2 className="font-bold">Rolling 7-Day Focus Target</h2>
            <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
              Target: 2 hours per active day. Days with no desk time count as planned rest, so the target adapts instead of guilting you.
            </p>
          </div>
          <div className="text-right">
            <div className="mono text-2xl font-bold" style={{ color: "var(--focus)" }}>
              {formatMinutes(week.totalFocusMin)}
            </div>
            <div className="text-[0.75rem] mono" style={{ color: "var(--muted)" }}>
              of {formatMinutes(week.targetMin)} target · {week.activeDays} active day{week.activeDays === 1 ? "" : "s"}
            </div>
          </div>
        </div>
        <div className="h-2.5 rounded-full mt-4 overflow-hidden" style={{ background: "var(--panel-3)" }}>
          <div
            className="h-full rounded-full transition-all duration-500"
            style={{ width: `${week.pct}%`, background: week.pct >= 100 ? COLORS.focus : week.pct >= 60 ? "#38BDF8" : COLORS.rest }}
          />
        </div>
        <div className="grid grid-cols-7 gap-2 mt-4">
          {week.days.map((day) => {
            const isToday = day.date === today;
            return (
              <div key={day.date} className="flex flex-col items-center gap-1.5 min-w-0">
                <div className="h-20 w-full flex items-end rounded-lg p-1" style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}>
                  {day.planned ? (
                    <div
                      className="w-full rounded-md transition-all"
                      title={`${day.date}: ${formatMinutes(day.focusMin)} focus`}
                      style={{
                        height: `${Math.max(6, (day.focusMin / maxDayFocus) * 100)}%`,
                        background: day.focusMin >= 120 ? COLORS.focus : day.focusMin > 0 ? "#0D9488" : COLORS.rest,
                        opacity: isToday ? 1 : 0.86,
                        outline: isToday ? `2px solid ${COLORS.focus}` : "none",
                        outlineOffset: 1,
                      }}
                    />
                  ) : (
                    <div className="w-full h-full flex items-center justify-center text-[0.75rem]" style={{ color: "var(--faint)" }}>
                      rest
                    </div>
                  )}
                </div>
                <span className="text-[0.75rem] font-semibold" style={{ color: isToday ? "var(--ink)" : "var(--muted)" }}>
                  {formatDateLabel(day.date).split(",")[0]}
                </span>
                <span className="mono text-[0.75rem]" style={{ color: day.focusMin > 0 ? "var(--ink-2)" : "var(--faint)" }}>
                  {day.planned ? formatMinutes(day.focusMin, true) : "—"}
                </span>
              </div>
            );
          })}
        </div>
      </section>

      <div className="grid gap-4 xl:grid-cols-[1.05fr_1fr]">
        {/* Subject / App treemap with cross-filtering */}
        <section className="card p-4 sm:p-5">
          <div className="flex items-start justify-between gap-2">
            <div>
              <h2 className="font-bold">Subject & App Treemap</h2>
              <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                True focus minutes by domain or app over the last 7 days. Click an area to cross-filter the session list.
              </p>
            </div>
            {selected && (
              <button className="btn btn-sm btn-ghost" onClick={() => setSelected(null)}>
                Clear filter
              </button>
            )}
          </div>
          {stats.some((stat) => stat.focusMin > 0.05) ? (
            <div className="h-[260px] mt-3">
              <EChart
                option={treemap}
                ariaLabel="Treemap of focus minutes by subject"
                onClick={(params) => {
                  const name = (params as { name?: string }).name;
                  if (name) setSelected((current) => (current === name ? null : name));
                }}
              />
            </div>
          ) : (
            <div className="h-[220px] flex items-center justify-center text-sm text-center px-4" style={{ color: "var(--muted)" }}>
              No focus minutes in the last 7 days yet. Your subjects will appear here as study blocks are logged.
            </div>
          )}
          <div className="mt-3 max-h-[220px] overflow-y-auto scroll-thin">
            <table className="clean">
              <thead>
                <tr>
                  <th>Subject / App</th>
                  <th className="text-right">Focus</th>
                  <th className="text-right">Leak</th>
                  <th>Rule</th>
                </tr>
              </thead>
              <tbody>
                {stats.slice(0, 12).map((stat) => {
                  const active = selected === stat.subject;
                  return (
                    <tr
                      key={stat.subject}
                      onClick={() => setSelected(active ? null : stat.subject)}
                      className="cursor-pointer"
                      style={{ background: active ? "var(--focus-soft)" : "transparent" }}
                    >
                      <td className="font-semibold max-w-[180px] truncate" title={stat.subject}>
                        {stat.subject}
                      </td>
                      <td className="mono text-right" style={{ color: "var(--focus)" }}>{formatMinutes(stat.focusMin, true)}</td>
                      <td className="mono text-right" style={{ color: stat.leakageMin > 0 ? "var(--coral)" : "var(--faint)" }}>
                        {stat.leakageMin > 0 ? formatMinutes(stat.leakageMin, true) : "—"}
                      </td>
                      <td>
                        {stat.rule ? (
                          <span className={`chip ${stat.rule.label === "Study" ? "chip-focus" : stat.rule.label === "Distraction" ? "chip-danger" : ""}`}>
                            {stat.rule.label}
                          </span>
                        ) : (
                          <span className="chip">Untagged</span>
                        )}
                      </td>
                    </tr>
                  );
                })}
                {stats.length === 0 && (
                  <tr>
                    <td colSpan={4} className="text-center" style={{ color: "var(--muted)" }}>
                      No tracked intervals in this range.
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
          <p className="text-[0.75rem] mt-2 mono" style={{ color: "var(--faint)" }}>
            {stats.length} subjects · {formatMinutes(totalFocus)} true focus in 7 days
          </p>
        </section>

        {/* Cross-filter detail + soft whitelist audit */}
        <div className="space-y-4 min-w-0">
          <section className="card p-4 sm:p-5">
            <h2 className="font-bold">
              {selectedStat ? (
                <>
                  Sessions · <span className="mono" style={{ color: "var(--focus)" }}>{selectedStat.subject}</span>
                </>
              ) : (
                "Cross-Filter Sessions"
              )}
            </h2>
            {!selectedStat ? (
              <p className="text-xs mt-1.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                Pick a treemap area or a table row to see its latest sessions, titles, categories, and rules.
              </p>
            ) : (
              <>
                <p className="text-xs mt-1 leading-relaxed" style={{ color: "var(--muted)" }}>
                  {findRule(selectedStat.subject, data.rules)?.label ?? "Untagged"} · {formatMinutes(selectedStat.focusMin)} focus ·{" "}
                  {selectedStat.sessions} interval{selectedStat.sessions === 1 ? "" : "s"} in 7 days
                </p>
                <div className="mt-3 space-y-1.5 max-h-[190px] overflow-y-auto scroll-thin pr-1">
                  {selectedSessions.map((interval) => (
                    <div
                      key={interval.interval_id}
                      className="rounded-lg px-3 py-2 flex items-center gap-3"
                      style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}
                    >
                      <span
                        className="dot"
                        style={{
                          background: isFocusCategory(interval.category)
                            ? COLORS.focus
                            : interval.category === "away_break"
                              ? COLORS.rest
                              : COLORS.coral,
                        }}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="text-xs font-semibold truncate">{interval.window_title || shortSubject(interval.app_or_domain)}</div>
                        <div className="text-[0.75rem] mono" style={{ color: "var(--muted)" }}>
                          {new Date(interval.start_utc).toLocaleDateString([], { month: "short", day: "numeric" })} ·{" "}
                          {formatClock(interval.start_utc)}–{formatClock(interval.end_utc)} · {interval.category.replaceAll("_", " ")}
                        </div>
                      </div>
                    </div>
                  ))}
                  {selectedSessions.length === 0 && (
                    <p className="text-xs" style={{ color: "var(--faint)" }}>No raw intervals found for this subject.</p>
                  )}
                </div>
              </>
            )}
          </section>

          <section className="card p-4 sm:p-5">
            <div className="flex items-start justify-between gap-2">
              <div>
                <h2 className="font-bold">Soft-Whitelist Audit</h2>
                <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
                  Utility apps stay neutral inside their per-clock-hour budget. Any overflow becomes site leakage.
                </p>
              </div>
              <span className="chip mono">{softCaps.length} budgeted</span>
            </div>
            {softCaps.length === 0 ? (
              <p className="text-xs mt-3 leading-relaxed" style={{ color: "var(--muted)" }}>
                No Utility rule has a soft cap. Set a cap per hour in the Rulebook editor (Sensor Health tab) to budget a useful-but-easy-to-overuse app.
              </p>
            ) : (
              <div className="mt-3 space-y-3">
                {softCaps.map((audit) => {
                  const displayUsed = audit.usedThisHour > 0 ? audit.usedThisHour : audit.peakHourUsed;
                  const ratio = Math.min(100, percent(displayUsed, audit.capPerHour));
                  const over = displayUsed > audit.capPerHour || audit.overflowTodayMin > 0.05;
                  return (
                    <div key={audit.rule.rule_key}>
                      <div className="flex items-center justify-between gap-2 text-xs">
                        <span className="mono font-semibold truncate">{audit.rule.rule_key}</span>
                        <span className="mono" style={{ color: over ? "var(--coral)" : "var(--muted)" }}>
                          {displayUsed.toFixed(0)} / {audit.capPerHour} min·hr
                          {audit.usedThisHour === 0 && audit.peakHourUsed > 0 ? " (peak)" : ""}
                        </span>
                      </div>
                      <div className="h-2 rounded-full mt-1.5 overflow-hidden" style={{ background: "var(--panel-3)" }}>
                        <div
                          className="h-full rounded-full transition-all"
                          style={{ width: `${ratio}%`, background: ratio >= 100 ? COLORS.coral : ratio >= 70 ? COLORS.amber : COLORS.focus }}
                        />
                      </div>
                      <div className="flex justify-between text-[0.75rem] mt-1" style={{ color: "var(--muted)" }}>
                        <span>{audit.rule.rule_key === "chatgpt.com" ? "Useful, but easy to overuse." : "Budget resets every clock hour."}</span>
                        <span className="mono" style={{ color: audit.overflowTodayMin > 0.05 ? "var(--coral)" : "var(--faint)" }}>
                          {audit.overflowTodayMin > 0.05 ? `+${audit.overflowTodayMin.toFixed(0)}m overflow today` : "within budget"}
                        </span>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      </div>

      {/* Course shelf */}
      <section className="card p-4 sm:p-5">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div>
            <h2 className="font-bold">Course Shelf</h2>
            <p className="text-xs mt-0.5 leading-relaxed" style={{ color: "var(--muted)" }}>
              Lectures rescued from YouTube live here. Resume opens the Clean Player at your saved timestamp, with no feed around it.
            </p>
          </div>
          <button className="btn btn-sm" onClick={() => void refresh()}>
            Refresh shelf
          </button>
        </div>
        {message && (
          <p className="text-xs mt-2" style={{ color: "var(--danger)" }} role="alert">
            {message}
          </p>
        )}
        {data.courses.length === 0 ? (
          <div
            className="rounded-xl mt-4 p-6 text-center"
            style={{ background: "var(--panel-2)", border: "1px dashed var(--line-strong)" }}
          >
            <p className="font-semibold text-sm">No saved lectures yet</p>
            <p className="text-xs mt-1.5 leading-relaxed max-w-md mx-auto" style={{ color: "var(--muted)" }}>
              When you open a YouTube lecture in any browser, FocusLedger shows the rescue pill: “Open in Clean Player & Save”.
              The lecture lands here with your resume position.
            </p>
          </div>
        ) : (
          <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3 mt-4">
            {data.courses.map((item) => (
              <article
                key={item.playlist_or_video_id}
                className="rounded-2xl p-4 flex flex-col justify-between gap-3"
                style={{ background: "var(--panel-2)", border: "1px solid var(--line)" }}
              >
                <div className="min-w-0">
                  <div className="flex items-center justify-between gap-2">
                    <span className="chip mono" style={{ fontSize: "0.62rem" }}>
                      {item.url.includes("videoseries") ? "Playlist" : "Video"}
                    </span>
                    {item.completed ? (
                      <span className="chip chip-focus">Completed</span>
                    ) : item.verified_watch_min > 0 ? (
                      <span className="chip">In progress</span>
                    ) : (
                      <span className="chip">Not started</span>
                    )}
                  </div>
                  <h3 className="font-semibold text-sm mt-2.5 leading-snug line-clamp-2" title={item.title}>
                    {item.title}
                  </h3>
                  <p className="mono text-[0.75rem] mt-1.5 truncate" style={{ color: "var(--faint)" }}>
                    {item.playlist_or_video_id}
                  </p>
                </div>
                <div>
                  <div className="flex items-center justify-between text-[0.75rem] mb-2" style={{ color: "var(--muted)" }}>
                    <span>
                      {item.last_position_sec > 0 ? `Resume at ${formatClock(item.last_position_sec * 1000)}` : "Start from the beginning"}
                    </span>
                    <span className="mono">{formatMinutes(item.verified_watch_min)} watched</span>
                  </div>
                  <button
                    className="btn btn-primary btn-sm w-full"
                    onClick={() => void resume(item.playlist_or_video_id)}
                    disabled={resuming !== null}
                  >
                    {resuming === item.playlist_or_video_id ? "Opening Clean Player…" : "Resume in Clean Player"}
                  </button>
                </div>
              </article>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
