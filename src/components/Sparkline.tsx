import React, { useId } from "react";

interface SparklineProps {
  data: number[];
  max?: number;
  height?: number;
  stroke: string;
  fillStart: string;
  unit?: string;
}

/**
 * Pure lightweight SVG area sparkline (zero Canvas/WebGL context allocations => zero leaks).
 */
export const Sparkline: React.FC<SparklineProps> = React.memo(
  ({ data, max, height = 56, stroke, fillStart, unit = "" }) => {
    const gradId = useId();
    const width = 240;
    const padY = 4;
    const innerH = height - padY * 2;

    if (!data.length) {
      return (
        <div
          style={{ height }}
          className="w-full rounded-lg bg-slate-950/50 border border-white/5 flex items-center justify-center text-[11px] text-slate-500 font-mono"
        >
          等待采样...
        </div>
      );
    }

    const effectiveMax =
      max ?? Math.max(1, ...data.map((v) => (Number.isFinite(v) ? v : 0))) * 1.15;

    const points = data.map((val, idx) => {
      const x =
        data.length === 1 ? width : (idx / (data.length - 1)) * width;
      const clamped = Math.max(0, Math.min(effectiveMax, val || 0));
      const y = padY + innerH - (clamped / effectiveMax) * innerH;
      return { x, y };
    });

    const linePath = points
      .map((p, i) => `${i === 0 ? "M" : "L"} ${p.x.toFixed(1)} ${p.y.toFixed(1)}`)
      .join(" ");

    const areaPath = `${linePath} L ${points[points.length - 1].x.toFixed(1)} ${height} L ${points[0].x.toFixed(1)} ${height} Z`;
    const latest = data[data.length - 1];

    return (
      <div className="relative w-full overflow-hidden rounded-lg bg-slate-950/60 border border-white/5">
        <svg
          viewBox={`0 0 ${width} ${height}`}
          preserveAspectRatio="none"
          className="w-full block"
          style={{ height }}
        >
          <defs>
            <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={fillStart} stopOpacity="0.32" />
              <stop offset="100%" stopColor={fillStart} stopOpacity="0.02" />
            </linearGradient>
          </defs>
          <path d={areaPath} fill={`url(#${gradId})`} />
          <path
            d={linePath}
            fill="none"
            stroke={stroke}
            strokeWidth="2"
            vectorEffect="non-scaling-stroke"
            strokeLinejoin="round"
            strokeLinecap="round"
          />
        </svg>
        <span className="absolute top-1 right-2 text-[10px] font-mono text-slate-400">
          {Number.isFinite(latest) ? latest.toFixed(1) : "0.0"}
          {unit}
        </span>
      </div>
    );
  }
);

Sparkline.displayName = "Sparkline";
