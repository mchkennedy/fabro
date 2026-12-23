import {
  CloseButton,
  Disclosure,
  DisclosureButton,
  DisclosurePanel,
  Menu,
  MenuButton,
  MenuItem,
  MenuItems,
  Popover,
  PopoverButton,
  PopoverPanel,
} from "@headlessui/react";
import {
  Bars3Icon,
  ChatBubbleLeftEllipsisIcon,
  XMarkIcon,
} from "@heroicons/react/24/outline";
import type { AttentionItem } from "@qltysh/fabro-api-client";
import { Link, Outlet, useLocation, useMatches } from "react-router";
import {
  ATTENTION_KIND_CLASSES,
  attentionKey,
  attentionLabel,
  attentionPath,
} from "../components/projects/attention-panel";
import { ErrorState } from "../components/state";
import { TooltipProvider } from "../components/ui";
import { DemoModeProvider } from "../lib/demo-mode";
import { AdminProvider, FlagsProvider } from "../lib/flags";
import { useAttention, useAuthMe } from "../lib/queries";
import { navigation } from "./navigation";

const ATTENTION_REFRESH_MS = 30_000;

/** The attention items a person can unblock now: questions, approvals, and the
 * releases to cut or to merge. Failures stay on the projects pages; they are
 * not waiting on anyone. */
export function waitingOnInput(items: readonly AttentionItem[]): AttentionItem[] {
  return items.filter((item) => item.kind !== "failed");
}

/** `2 runs are waiting for input`, `3 runs and releases are waiting for a person` */
function waitingLabel(waiting: readonly AttentionItem[]): string {
  const count = waiting.length;
  const releases = waiting.filter((item) => item.release_id !== null).length;
  if (releases === 0) return `${count} ${count === 1 ? "run is" : "runs are"} waiting for input`;
  if (releases < count) return `${count} runs and releases are waiting for a person`;
  return `${count} ${count === 1 ? "release is" : "releases are"} waiting for a person`;
}

/** Amber count of runs and releases waiting on a person, opening a list of
 * them. Hidden when nothing waits. */
export function AttentionBadge() {
  const attention = useAttention({ refreshInterval: ATTENTION_REFRESH_MS });
  const waiting = waitingOnInput(attention.data?.data ?? []);
  if (waiting.length === 0) return null;
  const label = waitingLabel(waiting);
  return (
    <Popover className="relative">
      <PopoverButton
        aria-label={label}
        title={label}
        className="inline-flex items-center gap-1.5 rounded-full bg-amber/15 px-2.5 py-1 text-xs font-medium text-amber outline-1 -outline-offset-1 outline-amber/30 transition-colors hover:bg-amber/25 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-amber"
      >
        <ChatBubbleLeftEllipsisIcon className="size-4" aria-hidden="true" />
        <span className="tabular-nums">{waiting.length}</span>
      </PopoverButton>
      <PopoverPanel
        anchor={{ to: "bottom end", gap: 8 }}
        className="z-30 w-80 max-w-[calc(100vw-2rem)] rounded-md bg-panel py-1 shadow-xl shadow-black/40 outline-1 -outline-offset-1 outline-line-strong"
      >
        <p className="px-4 pt-2 pb-1 text-xs font-medium text-fg-muted">Waiting for a person</p>
        <ul>
          {waiting.map((item) => (
            <li key={attentionKey(item)}>
              <CloseButton
                as={Link}
                to={attentionPath(item)}
                className="block px-4 py-2 text-sm transition-colors hover:bg-overlay focus-visible:bg-overlay focus-visible:outline-hidden"
              >
                <span className="flex items-baseline justify-between gap-3">
                  <span className="min-w-0 truncate text-fg-2">{item.title}</span>
                  <span className={`shrink-0 text-xs font-medium ${ATTENTION_KIND_CLASSES[item.kind]}`}>
                    {attentionLabel(item)}
                  </span>
                </span>
                <span className="block truncate text-xs text-fg-3">
                  {item.workflow ? `${item.workflow} · ` : ""}
                  {item.summary}
                </span>
              </CloseButton>
            </li>
          ))}
        </ul>
        <div className="border-t border-line px-4 pt-2 pb-1.5">
          <CloseButton
            as={Link}
            to="/projects"
            className="text-xs text-fg-3 hover:text-fg"
          >
            All projects
          </CloseButton>
        </div>
      </PopoverPanel>
    </Popover>
  );
}

function activeFor(item: (typeof navigation)[number], pathname: string): boolean {
  return pathname.startsWith(item.href);
}

