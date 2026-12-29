import { useEffect, useRef } from "react";
import * as echarts from "echarts";
import type { EChartsOption, ECharts } from "echarts";

interface EChartProps {
  option: EChartsOption;
  className?: string;
  style?: React.CSSProperties;
  /** Called with cursor x offset (px) and the timestamp under the cursor, if supplied. */
  onZrMove?: (offsetX: number, offsetY: number, chart: ECharts) => void;
  onClick?: (params: unknown) => void;
  ariaLabel?: string;
}

/**
 * Small, dependency-free ECharts binding. Resizes with its container and
 * follows the dashboard's dark/light theme through CSS variables.
 */
export function EChart({ option, className, style, onZrMove, onClick, ariaLabel }: EChartProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const chartRef = useRef<ECharts | null>(null);
  const hoverRef = useRef(onZrMove);
  const clickRef = useRef(onClick);
  hoverRef.current = onZrMove;
  clickRef.current = onClick;

  useEffect(() => {
    const element = containerRef.current;
    if (!element) return;
    const chart = echarts.init(element, undefined, { renderer: "canvas" });
    chartRef.current = chart;

    const zr = chart.getZr();
    const handleMove = (event: { offsetX: number; offsetY: number }) => {
      hoverRef.current?.(event.offsetX, event.offsetY, chart);
    };
    const handleLeave = () => hoverRef.current?.(-1, -1, chart);
    zr.on("mousemove", handleMove);
    zr.on("globalout", handleLeave);
    chart.on("click", (params) => clickRef.current?.(params));

    const observer = new ResizeObserver(() => chart.resize());
    observer.observe(element);
    return () => {
      observer.disconnect();
      zr.off("mousemove", handleMove);
      zr.off("globalout", handleLeave);
      chart.dispose();
      chartRef.current = null;
    };
  }, []);

  useEffect(() => {
    const chart = chartRef.current;
    if (!chart) return;
    // ECharts' aria module adds a spoken summary of the series to the canvas.
    // Callers can override it, but every chart gets a description by default.
    chart.setOption(
      { aria: { enabled: true }, ...option },
      { notMerge: true, lazyUpdate: false },
    );
  }, [option]);

  return (
    <div
      ref={containerRef}
      className={`focus-ring rounded-xl ${className ?? ""}`}
      style={{ width: "100%", height: "100%", minHeight: 120, ...style, cursor: onClick ? "pointer" : undefined }}
      role="img"
      tabIndex={0}
      aria-label={ariaLabel ?? "Chart"}
    />
  );
}
