import { For, Show, createSignal, onCleanup, type JSX } from "solid-js";
import { Button, Icon, Sheet, SheetContent, SheetTitle } from "@algorisys/zen-ui-solid";
import { ApiError, type AskTurn } from "../api";
import { go } from "../route";
import type { Workspace } from "../workspace";

/** What the assistant did on the way to an answer. */
type Step = { kind: "search"; query: string } | { kind: "read"; id: string; name: string } | { kind: "note"; text: string };

interface Exchange {
  question: string;
  answer: string;
  steps: Step[];
  error?: string;
  busy: boolean;
}

// One panel for the app, opened from the sidebar or with Ctrl/Cmd+J.
const [askOpen, setAskOpen] = createSignal(false);
export { askOpen, setAskOpen };

/** Whether this workspace can ask: a member of a cloud workspace whose server has AI. */
export const canAsk = (ws: Workspace) => !!ws.session && ws.role !== "guest" && ws.ai();

/** Open "Ask your workspace" on Ctrl/Cmd+J, where it is available. */
export function useAskShortcut(ws: () => Workspace | undefined) {
  const onKey = (e: KeyboardEvent) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || e.key !== "j") return;
    const w = ws();
    if (!w || !canAsk(w)) return;
    e.preventDefault();
    setAskOpen(true);
  };
  window.addEventListener("keydown", onKey);
  onCleanup(() => window.removeEventListener("keydown", onKey));
}

/** "Ask your workspace": questions answered by Claude from the workspace's pages. */
export function AskPanel(props: { ws: Workspace }) {
  const [log, setLog] = createSignal<Exchange[]>([]);
  const [draft, setDraft] = createSignal("");
  let running: AbortController | undefined;
  let input: HTMLTextAreaElement | undefined;
  let scroller: HTMLDivElement | undefined;
  onCleanup(() => running?.abort());

  const busy = () => log().some((x) => x.busy);
  const update = (fn: (x: Exchange) => Exchange) => setLog((l) => (l.length ? [...l.slice(0, -1), fn(l[l.length - 1]!)] : l));
  const toEnd = () => queueMicrotask(() => scroller && (scroller.scrollTop = scroller.scrollHeight));

  const ask = async () => {
    const question = draft().trim();
    if (!question || busy()) return;
    // The conversation so far, for follow-up questions.
    const turns: AskTurn[] = log().flatMap((x) =>
      x.answer && !x.error
        ? [
            { role: "user" as const, text: x.question },
            { role: "assistant" as const, text: x.answer },
          ]
        : [],
    );
    turns.push({ role: "user", text: question });
    setDraft("");
    setLog((l) => [...l, { question, answer: "", steps: [], busy: true }]);
    toEnd();
    running = new AbortController();
    try {
      for await (const event of props.ws.session!.aiAsk(props.ws.id, turns, running.signal)) {
        if (event.type === "text") update((x) => ({ ...x, answer: x.answer + event.text }));
        // What came before a tool call was Claude thinking aloud: keep it as a step.
        else if (event.type === "break")
          update((x) => ({ ...x, answer: "", steps: x.answer.trim() ? [...x.steps, { kind: "note", text: x.answer.trim() }] : x.steps }));
        else if (event.type === "search") update((x) => ({ ...x, steps: [...x.steps, { kind: "search", query: event.query }] }));
        else if (event.type === "read")
          update((x) => ({ ...x, steps: [...x.steps, { kind: "read", id: event.id, name: event.name || "Untitled" }] }));
        else if (event.type === "error") update((x) => ({ ...x, error: event.message }));
        toEnd();
      }
    } catch (e) {
      if (!running.signal.aborted) update((x) => ({ ...x, error: e instanceof ApiError ? e.message : "Could not reach the server." }));
    } finally {
      update((x) => ({ ...x, busy: false }));
      running = undefined;
      input?.focus();
    }
  };

  const stop = () => running?.abort();
  const clear = () => {
    stop();
    setLog([]);
    input?.focus();
  };
  const openPage = (id: string) => {
    go({ name: "page", id });
    // On a narrow screen the panel covers the page.
    if (window.matchMedia("(max-width: 720px)").matches) setAskOpen(false);
  };

  return (
    <Sheet open={askOpen()} onOpenChange={setAskOpen}>
      <SheetContent side="right" class="dt-ask">
        <header class="dt-ask-head">
          <SheetTitle>Ask your workspace</SheetTitle>
          <Show when={log().length > 0}>
            <Button size="sm" variant="ghost" onClick={clear}>
              New chat
            </Button>
          </Show>
        </header>
        <div class="dt-ask-log" ref={scroller} aria-live="polite">
          <Show when={log().length === 0}>
            <p class="dt-muted dt-ask-empty">
              Ask about anything in your pages: "What did we decide about the launch date?", "Summarize the meeting notes from last week".
              Claude searches and reads the pages you can see, and links the ones it used.
            </p>
          </Show>
          <For each={log()}>
            {(x) => (
              <div class="dt-ask-exchange">
                <p class="dt-ask-question">{x.question}</p>
                <Show when={x.steps.length > 0}>
                  <ul class="dt-ask-steps">
                    <For each={x.steps}>
                      {(s) =>
                        s.kind === "search" ? (
                          <li>
                            <Icon name="search" size={12} /> Searched for “{s.query}”
                          </li>
                        ) : s.kind === "read" ? (
                          <li>
                            <Icon name="file" size={12} /> Read{" "}
                            <button type="button" class="dt-link-btn" onClick={() => openPage(s.id)}>
                              {s.name}
                            </button>
                          </li>
                        ) : (
                          <li class="dt-ask-note">{s.text}</li>
                        )
                      }
                    </For>
                  </ul>
                </Show>
                <Show when={x.answer}>
                  <div class="dt-ask-answer">{renderAnswer(x.answer, openPage)}</div>
                </Show>
                <Show when={x.busy && !x.answer}>
                  <p class="dt-muted dt-small">{x.steps.length ? "Reading…" : "Thinking…"}</p>
                </Show>
                <Show when={x.error}>
                  <p class="dt-ai-error" role="alert">
                    {x.error}
                  </p>
                </Show>
              </div>
            )}
          </For>
        </div>
        <form
          class="dt-ask-form"
          onSubmit={(e) => {
            e.preventDefault();
            void ask();
          }}
        >
          <textarea
            ref={input}
            class="dt-ai-input dt-ask-input"
            rows={2}
            placeholder="Ask a question…"
            aria-label="Your question"
            value={draft()}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
                e.preventDefault();
                void ask();
              }
            }}
          />
          <Show
            when={busy()}
            fallback={
              <Button type="submit" size="sm" disabled={!draft().trim()}>
                Ask
              </Button>
            }
          >
            <Button type="button" size="sm" variant="outline" onClick={stop}>
              Stop
            </Button>
          </Show>
        </form>
        <p class="dt-ai-note">Answers come from Claude and can be wrong: check the linked pages.</p>
      </SheetContent>
    </Sheet>
  );
}

