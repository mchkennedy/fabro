export type RunPhaseKind = "submitted" | "pending" | "runnable" | "initializing" | "bootstrap";

/** How a sandbox's bootstrap script ended; absent while it runs. */
export type BootstrapOutcome = "succeeded" | "skipped" | "failed";

/**
 * A slice of the run's timeline before its stages own it, from the platform
 * `run.lifecycle` records and the `sandbox.bootstrap.*` records
 * (`deriveRunPhasesFromStream`).
 */
export interface RunPhase {
  kind: RunPhaseKind;
  label: string;
  startMs: number;
  endMs: number | null;
  /** For the bootstrap phase: how the script ended. */
  outcome?: BootstrapOutcome;
  /** For the bootstrap phase: the last lines the script wrote, or its failure. */
  output?: string;
}
