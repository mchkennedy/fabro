import { useRef, useState, type FormEvent, type ReactNode } from "react";
import { Dialog, DialogPanel, DialogTitle } from "@headlessui/react";

import type { ReleaseErrorView } from "../../lib/releases";
import { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from "../ui";
import { ReleaseError } from "./release-error";

/**
 * A dialog with a form that is sent once at a time. `onSubmit` closes the
 * dialog by returning, and keeps it open with the reason by throwing.
 */
export function FormDialog({
  title,
  description,
  submitLabel,
  pendingLabel = "Saving…",
  blocked = false,
  onSubmit,
  describeError,
  onClose,
  children,
}: {
  title: string;
  description?: ReactNode;
  submitLabel: string;
  pendingLabel?: string;
  /** Whether something is still missing. */
  blocked?: boolean;
  onSubmit: () => Promise<unknown>;
  describeError: (cause: unknown) => ReleaseErrorView;
  onClose: () => void;
  children: ReactNode;
}) {
  const inFlight = useRef(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<ReleaseErrorView | null>(null);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (inFlight.current || blocked) return;
    inFlight.current = true;
    setPending(true);
    setError(null);
    try {
      await onSubmit();
      onClose();
    } catch (cause) {
      setError(describeError(cause));
    } finally {
      inFlight.current = false;
      setPending(false);
    }
  }

  return (
    <Dialog
      open
      onClose={() => {
        if (!inFlight.current) onClose();
      }}
      className="relative z-50"
    >
      <div className="fixed inset-0 bg-black/60 backdrop-blur-sm" aria-hidden="true" />
      <div className="fixed inset-0 flex items-start justify-center overflow-y-auto px-4 pt-[12vh] pb-8">
        <DialogPanel className="w-full max-w-lg rounded-lg border border-line-strong bg-panel shadow-2xl shadow-black/40">
          <form onSubmit={(event) => void submit(event)} className="px-5 py-4">
            <DialogTitle className="text-sm font-semibold text-fg">{title}</DialogTitle>
            {description ? <p className="mt-1 text-sm/6 text-fg-3">{description}</p> : null}
            <div className="mt-4 space-y-4">
              {children}
              {error ? <ReleaseError error={error} /> : null}
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={onClose}
                disabled={pending}
                className={SECONDARY_BUTTON_CLASS}
              >
                Cancel
              </button>
              <button type="submit" disabled={pending || blocked} className={PRIMARY_BUTTON_CLASS}>
                {pending ? pendingLabel : submitLabel}
              </button>
            </div>
          </form>
        </DialogPanel>
      </div>
    </Dialog>
  );
}
