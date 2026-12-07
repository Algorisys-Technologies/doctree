import { For, Show, createSignal, onCleanup } from "solid-js";
import { Portal } from "solid-js/web";
import { Button } from "@algorisys/zen-ui-solid";
import { fromMarkdown, type BlockItem } from "@doctree/block-editor-core";
import type { BlockEditorProps } from "@doctree/block-editor-solid";
import { Slice } from "prosemirror-model";
import type { AiAction, AiWriteRequest } from "../api";
import type { Workspace } from "../workspace";

type View = Parameters<NonNullable<BlockEditorProps["toolbarExtra"]>>[0];

/** What the AI is working on: a range of a page, and where its answer goes. */
interface Job {
  ws: Workspace;
  view: View;
  from: number;
  to: number;
  /** The text of the range when asked, to notice if it changed meanwhile. */
  original: string;
  /** "replace": the answer may replace the range; "below": it goes after its block. */
  mode: "replace" | "below";
  label: string;
  req?: AiWriteRequest;
}

const [job, setJob] = createSignal<Job | null>(null);
const [answer, setAnswer] = createSignal("");
const [phase, setPhase] = createSignal<"asking" | "streaming" | "done" | "error">("done");
const [error, setError] = createSignal("");
let abort: AbortController | null = null;

const ACTIONS: Array<{ action: AiAction; label: string }> = [
  { action: "improve", label: "Improve writing" },
  { action: "fix", label: "Fix spelling & grammar" },
  { action: "shorter", label: "Make shorter" },
  { action: "longer", label: "Make longer" },
  { action: "simplify", label: "Simplify" },
  { action: "summarize", label: "Summarize" },
];

const textOf = (view: View, from: number, to: number) => view.state.doc.textBetween(from, to, "\n\n", " ");

async function run(j: Job, req: AiWriteRequest) {
  abort?.abort();
  const controller = new AbortController();
  abort = controller;
  setJob({ ...j, req });
  setAnswer("");
  setError("");
  setPhase("streaming");
  try {
    for await (const piece of j.ws.session!.aiWrite(j.ws.id, req, controller.signal)) {
      if (controller.signal.aborted) return;
      setAnswer((a) => a + piece);
    }
    if (controller.signal.aborted) return;
    if (!answer().trim()) {
      setError("No answer came back. Try again, or rephrase.");
      setPhase("error");
    } else setPhase("done");
  } catch (e) {
    if (controller.signal.aborted) return;
    setError((e as Error).message);
    setPhase("error");
  }
}

function close() {
  abort?.abort();
  abort = null;
  const j = job();
  setJob(null);
  setAnswer("");
  j?.view.focus();
}

/** The answer as blocks, to put in the page. */
const answerDoc = () => fromMarkdown(answer().trim());

function replace() {
  const j = job();
  if (!j) return;
  const { view } = j;
  // Someone (or something) changed the text meanwhile: do not overwrite it.
  if (j.to > view.state.doc.content.size || textOf(view, j.from, j.to) !== j.original) return insertBelow();
  const doc = answerDoc();
  const first = doc.firstChild;
  const last = doc.lastChild;
  // Open at both ends: the first and last paragraphs join the blocks the range starts and ends in.
  const open = first?.isTextblock && last?.isTextblock ? 1 : 0;
  view.dispatch(view.state.tr.replaceRange(j.from, j.to, new Slice(doc.content, open, open)).scrollIntoView());
  close();
}

function insertBelow() {
  const j = job();
  if (!j) return;
  const { view } = j;
  const $to = view.state.doc.resolve(Math.min(j.to, view.state.doc.content.size));
  const at = $to.depth > 0 ? $to.after(1) : $to.pos;
  view.dispatch(view.state.tr.insert(at, answerDoc().content).scrollIntoView());
  close();
}

/** The "AI" button in the bubble over a selection: opens the panel to pick what to do. */
export function AiToolbarButton(props: { ws: Workspace; view: View }) {
  return (
    <button
      type="button"
      class="zbe-fmt dt-ai-trigger"
      aria-label="Ask AI"
      title="Ask AI"
      onClick={() => {
        const { from, to } = props.view.state.selection;
        abort?.abort();
        setAnswer("");
        setError("");
        setPhase("asking");
        setJob({ ws: props.ws, view: props.view, from, to, original: textOf(props.view, from, to), mode: "replace", label: "Ask AI" });
      }}
    >
      ✨ AI
    </button>
  );
}

