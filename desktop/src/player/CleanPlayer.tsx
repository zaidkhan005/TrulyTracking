import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, playerWebSocketUrl } from "../lib/api";
import type { CourseItem } from "../lib/types";
import { formatMinutes } from "../lib/format";

declare global {
  interface Window {
    YT?: any;
    onYouTubeIframeAPIReady?: () => void;
  }
}

let youtubeApiPromise: Promise<any> | null = null;

function loadYouTubeApi(): Promise<any> {
  if (window.YT?.Player) return Promise.resolve(window.YT);
  if (youtubeApiPromise) return youtubeApiPromise;
  youtubeApiPromise = new Promise((resolve, reject) => {
    const previous = window.onYouTubeIframeAPIReady;
    window.onYouTubeIframeAPIReady = () => {
      previous?.();
      if (window.YT?.Player) resolve(window.YT);
      else reject(new Error("YouTube IFrame API did not initialise."));
    };
    const existing = document.querySelector<HTMLScriptElement>("script[data-yt-iframe-api]");
    if (!existing) {
      const script = document.createElement("script");
      script.src = "https://www.youtube.com/iframe_api";
      script.async = true;
      script.dataset.ytIframeApi = "true";
      script.onerror = () => reject(new Error("Could not load the YouTube IFrame API."));
      document.head.appendChild(script);
    }
    window.setTimeout(() => {
      if (!window.YT?.Player) reject(new Error("YouTube IFrame API timed out."));
    }, 12_000);
  });
  return youtubeApiPromise;
}

interface EmbedTarget {
  videoId?: string;
  listId?: string;
}

function embedTarget(course: CourseItem): EmbedTarget | null {
  const url = course.url;
  const listMatch = url.match(/[?&]list=([^&]+)/);
  if (url.includes("/embed/videoseries") && listMatch) return { listId: decodeURIComponent(listMatch[1]) };
  const videoMatch = url.match(/\/embed\/([A-Za-z0-9_-]{6,})/);
  if (videoMatch) return { videoId: videoMatch[1] };
  if (listMatch) return { listId: decodeURIComponent(listMatch[1]) };
  if (/^[A-Za-z0-9_-]{11}$/.test(course.playlist_or_video_id)) {
    return { videoId: course.playlist_or_video_id };
  }
  return null;
}

type WsState = "connecting" | "connected" | "offline";

/**
 * Local Clean Study Player. Renders only the video, the saved queue, and a
 * focus status dot. No search bar, sidebar, comments, recommendations, or Shorts.
 */
