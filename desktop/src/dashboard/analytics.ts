import type {
  Category,
  DailySummary,
  DashboardData,
  RawInterval,
  SiteRule,
  Source,
} from "../lib/types";
import {
  addDays,
  clamp,
  durationMin,
  logicalDayBounds,
  localHour,
  percent,
  shortSubject,
  weekdayIndex,
} from "../lib/format";

export const ANCHOR_SOURCES: Source[] = ["live_desktop", "live_camera", "amnesty"];

export function isAnchored(interval: RawInterval): boolean {
  return ANCHOR_SOURCES.includes(interval.source);
}

export function isPhoneSide(interval: RawInterval): boolean {
  return interval.source === "live_phone" || interval.source === "usagestats_backfill";
}

export function isFocusCategory(category: Category): boolean {
  return category === "study" || category === "desk_paper";
}

export function normalizeDomain(subject: string): string {
  let value = subject.trim().toLowerCase();
  const scheme = value.indexOf("://");
  if (scheme >= 0) value = value.slice(scheme + 3);
  const cut = value.search(/[/?#]/);
  if (cut >= 0) value = value.slice(0, cut);
  const at = value.lastIndexOf("@");
  if (at >= 0) value = value.slice(at + 1);
  value = value.replace(/^www\./, "").replace(/\.+$/, "");
  return value;
}

/** Mirrors the Rust rulebook: exact match first, then longest parent domain. */
export function findRule(subject: string, rules: SiteRule[]): SiteRule | null {
  const host = normalizeDomain(subject);
  if (!host) return null;
  const exact = rules.find((rule) => rule.rule_key === host);
  if (exact) return exact;
  let best: SiteRule | null = null;
  for (const rule of rules) {
    if (rule.rule_type !== "domain" || !rule.rule_key.includes(".")) continue;
    if (host.endsWith(`.${rule.rule_key}`)) {
      if (!best || rule.rule_key.length > best.rule_key.length) best = rule;
    }
  }
  return best;
}

export function intervalOverlap(interval: RawInterval, startMs: number, endMs: number): number {
  return Math.max(0, Math.min(interval.end_utc, endMs) - Math.max(interval.start_utc, startMs));
}

export function summaryFor(data: DashboardData, date: string): DailySummary {
  return (
    data.summaries.find((summary) => summary.study_date === date) ?? {
      study_date: date,
      gross_desk_min: 0,
      away_breaks_min: 0,
      phone_leakage_min: 0,
      site_leakage_min: 0,
      sensor_offline_min: 0,
      true_net_focus_min: 0,
      focus_density_pct: 0,
      longest_flow_min: 0,
      phone_glances: 0,
      energy_tag: null,
      reconciled_utc: 0,
    }
  );
}

export function summaryWindow(data: DashboardData, endDate: string, days: number): DailySummary[] {
  const result: DailySummary[] = [];
  for (let i = days - 1; i >= 0; i -= 1) {
    result.push(summaryFor(data, addDays(endDate, -i)));
  }
  return result;
}

export function rangeStartMs(endDate: string, cutoff: number, days: number): number {
  return logicalDayBounds(addDays(endDate, -(days - 1)), cutoff)[0];
}

export function rangeEndMs(endDate: string, cutoff: number): number {
  return logicalDayBounds(endDate, cutoff)[1];
}

export function intervalsInRange(data: DashboardData, startMs: number, endMs: number): RawInterval[] {
  return data.intervals.filter((interval) => interval.end_utc > startMs && interval.start_utc < endMs);
}

// ----------------------------------------------------------------------
// Truth Tape
// ----------------------------------------------------------------------

export interface TapeBlock {
  interval: RawInterval;
  track: 0 | 1;
  startMin: number;
  endMin: number;
  color: string;
}

export interface TapeData {
  blocks: TapeBlock[];
  dayStartMs: number;
  dayEndMs: number;
  categories: { name: Category; color: string }[];
}

export function buildTapeData(
  data: DashboardData,
  date: string,
  categoryColor: Record<Category, string>,
): TapeData {
  const [dayStartMs, dayEndMs] = logicalDayBounds(date, data.cutoff_hour);
  const dayMinutes = (dayEndMs - dayStartMs) / 60000;
  const blocks: TapeBlock[] = [];
  for (const interval of intervalsInRange(data, dayStartMs, dayEndMs)) {
    const startMs = Math.max(interval.start_utc, dayStartMs);
    const endMs = Math.min(interval.end_utc, dayEndMs);
    if (endMs <= startMs) continue;
    const startMin = ((startMs - dayStartMs) / 60000);
    const endMin = ((endMs - dayStartMs) / 60000);
    blocks.push({
      interval,
      track: isPhoneSide(interval) ? 1 : 0,
      startMin: clamp(startMin, 0, dayMinutes),
      endMin: clamp(endMin, 0, dayMinutes),
      color: categoryColor[interval.category],
    });
  }
  blocks.sort((a, b) => a.track - b.track || a.startMin - b.startMin);
  const present = new Set(blocks.map((block) => block.interval.category));
  const categories = Array.from(present).map((category) => ({
    name: category,
    color: categoryColor[category],
  }));
  return { blocks, dayStartMs, dayEndMs, categories };
}

export function tapeTimeToMs(tape: TapeData, minute: number): number {
  const dayMinutes = (tape.dayEndMs - tape.dayStartMs) / 60000;
  return tape.dayStartMs + clamp(minute, 0, dayMinutes) * 60000;
}

export function blocksAtMinute(tape: TapeData, minute: number): TapeBlock[] {
  return tape.blocks.filter((block) => minute >= block.startMin && minute < block.endMin);
}

// ----------------------------------------------------------------------
// Behavioral forensics
// ----------------------------------------------------------------------

export interface HeatmapData {
  /** density (0..100) or null when no desk time, indexed [weekday Mon=0][hour 0..23] */
  density: (number | null)[][];
  grossMin: number[][];
  focusMin: number[][];
}

export function computeHeatmap(data: DashboardData, startMs: number, endMs: number): HeatmapData {
  const grossMin = Array.from({ length: 7 }, () => Array<number>(24).fill(0));
  const focusMin = Array.from({ length: 7 }, () => Array<number>(24).fill(0));
  for (const interval of intervalsInRange(data, startMs, endMs)) {
    if (!isAnchored(interval) || interval.category === "sensor_offline") continue;
    const start = Math.max(interval.start_utc, startMs);
    const end = Math.min(interval.end_utc, endMs);
    let cursor = start;
    while (cursor < end) {
      const date = new Date(cursor);
      const hour = date.getHours();
      const nextHour = new Date(date);
      nextHour.setMinutes(0, 0, 0);
      nextHour.setHours(hour + 1);
      const sliceEnd = Math.min(end, nextHour.getTime());
      const minutes = (sliceEnd - cursor) / 60000;
      const day = weekdayIndex(cursor);
      grossMin[day][hour] += minutes;
      if (isFocusCategory(interval.category)) focusMin[day][hour] += minutes;
      cursor = sliceEnd;
    }
  }
  const density = grossMin.map((row, day) =>
    row.map((gross, hour) => (gross > 0.01 ? clamp((focusMin[day][hour] / gross) * 100, 0, 100) : null)),
  );
  return { density, grossMin, focusMin };
}

export interface AttentionData {
  sessionLengths: { label: string; count: number }[];
  pickupCurve: { threshold: number; pct: number; sessions: number }[];
  medianPickupMin: number | null;
  sessionCount: number;
}

interface StudySession {
  start: number;
  end: number;
  app: string;
}

function studySessions(data: DashboardData, startMs: number, endMs: number): StudySession[] {
  const focus = intervalsInRange(data, startMs, endMs)
    .filter((interval) => isAnchored(interval) && isFocusCategory(interval.category))
    .sort((a, b) => a.start_utc - b.start_utc);
  const sessions: StudySession[] = [];
  for (const interval of focus) {
    const start = Math.max(interval.start_utc, startMs);
    const end = Math.min(interval.end_utc, endMs);
    if (end <= start) continue;
    const last = sessions[sessions.length - 1];
    if (last && start - last.end <= 10 * 60000) {
      last.end = Math.max(last.end, end);
    } else {
      sessions.push({ start, end, app: interval.app_or_domain });
    }
  }
  return sessions;
}

export function computeAttention(data: DashboardData, startMs: number, endMs: number): AttentionData {
  const sessions = studySessions(data, startMs, endMs);
  const leaks = intervalsInRange(data, startMs, endMs)
    .filter(
      (interval) =>
        interval.category === "phone_leakage" ||
        interval.category === "distraction" ||
        interval.category === "split_attention",
    )
    .sort((a, b) => a.start_utc - b.start_utc);

  const buckets = [
    { label: "<15m", min: 0, max: 15 },
    { label: "15–30m", min: 15, max: 30 },
    { label: "30–45m", min: 30, max: 45 },
    { label: "45–60m", min: 45, max: 60 },
    { label: "60–90m", min: 60, max: 90 },
    { label: "90m+", min: 90, max: Number.POSITIVE_INFINITY },
  ];
  const histogram = buckets.map((bucket) => ({ label: bucket.label, count: 0 }));
  const pickups: number[] = [];

  for (const session of sessions) {
    const lengthMin = (session.end - session.start) / 60000;
    const bucketIndex = buckets.findIndex((bucket) => lengthMin >= bucket.min && lengthMin < bucket.max);
    if (bucketIndex >= 0) histogram[bucketIndex].count += 1;
    const firstLeak = leaks.find(
      (leak) =>
        leak.category === "phone_leakage" &&
        leak.start_utc >= session.start &&
        leak.start_utc < session.end + 60 * 60000,
    );
    if (firstLeak) pickups.push((firstLeak.start_utc - session.start) / 60000);
  }

  const thresholds = [0, 5, 10, 15, 20, 30, 45, 60];
  const pickupCurve = thresholds.map((threshold) => {
    const stillClean = sessions.filter((session) => {
      // A session without a pickup is clean for every threshold; with a
      // pickup it counts while pickup >= threshold.
      const actualPickup = firstPhonePickup(session, leaks);
      return actualPickup === null || actualPickup >= threshold;
    }).length;
    return {
      threshold,
      pct: sessions.length > 0 ? (stillClean / sessions.length) * 100 : 0,
      sessions: stillClean,
    };
  });

  const sorted = pickups.filter((value): value is number => value !== null).sort((a, b) => a - b);
  const medianPickupMin =
    sorted.length === 0
      ? null
      : sorted.length % 2 === 1
        ? sorted[Math.floor(sorted.length / 2)]
        : (sorted[sorted.length / 2 - 1] + sorted[sorted.length / 2]) / 2;

  return {
    sessionLengths: histogram,
    pickupCurve,
    medianPickupMin,
    sessionCount: sessions.length,
  };
}

function firstPhonePickup(session: StudySession, leaks: RawInterval[]): number | null {
  const first = leaks.find(
    (leak) =>
      leak.category === "phone_leakage" &&
      leak.start_utc >= session.start &&
      leak.start_utc < session.end + 60 * 60000,
  );
  return first ? (first.start_utc - session.start) / 60000 : null;
}

export interface SankeyData {
  nodes: { name: string }[];
  links: { source: string; target: string; value: number }[];
  totalLeaks: number;
}

export function computeLeakageSankey(data: DashboardData, startMs: number, endMs: number): SankeyData {
  const inRange = intervalsInRange(data, startMs, endMs);
  const focus = inRange
    .filter((interval) => isAnchored(interval) && isFocusCategory(interval.category))
    .sort((a, b) => a.end_utc - b.end_utc);
  const leaks = inRange
    .filter(
      (interval) =>
        (interval.category === "distraction" ||
          interval.category === "phone_leakage" ||
          interval.category === "split_attention") &&
        (isAnchored(interval) || interval.category === "phone_leakage"),
    )
    .sort((a, b) => a.start_utc - b.start_utc);

  const linkMap = new Map<string, number>();
  let totalLeaks = 0;
  for (const leak of leaks) {
    totalLeaks += 1;
    let trigger: RawInterval | null = null;
    for (const item of focus) {
      if (item.end_utc <= leak.start_utc && leak.start_utc - item.end_utc <= 20 * 60000) {
        if (!trigger || item.end_utc > trigger.end_utc) trigger = item;
      }
    }
    // Prefix each side so a domain can never be both a source and a target
    // node (for example a split-attention block on the same site). ECharts
    // Sankey requires an acyclic graph.
    const source = trigger ? `Study · ${shortSubject(trigger.app_or_domain)}` : "No study trigger";
    const target = `Leak · ${shortSubject(leak.app_or_domain)}`;
    const key = `${source}\u0000${target}`;
    linkMap.set(key, (linkMap.get(key) ?? 0) + 1);
  }
  const names = new Set<string>();
  const links: SankeyData["links"] = [];
  for (const [key, value] of linkMap) {
    const [source, target] = key.split("\u0000");
    names.add(source);
    names.add(target);
    links.push({ source, target, value });
  }
  return { nodes: Array.from(names).map((name) => ({ name })), links, totalLeaks };
}

export interface BurnoutData {
  radar: { indicator: { name: string; max: number }[]; current: number[]; previous: number[] };
  currentLabel: string;
  previousLabel: string;
  currentAvgDeskMin: number;
  currentAvgDensity: number;
  currentAwayMin: number;
  energyCounts: { tag: string; count: number }[];
}

function burnMetrics(data: DashboardData, endDate: string): {
  label: string;
  deskLoad: number;
  density: number;
  restBalance: number;
  energyBalance: number;
  avgDeskMin: number;
  avgDensity: number;
  awayMin: number;
  energyCounts: { tag: string; count: number }[];
} {
  const rows = summaryWindow(data, endDate, 30);
  const active = rows.filter((row) => row.gross_desk_min > 0);
  const avgDeskMin = active.length ? active.reduce((sum, row) => sum + row.gross_desk_min, 0) / active.length : 0;
  const avgDensity = active.length ? active.reduce((sum, row) => sum + row.focus_density_pct, 0) / active.length : 0;
  const avgAway = active.length ? active.reduce((sum, row) => sum + row.away_breaks_min, 0) / active.length : 0;
  const totalGross = active.reduce((sum, row) => sum + row.gross_desk_min, 0);
  const totalFocus = active.reduce((sum, row) => sum + row.true_net_focus_min, 0);
  const avgGlances = active.length ? active.reduce((sum, row) => sum + row.phone_glances, 0) / active.length : 0;
  const tags = ["High Energy", "Steady", "Tired", "Burned Out"].map((tag) => ({
    tag,
    count: rows.filter((row) => row.energy_tag === tag).length,
  }));
  const high = tags[0].count;
  const low = tags[2].count + tags[3].count;
  const tagged = tags.reduce((sum, item) => sum + item.count, 0);
  const energyBalance = tagged > 0 ? ((high + tags[1].count * 0.6) / tagged) * 100 : 50;
  void totalFocus;
  return {
    label: `${rows[0].study_date} → ${rows[rows.length - 1].study_date}`,
    deskLoad: clamp((avgDeskMin / 60 / 8) * 100, 0, 100),
    density: clamp(avgDensity, 0, 100),
    restBalance: clamp((avgAway / 30) * 100, 0, 100),
    energyBalance: clamp(energyBalance, 0, 100),
    avgDeskMin,
    avgDensity,
    awayMin: avgAway,
    energyCounts: [
      { tag: "Glances/day", count: Math.round(avgGlances) },
      ...tags,
    ],
  };
  void totalGross;
}

export function computeBurnout(data: DashboardData, today: string): BurnoutData {
  const current = burnMetrics(data, today);
  const previous = burnMetrics(data, addDays(today, -30));
  return {
    radar: {
      indicator: [
        { name: "Desk load", max: 100 },
        { name: "Focus density", max: 100 },
        { name: "Rest balance", max: 100 },
        { name: "Energy balance", max: 100 },
      ],
      current: [current.deskLoad, current.density, current.restBalance, current.energyBalance],
      previous: [previous.deskLoad, previous.density, previous.restBalance, previous.energyBalance],
    },
    currentLabel: current.label,
    previousLabel: previous.label,
    currentAvgDeskMin: current.avgDeskMin,
    currentAvgDensity: current.avgDensity,
    currentAwayMin: current.awayMin,
    energyCounts: current.energyCounts,
  };
}

// ----------------------------------------------------------------------
// Subjects, rules, soft whitelists, sensor health, insights
// ----------------------------------------------------------------------

export interface SubjectStat {
  subject: string;
  focusMin: number;
  leakageMin: number;
  awayMin: number;
  utilityMin: number;
  totalMin: number;
  sessions: number;
  rule: SiteRule | null;
}

export function computeSubjectStats(data: DashboardData, startMs: number, endMs: number): SubjectStat[] {
  const map = new Map<string, SubjectStat>();
  for (const interval of intervalsInRange(data, startMs, endMs)) {
    if (interval.category === "sensor_offline") continue;
    const minutes = intervalOverlap(interval, startMs, endMs) / 60000;
    if (minutes <= 0) continue;
    const subject = shortSubject(interval.app_or_domain);
    let stat = map.get(subject);
    if (!stat) {
      stat = {
        subject,
        focusMin: 0,
        leakageMin: 0,
        awayMin: 0,
        utilityMin: 0,
        totalMin: 0,
        sessions: 0,
        rule: findRule(interval.app_or_domain, data.rules),
      };
      map.set(subject, stat);
    }
    stat.totalMin += minutes;
    if (isFocusCategory(interval.category)) {
      stat.focusMin += minutes;
      stat.sessions += 1;
    } else if (interval.category === "away_break") stat.awayMin += minutes;
    else if (interval.category === "utility") stat.utilityMin += minutes;
    else stat.leakageMin += minutes;
  }
  return Array.from(map.values()).sort((a, b) => b.focusMin - a.focusMin || b.totalMin - a.totalMin);
}

export interface RollingWeek {
  days: { date: string; focusMin: number; planned: boolean }[];
  totalFocusMin: number;
  targetMin: number;
  activeDays: number;
  pct: number;
}

export function computeRollingWeek(data: DashboardData, today: string, targetPerActiveDay = 120): RollingWeek {
  const rows = summaryWindow(data, today, 7);
  const days = rows.map((row) => ({
    date: row.study_date,
    focusMin: row.true_net_focus_min,
    planned: row.gross_desk_min > 0,
  }));
  const activeDays = days.filter((day) => day.planned).length;
  const totalFocusMin = days.reduce((sum, day) => sum + day.focusMin, 0);
  const targetMin = Math.max(targetPerActiveDay, activeDays * targetPerActiveDay);
  return {
    days,
    totalFocusMin,
    targetMin,
    activeDays,
    pct: targetMin > 0 ? clamp((totalFocusMin / targetMin) * 100, 0, 100) : 0,
  };
}

export interface SoftCapAudit {
  rule: SiteRule;
  capPerHour: number;
  usedThisHour: number;
  peakHourUsed: number;
  overflowTodayMin: number;
  allowedTodayMin: number;
}

export function computeSoftCaps(data: DashboardData, today: string): SoftCapAudit[] {
  const [dayStart, dayEnd] = logicalDayBounds(today, data.cutoff_hour);
  const now = Date.now();
  const currentHour = new Date(now).getHours();
  const rules = data.rules.filter((rule) => rule.label === "Utility" && rule.soft_cap_min_per_hr > 0);
  const out: SoftCapAudit[] = [];
  for (const rule of rules) {
    const candidates = data.intervals.filter((interval) => {
      if (interval.category !== "utility") return false;
      if (findRule(interval.app_or_domain, [rule]) !== rule) return false;
      return interval.end_utc > dayStart && interval.start_utc < dayEnd;
    });
    // Union minutes per local clock hour, then cap each hour independently.
    const byHour = new Map<number, [number, number][]>();
    for (const interval of candidates) {
      let cursor = Math.max(interval.start_utc, dayStart);
      const end = Math.min(interval.end_utc, dayEnd);
      while (cursor < end) {
        const date = new Date(cursor);
        const hour = date.getHours();
        const next = new Date(date);
        next.setMinutes(0, 0, 0);
        next.setHours(hour + 1);
        const stop = Math.min(end, next.getTime());
        const list = byHour.get(hour) ?? [];
        list.push([cursor, stop]);
        byHour.set(hour, list);
        cursor = stop;
      }
    }
    let overflowTodayMin = 0;
    let allowedTodayMin = 0;
    let peakHourUsed = 0;
    let usedThisHour = 0;
    for (const [hour, spans] of byHour) {
      spans.sort((a, b) => a[0] - b[0]);
      const merged: [number, number][] = [];
      for (const span of spans) {
        const last = merged[merged.length - 1];
        if (last && span[0] <= last[1]) last[1] = Math.max(last[1], span[1]);
        else merged.push([...span]);
      }
      const minutes = merged.reduce((sum, [a, b]) => sum + (b - a) / 60000, 0);
      const allowed = Math.min(minutes, rule.soft_cap_min_per_hr);
      allowedTodayMin += allowed;
      overflowTodayMin += Math.max(0, minutes - rule.soft_cap_min_per_hr);
      peakHourUsed = Math.max(peakHourUsed, minutes);
      if (hour === currentHour) usedThisHour = minutes;
    }
    out.push({
      rule,
      capPerHour: rule.soft_cap_min_per_hr,
      usedThisHour,
      peakHourUsed,
      overflowTodayMin,
      allowedTodayMin,
    });
  }
  return out;
}

export interface SensorHealthData {
  liveMin: number;
  backfillMin: number;
  offlineMin: number;
  verifiedPct: number;
  backfillPct: number;
  offlinePct: number;
  liveIntervalCount: number;
  backfillIntervalCount: number;
  offlineIntervalCount: number;
}

export function computeSensorHealth(data: DashboardData, startMs: number, endMs: number): SensorHealthData {
  let liveMin = 0;
  let backfillMin = 0;
  let offlineMin = 0;
  let liveIntervalCount = 0;
  let backfillIntervalCount = 0;
  let offlineIntervalCount = 0;
  for (const interval of intervalsInRange(data, startMs, endMs)) {
    const minutes = intervalOverlap(interval, startMs, endMs) / 60000;
    if (minutes <= 0) continue;
    if (interval.category === "sensor_offline") {
      offlineMin += minutes;
      offlineIntervalCount += 1;
    } else if (interval.source === "live_desktop" || interval.source === "live_camera" || interval.source === "amnesty") {
      liveMin += minutes;
      liveIntervalCount += 1;
    } else {
      backfillMin += minutes;
      backfillIntervalCount += 1;
    }
  }
  const total = liveMin + backfillMin + offlineMin;
  return {
    liveMin,
    backfillMin,
    offlineMin,
    verifiedPct: total > 0 ? (liveMin / total) * 100 : 0,
    backfillPct: total > 0 ? (backfillMin / total) * 100 : 0,
    offlinePct: total > 0 ? (offlineMin / total) * 100 : 0,
    liveIntervalCount,
    backfillIntervalCount,
    offlineIntervalCount,
  };
}

export interface CoachInsight {
  title: string;
  detail: string;
  tone: "focus" | "coral" | "amber" | "neutral";
}

export function computeCoachInsights(data: DashboardData, today: string, rangeDays: number): CoachInsight[] {
  const insights: CoachInsight[] = [];
  const end = logicalDayBounds(today, data.cutoff_hour)[1];
  const start = rangeStartMs(today, data.cutoff_hour, rangeDays);
  const range = intervalsInRange(data, start, end).filter((interval) => isAnchored(interval) && interval.category !== "sensor_offline");

  // Morning vs evening focus density.
  let morningFocus = 0;
  let morningGross = 0;
  let eveningFocus = 0;
  let eveningGross = 0;
  for (const interval of range) {
    const minutes = durationMin(Math.max(interval.start_utc, start), Math.min(interval.end_utc, end));
    const hour = localHour(interval.start_utc);
    const isMorning = hour >= 5 && hour < 12;
    const isEvening = hour >= 18 && hour < 24;
    if (isMorning) {
      morningGross += minutes;
      if (isFocusCategory(interval.category)) morningFocus += minutes;
    } else if (isEvening) {
      eveningGross += minutes;
      if (isFocusCategory(interval.category)) eveningFocus += minutes;
    }
  }
  if (morningGross > 0 && eveningGross > 0) {
    const morningDensity = percent(morningFocus, morningGross);
    const eveningDensity = percent(eveningFocus, eveningGross);
    const delta = morningDensity - eveningDensity;
    insights.push({
      title:
        Math.abs(delta) < 3
          ? "Your focus is steady from morning to evening"
          : delta > 0
            ? `Mornings are ${Math.round(delta)} points sharper`
            : `Evenings are ${Math.round(-delta)} points sharper`,
      detail: `Morning focus density is ${morningDensity.toFixed(0)}% and evening density is ${eveningDensity.toFixed(0)}% over the selected range. Protect your sharper window for the hardest subject.`,
      tone: "focus",
    });
  }

  // Glance-count vs focus-density correlation over the last 14 days with data.
  const rows = summaryWindow(data, today, 14).filter((row) => row.gross_desk_min > 0);
  if (rows.length >= 3) {
    const sorted = [...rows].sort((a, b) => a.phone_glances - b.phone_glances);
    const mid = Math.floor(sorted.length / 2);
    const low = sorted.slice(0, mid);
    const high = sorted.slice(mid);
    const avg = (list: DailySummary[], pick: (row: DailySummary) => number) =>
      list.reduce((sum, row) => sum + pick(row), 0) / Math.max(1, list.length);
    const lowDensity = avg(low, (row) => row.focus_density_pct);
    const highDensity = avg(high, (row) => row.focus_density_pct);
    const diff = lowDensity - highDensity;
    insights.push({
      title:
        Math.abs(diff) < 2
          ? "Phone pickups are not strongly tied to your density"
          : diff > 0
            ? `Fewer pickups, ${Math.round(diff)} points more focus`
            : `Pickups rose on your sharpest days`,
      detail: `Days with more phone glances averaged ${highDensity.toFixed(1)}% focus density; days with fewer averaged ${lowDensity.toFixed(1)}%. Phone glances never subtract minutes themselves — this is a pattern, not a punishment.`,
      tone: diff > 0 ? "focus" : "amber",
    });
  }

  // Top leakage trigger.
  const sankey = computeLeakageSankey(data, start, end);
  if (sankey.links.length > 0) {
    const top = [...sankey.links].sort((a, b) => b.value - a.value)[0];
    insights.push({
      title: `${top.source} most often leads to ${top.target}`,
      detail: `${top.value} of ${sankey.totalLeaks} leakage episodes in this range started within 20 minutes of ${top.source}. A small friction step right after that activity could protect the next block.`,
      tone: "coral",
    });
  }

  // Soft-whitelist overflow today.
  const caps = computeSoftCaps(data, today);
  const overflow = caps.reduce((sum, item) => sum + item.overflowTodayMin, 0);
  if (overflow > 0.5) {
    insights.push({
      title: `${Math.round(overflow)} minutes over soft-whitelist budgets today`,
      detail: "Utility apps stay neutral inside their hourly budget. Minutes beyond the cap count as site leakage. Raise the cap only if the work truly needs it.",
      tone: "coral",
    });
  }

  // Break ratio.
  const totals = summaryWindow(data, today, rangeDays).reduce(
    (acc, row) => ({
      gross: acc.gross + row.gross_desk_min,
      away: acc.away + row.away_breaks_min,
      focus: acc.focus + row.true_net_focus_min,
    }),
    { gross: 0, away: 0, focus: 0 },
  );
  if (totals.gross > 0) {
    const breakShare = (totals.away / totals.gross) * 100;
    insights.push({
      title:
        breakShare < 4
          ? "Away breaks are under 4% of desk time"
          : `Away breaks are ${breakShare.toFixed(1)}% of desk time`,
      detail:
        breakShare < 4
          ? "Short, intentional breaks usually protect the next focus block. The anti-burnout guardrail suggests five minutes after 90 continuous minutes."
          : "Your ledger includes real rest. Density is measured only against desk time, so breaks are honest rather than hidden.",
      tone: breakShare < 4 ? "amber" : "neutral",
    });
  }

  if (insights.length === 0) {
    insights.push({
      title: "Not enough history yet",
      detail: "Log a study block or import a backup. Insights are deterministic calculations over your own SQLite ledger and appear once there is data to compare.",
      tone: "neutral",
    });
  }
  return insights;
}

export function untaggedSubjects(data: DashboardData, today: string): string[] {
  const end = logicalDayBounds(today, data.cutoff_hour)[1];
  const start = end - 7 * 24 * 60 * 60 * 1000;
  const seen = new Set<string>();
  for (const interval of intervalsInRange(data, start, end)) {
    if (interval.category === "sensor_offline" || interval.category === "away_break") continue;
    if (!findRule(interval.app_or_domain, data.rules)) {
      seen.add(shortSubject(interval.app_or_domain));
    }
  }
  return Array.from(seen).sort();
}
