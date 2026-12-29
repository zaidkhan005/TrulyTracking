import * as echarts from "echarts";
import type { EChartsOption } from "echarts";
import type { DailySummary } from "../lib/types";
import {
  CATEGORY_COLOR,
  CATEGORY_LABEL,
  COLORS,
  formatClock,
  formatMinutes,
  shortSubject,
} from "../lib/format";
import type {
  AttentionData,
  BurnoutData,
  HeatmapData,
  SankeyData,
  SubjectStat,
  TapeData,
} from "./analytics";

export interface ChartTheme {
  dark: boolean;
  ink: string;
  muted: string;
  line: string;
  panel: string;
  panelSoft: string;
}

export function themeFor(dark: boolean): ChartTheme {
  return {
    dark,
    ink: dark ? "#E5E7EB" : "#0F172A",
    muted: dark ? "#8B95A5" : "#64748B",
    line: dark ? "#1F242E" : "#D7DEE7",
    panel: dark ? "#13161C" : "#FFFFFF",
    panelSoft: dark ? "#171B22" : "#F8FAFC",
  };
}

const baseTooltip = (theme: ChartTheme) => ({
  backgroundColor: theme.panel,
  borderColor: theme.line,
  borderWidth: 1,
  textStyle: { color: theme.ink, fontSize: 12 },
  extraCssText: "border-radius:10px;box-shadow:0 10px 30px rgba(0,0,0,.25);",
});

export function sparklineOption(values: number[], color: string): EChartsOption {
  return {
    animation: false,
    grid: { left: 2, right: 2, top: 4, bottom: 2 },
    xAxis: { type: "category", show: false, data: values.map((_, index) => index) },
    yAxis: { type: "value", show: false, min: 0 },
    series: [
      {
        type: "line",
        data: values,
        smooth: 0.35,
        symbol: "none",
        lineStyle: { color, width: 2 },
        areaStyle: {
          color: new echarts.graphic.LinearGradient(0, 0, 0, 1, [
            { offset: 0, color: `${color}55` },
            { offset: 1, color: `${color}00` },
          ]),
        },
      },
    ],
  };
}

export function densityGaugeOption(value: number, theme: ChartTheme): EChartsOption {
  const tone = value >= 75 ? COLORS.focus : value >= 50 ? "#38BDF8" : value >= 30 ? COLORS.amber : COLORS.red;
  return {
    animationDuration: 600,
    series: [
      {
        type: "gauge",
        startAngle: 215,
        endAngle: -35,
        min: 0,
        max: 100,
        radius: "112%",
        center: ["50%", "62%"],
        progress: { show: true, width: 10, roundCap: true, itemStyle: { color: tone } },
        axisLine: { roundCap: true, lineStyle: { width: 10, color: [[1, theme.dark ? "#222834" : "#E2E8F0"]] } },
        pointer: { show: false },
        axisTick: { show: false },
        splitLine: { show: false },
        axisLabel: { show: false },
        anchor: { show: false },
        title: { show: false },
        detail: {
          valueAnimation: true,
          offsetCenter: [0, "-4%"],
          formatter: "{value}%",
          color: theme.ink,
          fontSize: 24,
          fontWeight: 700,
          fontFamily: "JetBrains Mono, ui-monospace, monospace",
        },
        data: [{ value: Math.round(value) }],
      },
    ],
  };
}

