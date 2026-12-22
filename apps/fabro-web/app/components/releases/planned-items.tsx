import { useState, type ReactNode } from "react";
import { Link } from "react-router";
import { Menu, MenuButton, MenuItem, MenuItems } from "@headlessui/react";
import { EllipsisVerticalIcon, XMarkIcon } from "@heroicons/react/20/solid";
import type {
  PlannedItem,
  PlannedItemRun,
  PlanningCapabilities,
  Project,
  Release,
  UpdatePlannedItemRequest,
} from "@qltysh/fabro-api-client";

import { runStatusDisplay } from "../../data/runs";
import {
  ITEM_STATE_CLASSES,
  ITEM_STATE_HELP,
  ITEM_STATE_LABELS,
  PULL_REQUEST_STATE_LABELS,
  RUN_LINK_LABELS,
} from "../../lib/planning";
import { describeReleaseError } from "../../lib/releases";
import { LaunchDialog } from "../projects/launch-dialog";
import { useToast } from "../toast";
import { COMPACT_SECONDARY_BUTTON_CLASS, ConfirmDialog } from "../ui";
import { AttachRunDialog, ItemFormDialog, MoveItemDialog } from "./item-dialogs";
import { usePlanWrites } from "./use-plan-writes";

const MENU_ITEM_CLASS =
  "flex w-full items-center px-3 py-2 text-left text-sm text-fg-3 transition-colors data-focus:bg-overlay data-focus:text-fg data-focus:outline-hidden";

/** The items of a list, in order, with what may be done with them. */
export function PlannedItems({
  project,
  items,
  capabilities,
}: {
  project: Project;
  items: PlannedItem[];
  capabilities: PlanningCapabilities;
}) {
  return items.map((item) => {
    // An item of another release in the same list has places of its own.
    const siblings = items.filter((other) => other.release_id === item.release_id);
    const place = siblings.indexOf(item);
    return (
      <PlannedItemRow
        key={item.key}
        project={project}
        item={item}
        capabilities={capabilities}
        above={place > 0 ? place - 1 : undefined}
        below={place < siblings.length - 1 ? place + 1 : undefined}
      />
    );
  });
}

type OpenDialog = "start" | "edit" | "move" | "attach" | "delete";

/**
 * One planned item: how far it has got, its runs and their pull requests, and
 * the actions its provider allows. Starting work on it and attaching runs are
 * Fabro's own and always there. Without `capabilities` it is only shown.
 */
export function PlannedItemRow({
  project,
  item,
  capabilities,
  above,
  below,
  children,
}: {
  project: Project;
  item: PlannedItem;
  capabilities: PlanningCapabilities | null;
  /** The places before and after it, when there is another item to change with. */
  above?: number;
  below?: number;
  children?: ReactNode;
}) {
  const toast = useToast();
  const writes = usePlanWrites(project);
  const [dialog, setDialog] = useState<OpenDialog | null>(null);
  const [pending, setPending] = useState(false);
  const close = () => setDialog(null);

  async function run(action: () => Promise<unknown>, message?: string) {
    if (pending) return;
    setPending(true);
    try {
      await action();
      if (message) toast.push({ message });
    } catch (cause) {
      toast.push({ tone: "error", message: describeReleaseError(cause, project).message });
    } finally {
      setPending(false);
      close();
    }
  }

  const change = (request: UpdatePlannedItemRequest) =>
    void run(() => writes.update(item, request));

  return (
    <div className="px-4 py-3 text-sm">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <div className="min-w-0 flex-[1_1_14rem]">
          <div className="text-fg-2">
            {item.url ? (
              <a href={item.url} target="_blank" rel="noreferrer" className="hover:text-fg hover:underline">
                {item.title}
              </a>
            ) : (
              item.title
            )}
          </div>
          <div className="mt-0.5 flex flex-wrap gap-x-3 text-xs text-fg-3">
            {item.slug ? <span className="min-w-0 break-all font-mono">{item.slug}</span> : null}
            {item.shipped_in.length > 0 ? (
              <span>in {item.shipped_in.map((shipment) => shipment.tag).join(", ")}</span>
            ) : null}
          </div>
        </div>
        <span
          title={ITEM_STATE_HELP[item.state]}
          className={`w-20 shrink-0 text-xs font-medium ${ITEM_STATE_CLASSES[item.state]}`}
        >
          {ITEM_STATE_LABELS[item.state]}
        </span>
        {capabilities ? (
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              onClick={() => setDialog("start")}
              aria-label={`Start a workflow for ${item.title}`}
              className={COMPACT_SECONDARY_BUTTON_CLASS}
            >
              Start
            </button>
            <Menu as="div" className="relative">
              <MenuButton
                aria-label={`Actions for ${item.title}`}
                className="inline-flex size-7 items-center justify-center rounded text-fg-muted outline-teal-500 hover:bg-overlay hover:text-fg-2 focus-visible:outline-2"
              >
                <EllipsisVerticalIcon className="size-4" aria-hidden="true" />
              </MenuButton>
              <MenuItems
                anchor={{ to: "bottom end", gap: 4 }}
                className="z-30 w-52 rounded-md bg-panel py-1 shadow-xl shadow-black/40 outline-1 -outline-offset-1 outline-line-strong"
              >
                {capabilities.edit ? (
                  <Action label="Edit…" onClick={() => setDialog("edit")} />
                ) : null}
                {capabilities.reorder && above !== undefined ? (
                  <Action label="Move up" onClick={() => change({ position: above })} />
                ) : null}
                {capabilities.reorder && below !== undefined ? (
                  <Action label="Move down" onClick={() => change({ position: below })} />
                ) : null}
                {capabilities.assign ? (
                  <Action
                    label={item.release_id === null ? "Plan into a release…" : "Move to another release…"}
                    onClick={() => setDialog("move")}
                  />
                ) : null}
                {capabilities.assign && item.release_id !== null ? (
                  <Action
                    label="Unschedule"
                    onClick={() =>
                      void run(
                        () => writes.update(item, { release_id: null }),
                        `“${item.title}” is unscheduled.`,
                      )
                    }
                  />
                ) : null}
                <Action label="Attach a run…" onClick={() => setDialog("attach")} />
                {capabilities.delete ? (
                  <Action label="Delete…" danger onClick={() => setDialog("delete")} />
                ) : null}
              </MenuItems>
            </Menu>
          </div>
        ) : null}
      </div>
      {item.runs.length > 0 ? (
        <ul aria-label={`Runs of ${item.title}`} className="mt-2 space-y-1.5 border-l border-line pl-3">
          {item.runs.map((itemRun) => (
            <ItemRun
              key={itemRun.id}
              run={itemRun}
              onDetach={
                capabilities
                  ? () => void run(() => writes.detach(item, itemRun.id), "Run taken off the item.")
                  : undefined
              }
            />
          ))}
        </ul>
      ) : null}
      {children}
      {dialog === "start" ? <LaunchDialog project={project} item={item} onClose={close} /> : null}
      {dialog === "edit" ? <ItemFormDialog project={project} item={item} onClose={close} /> : null}
      {dialog === "move" ? <MoveItemDialog project={project} item={item} onClose={close} /> : null}
      {dialog === "attach" ? (
        <AttachRunDialog project={project} item={item} onClose={close} />
      ) : null}
      <ConfirmDialog
        open={dialog === "delete"}
        title={`Delete “${item.title}”?`}
        description="It is taken out of the plan for good. Its runs and pull requests are not touched."
        confirmLabel="Delete item"
        pendingLabel="Deleting…"
        pending={pending}
        onConfirm={() => void run(() => writes.remove(item), `“${item.title}” deleted.`)}
        onCancel={close}
      />
    </div>
  );
}

