import { Link } from "react-router";
import type { Environment } from "@qltysh/fabro-api-client";

import { providerLabel } from "../../lib/environment-providers";
import { projectEnvironments } from "../../lib/projects";
import { INPUT_CLASS } from "../ui";

/** The Docker, Daytona or Boat environment a project's runs use. */
export function ProjectEnvironmentSelect({
  value,
  onChange,
  environments,
  loading = false,
  error = false,
}: {
  value: string;
  onChange: (id: string) => void;
  environments: Environment[] | undefined;
  loading?: boolean;
  error?: boolean;
}) {
  const compatible = projectEnvironments(environments);
  const missing = value !== "" && !compatible.some((environment) => environment.id === value);
  return (
    <div className="space-y-2">
      <select
        name="environment_id"
        aria-label="Project environment"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        disabled={loading || error || compatible.length === 0}
        className={`${INPUT_CLASS} font-mono`}
      >
        <option value="">{loading ? "Loading environments…" : "Select an environment…"}</option>
        {missing ? (
          <option value={value} disabled>
            {value} (unavailable)
          </option>
        ) : null}
        {compatible.map((environment) => (
          <option key={environment.id} value={environment.id}>
            {environment.id} · {providerLabel(environment.provider)}
          </option>
        ))}
      </select>
      {error ? (
        <p className="text-xs leading-relaxed text-coral">
          Couldn&apos;t load environments. Refresh the page and try again.
        </p>
      ) : !loading && compatible.length === 0 ? (
        <p className="text-xs leading-relaxed text-fg-muted">
          No Docker, Daytona or Boat environments are available.{" "}
          <Link to="/settings/environments" className="text-mint hover:text-fg">
            Create an environment
          </Link>{" "}
          first.
        </p>
      ) : missing ? (
        <p className="text-xs leading-relaxed text-coral">
          This environment is no longer available. Choose another one.
        </p>
      ) : null}
    </div>
  );
}