export function waterfallOption(summary: DailySummary, theme: ChartTheme): EChartsOption {
  const gross = summary.gross_desk_min;
  const away = summary.away_breaks_min;
  const leakage = summary.phone_leakage_min + summary.site_leakage_min;
  const afterAway = Math.max(0, gross - away);
  const afterLeak = Math.max(0, afterAway - leakage);
  const trueFocus = summary.true_net_focus_min;
  const neutral = Math.max(0, afterLeak - trueFocus);
  const categories = ["Gross desk", "− Breaks", "− Leakage", neutral > 0.5 ? "Neutral / split" : "− Other", "True focus"];
  const base = [0, afterAway, afterLeak, trueFocus, 0];
  const values = [gross, Math.min(away, gross), Math.min(leakage, afterAway), neutral, trueFocus];
  const colors = [COLORS.rest, "#94A3B8", COLORS.coral, "#38BDF8", COLORS.focus];
  return {
    animationDuration: 500,
    grid: { left: 96, right: 28, top: 12, bottom: 24, containLabel: false },
    tooltip: {
      ...baseTooltip(theme),
      trigger: "axis",
      axisPointer: { type: "shadow" },
      formatter: (params: unknown) => {
        const list = Array.isArray(params) ? params : [params];
        const index = (list[0] as { dataIndex: number }).dataIndex;
        return `<strong>${categories[index]}</strong><br/>${formatMinutes(values[index])}`;
      },
    },
    xAxis: {
      type: "value",
      axisLabel: { color: theme.muted, formatter: (value: number) => `${Math.round(value / 60)}h` },
      splitLine: { lineStyle: { color: theme.line, type: "dashed" } },
      axisLine: { show: false },
    },
    yAxis: {
      type: "category",
      inverse: true,
      data: categories,
      axisTick: { show: false },
      axisLine: { show: false },
      axisLabel: { color: theme.ink, fontSize: 11, fontWeight: 600 },
    },
    series: [
      {
        type: "bar",
        stack: "waterfall",
        silent: true,
        itemStyle: { color: "transparent" },
        emphasis: { disabled: true },
        data: base,
        barWidth: 18,
      },
      {
        type: "bar",
        stack: "waterfall",
        barWidth: 18,
        data: values.map((value, index) => ({
          value,
          itemStyle: { color: colors[index], borderRadius: 4 },
          label: {
            show: true,
            position: "right",
            color: theme.muted,
            fontSize: 11,
            fontFamily: "JetBrains Mono, ui-monospace, monospace",
            formatter: () => formatMinutes(value),
          },
        })),
      },
    ],
  };
}

interface TapeDatum {
  value: [number, number, number, number, number, number];
  itemStyle: { color: string };
  meta: {
    track: string;
    app: string;
    title: string;
    category: string;
    color: string;
    startLabel: string;
    endLabel: string;
    minutes: number;
  };
  name: string;
}

