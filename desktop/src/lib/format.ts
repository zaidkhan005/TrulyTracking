import type { Category, Source } from "./types";

export const COLORS = {
  obsidian: "#0B0D10",
  card: "#13161C",
  border: "#1F242E",
  focus: "#10B981",
  rest: "#64748B",
  coral: "#F97316",
  red: "#EF4444",
  offline: "#334155",
  text: "#E5E7EB",
  muted: "#8B95A5",
  amber: "#F59E0B",
  danger: "#EF4444",
} as const;

export const CATEGORY_COLOR: Record<Category, string> = {
  study: COLORS.focus,
  desk_paper: COLORS.focus,
  utility: "#38BDF8",
  away_break: COLORS.rest,
  phone_leakage: COLORS.coral,
  distraction: COLORS.red,
  split_attention: COLORS.amber,
  sensor_offline: COLORS.offline,
  unclassified: COLORS.coral,
};

export const CATEGORY_LABEL: Record<Category, string> = {
  study: "Study",
  desk_paper: "Desk paper",
  utility: "Utility",
  away_break: "Away break",
  phone_leakage: "Phone leakage",
  distraction: "Distraction",
  split_attention: "Split attention",
  sensor_offline: "Sensor offline",
  unclassified: "Unclassified",
};

export const SOURCE_LABEL: Record<Source, string> = {
  live_desktop: "Live desktop",
  live_camera: "Live camera",
  live_phone: "Live phone",
  usagestats_backfill: "OS backfill",
  amnesty: "Amnesty",
};

export function formatMinutes(minutes: number, compact = false): string {
  if (!Number.isFinite(minutes)) return "0m";
  const total = Math.max(0, Math.round(minutes));
  const hours = Math.floor(total / 60);
  const mins = total % 60;
  if (compact) return hours > 0 ? `${hours}h ${mins.toString().padStart(2, "0")}m` : `${mins}m`;
  if (hours > 0) return `${hours}h ${mins.toString().padStart(2, "0")}m`;
  return `${mins}m`;
}

export function formatClock(ms: number): string {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export function formatDateLabel(isoDate: string): string {
  const date = new Date(`${isoDate}T12:00:00`);
  if (Number.isNaN(date.getTime())) return isoDate;
  return date.toLocaleDateString([], { weekday: "short", month: "short", day: "numeric" });
}

export function addDays(isoDate: string, delta: number): string {
  const date = new Date(`${isoDate}T12:00:00`);
  date.setDate(date.getDate() + delta);
  return date.toISOString().slice(0, 10);
}

/** Logical day bounds for a study date: 4 AM local to 4 AM next day (using browser timezone). */
export function logicalDayBounds(studyDate: string, cutoffHour = 4): [number, number] {
  const [year, month, day] = studyDate.split("-").map(Number);
  const start = new Date(year, month - 1, day, cutoffHour, 0, 0, 0);
  const end = new Date(start);
  end.setDate(end.getDate() + 1);
  return [start.getTime(), end.getTime()];
}

export function localHour(ms: number): number {
  return new Date(ms).getHours();
}

export function weekdayIndex(ms: number): number {
  // Monday = 0 ... Sunday = 6
  return (new Date(ms).getDay() + 6) % 7;
}

export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function durationMin(start: number, end: number): number {
  return Math.max(0, (end - start) / 60000);
}

export function percent(numerator: number, denominator: number): number {
  if (!Number.isFinite(numerator) || !Number.isFinite(denominator) || denominator <= 0) return 0;
  return clamp((numerator / denominator) * 100, 0, 100);
}

export function shortSubject(subject: string): string {
  return subject.replace(/^https?:\/\//, "").replace(/^www\./, "").replace(/\/$/, "");
}

export function humanDurationSince(utcMs: number, now = Date.now()): string {
  const seconds = Math.max(0, Math.floor((now - utcMs) / 1000));
  if (seconds < 60) return `${seconds}s ago`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h ago`;
  return `${Math.floor(seconds / 86400)}d ago`;
}

/** Compute the study date for an instant with the browser's local 4 AM cutoff. */
export function studyDateForInstant(utcMs: number, cutoffHour = 4): string {
  const date = new Date(utcMs);
  if (date.getHours() < cutoffHour) date.setDate(date.getDate() - 1);
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}
