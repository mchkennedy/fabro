import { HelpDisclosure } from "../wizard/help-disclosure";
import { CopyButton } from "../ui";
import type { Guide } from "../../lib/integration-guides";
import { InlineMarkdown } from "../inline-markdown";

/** An integration's "How to use this" text. */
export function IntegrationGuide({ guide }: { guide: Guide }) {
  return (
    <HelpDisclosure summary={guide.summary}>
      {guide.sections.map((section) => (
        <div key={section.title} className="space-y-1.5 pt-1">
          <p className="font-medium text-fg-2">{section.title}</p>
          {section.lines.map((line) => (
            <p key={line}>
              <InlineMarkdown content={line} />
            </p>
          ))}
          {section.examples ? <ExampleList examples={section.examples} /> : null}
        </div>
      ))}
    </HelpDisclosure>
  );
}

export function ExampleList({ examples }: { examples: string[] }) {
  return (
    <ul className="space-y-1">
      {examples.map((example) => (
        <li
          key={example}
          className="flex items-center justify-between gap-2 rounded-md bg-panel-alt px-2.5 py-1.5"
        >
          <code className="min-w-0 truncate font-mono text-xs text-fg-2" title={example}>
            {example}
          </code>
          <CopyButton value={example} label={`Copy ${example}`} />
        </li>
      ))}
    </ul>
  );
}