function Action({
  label,
  danger = false,
  onClick,
}: {
  label: string;
  danger?: boolean;
  onClick: () => void;
}) {
  return (
    <MenuItem>
      <button
        type="button"
        onClick={onClick}
        className={danger ? `${MENU_ITEM_CLASS} text-coral data-focus:text-coral` : MENU_ITEM_CLASS}
      >
        {label}
      </button>
    </MenuItem>
  );
}

function ItemRun({ run, onDetach }: { run: PlannedItemRun; onDetach?: () => void }) {
  const status = runStatusDisplay[run.status.kind];
  const link = RUN_LINK_LABELS[run.link];
  return (
    <li className="flex items-start gap-2 text-xs text-fg-3">
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-0.5">
        <Link
          to={`/runs/${encodeURIComponent(run.id)}`}
          className="min-w-0 max-w-full truncate text-mint hover:text-fg"
          title={run.title}
        >
          {run.title}
        </Link>
        {run.workflow ? <span className="font-mono">{run.workflow}</span> : null}
        <span className={status.text}>{status.label}</span>
        {run.pull_request ? (
          <a href={run.pull_request.url} target="_blank" rel="noreferrer" className="hover:text-fg">
            <span className="font-mono">#{run.pull_request.number}</span>{" "}
            {PULL_REQUEST_STATE_LABELS[run.pull_request.state]}
          </a>
        ) : null}
        {link ? <span className="text-fg-muted">{link}</span> : null}
      </div>
      {onDetach ? (
        <button
          type="button"
          onClick={onDetach}
          aria-label={`Take the run ${run.title} off this item`}
          title="Take this run off the item"
          className="inline-flex size-6 shrink-0 items-center justify-center rounded text-fg-muted hover:bg-overlay hover:text-fg-2 focus-visible:outline-2 focus-visible:outline-teal-500"
        >
          <XMarkIcon className="size-3.5" aria-hidden="true" />
        </button>
      ) : null}
    </li>
  );
}

/** The foot of a list of items: what is missing when it is empty, and adding one. */
export function AddItem({
  project,
  release,
  capabilities,
  empty,
}: {
  project: Project;
  release?: Release;
  capabilities: PlanningCapabilities;
  /** What to say when the list has nothing. */
  empty?: string;
}) {
  const [adding, setAdding] = useState(false);
  // An item that is made in a release is put into it as well.
  const allowed = capabilities.create && (release === undefined || capabilities.assign);
  if (!allowed && !empty) return null;
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-4 py-3">
      <span className="text-sm text-fg-muted">{empty ?? ""}</span>
      {allowed ? (
        <button
          type="button"
          onClick={() => setAdding(true)}
          className={COMPACT_SECONDARY_BUTTON_CLASS}
        >
          Add an item
        </button>
      ) : null}
      {adding ? (
        <ItemFormDialog project={project} release={release} onClose={() => setAdding(false)} />
      ) : null}
    </div>
  );
}
