import { CopyButton } from "~/components/copy-button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "~/components/ui/tabs";
import { dockerRun } from "~/lib/site";

const options = [
  {
    title: "Claude Code",
    command: "claude",
    rest: " plugin marketplace add nilavtalukdar06/endprobe && claude plugin install endprobe@endprobe",
  },
  {
    title: "Codex",
    command: "codex",
    rest: " plugin marketplace add nilavtalukdar06/endprobe && codex plugin add endprobe@endprobe",
  },
  {
    title: "Gemini CLI",
    command: "gemini",
    rest: " extensions install https://github.com/nilavtalukdar06/endprobe",
  },
  {
    title: "Docker",
    command: "docker",
    rest: dockerRun.replace("docker", ""),
  },
  {
    title: "Prompt",
    command: "",
    rest: "Register my API at http://host.docker.internal:8000, discover its endpoints, then generate and run tests for them.",
  },
];

export function InstallBox() {
  return (
    <Tabs
      defaultValue="Claude Code"
      className="gap-0 border border-line-strong"
    >
      <TabsList
        variant="line"
        className="h-8.75! w-full scrollbar-none justify-start gap-8 overflow-x-auto border-b border-line-strong px-4 py-0"
      >
        {options.map(({ title }) => (
          <TabsTrigger
            key={title}
            value={title}
            className="h-full flex-none px-0 text-xs font-normal text-foreground/50 after:bottom-0! after:h-[1.5px]! after:bg-foreground/80"
          >
            {title}
          </TabsTrigger>
        ))}
      </TabsList>
      {options.map(({ title, command, rest }) => (
        <TabsContent
          key={title}
          value={title}
          className="flex h-[51.5px] flex-none items-center gap-4 bg-code pr-4.5 pl-4"
        >
          <code
            tabIndex={0}
            aria-label={`${title} command`}
            className="min-w-0 flex-1 scrollbar-none overflow-x-auto mask-r-from-[calc(100%-24px)] pr-6 font-pixel text-[13px] whitespace-pre text-foreground/90 outline-none"
          >
            <span className="text-command">{command}</span>
            {rest}
          </code>
          <CopyButton text={command + rest} label={`Copy: ${title}`} />
        </TabsContent>
      ))}
    </Tabs>
  );
}
