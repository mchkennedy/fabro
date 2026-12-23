import { useMemo, useState } from "react";
import { Link } from "react-router";
import { ChevronDownIcon } from "@heroicons/react/16/solid";
import { ComputerDesktopIcon } from "@heroicons/react/24/outline";
import type { ServerSandboxProviderSettings } from "@qltysh/fabro-api-client";
import { BoatAccountPanel } from "../components/boat-account";
import { useMayConfigureServer } from "../lib/flags";
import { useSecrets, useServerSettings } from "../lib/queries";
import {
  Dot,
  Panel,
  PanelSkeleton,
  Row,
  SettingsPageIntro,
} from "../components/settings-panel";
import { plural } from "../lib/plural";
import {
  BOAT_PROVIDER,
  DAYTONA_PROVIDER,
  DOCKER_PROVIDER,
  LOCAL_PROVIDER,
  compareProviderKinds,
  providerLabel,
  type ProviderSettingsMap,
} from "../lib/environment-providers";

export function meta() {
  return [{ title: "Sandboxes — Fabro" }];
}

type SandboxProvider = {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  bundled: boolean;
  secretName?: string;
};

// The names of the secrets in the vault, or null while the list is not known
// (still loading, or it could not be read).
type StoredSecrets = ReadonlySet<string> | null;

const DESCRIPTION =
  "Runtime environments where workflow stages execute. Configured via settings.toml.";

// Display copy for the providers linked into the server. Any other kind is a
// sandbox-driver plugin configured under `server.sandbox.providers.<kind>`.
const BUNDLED_PROVIDER_COPY: Record<string, Omit<SandboxProvider, "id" | "enabled" | "bundled">> = {
  [LOCAL_PROVIDER]: {
    name: "Local",
    description: "Run stages directly on the Fabro host.",
  },
  [DOCKER_PROVIDER]: {
    name: "Docker",
    description: "Run stages in isolated Docker containers on the host daemon.",
  },
  [DAYTONA_PROVIDER]: {
    name: "Daytona",
    description: "Run stages in cloud sandboxes managed by Daytona.",
    secretName: "DAYTONA_API_KEY",
  },
  [BOAT_PROVIDER]: {
    name: "Boat",
    description: "Run stages on cloud machines managed by Boat.",
    secretName: "BOAT_API_KEY",
  },
};

function pluginDescription(settings: ServerSandboxProviderSettings): string {
  const path = settings.plugin?.path;
  return path
    ? `Sandbox plugin executable at ${path}.`
    : "Sandbox plugin executable resolved from PATH.";
}

export default function SettingsSandboxes() {
  const query = useServerSettings();
  const settings = query.data;
  const secrets = useSecrets();
  const storedSecrets: StoredSecrets = useMemo(
    () => (secrets.data ? new Set(secrets.data.data.map((secret) => secret.name)) : null),
    [secrets.data],
  );
  const boatEnabled = settings?.server.sandbox.providers[BOAT_PROVIDER]?.enabled ?? false;
  // Boat answers for its account only with a key. Without one the Providers
  // row offers to add it, so the account is not asked for; when the secret
  // list could not be read, the account request says what is wrong.
  const boatKeyStored = secrets.error
    ? true
    : (storedSecrets?.has(BUNDLED_PROVIDER_COPY[BOAT_PROVIDER].secretName ?? "") ?? false);

  return (
    <div className="space-y-6">
      <SettingsPageIntro description={DESCRIPTION} />
      {settings ? (
        <ProvidersPanel settings={settings.server.sandbox.providers} storedSecrets={storedSecrets} />
      ) : (
        <PanelSkeleton />
      )}
      {boatEnabled && boatKeyStored ? <BoatAccountPanel /> : null}
    </div>
  );
}