export function CleanPlayer() {
  const initialParams = useMemo(() => new URLSearchParams(window.location.search), []);
  const [selectedId, setSelectedId] = useState(initialParams.get("id") ?? "");
  const token = initialParams.get("token") ?? "";
  const [tokenState, setTokenState] = useState<"checking" | "ok" | "invalid" | "error">("checking");
  const [courses, setCourses] = useState<CourseItem[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [embedError, setEmbedError] = useState<string | null>(null);
  const [fallbackStream, setFallbackStream] = useState<string | null>(null);
  const [fallbackNote, setFallbackNote] = useState<string | null>(null);
  const [wsState, setWsState] = useState<WsState>("connecting");
  const [paused, setPaused] = useState(false);
  const [pauseReason, setPauseReason] = useState<string | null>(null);
  const [playing, setPlaying] = useState(false);
  const [watchTick, setWatchTick] = useState(0);

  const playerHostRef = useRef<HTMLDivElement>(null);
  const playerRef = useRef<any>(null);
  const nativeVideoRef = useRef<HTMLVideoElement>(null);
  const playingRef = useRef(false);
  const lastPersistRef = useRef(Date.now());
  const lastTimeRef = useRef(0);
  const pausedRef = useRef(false);
  const fallbackRef = useRef(false);
  const courseRef = useRef<CourseItem | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const reconnectRef = useRef<number | null>(null);

  const course = useMemo(() => courses.find((item) => item.playlist_or_video_id === selectedId) ?? null, [courses, selectedId]);
  courseRef.current = course;

  // Verify the per-session token before loading any media.
  useEffect(() => {
    let cancelled = false;
    api
      .bootstrap()
      .then((boot) => {
        if (cancelled) return;
        if (!token || token !== boot.session_token) {
          setTokenState("invalid");
          return;
        }
        setTokenState("ok");
        return api.listCourses();
      })
      .then((result) => {
        if (cancelled || !result) return;
        setCourses(result.courses);
        if (!selectedId && result.courses.length > 0) {
          setSelectedId(result.courses[0].playlist_or_video_id);
        }
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        setTokenState("error");
        setLoadError(error instanceof Error ? error.message : "Could not reach the local FocusLedger server.");
      });
    return () => {
      cancelled = true;
    };
  }, [token, selectedId]);

  const persistPosition = useCallback(
    (force = false) => {
      const current = courseRef.current;
      if (!current) return;
      if (fallbackRef.current) {
        const video = nativeVideoRef.current;
        if (!video) return;
        const now = Date.now();
        const elapsed = (now - lastPersistRef.current) / 1000;
        if (!force && elapsed < 4.8) return;
        const delta = playingRef.current && !video.paused ? Math.min(elapsed, 5) : 0;
        lastPersistRef.current = now;
        const position = Math.floor(video.currentTime || 0);
        lastTimeRef.current = position;
        const completed = Number.isFinite(video.duration) && video.duration > 0 && video.currentTime / video.duration > 0.97;
        void api.position(current.playlist_or_video_id, position, delta, completed).catch(() => undefined);
        return;
      }
      const player = playerRef.current;
      if (!player || typeof player.getCurrentTime !== "function") return;
      const now = Date.now();
      const elapsed = (now - lastPersistRef.current) / 1000;
      if (!force && elapsed < 4.8) return;
      let position = 0;
      let duration = 0;
      try {
        position = player.getCurrentTime() || 0;
        duration = player.getDuration() || 0;
      } catch {
        return;
      }
      const delta = playingRef.current ? Math.min(elapsed, 5) : 0;
      lastPersistRef.current = now;
      lastTimeRef.current = position;
      const completed = duration > 0 && position / duration > 0.97;
      void api.position(current.playlist_or_video_id, Math.floor(position), delta, completed).catch(() => undefined);
    },
    [],
  );

  // Save resume position every 5 seconds while the media is playing.
  useEffect(() => {
    const timer = window.setInterval(() => {
      if (playingRef.current) persistPosition(false);
      setWatchTick((tick) => tick + 1);
    }, 5000);
    return () => window.clearInterval(timer);
  }, [persistPosition]);

  // Focus-aware WebSocket: daemon pushes {"cmd":"pause"} and {"cmd":"resume"}.
  useEffect(() => {
    let disposed = false;
    function connect() {
      if (disposed) return;
      setWsState("connecting");
      const ws = new WebSocket(playerWebSocketUrl());
      wsRef.current = ws;
      ws.onopen = () => !disposed && setWsState("connected");
      ws.onmessage = (event) => {
        let message: { cmd?: string; reason?: string } | null = null;
        try {
          message = JSON.parse(String(event.data));
        } catch {
          return;
        }
        if (!message) return;
        if (message.cmd === "pause") {
          pausedRef.current = true;
          setPaused(true);
          setPauseReason(message.reason ?? "auto_pause");
          persistPosition(true);
          try {
            playerRef.current?.pauseVideo?.();
          } catch {
            /* ignore */
          }
          nativeVideoRef.current?.pause();
        } else if (message.cmd === "resume") {
          pausedRef.current = false;
          setPaused(false);
          setPauseReason(null);
          lastPersistRef.current = Date.now();
          try {
            playerRef.current?.playVideo?.();
          } catch {
            /* ignore */
          }
          void nativeVideoRef.current?.play().catch(() => undefined);
        }
      };
      ws.onclose = () => {
        if (wsRef.current === ws) wsRef.current = null;
        if (disposed) return;
        setWsState("offline");
        reconnectRef.current = window.setTimeout(connect, 1800);
      };
      ws.onerror = () => {
        try {
          ws.close();
        } catch {
          /* ignore */
        }
      };
    }
    connect();
    return () => {
      disposed = true;
      if (reconnectRef.current) window.clearTimeout(reconnectRef.current);
      try {
        wsRef.current?.close();
      } catch {
        /* ignore */
      }
    };
  }, [persistPosition]);

  // Persist immediately when the tab closes or is hidden.
  useEffect(() => {
    const flush = () => persistPosition(true);
    const onVisibility = () => {
      if (document.visibilityState === "hidden") flush();
    };
    window.addEventListener("beforeunload", flush);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("beforeunload", flush);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [persistPosition]);

  // Mount or replace the YouTube IFrame player for the selected course item.
  useEffect(() => {
    if (tokenState !== "ok" || !course) return;
    let cancelled = false;
    let player: any = null;
    setEmbedError(null);
    setFallbackStream(null);
    setFallbackNote(null);
    setPlaying(false);
    playingRef.current = false;
    fallbackRef.current = false;
    setPaused(pausedRef.current);

    const target = embedTarget(course);
    if (!target) {
      setEmbedError("This course item has no playable video or playlist URL.");
      return;
    }
    const listId = target.listId;
    const videoId = target.videoId;
    const startAt = course.last_position_sec > 8 ? course.last_position_sec : 0;

    async function mountYoutube() {
      try {
        const YT = await loadYouTubeApi();
        if (cancelled || !playerHostRef.current) return;
        playerHostRef.current.innerHTML = "";
        const host = document.createElement("div");
        host.style.width = "100%";
        host.style.height = "100%";
        playerHostRef.current.appendChild(host);
        const options: Record<string, unknown> = {
          host,
          width: "100%",
          height: "100%",
          playerVars: {
            rel: 0,
            modestbranding: 1,
            playsinline: 1,
            iv_load_policy: 3,
            controls: 1,
            disablekb: 0,
            fs: 1,
            start: startAt,
            ...(listId ? { list: listId } : {}),
          },
          events: {
            onReady: (event: any) => {
              const targetPlayer = event.target as any;
              if (cancelled || !targetPlayer) return;
              playerRef.current = targetPlayer;
              lastPersistRef.current = Date.now();
              try {
                if (startAt > 0) targetPlayer.seekTo(startAt, true);
                if (!pausedRef.current) targetPlayer.playVideo();
              } catch {
                /* autoplay may require a click */
              }
            },
            onStateChange: (event: any) => {
              const isPlaying = event.data === 1;
              setPlaying(isPlaying);
              playingRef.current = isPlaying;
              if (isPlaying) lastPersistRef.current = Date.now();
            },
            onError: (event: any) => {
              if (cancelled) return;
              // 101/150/153 mean the owner disabled embedding; fall back to yt-dlp.
              if ([101, 150, 153].includes(Number(event.data))) {
                void enableLocalFallback();
              } else {
                setEmbedError(`YouTube player error ${event.data}.`);
              }
            },
          },
        };
        if (videoId) options.videoId = videoId;
        player = new YT.Player(host, options);
      } catch (error) {
        if (cancelled) return;
        setEmbedError(error instanceof Error ? error.message : "Could not load the YouTube player.");
      }
    }

    async function enableLocalFallback() {
      const current = courseRef.current;
      if (!current || cancelled) return;
      fallbackRef.current = true;
      setFallbackNote("Embedding is disabled for this video. Asking local yt-dlp for a private stream…");
      try {
        const response = await api.localStream(current.playlist_or_video_id);
        if (cancelled) return;
        setFallbackStream(response.stream_url);
        setFallbackNote("Playing through local yt-dlp. This stream never leaves your machine.");
        lastPersistRef.current = Date.now();
      } catch (error) {
        if (cancelled) return;
        setEmbedError(
          `Embedding is disabled (Error 150/153) and local fallback could not start: ${
            error instanceof Error ? error.message : "yt-dlp unavailable"
          }`,
        );
        setFallbackNote(null);
      }
    }

    void mountYoutube();
    return () => {
      cancelled = true;
      persistPosition(true);
      try {
        player?.destroy?.();
      } catch {
        /* ignore */
      }
      playerRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [course?.playlist_or_video_id, tokenState]);

  function selectCourse(id: string) {
    if (id === selectedId) return;
    persistPosition(true);
    setSelectedId(id);
    const url = new URL(window.location.href);
    url.searchParams.set("id", id);
    window.history.replaceState(null, "", url.toString());
  }

  function togglePlay() {
    if (pausedRef.current) return;
    if (fallbackRef.current) {
      const video = nativeVideoRef.current;
      if (!video) return;
      if (video.paused) void video.play().catch(() => undefined);
      else video.pause();
      return;
    }
    const player = playerRef.current;
    if (!player) return;
    try {
      if (playingRef.current) player.pauseVideo();
      else player.playVideo();
    } catch {
      /* ignore */
    }
  }

  if (tokenState === "checking") {
    return (
      <div className="min-h-screen flex items-center justify-center p-6" style={{ background: "#06080A", color: "#E5E7EB" }}>
        <div className="text-center">
          <div className="skeleton w-12 h-12 rounded-2xl mx-auto" />
          <p className="text-sm mt-4" style={{ color: "#8B95A5" }}>
            Checking your private player session…
          </p>
        </div>
      </div>
    );
  }

  if (tokenState === "invalid" || tokenState === "error") {
    return (
      <div className="min-h-screen flex items-center justify-center p-6" style={{ background: "#06080A", color: "#E5E7EB" }}>
        <div className="max-w-md text-center rounded-2xl p-7" style={{ background: "#13161C", border: "1px solid #1F242E" }}>
          <div className="text-3xl" aria-hidden="true">🔒</div>
          <h1 className="text-xl font-bold mt-3">
            {tokenState === "invalid" ? "This Clean Player link is not valid" : "Local server unreachable"}
          </h1>
          <p className="text-sm mt-2 leading-relaxed" style={{ color: "#8B95A5" }}>
            {tokenState === "invalid"
              ? "Open the player from FocusLedger's rescue pill or Course Shelf Resume button so it carries a fresh session token."
              : loadError}
          </p>
        </div>
      </div>
    );
  }

  const liveCourse = course;
  const totalFocus = courses.reduce((sum, item) => sum + item.verified_watch_min, 0);
  const pausedByDaemon = paused;
  const statusLabel = pausedByDaemon
    ? pauseReason === "camera_away"
      ? "Paused · no one at the desk"
      : "Paused · attention drifted"
    : wsState === "connected"
      ? playing
        ? "In focus"
        : "Ready"
      : "Reconnecting to focus sensor";
  const statusColor = pausedByDaemon ? "#F97316" : wsState === "connected" && playing ? "#10B981" : "#64748B";

  return (
    <div className="min-h-screen flex flex-col" style={{ background: "#06080A", color: "#E5E7EB" }}>
      <header className="flex items-center justify-between gap-3 px-4 sm:px-6 py-3" style={{ borderBottom: "1px solid #151A21" }}>
        <div className="flex items-center gap-2.5 min-w-0">
          <div
            className="w-7 h-7 rounded-lg flex items-center justify-center flex-none text-xs font-black"
            style={{ background: "rgba(16,185,129,.15)", color: "#10B981" }}
          >
            FL
          </div>
          <div className="min-w-0">
            <p className="text-sm font-bold leading-tight">Clean Study Player</p>
            <p className="text-[0.75rem] truncate" style={{ color: "#5F6B7A" }}>
              No search. No feed. Just the lecture.
            </p>
          </div>
        </div>
        <div className="flex items-center gap-2 chip" style={{ background: "#0D1116", borderColor: "#1F242E", color: "#CBD5E1" }} aria-live="polite">
          <span className="dot" style={{ background: statusColor, boxShadow: pausedByDaemon ? "none" : wsState === "connected" ? `0 0 0 4px ${statusColor}22` : "none" }} />
          <span className="truncate max-w-[52vw] sm:max-w-none">{statusLabel}</span>
        </div>
      </header>

      <main className="flex-1 w-full max-w-6xl mx-auto px-4 sm:px-6 py-5 grid gap-5 lg:grid-cols-[minmax(0,1fr)_300px]">
        <section className="min-w-0">
          <div
            className="relative w-full overflow-hidden rounded-2xl"
            style={{ aspectRatio: "16 / 9", background: "#000", border: "1px solid #1F242E" }}
          >
            {liveCourse ? (
              fallbackStream ? (
                <video
                  ref={nativeVideoRef}
                  src={fallbackStream}
                  controls
                  autoPlay
                  playsInline
                  className="absolute inset-0 w-full h-full"
                  onPlay={() => {
                    playingRef.current = true;
                    setPlaying(true);
                    lastPersistRef.current = Date.now();
                  }}
                  onPause={() => {
                    playingRef.current = false;
                    setPlaying(false);
                    persistPosition(true);
                  }}
                  onEnded={() => {
                    playingRef.current = false;
                    setPlaying(false);
                    const current = courseRef.current;
                    if (current) {
                      void api
                        .position(current.playlist_or_video_id, Math.floor(nativeVideoRef.current?.duration ?? 0), 0, true)
                        .catch(() => undefined);
                    }
                  }}
                />
              ) : (
                <div ref={playerHostRef} className="absolute inset-0 w-full h-full" />
              )
            ) : (
              <div className="absolute inset-0 flex items-center justify-center text-center p-6">
                <div>
                  <p className="font-semibold">Your course shelf is empty.</p>
                  <p className="text-sm mt-1" style={{ color: "#8B95A5" }}>
                    Use the FocusLedger rescue pill when you open a YouTube lecture, or import a CSV backup.
                  </p>
                </div>
              </div>
            )}

            {pausedByDaemon && (
              <div
                className="absolute inset-0 flex items-center justify-center p-6 text-center"
                style={{ background: "rgba(6,8,10,.74)", backdropFilter: "blur(4px)" }}
                role="status"
              >
                <div className="max-w-sm">
                  <div
                    className="w-12 h-12 rounded-2xl mx-auto flex items-center justify-center"
                    style={{ background: "rgba(249,115,22,.16)", color: "#F97316" }}
                  >
                    <svg width="24" height="24" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                      <rect x="6" y="5" width="4" height="14" rx="1" />
                      <rect x="14" y="5" width="4" height="14" rx="1" />
                    </svg>
                  </div>
                  <h2 className="text-lg font-bold mt-3">
                    {pauseReason === "camera_away" ? "Paused — no one at the desk" : "Paused — attention drifted"}
                  </h2>
                  <p className="text-sm mt-1.5 leading-relaxed" style={{ color: "#8B95A5" }}>
                    {pauseReason === "camera_away"
                      ? "The camera stayed off until you left. The video will resume automatically when your torso is back in frame."
                      : "You switched to a distraction during a study block. Come back to FocusLedger to resume."}
                  </p>
                  <p className="text-xs mt-3" style={{ color: "#5F6B7A" }}>
                    The focus dot stays honest. No minutes are credited while paused.
                  </p>
                </div>
              </div>
            )}

            {embedError && !pausedByDaemon && (
              <div
                className="absolute inset-x-0 bottom-0 p-4 text-sm"
                style={{ background: "linear-gradient(transparent, rgba(6,8,10,.95))", color: "#FDBA74" }}
                role="alert"
              >
                {embedError}
                {fallbackNote && <span className="block text-xs mt-1" style={{ color: "#8B95A5" }}>{fallbackNote}</span>}
              </div>
            )}
          </div>

          <div className="mt-4 flex flex-wrap items-start justify-between gap-3">
            <div className="min-w-0">
              <h1 className="text-lg sm:text-xl font-bold leading-snug break-words">
                {liveCourse?.title ?? "Clean Study Player"}
              </h1>
              <p className="text-xs mt-1 mono" style={{ color: "#5F6B7A" }}>
                {liveCourse?.playlist_or_video_id}
                {liveCourse && liveCourse.last_position_sec > 0 ? ` · resumes at ${formatClock(liveCourse.last_position_sec)}` : ""}
              </p>
            </div>
            {liveCourse && (
              <div className="flex items-center gap-2">
                <button className="btn btn-sm" onClick={togglePlay} disabled={pausedByDaemon}>
                  {playing ? "Pause" : "Play"}
                </button>
                <span className="chip" style={{ background: "#0D1116", borderColor: "#1F242E", color: "#CBD5E1" }}>
                  {liveCourse.completed ? "Completed" : "In progress"}
                </span>
              </div>
            )}
          </div>

          {fallbackNote && !embedError && (
            <p className="text-xs mt-3 leading-relaxed" style={{ color: "#8B95A5" }}>
              {fallbackNote}
            </p>
          )}
          <p className="text-[0.75rem] mt-3 leading-relaxed" style={{ color: "#3F4A59" }}>
            Resume position saves every 5 seconds. If the camera sees nobody for 20 seconds, or you switch to a
            distraction, FocusLedger pauses this player and resumes it when you return.{" "}
            <span aria-hidden="true">·</span> watch tick {watchTick}
          </p>
        </section>

        <aside className="min-w-0">
          <div className="rounded-2xl p-4" style={{ background: "#0D1116", border: "1px solid #1F242E" }}>
            <div className="flex items-center justify-between">
              <h2 className="text-sm font-bold">Course Shelf</h2>
              <span className="text-xs mono" style={{ color: "#5F6B7A" }}>
                {courses.length} item{courses.length === 1 ? "" : "s"}
              </span>
            </div>
            <p className="text-[0.75rem] mt-1" style={{ color: "#8B95A5" }}>
              {formatMinutes(totalFocus)} verified study watched
            </p>
            <div className="mt-3 space-y-2 max-h-[56vh] overflow-y-auto scroll-thin pr-1">
              {courses.length === 0 && (
                <p className="text-xs leading-relaxed" style={{ color: "#5F6B7A" }}>
                  Saved lectures appear here. Open the Clean Player from a YouTube rescue pill to add the first one.
                </p>
              )}
              {courses.map((item, index) => {
                const active = item.playlist_or_video_id === selectedId;
                return (
                  <button
                    key={item.playlist_or_video_id}
                    onClick={() => selectCourse(item.playlist_or_video_id)}
                    className="w-full text-left rounded-xl p-3 transition-colors focus-ring"
                    style={{
                      background: active ? "rgba(16,185,129,.1)" : "#11151B",
                      border: `1px solid ${active ? "rgba(16,185,129,.4)" : "#1B212B"}`,
                    }}
                    aria-current={active ? "true" : undefined}
                  >
                    <div className="flex items-start gap-2.5">
                      <span
                        className="mono text-[0.75rem] w-5 h-5 rounded-md flex items-center justify-center flex-none mt-0.5"
                        style={{
                          background: active ? "#10B981" : "#1C222C",
                          color: active ? "#04130d" : "#8B95A5",
                        }}
                      >
                        {item.completed ? "✓" : index + 1}
                      </span>
                      <div className="min-w-0">
                        <p className="text-xs font-semibold leading-snug line-clamp-2">{item.title}</p>
                        <p className="text-[0.75rem] mt-1 mono" style={{ color: "#5F6B7A" }}>
                          {item.completed ? "Completed" : item.last_position_sec > 0 ? `Resume ${formatClock(item.last_position_sec)}` : "Not started"}
                          {" · "}
                          {formatMinutes(item.verified_watch_min)}
                        </p>
                      </div>
                    </div>
                  </button>
                );
              })}
            </div>
            <button
              className="btn btn-sm w-full mt-3"
              onClick={() => {
                persistPosition(true);
                void api.listCourses().then((result) => setCourses(result.courses)).catch(() => undefined);
              }}
            >
              Refresh shelf
            </button>
          </div>
          <div
            className="rounded-2xl p-4 mt-3 text-[0.75rem] leading-relaxed"
            style={{ background: "rgba(16,185,129,.06)", border: "1px solid rgba(16,185,129,.18)", color: "#8B95A5" }}
          >
            <span className="dot dot-live mr-1.5" style={{ verticalAlign: "middle" }} />
            This window renders only the lecture player and your saved shelf. Search, recommendations, comments,
            and Shorts are intentionally absent.
          </div>
        </aside>
      </main>
    </div>
  );
}

function formatClock(totalSeconds: number): string {
  const seconds = Math.max(0, Math.floor(totalSeconds));
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return `${minutes}:${rest.toString().padStart(2, "0")}`;
}
