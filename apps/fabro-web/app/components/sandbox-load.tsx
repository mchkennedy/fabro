import type { SandboxMetricPoint, SandboxMetrics } from "@qltysh/fabro-api-client";

const WIDTH = 240;
const HEIGHT = 48;
const PAD = 2;

interface LoadSample {
  at:      string;
  percent: number;
}

/** The points of one measure that the provider reported, oldest first. */
export function loadSamples(
  series: readonly SandboxMetricPoint[],
  measure: (point: SandboxMetricPoint) => number | null | undefined,
): LoadSample[] {
  return series.flatMap((point) => {
    const percent = measure(point);
    return percent == null ? [] : [{ at: point.ts, percent: Math.min(100, Math.max(0, percent)) }];
  });
}

function formatClock(iso: string): string {
  return new Date(iso).toLocaleTimeString("en-US", { hour: "2-digit", minute: "2-digit" });
}

/**
 * One measure as a line on a fixed 0-100% scale, so CPU and memory read on
 * the same terms. Each sample has a hover target carrying its time and value.
 */
function LoadChart({ label, samples }: { label: string; samples: LoadSample[] }) {
  if (!samples.length) return null;
  const step = (WIDTH - PAD * 2) / Math.max(samples.length - 1, 1);
  const x = (index: number) => PAD + index * step;
  const y = (percent: number) => HEIGHT - PAD - (percent / 100) * (HEIGHT - PAD * 2);
  const points = samples.map((sample, index) => `${x(index).toFixed(1)},${y(sample.percent).toFixed(1)}`);
  const current = samples[samples.length - 1];
  return (
    <div className="px-4 py-3">
      <div className="mb-1.5 flex items-baseline justify-between text-xs">
        <span className="text-fg-3">{label}</span>
        <span className="font-mono tabular-nums text-fg-2">{Math.round(current.percent)}%</span>
      </div>
      <svg
        role="img"
        aria-label={`${label}, last hour: now ${Math.round(current.percent)}%`}
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        preserveAspectRatio="none"
        className="h-12 w-full overflow-visible text-teal-500"
      >
        <line x1={0} x2={WIDTH} y1={HEIGHT - PAD} y2={HEIGHT - PAD} className="stroke-line" strokeWidth="1" />
        <polyline
          points={points.join(" ")}
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinejoin="round"
          strokeLinecap="round"
          vectorEffect="non-scaling-stroke"
        />
        {samples.map((sample, index) => (
          <rect
            key={sample.at}
            x={x(index) - step / 2}
            y={0}
            width={Math.max(step, 4)}
            height={HEIGHT}
            fill="transparent"
          >
            <title>{`${formatClock(sample.at)} · ${Math.round(sample.percent)}%`}</title>
          </rect>
        ))}
      </svg>
    </div>
  );
}

/** CPU and memory over the last hour, as the provider samples them. */
export function SandboxLoad({ metrics }: { metrics: SandboxMetrics }) {
  const cpu = loadSamples(metrics.series, (point) => point.cpu_pct);
  const memory = loadSamples(metrics.series, (point) => point.mem_pct);
  if (!cpu.length && !memory.length) return null;
  return (
    <div className="border-t border-line">
      <LoadChart label="CPU" samples={cpu} />
      <LoadChart label="Memory" samples={memory} />
    </div>
  );
}
