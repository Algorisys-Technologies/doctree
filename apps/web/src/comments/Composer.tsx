import { For, Show, createMemo, createSignal, onMount } from "solid-js";
import { Button } from "@algorisys/zen-ui-solid";
import { mentionQuery, mentionsIn, type Mentionable } from "./mentions";

export type { Mentionable };

/**
 * A comment box: Enter sends, Shift+Enter starts a new line, and "@" offers
 * the people who can be mentioned.
 */
export function Composer(props: {
  people: Mentionable[];
  placeholder: string;
  submitLabel: string;
  initial?: string;
  /** Who is already mentioned in `initial`. */
  initialMentions?: Mentionable[];
  autofocus?: boolean;
  onSubmit(body: string, mentions: string[]): Promise<boolean>;
  onCancel?(): void;
}) {
  const [text, setText] = createSignal(props.initial ?? "");
  const [busy, setBusy] = createSignal(false);
  const [query, setQuery] = createSignal<{ at: number; query: string } | null>(null);
  const [pick, setPick] = createSignal(0);
  let picked: Mentionable[] = [...(props.initialMentions ?? [])];
  let box!: HTMLTextAreaElement;

  onMount(() => {
    if (props.autofocus) {
      box.focus();
      box.setSelectionRange(box.value.length, box.value.length);
    }
  });

  const matches = createMemo(() => {
    const q = query();
    if (!q) return [];
    const needle = q.query.toLowerCase();
    return props.people.filter((p) => p.name.toLowerCase().includes(needle)).slice(0, 6);
  });

  const track = () => {
    setQuery(mentionQuery(box.value, box.selectionStart ?? box.value.length));
    setPick(0);
  };

  const choose = (p: Mentionable) => {
    const q = query();
    if (!q) return;
    const caret = box.selectionStart ?? box.value.length;
    const before = box.value.slice(0, q.at);
    const after = box.value.slice(caret);
    const inserted = `@${p.name} `;
    const next = before + inserted + after;
    setText(next);
    box.value = next;
    const at = before.length + inserted.length;
    box.setSelectionRange(at, at);
    box.focus();
    picked.push(p);
    setQuery(null);
  };

  const submit = async () => {
    const body = text().trim();
    if (!body || busy()) return;
    setBusy(true);
    try {
      if (await props.onSubmit(body, mentionsIn(body, picked))) {
        setText("");
        picked = [];
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      class="dt-composer"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <div class="dt-composer-box">
        <textarea
          ref={box}
          class="dt-ai-input dt-composer-input"
          rows={2}
          placeholder={props.placeholder}
          aria-label={props.placeholder}
          value={text()}
          onInput={(e) => {
            setText(e.currentTarget.value);
            track();
          }}
          onClick={track}
          onKeyDown={(e) => {
            const list = matches();
            if (list.length) {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                setPick((i) => (i + (e.key === "ArrowDown" ? 1 : -1) + list.length) % list.length);
                return;
              }
              if (e.key === "Enter" || e.key === "Tab") {
                e.preventDefault();
                choose(list[pick()]!);
                return;
              }
              if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                setQuery(null);
                return;
              }
            }
            if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
              e.preventDefault();
              void submit();
            } else if (e.key === "Escape" && props.onCancel) {
              e.preventDefault();
              e.stopPropagation();
              props.onCancel();
            }
          }}
          onBlur={() => setTimeout(() => setQuery(null), 150)}
        />
        <Show when={matches().length}>
          <ul class="dt-mention-list" role="listbox" aria-label="People to mention">
            <For each={matches()}>
              {(p, i) => (
                <li
                  role="option"
                  aria-selected={i() === pick()}
                  class="dt-mention-option"
                  onMouseDown={(e) => {
                    e.preventDefault();
                    choose(p);
                  }}
                  onMouseEnter={() => setPick(i())}
                >
                  @{p.name}
                </li>
              )}
            </For>
          </ul>
        </Show>
      </div>
      <div class="dt-composer-actions">
        <Show when={props.onCancel}>
          <Button type="button" size="sm" variant="ghost" onClick={() => props.onCancel?.()}>
            Cancel
          </Button>
        </Show>
        <Button type="submit" size="sm" disabled={!text().trim() || busy()}>
          {props.submitLabel}
        </Button>
      </div>
    </form>
  );
}