export function truthTapeOption(tape: TapeData, theme: ChartTheme): EChartsOption {
  const dayMinutes = (tape.dayEndMs - tape.dayStartMs) / 60000;
  const data: TapeDatum[] = tape.blocks.map((block) => ({
    value: [block.track, block.startMin, block.endMin, block.interval.start_utc, block.interval.end_utc, 0],
    itemStyle: { color: block.color },
    name: block.interval.app_or_domain,
    meta: {
      track: block.track === 0 ? "Desktop / Camera" : "Phone mirror",
      app: shortSubject(block.interval.app_or_domain),
      title: block.interval.window_title ?? "",
      category: CATEGORY_LABEL[block.interval.category],
      color: block.color,
      startLabel: formatClock(block.interval.start_utc),
      endLabel: formatClock(block.interval.end_utc),
      minutes: block.endMin - block.startMin,
    },
  }));
  return {
    animation: false,
    grid: { left: 118, right: 18, top: 20, bottom: 58 },
    tooltip: {
      ...baseTooltip(theme),
      trigger: "item",
      formatter: (params: unknown) => {
        const meta = (params as { data?: TapeDatum }).data?.meta;
        if (!meta) return "";
        return `<div style="min-width:190px;max-width:290px">
          <div style="font-size:10px;letter-spacing:.08em;text-transform:uppercase;color:${meta.color}">${meta.category} · ${meta.track}</div>
          <div style="font-weight:700;margin-top:3px;font-family:ui-monospace,monospace">${meta.app}</div>
          ${meta.title ? `<div style="opacity:.72;margin-top:2px;white-space:normal">${escapeHtml(meta.title)}</div>` : ""}
          <div style="margin-top:5px;opacity:.7;font-family:ui-monospace,monospace">${meta.startLabel} – ${meta.endLabel} · ${formatMinutes(meta.minutes)}</div>
        </div>`;
      },
    },
    xAxis: {
      type: "value",
      min: 0,
      max: dayMinutes,
      interval: 120,
      axisLine: { lineStyle: { color: theme.line } },
      axisTick: { show: false },
      splitLine: { lineStyle: { color: theme.line, type: "dashed", opacity: 0.7 } },
      axisLabel: {
        color: theme.muted,
        fontSize: 10,
        fontFamily: "JetBrains Mono, ui-monospace, monospace",
        formatter: (value: number) => formatClock(tape.dayStartMs + value * 60000),
      },
    },
    yAxis: {
      type: "category",
      inverse: true,
      data: ["Desktop / Camera", "Phone Mirror"],
      axisLine: { show: false },
      axisTick: { show: false },
      axisLabel: { color: theme.ink, fontSize: 11, fontWeight: 600, margin: 12 },
      splitArea: { show: true, areaStyle: { color: [theme.panelSoft, "transparent"] } },
    },
    dataZoom: [
      { type: "inside", xAxisIndex: 0, filterMode: "none" },
      {
        type: "slider",
        xAxisIndex: 0,
        filterMode: "none",
        height: 16,
        bottom: 12,
        borderColor: theme.line,
        backgroundColor: theme.panelSoft,
        fillerColor: "rgba(16,185,129,.18)",
        handleStyle: { color: COLORS.focus, borderColor: COLORS.focus },
        moveHandleStyle: { color: COLORS.focus },
        textStyle: { color: theme.muted, fontSize: 10 },
        dataBackground: { lineStyle: { color: theme.line }, areaStyle: { color: theme.line } },
        selectedDataBackground: { lineStyle: { color: COLORS.focus }, areaStyle: { color: "rgba(16,185,129,.2)" } },
      },
    ],
    series: [
      {
        type: "custom",
        clip: true,
        renderItem: (params: any, api: any) => {
          const track = Number(api.value(0));
          const start = api.coord([api.value(1), track]);
          const end = api.coord([api.value(2), track]);
          const band = api.size([0, 1])[1];
          const height = Math.max(5, band * 0.56);
          const width = Math.max(1.2, end[0] - start[0]);
          const rect = echarts.graphic.clipRectByRect(
            { x: start[0], y: start[1] - height / 2, width, height },
            {
              x: (params.coordSys as any).x,
              y: (params.coordSys as any).y,
              width: (params.coordSys as any).width,
              height: (params.coordSys as any).height,
            },
          );
          if (!rect) return null;
          return { type: "rect", shape: { ...rect, r: Math.min(3, width / 2) }, style: api.style() };
        },
        encode: { x: [1, 2], y: 0 },
        data,
      },
    ],
  };
}

export function heatmapOption(heat: HeatmapData, theme: ChartTheme): EChartsOption {
  const days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
  const data: [number, number, number][] = [];
  for (let day = 0; day < 7; day += 1) {
    for (let hour = 0; hour < 24; hour += 1) {
      const value = heat.density[day][hour];
      if (value !== null) data.push([hour, day, Math.round(value)]);
    }
  }
  return {
    tooltip: {
      ...baseTooltip(theme),
      formatter: (params: unknown) => {
        const [hour, day, value] = (params as { value: [number, number, number] }).value;
        return `<strong>${days[day]} ${String(hour).padStart(2, "0")}:00–${String(hour + 1).padStart(2, "0")}:00</strong><br/>Focus density ${value}% · ${formatMinutes(heat.focusMin[day][hour])} focus / ${formatMinutes(heat.grossMin[day][hour])} desk`;
      },
    },
    grid: { left: 42, right: 14, top: 10, bottom: 48 },
    xAxis: {
      type: "category",
      data: Array.from({ length: 24 }, (_, hour) => String(hour).padStart(2, "0")),
      axisTick: { show: false },
      axisLine: { show: false },
      axisLabel: { color: theme.muted, fontSize: 9, interval: 1 },
      splitArea: { show: false },
    },
    yAxis: {
      type: "category",
      data: days,
      inverse: true,
      axisTick: { show: false },
      axisLine: { show: false },
      axisLabel: { color: theme.ink, fontSize: 10, fontWeight: 600 },
    },
    visualMap: {
      min: 0,
      max: 100,
      calculable: false,
      orient: "horizontal",
      left: "center",
      bottom: 4,
      itemWidth: 10,
      itemHeight: 120,
      textStyle: { color: theme.muted, fontSize: 10 },
      inRange: { color: theme.dark ? ["#17202B", "#0F5E53", "#10B981"] : ["#E2E8F0", "#6EE7B7", "#059669"] },
      text: ["100% focus", "0%"],
    },
    series: [
      {
        type: "heatmap",
        data,
        progressive: 300,
        itemStyle: { borderColor: theme.panel, borderWidth: 2, borderRadius: 3 },
        emphasis: { itemStyle: { borderColor: theme.ink, borderWidth: 1 } },
      },
    ],
  };
}

