/**
 * Shared harness for the interview answer tests: a stubbed API that records
 * answers and serves the run's questions and changed files, a renderer whose
 * answer scopes are real event targets (so shortcuts can be dispatched), and
 * text helpers that read a button's label without its keycap hint.
 */
import type { ReactNode } from "react";
import TestRenderer, { act } from "react-test-renderer";
import { MemoryRouter } from "react-router";
import { SWRConfig } from "swr";
import type { AxiosAdapter, InternalAxiosRequestConfig } from "axios";
import type { ApiQuestion, FileDiff } from "@qltysh/fabro-api-client";

import { generatedAxios } from "../lib/api-client";

export interface ApiStub {
  answers: unknown[];
  fileRequests: number;
  questions: ApiQuestion[];
  files: FileDiff[];
  /** When set, answers fail with this status. */
  failAnswersWith: number | null;
  restore: () => void;
}

function respond(config: InternalAxiosRequestConfig, status: number, data: unknown) {
  return Promise.resolve({ data, status, statusText: String(status), headers: {}, config });
}

export function installApiStub(): ApiStub {
  const original = generatedAxios.defaults.adapter;
  const stub: ApiStub = {
    answers: [],
    fileRequests: 0,
    questions: [],
    files: [],
    failAnswersWith: null,
    restore: () => {
      generatedAxios.defaults.adapter = original;
    },
  };
  const adapter: AxiosAdapter = async (config) => {
    const url = config.url ?? "";
    if (config.method === "post" && url.includes("/questions/")) {
      if (stub.failAnswersWith !== null) {
        const error = Object.assign(new Error(`Request failed with status ${stub.failAnswersWith}`), {
          isAxiosError: true,
          config,
          response: {
            data: { errors: [{ status: String(stub.failAnswersWith), title: "Answer refused" }] },
            status: stub.failAnswersWith,
            statusText: "Error",
            headers: {},
            config,
          },
        });
        throw error;
      }
      stub.answers.push(JSON.parse(String(config.data)));
      return respond(config, 204, undefined);
    }
    if (url.includes("/questions")) {
      return respond(config, 200, { data: stub.questions, meta: { has_more: false } });
    }
    if (url.includes("/files")) {
      stub.fileRequests += 1;
      return respond(config, 200, {
        data: stub.files,
        meta: { truncated: false, files_omitted_by_budget: 0, total_changed: stub.files.length },
      });
    }
    return respond(config, 404, { errors: [{ status: "404", title: "Not found" }] });
  };
  generatedAxios.defaults.adapter = adapter;
  return stub;
}

/** Event targets standing in for each mounted answer scope, in mount order. */
export interface Scopes {
  targets: EventTarget[];
}

/** A router and a fresh SWR cache, as the run page provides them. */
export function AnswerTestProviders({ children }: { children: ReactNode }) {
  return (
    <MemoryRouter>
      <SWRConfig value={{ provider: () => new Map(), dedupingInterval: 0 }}>
        {children}
      </SWRConfig>
    </MemoryRouter>
  );
}

export function renderAnswerTree(node: ReactNode, scopes?: Scopes): TestRenderer.ReactTestRenderer {
  let tree!: TestRenderer.ReactTestRenderer;
  act(() => {
    tree = TestRenderer.create(
      <AnswerTestProviders>{node}</AnswerTestProviders>,
      {
        createNodeMock: (element) => {
          if ((element.props as Record<string, unknown>)["data-answer-scope"] === undefined) {
            return null;
          }
          const target = new EventTarget();
          scopes?.targets.push(target);
          return target;
        },
      },
    );
  });
  return tree;
}

/** Lets SWR fetches and mutation callbacks settle. */
export async function settle(): Promise<void> {
  for (let i = 0; i < 4; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
}

export interface KeyInit {
  key: string;
  repeat?: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
}

/** Dispatches a keydown on an answer scope, as focus inside it would. */
export function pressKey(target: EventTarget, init: KeyInit): Event {
  const event = new Event("keydown", { bubbles: true, cancelable: true });
  Object.defineProperties(event, {
    key: { value: init.key },
    repeat: { value: init.repeat ?? false },
    metaKey: { value: init.metaKey ?? false },
    ctrlKey: { value: init.ctrlKey ?? false },
    altKey: { value: init.altKey ?? false },
    isComposing: { value: false },
  });
  act(() => {
    target.dispatchEvent(event);
  });
  return event;
}

/** Text of an element, without keycap hints. */
export function instanceText(instance: TestRenderer.ReactTestInstance): string {
  const parts: string[] = [];
  for (const child of instance.children) {
    if (typeof child === "string") parts.push(child);
    else if (child.type !== "kbd") parts.push(instanceText(child));
  }
  return parts.join("");
}

export function buttonsByText(
  tree: TestRenderer.ReactTestRenderer,
): Record<string, TestRenderer.ReactTestInstance> {
  const result: Record<string, TestRenderer.ReactTestInstance> = {};
  for (const button of tree.root.findAllByType("button")) {
    const label = instanceText(button).trim();
    if (label) result[label] = button;
  }
  return result;
}

export function treeText(tree: TestRenderer.ReactTestRenderer): string {
  return instanceText(tree.root);
}

export function fileDiff(path: string, contents: string, overrides: Partial<FileDiff> = {}): FileDiff {
  return {
    old_file: { name: path, contents: "" },
    new_file: { name: path, contents },
    change_kind: "modified",
    ...overrides,
  };
}
