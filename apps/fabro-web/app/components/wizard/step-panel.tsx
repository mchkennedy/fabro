import type { FormEvent, ReactNode } from "react";
import { Link } from "react-router";
import { ArrowLeftIcon, ArrowRightIcon } from "@heroicons/react/16/solid";

import {
  ErrorMessage,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from "../ui";
import { Spinner } from "./spinner";

export function StepPanel({
  title,
  description,
  children,
  error,
  submitting,
  submitDisabled = false,
  titleAs: Title = "h1",
  submitLabel = "Continue",
  submittingLabel = "Saving...",
  backHref,
  secondaryAction,
  onSubmit,
}: {
  title: string;
  description: string;
  children: ReactNode;
  error: string | null;
  submitting: boolean;
  /** Disable the primary button while the step cannot be completed. */
  submitDisabled?: boolean;
  /** The heading level of the title, for pages that have their own h1. */
  titleAs?: "h1" | "h2";
  submitLabel?: string;
  submittingLabel?: string;
  backHref?: string;
  secondaryAction?: ReactNode;
  onSubmit: () => Promise<void>;
}) {
  return (
    // react-doctor-disable-next-line react-doctor/no-prevent-default -- Install wizard forms are client-side API steps with no meaningful non-JS endpoint.
    <form
      onSubmit={(event: FormEvent<HTMLFormElement>) => {
        event.preventDefault();
        if (submitting || submitDisabled) return;
        void onSubmit();
      }}
      className="space-y-8"
    >
      <header>
        <Title className="text-2xl font-semibold tracking-tight text-fg text-balance sm:text-[1.75rem]">
          {title}
        </Title>
        <p className="mt-3 max-w-[56ch] text-sm/6 text-fg-3 text-pretty">
          {description}
        </p>
      </header>
      <div className="space-y-5">{children}</div>
      {error ? <ErrorMessage message={error} /> : null}
      <div className="flex items-center justify-between gap-3 pt-2">
        {backHref ? (
          <Link to={backHref} className={SECONDARY_BUTTON_CLASS}>
            <ArrowLeftIcon className="size-4 shrink-0" />
            Back
          </Link>
        ) : (
          <span />
        )}
        <div className="flex items-center gap-3">
          {secondaryAction}
          <button type="submit" disabled={submitting || submitDisabled} className={PRIMARY_BUTTON_CLASS}>
            {submitting ? (
              <>
                <Spinner />
                {submittingLabel}
              </>
            ) : (
              <>
                {submitLabel}
                <ArrowRightIcon className="size-4 shrink-0" />
              </>
            )}
          </button>
        </div>
      </div>
    </form>
  );
}
