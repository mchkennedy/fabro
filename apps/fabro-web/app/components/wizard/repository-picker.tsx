import { useState } from "react";
import {
  Combobox,
  ComboboxButton,
  ComboboxInput,
  ComboboxOption,
  ComboboxOptions,
} from "@headlessui/react";
import { CheckIcon, ChevronUpDownIcon } from "@heroicons/react/16/solid";
import type { RepoSummary } from "@qltysh/fabro-api-client";

import { useDebouncedValue } from "../../hooks/effects";
import { useRepositories } from "../../lib/queries";
import { INPUT_CLASS } from "../ui";

const SEARCH_DEBOUNCE_MS = 250;

/**
 * A searchable picker over the repositories the server's GitHub credential
 * reaches. Shared so other forms can pick a repository the same way.
 */
export function RepositoryPicker({
  value,
  onChange,
  label = "Repository",
}: {
  value: RepoSummary | null;
  onChange: (repository: RepoSummary | null) => void;
  label?: string;
}) {
  const [query, setQuery] = useState("");
  const debouncedQuery = useDebouncedValue(query.trim(), SEARCH_DEBOUNCE_MS);
  const repositories = useRepositories(debouncedQuery);
  const options = repositories.data?.data ?? [];

  return (
    <Combobox
      value={value}
      onChange={onChange}
      by={(a, b) => a?.slug === b?.slug}
      onClose={() => setQuery("")}
    >
      <div className="relative">
        <ComboboxInput
          aria-label={label}
          className={`${INPUT_CLASS} pr-10 font-mono`}
          displayValue={(repository: RepoSummary | null) => repository?.slug ?? ""}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Search owner/name"
          autoComplete="off"
          spellCheck={false}
        />
        <ComboboxButton
          aria-label="Show repositories"
          className="absolute inset-y-0 right-0 flex items-center px-3 text-fg-muted hover:text-fg-2"
        >
          <ChevronUpDownIcon className="size-4" />
        </ComboboxButton>
      </div>
      <ComboboxOptions
        anchor="bottom start"
        className="z-50 mt-1 max-h-72 w-(--input-width) overflow-y-auto rounded-lg border border-line-strong bg-panel p-1 shadow-2xl shadow-black/40 empty:invisible"
      >
        {repositories.error ? (
          <div className="px-3 py-2 text-sm text-fg-3">
            The repositories could not be loaded.
          </div>
        ) : options.length === 0 && !repositories.isLoading ? (
          <div className="px-3 py-2 text-sm text-fg-3">No repositories match.</div>
        ) : null}
        {options.map((repository) => (
          <ComboboxOption
            key={repository.slug}
            value={repository}
            disabled={repository.archived}
            className="group flex cursor-default items-center gap-2 rounded-md px-3 py-2 text-sm text-fg-2 select-none data-disabled:opacity-50 data-focus:bg-overlay-strong data-focus:text-fg"
          >
            <CheckIcon className="invisible size-4 shrink-0 text-teal-500 group-data-selected:visible" />
            <span className="min-w-0 flex-1 truncate font-mono">{repository.slug}</span>
            <RepositoryBadges repository={repository} />
          </ComboboxOption>
        ))}
      </ComboboxOptions>
    </Combobox>
  );
}

export function RepositoryBadges({ repository }: { repository: RepoSummary }) {
  return (
    <span className="flex shrink-0 items-center gap-1.5">
      <span className="rounded-sm bg-overlay-strong px-1.5 py-0.5 font-mono text-[11px] text-fg-3">
        {repository.private ? "Private" : "Public"}
      </span>
      <span
        className={`rounded-sm px-1.5 py-0.5 font-mono text-[11px] ${
          repository.archived
            ? "bg-overlay text-fg-muted"
            : repository.empty_hint
              ? "bg-amber/15 text-amber"
              : "bg-mint/15 text-mint"
        }`}
      >
        {repository.archived ? "Archived" : repository.empty_hint ? "Empty" : "Has code"}
      </span>
    </span>
  );
}