export function attentionHistogramOption(attention: AttentionData, theme: ChartTheme): EChartsOption {
  return {
    tooltip: { ...baseTooltip(theme), trigger: "axis", axisPointer: { type: "shadow" } },
    grid: { left: 38, right: 14, top: 18, bottom: 34 },
    xAxis: {
      type: "category",
      data: attention.sessionLengths.map((bucket) => bucket.label),
      axisLine: { lineStyle: { color: theme.line } },
      axisTick: { show: false },
      axisLabel: { color: theme.muted, fontSize: 10 },
    },
    yAxis: {
      type: "value",
      minInterval: 1,
      axisLabel: { color: theme.muted, fontSize: 10 },
      splitLine: { lineStyle: { color: theme.line, type: "dashed" } },
    },
    series: [
      {
        type: "bar",
        barWidth: "54%",
        data: attention.sessionLengths.map((bucket, index) => ({
          value: bucket.count,
          itemStyle: {
            color: [COLORS.rest, "#38BDF8", COLORS.focus, "#059669", "#047857", "#065F46"][index],
            borderRadius: [5, 5, 0, 0],
          },
        })),
        label: { show: true, position: "top", color: theme.muted, fontSize: 10 },
      },
    ],
  };
}

export function pickupCurveOption(attention: AttentionData, theme: ChartTheme): EChartsOption {
  return {
    tooltip: {
      ...baseTooltip(theme),
      trigger: "axis",
      formatter: (params: unknown) => {
        const list = Array.isArray(params) ? params : [params];
        const point = list[0] as { dataIndex: number; value: number };
        const entry = attention.pickupCurve[point.dataIndex];
        return `<strong>${entry.threshold} min after starting</strong><br/>${entry.pct.toFixed(0)}% of sessions have no phone pickup yet (${entry.sessions}/${attention.sessionCount})`;
      },
    },
    grid: { left: 40, right: 14, top: 18, bottom: 34 },
    xAxis: {
      type: "category",
      boundaryGap: false,
      data: attention.pickupCurve.map((point) => `+${point.threshold}m`),
      axisLine: { lineStyle: { color: theme.line } },
      axisTick: { show: false },
      axisLabel: { color: theme.muted, fontSize: 10 },
    },
    yAxis: {
      type: "value",
      min: 0,
      max: 100,
      axisLabel: { color: theme.muted, fontSize: 10, formatter: "{value}%" },
      splitLine: { lineStyle: { color: theme.line, type: "dashed" } },
    },
    series: [
      {
        type: "line",
        smooth: 0.3,
        symbolSize: 6,
        data: attention.pickupCurve.map((point) => Math.round(point.pct)),
        lineStyle: { color: COLORS.coral, width: 2.5 },
        itemStyle: { color: COLORS.coral, borderColor: theme.panel, borderWidth: 2 },
        areaStyle: {
          color: new echarts.graphic.LinearGradient(0, 0, 0, 1, [
            { offset: 0, color: "rgba(249,115,22,.28)" },
            { offset: 1, color: "rgba(249,115,22,0)" },
          ]),
        },
      },
    ],
  };
}