function classNames(...classes: Array<string | false | null | undefined>) {
  return classes.filter(Boolean).join(" ");
}

export default function AppShell() {
  const { data: auth, error, isLoading } = useAuthMe();
  const { pathname } = useLocation();
  const matches = useMatches();

  if (isLoading && !auth) {
    return <div className="min-h-full bg-page" />;
  }

  if (error || !auth) {
    return (
      <div className="min-h-full bg-page py-12">
        <ErrorState
          title="Couldn't load your session"
          description="Refresh the page or sign in again."
        />
      </div>
    );
  }

  const { user, provider, demoMode, flags, is_admin: isAdmin } = auth;
  const currentNav = navigation.find((item) => activeFor(item, pathname));
  const title = currentNav?.name ?? "";
  const lastMatch = matches[matches.length - 1];
  const handle = lastMatch?.handle as { headerExtra?: React.ReactNode } | undefined;
  const headerExtra = handle?.headerExtra;
  const hideHeader = matches.some((m) => (m.handle as { hideHeader?: boolean } | undefined)?.hideHeader);
  const hideTitle = matches.some((m) => (m.handle as { hideTitle?: boolean } | undefined)?.hideTitle);
  const wide = matches.some((m) => (m.handle as { wide?: boolean } | undefined)?.wide);
  const fullHeight = matches.some(
    (m) => (m.handle as { fullHeight?: boolean } | undefined)?.fullHeight,
  );
  const maxWidth = wide ? "" : "max-w-5xl";

  return (
    <DemoModeProvider value={demoMode}>
    <FlagsProvider value={flags}>
    <AdminProvider value={isAdmin}>
    <TooltipProvider>
    <div
      className={classNames(
        "isolate",
        fullHeight ? "flex h-dvh flex-col" : "min-h-full",
      )}
    >
      <Disclosure
        as="nav"
        className={classNames("bg-panel", fullHeight && "shrink-0")}
      >
        <div className="px-4 sm:px-6 lg:px-8">
          <div className="flex h-16 items-center justify-between">
            <div className="flex items-center">
              <div className="shrink-0">
                <Link to={demoMode ? "/start" : "/runs"}>
                  <img alt="Fabro" src="/images/logotype.svg" className="h-8 w-auto" />
                </Link>
              </div>
              <div className="hidden md:block">
                <div className="ml-10 flex items-baseline gap-x-4">
                  {navigation.map((item) => {
                    const current = activeFor(item, pathname);
                    return (
                      <Link
                        key={item.name}
                        to={item.href}
                        aria-current={current ? "page" : undefined}
                        className={classNames(
                          current
                            ? "bg-page/50 text-fg"
                            : "text-fg-3 hover:bg-overlay hover:text-fg",
                          "inline-flex items-center gap-2 rounded-md px-3 py-2 text-sm font-medium",
                        )}
                      >
                        <item.icon className="size-4" aria-hidden="true" />
                        {item.name}
                      </Link>
                    );
                  })}
                </div>
              </div>
            </div>
            <div className="flex items-center gap-2">
            <AttentionBadge />
            <div className="hidden md:block">
              <div className="ml-4 flex items-center gap-3 md:ml-6">
                <Menu as="div" className="relative">
                  <MenuButton className="relative flex max-w-xs items-center rounded-full focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-teal-500">
                    <span className="absolute -inset-1.5" />
                    <span className="sr-only">Open user menu</span>
                    <img
                      alt=""
                      src={user.avatarUrl}
                      className="size-8 rounded-full outline -outline-offset-1 outline-line-strong"
                    />
                  </MenuButton>

                  <MenuItems
                    transition
                    className="absolute right-0 z-10 mt-2 w-48 origin-top-right rounded-md bg-panel py-1 outline-1 -outline-offset-1 outline-line-strong transition data-closed:scale-95 data-closed:transform data-closed:opacity-0 data-enter:duration-100 data-enter:ease-out data-leave:duration-75 data-leave:ease-in"
                  >
                    <MenuItem>
                      <Link
                        to="/profile"
                        className="block w-full px-4 py-2 text-left text-sm text-fg-3 data-focus:bg-overlay data-focus:outline-hidden"
                      >
                        Profile
                      </Link>
                    </MenuItem>
                    <MenuItem>
                      <form method="POST" action="/auth/logout">
                        <button
                          type="submit"
                          className="block w-full px-4 py-2 text-left text-sm text-fg-3 data-focus:bg-overlay data-focus:outline-hidden"
                        >
                          Sign out
                        </button>
                      </form>
                    </MenuItem>
                  </MenuItems>
                </Menu>
              </div>
            </div>
            <div className="-mr-2 flex md:hidden">
              <DisclosureButton className="group relative inline-flex items-center justify-center rounded-md p-2 text-fg-muted hover:bg-overlay hover:text-fg focus:outline-2 focus:outline-offset-2 focus:outline-teal-500">
                <span className="absolute -inset-0.5" />
                <span className="sr-only">Open main menu</span>
                <Bars3Icon
                  aria-hidden="true"
                  className="block size-6 group-data-open:hidden"
                />
                <XMarkIcon
                  aria-hidden="true"
                  className="hidden size-6 group-data-open:block"
                />
              </DisclosureButton>
            </div>
            </div>
          </div>
        </div>

        <DisclosurePanel className="md:hidden">
          <div className="space-y-1 px-2 pt-2 pb-3 sm:px-3">
            {navigation.map((item) => {
              const current = activeFor(item, pathname);
              return (
                <DisclosureButton
                  key={item.name}
                  as={Link}
                  to={item.href}
                  aria-current={current ? "page" : undefined}
                  className={classNames(
                    current
                      ? "bg-page text-fg"
                      : "text-fg-3 hover:bg-overlay hover:text-fg",
                    "flex items-center gap-2 rounded-md px-3 py-2 text-base font-medium",
                  )}
                >
                  <item.icon className="size-5" aria-hidden="true" />
                  {item.name}
                </DisclosureButton>
              );
            })}
          </div>
          <div className="border-t border-line-strong pt-4 pb-3">
            <div className="flex items-center px-5">
              <div className="shrink-0">
                <img
                  alt=""
                  src={user.avatarUrl}
                  className="size-10 rounded-full outline -outline-offset-1 outline-line-strong"
                />
              </div>
              <div className="ml-3">
                <div className="text-base font-medium text-fg">
                  {user.name}
                </div>
                <div className="text-sm font-medium text-fg-muted">
                  {user.email}
                </div>
              </div>
            </div>
            <div className="mt-3 space-y-1 px-2">
              <DisclosureButton
                as={Link}
                to="/profile"
                className="block w-full rounded-md px-3 py-2 text-left text-base font-medium text-fg-muted hover:bg-overlay hover:text-fg"
              >
                Profile
              </DisclosureButton>
              {provider !== "tailscale" && (
                <form method="POST" action="/auth/logout">
                  <DisclosureButton
                    as="button"
                    type="submit"
                    className="block w-full rounded-md px-3 py-2 text-left text-base font-medium text-fg-muted hover:bg-overlay hover:text-fg"
                  >
                    Sign out
                  </DisclosureButton>
                </form>
              )}
            </div>
          </div>
        </DisclosurePanel>
      </Disclosure>

      {!hideHeader && (
        <header
          className={classNames(
            "relative bg-panel after:pointer-events-none after:absolute after:inset-x-0 after:bottom-0 after:border-b after:border-line-strong",
            fullHeight && "shrink-0",
          )}
        >
          <div className={`mx-auto ${maxWidth} px-4 py-4 sm:px-6 lg:px-8`}>
            <div className="flex items-center">
              {!hideTitle && (
                <h1 className="text-xl font-semibold tracking-tight text-fg">
                  {title}
                </h1>
              )}
              {headerExtra && <div className="ml-auto">{headerExtra}</div>}
            </div>
          </div>
        </header>
      )}
      <ShellMain fullHeight={fullHeight} maxWidth={maxWidth} />
    </div>
    </TooltipProvider>
    </AdminProvider>
    </FlagsProvider>
    </DemoModeProvider>
  );
}

/**
 * The scrollable content region. Inset on the right by the docked Ask Fabro
 * sidebar's width so opening the sidebar shifts the page content left rather
 * than covering it.
 */
function ShellMain({
  fullHeight,
  maxWidth,
}: {
  fullHeight: boolean;
  maxWidth: string;
}) {
  return (
    <main
      className={classNames(
        fullHeight && "min-h-0 flex-1",
      )}
      style={{
        paddingRight: "var(--fabro-ask-sidebar-width, 0px)",
        transition:
          "var(--fabro-ask-sidebar-transition, padding 300ms cubic-bezier(0.16, 1, 0.3, 1))",
      }}
    >
      <div
        className={classNames(
          `mx-auto ${maxWidth} px-4 py-6 sm:px-6 lg:px-8`,
          fullHeight && "box-border flex h-full min-h-0 flex-col",
        )}
      >
        <Outlet />
      </div>
    </main>
  );
}
