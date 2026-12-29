export type Category =
  | "study"
  | "utility"
  | "distraction"
  | "away_break"
  | "phone_leakage"
  | "split_attention"
  | "sensor_offline"
  | "desk_paper"
  | "unclassified";

export type Source =
  | "live_desktop"
  | "live_camera"
  | "live_phone"
  | "usagestats_backfill"
  | "amnesty";

export type RuleLabel = "Study" | "Utility" | "Distraction" | "Ignore";
export type EnergyTag = "High Energy" | "Steady" | "Tired" | "Burned Out";

export interface RawInterval {
  interval_id: string;
  device_id: string;
  start_utc: number;
  end_utc: number;
  category: Category;
  app_or_domain: string;
  window_title: string | null;
  source: Source;
}

export interface DailySummary {
  study_date: string;
  gross_desk_min: number;
  away_breaks_min: number;
  phone_leakage_min: number;
  site_leakage_min: number;
  sensor_offline_min: number;
  true_net_focus_min: number;
  focus_density_pct: number;
  longest_flow_min: number;
  phone_glances: number;
  energy_tag: EnergyTag | null;
  reconciled_utc: number;
}

export interface SiteRule {
  rule_key: string;
  rule_type: "domain" | "app";
  label: RuleLabel;
  soft_cap_min_per_hr: number;
  locked: boolean;
  updated_utc: number;
}

export interface CourseItem {
  playlist_or_video_id: string;
  title: string;
  url: string;
  playlist_items_json: string | null;
  last_position_sec: number;
  verified_watch_min: number;
  completed: boolean;
  updated_utc: number;
}

export interface DashboardData {
  generated_utc_ms: number;
  today: string;
  cutoff_hour: number;
  study_active: boolean;
  summaries: DailySummary[];
  intervals: RawInterval[];
  rules: SiteRule[];
  courses: CourseItem[];
  settings: Record<string, string>;
  amnesty_recent: boolean;
}

export interface PermissionRequirement {
  id: string;
  title: string;
  why_needed: string;
  privacy_promise: string;
  granted: boolean;
  needs_relaunch: boolean;
  action_label: string;
}

export interface PermissionReport {
  platform: "macos" | "windows" | "linux" | "android";
  requirements: PermissionRequirement[];
  all_granted: boolean;
  tracking_allowed: boolean;
  checked_utc_ms: number;
}

export interface BackupCandidate {
  path: string;
  date: string;
  study_days_logged: number;
  intervals_count: number;
  rules_count: number;
  course_count: number;
  source: string;
  folder_name: string | null;
  modified_utc_ms: number;
  score: number;
}

export interface AutoScanResult {
  privacy_pledge: string;
  scanned_roots: string[];
  duration_ms: number;
  candidates: BackupCandidate[];
  needs_remote_scan: boolean;
}

export interface BootstrapData {
  version: string;
  permissions: PermissionReport;
  today: string;
  cutoff_hour: number;
  study_active: boolean;
  server_utc_ms: number;
  session_token: string;
  backup_root: string;
}

export interface RescueResponse {
  status: string;
  course: CourseItem;
  closed_original: boolean;
  study_url: string;
}

export interface PairingOffer {
  device_id: string;
  device_name: string;
  mdns_host: string | null;
  tailscale_ip: string | null;
  port: number;
  token: string;
  expires_utc_ms: number;
}

export interface ImportSummary {
  status: string;
  mode?: string;
  files_imported: number;
  intervals_inserted?: number;
  intervals_coalesced?: number;
  rules_inserted?: number;
  rules_updated?: number;
  shelf_inserted?: number;
  shelf_updated?: number;
  summaries_written?: number;
  snapshot_path?: string | null;
  recomputed_dates?: string[];
}
