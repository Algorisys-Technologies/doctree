import { For, Show, createEffect } from "solid-js";
import { Portal } from "solid-js/web";
import type { BlockItem } from "@doctree/block-editor-core";

export interface SlashMenuProps {
  open: boolean;
  /** Screen position under the "/" character. */
  left: number;
  top: number;
  items: BlockItem[];
  active: number;
  emptyText: string;
  onPick: (item: BlockItem) => void;
  onHover: (index: number) => void;
}

/** The "/" menu. It never takes focus: the editor keeps typing the query. */
export function SlashMenu(props: SlashMenuProps) {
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
          class="zbe-slash"
          role="listbox"
          style={{ left: `${props.left}px`, top: `${props.top}px` }}
          onMouseDown={(e) => e.preventDefault()}
        >
          <Show when={props.items.length} fallback={<div class="zbe-slash-empty">{props.emptyText}</div>}>
            <For each={props.items}>
              {(item, i) => (
                <>
                  <Show when={i() === 0 || props.items[i() - 1]!.group !== item.group}>
                    <div class="zbe-slash-group">{item.group}</div>
                  </Show>
                  <div
                    class="zbe-slash-item"
                    role="option"
                    data-index={i()}
                    aria-selected={i() === props.active}
                    onMouseEnter={() => props.onHover(i())}
                    onClick={() => props.onPick(item)}
                  >
                    <span class="zbe-slash-icon">{item.icon}</span>
                    <span class="zbe-slash-text">
                      <span class="zbe-slash-title">{item.title}</span>
                      <Show when={item.description}>
                        <span class="zbe-slash-desc">{item.description}</span>
                      </Show>
                    </span>
                  </div>
                </>
              )}
            </For>
          </Show>
        </div>
      </Portal>
    </Show>
  );
}
