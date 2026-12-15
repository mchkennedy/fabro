// The rows and status labels shared by Settings → Integrations and the
// project integration panels.

import { useState } from "react";
import type { ReactNode } from "react";
import type {
  IntegrationStatus,
  SystemIntegrationStatus,
} from "@qltysh/fabro-api-client";

import { Row, Toggle } from "./settings-panel";

export function IntegrationRow({
  slug,
  name,
  help,
  children,
}: {
  slug: string;
  name: string;
  help: string;
  children: ReactNode;
}) {
  return (
    <Row
      title={
        <span className="flex items-center gap-4">
          <IntegrationLogo slug={slug} name={name} />
          <span className="flex min-w-0 flex-col">
            <span className="text-sm text-fg-2">{name}</span>
            <span className="text-xs/5 text-fg-3">{help}</span>
          </span>
        </span>
      }
    >
      {children}
    </Row>
  );
}

function IntegrationLogo({ slug, name }: { slug: string; name: string }) {
  const [failed, setFailed] = useState(false);
  const chip =
    "grid size-10 shrink-0 place-items-center rounded-md bg-ice-50 ring-1 ring-line-strong";

  if (failed) {
    const initial = name.charAt(0).toUpperCase() || "?";
    return (
      <span className={`${chip} text-base font-medium text-page`}>
        {initial}
      </span>
    );
  }

  return (
    <span className={chip}>
      <img
        alt=""
        src={`/images/integrations/${slug}.svg`}
        onError={() => setFailed(true)}
        className="size-7"
      />
    </span>
  );
}

export function IntegrationValue({
  status,
  detail,
}: {
  status: SystemIntegrationStatus;
  detail?: string;
}) {
  const label = status.status === "disabled" ? null : statusLabel(status.status);
  return (
    <span className="inline-flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
      <Toggle on={status.enabled} />
      {label ? (
        <RuntimeStatusLabel status={status.status}>{label}</RuntimeStatusLabel>
      ) : null}
      {detail ? (
        <span
          className="min-w-0 max-w-full truncate font-mono text-xs text-fg-3"
          title={detail}
        >
          {detail}
        </span>
      ) : null}
    </span>
  );
}

export function RuntimeStatusLabel({
  status,
  children,
}: {
  status: IntegrationStatus;
  children: ReactNode;
}) {
  const tone =
    status === "error" || status === "missing_credentials"
      ? "text-amber-500"
      : status === "connected"
        ? "text-emerald-500"
        : "text-fg-2";

  return <span className={tone}>{children}</span>;
}

export function statusLabel(status: IntegrationStatus): string {
  switch (status) {
    case "connected":
      return "Connected";
    case "connecting":
      return "Connecting";
    case "configured":
      return "Configured";
    case "error":
      return "Error";
    case "missing_credentials":
      return "Missing credentials";
    case "disabled":
      return "Disabled";
  }
}

/** A check that passed or needs attention, as a dot and a sentence. */
export function CheckLine({ ok, children }: { ok: boolean; children: ReactNode }) {
  return (
    <span className="inline-flex items-center gap-2 text-sm">
      <span
        className={`size-1.5 shrink-0 rounded-full ${ok ? "bg-emerald-400" : "bg-amber-500"}`}
        aria-hidden="true"
      />
      <span className={ok ? "text-fg-2" : "text-amber-500"}>{children}</span>
    </span>
  );
}