/**
 * The answer's Markdown, the little of it that answers use: paragraphs,
 * bullet and numbered lists, **bold**, `code`, and links. A link to
 * `page:ID` opens that page; other links open in a new tab.
 */
export function renderAnswer(text: string, openPage: (id: string) => void): JSX.Element {
  const blocks: JSX.Element[] = [];
  let list: { ordered: boolean; items: string[] } | null = null;
  const flush = () => {
    if (!list) return;
    const items = list.items.map((t) => <li>{inline(t, openPage)}</li>);
    blocks.push(list.ordered ? <ol>{items}</ol> : <ul>{items}</ul>);
    list = null;
  };
  let para: string[] = [];
  const endPara = () => {
    if (para.length) blocks.push(<p>{inline(para.join(" "), openPage)}</p>);
    para = [];
  };
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    const bullet = /^[-*•]\s+(.*)$/.exec(line);
    const numbered = /^\d+[.)]\s+(.*)$/.exec(line);
    const heading = /^#{1,6}\s+(.*)$/.exec(line);
    if (bullet || numbered) {
      endPara();
      const ordered = !!numbered;
      if (list && list.ordered !== ordered) flush();
      list ??= { ordered, items: [] };
      list.items.push((bullet ?? numbered)![1] ?? "");
    } else if (heading) {
      endPara();
      flush();
      blocks.push(<p class="dt-ask-h">{inline(heading[1] ?? "", openPage)}</p>);
    } else if (!line) {
      endPara();
      flush();
    } else {
      flush();
      para.push(line);
    }
  }
  endPara();
  flush();
  return <>{blocks}</>;
}

function inline(text: string, openPage: (id: string) => void): JSX.Element[] {
  const out: JSX.Element[] = [];
  const re = /\[([^\]]+)\]\(([^)\s]+)\)|\*\*([^*]+)\*\*|`([^`]+)`/g;
  let at = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    if (m.index > at) out.push(text.slice(at, m.index));
    if (m[1] !== undefined) {
      const [label, target] = [m[1], m[2] ?? ""];
      const page = /^page:([0-9a-f-]{36})$/i.exec(target);
      if (page)
        out.push(
          <button type="button" class="dt-link-btn" onClick={() => openPage(page[1]!)}>
            {label}
          </button>,
        );
      else if (/^https?:\/\//.test(target))
        out.push(
          <a href={target} target="_blank" rel="noopener noreferrer">
            {label}
          </a>,
        );
      else out.push(label);
    } else if (m[3] !== undefined) out.push(<strong>{m[3]}</strong>);
    else out.push(<code>{m[4] ?? ""}</code>);
    at = m.index + m[0].length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}