/** Slash-menu items that write with AI, when the workspace offers it. */
export function aiBlockItems(ws: Workspace): BlockItem[] {
  if (!ws.ai()) return [];
  const before = (view: View) => {
    const at = view.state.selection.from;
    // The page up to the cursor; the end matters most.
    return { at, text: view.state.doc.textBetween(0, at, "\n\n", " ").slice(-12_000) };
  };
  return [
    {
      id: "ai-continue",
      group: "AI",
      title: "Continue writing",
      description: "AI writes what comes next",
      icon: "✨",
      keywords: ["ai", "continue", "write", "next"],
      command: (_state, dispatch, view) => {
        if (!dispatch || !view) return true;
        const { at, text } = before(view);
        if (!text.trim()) return false;
        void run({ ws, view, from: at, to: at, original: "", mode: "below", label: "Continue writing" }, { action: "continue", text });
        return true;
      },
    },
    {
      id: "ai-summary",
      group: "AI",
      title: "Summarize the page",
      description: "AI sums up the page so far",
      icon: "✨",
      keywords: ["ai", "summary", "summarize", "tldr"],
      command: (_state, dispatch, view) => {
        if (!dispatch || !view) return true;
        const { at, text } = before(view);
        if (!text.trim()) return false;
        void run({ ws, view, from: at, to: at, original: "", mode: "below", label: "Summary" }, { action: "summarize", text });
        return true;
      },
    },
  ];
}

/** The answer, under the text it is about. One for the app. */
export function AiPanel() {
  let input: HTMLInputElement | undefined;
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && job()) {
      e.preventDefault();
      close();
    }
  };
  document.addEventListener("keydown", onKey);
  onCleanup(() => document.removeEventListener("keydown", onKey));

  const place = (j: Job) => {
    const at = Math.min(j.to, j.view.state.doc.content.size);
    const c = j.view.coordsAtPos(at);
    const box = j.view.dom.getBoundingClientRect();
    const width = Math.min(560, window.innerWidth - 16);
    const left = Math.max(8, Math.min(box.left, window.innerWidth - width - 8));
    return { left: `${left}px`, top: `${Math.min(c.bottom + 8, window.innerHeight - 120)}px`, width: `${width}px` };
  };
  const ask = () => {
    const j = job();
    const instruction = input?.value.trim();
    if (!j || !instruction) return;
    void run({ ...j, label: instruction }, { action: "custom", text: j.original, instruction });
  };

  return (
    <Show when={job()}>
      {(j) => (
        <Portal>
          <div class="dt-ai-panel" role="dialog" aria-label={j().label} style={place(j())}>
            <div class="dt-ai-head">
              <span>✨ {j().label}</span>
              <Show when={phase() === "streaming"}>
                <span class="dt-ai-busy" aria-live="polite">
                  Writing…
                </span>
              </Show>
            </div>
            <Show when={phase() === "asking"}>
              <div class="dt-ai-quick" role="group" aria-label="Quick actions">
                <For each={ACTIONS}>
                  {(a) => (
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => void run({ ...j(), label: a.label }, { action: a.action, text: j().original })}
                    >
                      {a.label}
                    </Button>
                  )}
                </For>
              </div>
              <form
                class="dt-ai-ask"
                onSubmit={(e) => {
                  e.preventDefault();
                  ask();
                }}
              >
                <input
                  ref={(el) => {
                    input = el;
                    queueMicrotask(() => el.focus());
                  }}
                  class="dt-ai-input"
                  placeholder="Or say what to do: translate to French, make it friendlier…"
                  aria-label="What should the AI do?"
                />
                <Button type="submit" size="sm">
                  Ask
                </Button>
              </form>
            </Show>
            <Show when={answer()}>
              <div class="dt-ai-answer" aria-live="polite">
                {answer()}
              </div>
            </Show>
            <Show when={phase() === "error"}>
              <p class="dt-ai-error">{error()}</p>
            </Show>
            <div class="dt-ai-actions">
              <Show when={phase() === "done"}>
                <Show when={j().mode === "replace"}>
                  <Button size="sm" onClick={replace}>
                    Replace
                  </Button>
                </Show>
                <Button size="sm" variant={j().mode === "replace" ? "outline" : "solid"} onClick={insertBelow}>
                  {j().mode === "replace" ? "Insert below" : "Insert"}
                </Button>
              </Show>
              <Show when={(phase() === "done" || phase() === "error") && j().req}>
                <Button size="sm" variant="ghost" onClick={() => void run(j(), j().req!)}>
                  Try again
                </Button>
              </Show>
              <Button size="sm" variant="ghost" onClick={close}>
                {phase() === "streaming" ? "Stop" : "Discard"}
              </Button>
            </div>
            <p class="dt-ai-note">AI can be wrong. Check what it writes.</p>
          </div>
        </Portal>
      )}
    </Show>
  );
}
