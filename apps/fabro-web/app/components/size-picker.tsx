import type { SandboxSize } from "@qltysh/fabro-api-client";

import { useSandboxProviderSizes } from "../lib/queries";

/** The size a Boat environment with none set starts. */
export const DEFAULT_BOAT_SIZE = "default";

/** An hourly price in micro-dollars, to the tenth of a cent: `$0.036/h`. */
export function formatHourlyPrice(usdMicros: number | null | undefined): string | null {
  if (usdMicros == null) return null;
  const dollars = usdMicros / 1_000_000;
  const digits = dollars < 1 ? 3 : 2;
  return `$${dollars.toFixed(digits)}/h`;
}

/** A size's shape: `4 vCPU · 8 GB · 51 GB disk`. */
export function sizeShape(size: SandboxSize): string {
  return `${size.cpu} vCPU · ${size.memory_gb} GB · ${size.disk_gb} GB disk`;
}

interface SizePickerProps {
  sizes:    readonly SandboxSize[];
  /** The environment's size; `null` is the provider's default. */
  value:    string | null;
  onChange: (size: string) => void;
}

/**
 * One option per size, with its shape and price. A size the account may
 * not start is disabled and says why, unless the environment already has
 * it, so a saved choice stays visible.
 */
export function SizePicker({ sizes, value, onChange }: SizePickerProps) {
  const selected = value ?? DEFAULT_BOAT_SIZE;
  return (
    <div role="radiogroup" aria-label="Machine size" className="grid gap-2 sm:grid-cols-2">
      {sizes.map((size) => {
        const active = size.name === selected;
        const disabled = !size.available && !active;
        const price = formatHourlyPrice(size.hourly_usd_micros);
        return (
          <button
            key={size.name}
            type="button"
            role="radio"
            aria-checked={active}
            disabled={disabled}
            onClick={() => onChange(size.name)}
            className={`rounded-lg px-3 py-2 text-left outline-1 -outline-offset-1 transition-colors focus-visible:outline-2 focus-visible:outline-teal-500 disabled:cursor-not-allowed disabled:opacity-50 ${
              active ? "bg-overlay outline-teal-500" : "outline-white/10 hover:bg-overlay"
            }`}
          >
            <div className="flex items-baseline justify-between gap-2">
              <span className="text-sm font-medium text-fg">{size.label}</span>
              {price && <span className="font-mono text-xs text-fg-3">{price}</span>}
            </div>
            <div className="text-xs text-fg-3">{sizeShape(size)}</div>
            {!size.available && (
              <div className="mt-1 text-xs text-amber">
                {size.reason ? `Not available: ${size.reason}` : "Not available on this account"}
              </div>
            )}
          </button>
        );
      })}
    </div>
  );
}

/** The picker over the provider's sizes as the server reads them. */
export function ProviderSizePicker({
  provider,
  value,
  onChange,
}: {
  provider: string;
  value:    string | null;
  onChange: (size: string) => void;
}) {
  const query = useSandboxProviderSizes(provider);
  if (query.error) {
    const message = query.error instanceof Error ? query.error.message : String(query.error);
    return (
      <p className="text-xs/5 text-fg-3">
        Could not read the sizes: {message}. The environment keeps{" "}
        <span className="font-mono">{value ?? DEFAULT_BOAT_SIZE}</span>.
      </p>
    );
  }
  if (!query.data) {
    return <p className="text-xs/5 text-fg-3">Loading sizes…</p>;
  }
  return <SizePicker sizes={query.data.data} value={value} onChange={onChange} />;
}
