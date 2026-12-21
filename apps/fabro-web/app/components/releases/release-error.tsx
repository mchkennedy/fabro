import { Link } from "react-router";

import type { ReleaseErrorView } from "../../lib/releases";

/** Why the server refused, and where to put it right. */
export function ReleaseError({ error }: { error: ReleaseErrorView }) {
  return (
    <p
      role="alert"
      className="rounded-md bg-coral/10 px-3 py-2 text-sm/6 text-fg-2 outline-1 -outline-offset-1 outline-coral/40"
    >
      {error.message}
      {error.link ? (
        <>
          {" "}
          <Link to={error.link.to} className="font-medium text-mint hover:text-fg">
            {error.link.label}
          </Link>
        </>
      ) : null}
    </p>
  );
}