function ProvidersPanel({
  settings,
  storedSecrets,
}: {
  settings: ProviderSettingsMap;
  storedSecrets: StoredSecrets;
}) {
  const providers: SandboxProvider[] = useMemo(
    () =>
      Object.keys(settings)
        .sort(compareProviderKinds)
        .map((id) => {
          const entry = settings[id];
          const copy = BUNDLED_PROVIDER_COPY[id];
          return copy
            ? { id, enabled: entry.enabled, bundled: true, ...copy }
            : {
                id,
                enabled: entry.enabled,
                bundled: false,
                name: providerLabel(id),
                description: pluginDescription(entry),
              };
        }),
    [settings],
  );

  const { enabled, disabled } = useMemo(() => {
    const enabled: SandboxProvider[] = [];
    const disabled: SandboxProvider[] = [];
    for (const provider of providers) {
      if (provider.enabled) {
        enabled.push(provider);
      } else {
        disabled.push(provider);
      }
    }
    return { enabled, disabled };
  }, [providers]);

  const [showDisabled, setShowDisabled] = useState(false);
  const showDisabledRows = enabled.length === 0 || showDisabled;

  return (
    <Panel title="Providers">
      {enabled.map((provider) => (
        <ProviderRow key={provider.id} provider={provider} storedSecrets={storedSecrets} />
      ))}
      {showDisabledRows
        ? disabled.map((provider) => (
            <ProviderRow key={provider.id} provider={provider} storedSecrets={storedSecrets} />
          ))
        : null}
      {enabled.length > 0 && disabled.length > 0 ? (
        <button
          type="button"
          onClick={() => setShowDisabled((v) => !v)}
          aria-expanded={showDisabled}
          className="flex w-full items-center gap-1.5 px-4 py-3 text-left text-xs font-medium text-fg-muted hover:text-fg-3"
        >
          <ChevronDownIcon
            className={`size-4 h-lh shrink-0 transition-transform ${
              showDisabled ? "rotate-180" : ""
            }`}
          />
          {showDisabled ? "Hide" : "Show"} {disabled.length} disabled{" "}
          {plural(disabled.length, "provider", "providers")}
        </button>
      ) : null}
    </Panel>
  );
}

function ProviderRow({
  provider,
  storedSecrets,
}: {
  provider: SandboxProvider;
  storedSecrets: StoredSecrets;
}) {
  // A provider's key is missing only once the secret list says so: it is not
  // reported missing while the list is unknown.
  const keyMissing =
    provider.secretName != null && storedSecrets != null && !storedSecrets.has(provider.secretName);
  return (
    <Row
      title={
        <span className="flex items-center gap-4">
          <ProviderLogo provider={provider} />
          <span className="flex min-w-0 flex-col">
            <span className="text-sm text-fg-2">{provider.name}</span>
            <span className="text-xs/5 text-fg-3">{provider.description}</span>
          </span>
        </span>
      }
    >
      <ProviderStatus provider={provider} keyMissing={keyMissing} />
    </Row>
  );
}

function ProviderLogo({ provider }: { provider: SandboxProvider }) {
  const [failed, setFailed] = useState(false);
  const chip =
    "grid size-10 shrink-0 place-items-center rounded-md bg-ice-50 ring-1 ring-line-strong";
  const dim = provider.enabled ? "" : "opacity-60";

  if (provider.id === LOCAL_PROVIDER) {
    return (
      <span className={`${chip} text-page ${dim}`}>
        <ComputerDesktopIcon className="size-6" aria-hidden="true" />
      </span>
    );
  }

  if (failed || !provider.bundled) {
    return (
      <span className={`${chip} text-base font-medium text-page ${dim}`}>
        {provider.name.charAt(0)}
      </span>
    );
  }

  return (
    <span className={`${chip} text-page ${dim}`}>
      <img
        alt=""
        src={`/images/sandboxes/${provider.id}.svg`}
        onError={() => setFailed(true)}
        className="size-7"
      />
    </span>
  );
}

function ProviderStatus({
  provider,
  keyMissing,
}: {
  provider: SandboxProvider;
  keyMissing: boolean;
}) {
  // Adding the provider's key is a server secret: only an admin may.
  const mayConfigure = useMayConfigureServer();
  return (
    <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-1">
      <span className="inline-flex items-center gap-2">
        <Dot on={provider.enabled} />
        <span className={provider.enabled ? "text-fg" : "text-fg-muted"}>
          {provider.enabled ? "Enabled" : "Disabled"}
        </span>
      </span>
      {/* An enabled provider with no key refuses every run, so say what it
          lacks to everyone; a disabled one runs nothing either way. */}
      {keyMissing && provider.enabled ? (
        <span className="text-xs text-fg-muted">Needs {provider.secretName}</span>
      ) : null}
      {keyMissing && provider.secretName && mayConfigure ? (
        <Link
          to={`/settings/secrets/new?name=${encodeURIComponent(provider.secretName)}`}
          className="text-xs text-teal-500 hover:underline"
        >
          Add secret →
        </Link>
      ) : null}
    </span>
  );
}
