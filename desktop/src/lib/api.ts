import type {
  AutoScanResult,
  BootstrapData,
  CourseItem,
  DashboardData,
  ImportSummary,
  PairingOffer,
  PermissionReport,
  RescueResponse,
  RuleLabel,
  SiteRule,
} from "./types";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
    __TAURI__?: unknown;
  }
}

export const IS_TAURI =
  typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__ || window.__TAURI__);

/** In Tauri the UI is served from the app protocol, so it calls the local daemon directly. */
export const API_BASE = IS_TAURI ? "http://127.0.0.1:4321" : "";

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  let response: Response;
  try {
    response = await fetch(`${API_BASE}${path}`, {
      ...init,
      headers: {
        "Content-Type": "application/json",
        ...(init?.headers ?? {}),
      },
    });
  } catch {
    throw new ApiError(
      0,
      IS_TAURI
        ? "The local FocusLedger daemon is not reachable on port 4321."
        : "The local FocusLedger server is not running. Start it with `cargo run -- serve`.",
    );
  }
  const text = await response.text();
  let data: unknown = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = null;
  }
  if (!response.ok) {
    const message =
      data && typeof data === "object" && "error" in data
        ? String((data as { error: unknown }).error)
        : `Request failed (${response.status})`;
    throw new ApiError(response.status, message);
  }
  return data as T;
}

export interface DriveStatus {
  configured: boolean;
  connected: boolean;
  folder: string;
  scope: string;
  message: string;
}

export const api = {
  bootstrap: () => request<BootstrapData>("/api/v1/bootstrap"),
  permissions: () => request<PermissionReport>("/api/v1/permissions"),
  requestPermission: (id: string) =>
    request<PermissionReport>("/api/v1/permissions/request", {
      method: "POST",
      body: JSON.stringify({ id }),
    }),
  relaunch: () => request<{ status: string }>("/api/v1/permissions/relaunch", { method: "POST" }),

  autoScan: () => request<AutoScanResult>("/api/v1/onboarding/auto-scan", { method: "POST" }),
  restore: (path: string) =>
    request<ImportSummary>("/api/v1/onboarding/restore", {
      method: "POST",
      body: JSON.stringify({ path }),
    }),
  importFiles: (filesBase64: Record<string, string>, replace = false) =>
    request<ImportSummary>("/api/v1/backup/import", {
      method: "POST",
      body: JSON.stringify({ files_base64: filesBase64, replace }),
    }),

  dashboard: () => request<DashboardData>("/api/v1/dashboard"),
  classify: (subject: string, type: "domain" | "app", label: RuleLabel, soft_cap = 0) =>
    request<{ rule: SiteRule; rules: SiteRule[] }>("/api/v1/rules", {
      method: "POST",
      body: JSON.stringify({ subject, type, label, soft_cap_min_per_hr: soft_cap }),
    }),
  listCourses: () => request<{ courses: CourseItem[] }>("/api/v1/courses"),
  resumeCourse: (id: string) =>
    request<{ study_url: string; course: CourseItem }>(`/api/v1/courses/${encodeURIComponent(id)}/resume`, {
      method: "POST",
    }),
  saveCourse: (item: CourseItem) =>
    request<{ status: string; courses: CourseItem[] }>("/api/v1/courses", {
      method: "POST",
      body: JSON.stringify(item),
    }),
  energy: (study_date: string, energy_tag: string | null) =>
    request<{ status: string }>("/api/v1/day/energy", {
      method: "POST",
      body: JSON.stringify({ study_date, energy_tag }),
    }),
  amnesty: (study_date: string, adjusted_min: number, reason: string) =>
    request<{ status: string }>("/api/v1/day/amnesty", {
      method: "POST",
      body: JSON.stringify({ study_date, adjusted_min, reason }),
    }),
  settings: (settings: Record<string, string>) =>
    request<{ status: string; settings: Record<string, string> }>("/api/v1/settings", {
      method: "POST",
      body: JSON.stringify({ settings }),
    }),
  emergencyBackup: () =>
    request<{ status: string; notice: string; files_base64: Record<string, string> }>(
      "/api/v1/backup/emergency",
    ),
  backupNow: () =>
    request<{ status: string; folder: string; root: string; study_date: string }>(
      "/api/v1/backup/local-now",
      { method: "POST" },
    ),
  driveStatus: () => request<DriveStatus>("/api/v1/drive/status"),
  driveConnect: () =>
    request<{ status: string; auth_url: string; folder: string; scope: string }>(
      "/api/v1/drive/connect",
      { method: "POST" },
    ),
  driveBackup: () =>
    request<{
      status: string;
      folder: string;
      study_date: string;
      files: { name: string; id: string; action: "created" | "updated" }[];
    }>("/api/v1/drive/backup", { method: "POST" }),
  driveRestore: () =>
    request<ImportSummary & { folder: string }>("/api/v1/drive/restore", { method: "POST" }),
  driveDisconnect: () =>
    request<{ status: string; connected: boolean }>("/api/v1/drive/disconnect", {
      method: "POST",
    }),
  rescue: (url: string, browser?: string | null, close_original = true) =>
    request<RescueResponse>("/api/v1/player/rescue", {
      method: "POST",
      body: JSON.stringify({ url, browser, close_original }),
    }),
  position: (id: string, position_sec: number, verified_delta_sec: number, completed = false) =>
    request<{ status: string; course: CourseItem }>("/api/v1/player/position", {
      method: "POST",
      body: JSON.stringify({ id, position_sec, verified_delta_sec, completed }),
    }),
  autoPause: (pause: boolean, reason?: string) =>
    request<{ status: string; paused: boolean }>("/api/v1/player/auto-pause", {
      method: "POST",
      body: JSON.stringify({ pause, reason }),
    }),
  pairNew: () =>
    request<{ offer: PairingOffer; qr_payload: Record<string, unknown> }>("/api/v1/pair/new", {
      method: "POST",
    }),
  localStream: (id: string) =>
    request<{ stream_url: string; mode: string }>(`/api/v1/player/local-stream?id=${encodeURIComponent(id)}`),
};

/** Decode a base64 string into bytes without relying on Node APIs. */
export function base64ToBytes(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

/**
 * Download all four canonical CSV files as an emergency backup. Only
 * FocusLedger CSVs are fetched; no personal files are read.
 */
export async function downloadEmergencyBackup(): Promise<string[]> {
  const response = await api.emergencyBackup();
  const names = Object.keys(response.files_base64).sort();
  for (const name of names) {
    const bytes = base64ToBytes(response.files_base64[name]);
    const blob = new Blob([bytes], { type: "text/csv;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = name;
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1500);
  }
  return names;
}

export function playerWebSocketUrl(): string {
  if (IS_TAURI) return "ws://127.0.0.1:4321/ws/player";
  const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
  return `${protocol}//${window.location.host}/ws/player`;
}