export function sankeyOption(sankey: SankeyData, theme: ChartTheme): EChartsOption {
  return {
    tooltip: {
      ...baseTooltip(theme),
      trigger: "item",
      triggerOn: "mousemove",
      formatter: (params: any) =>
        params.dataType === "edge"
          ? `${params.data.source} → ${params.data.target}<br/><strong>${params.data.value}</strong> leakage episode${params.data.value === 1 ? "" : "s"}`
          : `${params.name}`,
    },
    series: [
      {
        type: "sankey",
        left: 12,
        right: 104,
        top: 12,
        bottom: 12,
        nodeWidth: 12,
        nodeGap: 10,
        emphasis: { focus: "adjacency" },
        data: sankey.nodes.map((node, index) => ({
          name: node.name,
          itemStyle: {
            color: index % 2 === 0 ? COLORS.focus : COLORS.coral,
            borderWidth: 0,
          },
        })),
        links: sankey.links,
        lineStyle: { color: "gradient", curveness: 0.5, opacity: 0.4 },
        label: { color: theme.ink, fontSize: 11, fontWeight: 600 },
      },
    ],
  };
}

export function burnoutRadarOption(burnout: BurnoutData, theme: ChartTheme): EChartsOption {
  return {
    tooltip: { ...baseTooltip(theme), trigger: "item" },
    legend: {
      bottom: 0,
      textStyle: { color: theme.muted, fontSize: 10 },
      data: ["Last 30 days", "Previous 30 days"],
      itemWidth: 12,
      itemHeight: 8,
    },
    radar: {
      center: ["50%", "46%"],
      radius: "64%",
      splitNumber: 4,
      indicator: burnout.radar.indicator,
      axisName: { color: theme.muted, fontSize: 10 },
      splitLine: { lineStyle: { color: theme.line } },
      splitArea: { areaStyle: { color: ["transparent", theme.panelSoft] } },
      axisLine: { lineStyle: { color: theme.line } },
    },
    series: [
      {
        type: "radar",
        symbolSize: 4,
        data: [
          {
            value: burnout.radar.current.map((value) => Math.round(value)),
            name: "Last 30 days",
            lineStyle: { color: COLORS.focus, width: 2 },
            itemStyle: { color: COLORS.focus },
            areaStyle: { color: "rgba(16,185,129,.22)" },
          },
          {
            value: burnout.radar.previous.map((value) => Math.round(value)),
            name: "Previous 30 days",
            lineStyle: { color: COLORS.rest, width: 1.5, type: "dashed" },
            itemStyle: { color: COLORS.rest },
            areaStyle: { color: "rgba(100,116,139,.08)" },
          },
        ],
      },
    ],
  };
}

export function treemapOption(stats: SubjectStat[], theme: ChartTheme): EChartsOption {
  const focus = stats.filter((stat) => stat.focusMin > 0.05);
  const palette = ["#10B981", "#0D9488", "#059669", "#34D399", "#14B8A6", "#047857", "#6EE7B7", "#38BDF8"];
  return {
    tooltip: {
      ...baseTooltip(theme),
      formatter: (params: any) =>
        `<strong>${escapeHtml(params.name)}</strong><br/>${formatMinutes(params.value)} true focus<br/><span style="opacity:.7">${params.data?.ruleLabel ?? "Unclassified"}${params.data?.leakage > 0 ? ` · ${formatMinutes(params.data.leakage)} leakage` : ""}</span>`,
    },
    series: [
      {
        type: "treemap",
        left: 0,
        right: 0,
        top: 0,
        bottom: 0,
        roam: false,
        nodeClick: false,
        breadcrumb: { show: false },
        label: { show: true, formatter: "{b}", color: "#04130d", fontSize: 11, fontWeight: 700 },
        upperLabel: { show: false },
        itemStyle: { borderColor: theme.panel, borderWidth: 2, gapWidth: 2, borderRadius: 6 },
        data: focus.map((stat, index) => ({
          name: stat.subject,
          value: Math.round(stat.focusMin * 10) / 10,
          itemStyle: { color: palette[index % palette.length] },
          ruleLabel: stat.rule ? stat.rule.label : "Untagged",
          leakage: stat.leakageMin,
        })),
      },
    ],
  };
}

function escapeHtml(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

/** Small deterministic color helper for non-ECharts bars and chips. */
export function categoryColor(category: keyof typeof CATEGORY_COLOR): string {
  return CATEGORY_COLOR[category];
}
