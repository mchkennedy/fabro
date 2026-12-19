import type { ReactNode } from "react";

import { GitPullRequestIcon } from "./icons";
import { PullRequestStateIcon } from "./pull-request-control";

export function PullRequestChip({
  number,
  url,
  runId,
  className = "inline-flex items-center gap-1.5 font-mono text-xs text-fg-muted",
  iconClassName = "size-3",
  children,
}: {
  number: number;
  url?: string;
  /** The run that opened it; with one, the icon is coloured by its state. */
  runId?: string;
  className?: string;
  iconClassName?: string;
  children?: ReactNode;
}) {
  const content = (
    <>
      {runId ? (
        <PullRequestStateIcon runId={runId} className={iconClassName} />
      ) : (
        <GitPullRequestIcon className={iconClassName} />
      )}
      {`#${number}`}
      {children}
    </>
  );

  if (url == null) {
    return <span className={className}>{content}</span>;
  }

  return (
    <a
      href={url}
      target="_blank"
      rel="noreferrer"
      className={`${className} hover:text-fg`}
    >
      {content}
    </a>
  );
}
