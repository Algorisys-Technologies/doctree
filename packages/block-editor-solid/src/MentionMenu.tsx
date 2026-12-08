import { For, Show, createEffect } from "solid-js";
import { Portal } from "solid-js/web";
import type { MentionItem } from "@doctree/block-editor-core";

export interface MentionMenuProps {
  open: boolean;
  left: number;
  top: number;
  items: MentionItem[];
  active: number;
  emptyText: string;
  onPick: (item: MentionItem) => void;
  onHover: (index: number) => void;
}

/** The mention picker ("[["). Like the slash menu, it never takes focus. */
export function MentionMenu(props: MentionMenuProps) {
  let list: HTMLDivElement | undefined;
  createEffect(() => {
    const i = props.active;
    list?.querySelector(`[data-index="${i}"]`)?.scrollIntoView({ block: "nearest" });
  });
  return (
    <Show when={props.open}>
      <Portal>
        <div
          ref={list}
          class="zbe-slash zbe-mention-menu"
          role="listbox"
          style={{ left: `${props.left}px`, top: `${props.top}px` }}
          onMouseDown={(e) => e.preventDefault()}
        >
          <Show when={props.items.length} fallback={<div class="zbe-slash-empty">{props.emptyText}</div>}>
            <For each={props.items}>
              {(item, i) => (
                <div
                  class="zbe-slash-item"
                  role="option"
                  data-index={i()}
                  aria-selected={i() === props.active}
                  onMouseEnter={() => props.onHover(i())}
                  onClick={() => props.onPick(item)}
                >
                  <span class="zbe-mention-menu-icon">{item.icon ?? "📄"}</span>
                  <span class="zbe-slash-text">
                    <span class="zbe-slash-title">{item.label}</span>
                    <Show when={item.hint}>
                      <span class="zbe-slash-desc">{item.hint}</span>
                    </Show>
                  </span>
                </div>
              )}
            </For>
          </Show>
        </div>
      </Portal>
    </Show>
  );
}
