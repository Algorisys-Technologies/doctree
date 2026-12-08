import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@algorisys/zen-ui-solid";
import { Plugin, type Plugin as PMPlugin } from "prosemirror-state";
import type { EditorView } from "prosemirror-view";
import {
  blockIndexIn,
  blockListAt,
  blockListFrom,
  blockPos,
  createBlockEditor,
  defaultBlockItems,
  deleteBlock,
  deleteColumnsAt,
  insertColumnAt,
  MAX_COLUMNS,
  removeColumnAt,
  duplicateBlock,
  filterBlockItems,
  insertBlockAfter,
  moveBlock,
  openSlash,
  insertMention,
  type MentionItem,
  type MentionOptions,
  type MentionState,
  schema,
  selectBlock,
  type BlockEditor as CoreEditor,
  type BlockItem,
  type EmbedRenderer,
  type MathRenderer,
  type SlashState,
  type StorageAdapter,
  type FileHandler,
} from "@doctree/block-editor-core";
import { FormatToolbar } from "./FormatToolbar";
import { defaultSolidMessages, type BlockEditorMessages } from "./messages";
import { SlashMenu } from "./SlashMenu";
import { MentionMenu } from "./MentionMenu";

export interface BlockEditorProps {
  /** Where the document lives. Read once at mount: remount the editor to switch documents. */
  adapter: StorageAdapter;
  /** Slash-menu and "turn into" items. Defaults to the built-in blocks. */
  items?: BlockItem[];
  messages?: Partial<BlockEditorMessages>;
  /** Whether the user can edit; may change while mounted. */
  editable?: boolean;
  class?: string;
  /** Extra ProseMirror plugins. */
  plugins?: PMPlugin[];
  /** Where uploads go and how stored files are shown. Read once at mount. */
  files?: FileHandler;
  /** Draws embed blocks; see `EmbedRenderer` in the core. */
  embeds?: EmbedRenderer;
  /** Draws TeX for equations. Read once at mount. Without it, equations show their TeX. */
  math?: MathRenderer;
  /**
   * More buttons for the bubble over a text selection (after the marks and
   * the link). They get the editor's view and act on its selection.
   */
  toolbarExtra?: (view: EditorView) => JSX.Element;
  /** Inline mentions ("[[" picker): search, look and opening. Read once at mount. */
  mentions?: MentionOptions;
  /** Called once the editor is mounted. */
  onReady?: (editor: CoreEditor) => void;
}

interface Hover {
  index: number;
  /** Start of the list the block is in: 0 for the page, or a column's. */
  list: number;
  /** Handle position relative to the editor wrapper. */
  top: number;
  left: number;
  el: HTMLElement;
}

export function BlockEditor(props: BlockEditorProps) {
  const messages = createMemo(() => ({ ...defaultSolidMessages, ...props.messages }));
  const items = createMemo(() => props.items ?? defaultBlockItems());

  let wrap!: HTMLDivElement;
  let host!: HTMLDivElement;
  let handle!: HTMLDivElement;
  const [view, setView] = createSignal<EditorView>();
  const [version, setVersion] = createSignal(0);
  const [focused, setFocused] = createSignal(false);

  // ---- slash menu --------------------------------------------------------
  const [slash, setSlash] = createSignal<SlashState & { left: number; top: number }>({
    active: false,
    from: 0,
    query: "",
    left: 0,
    top: 0,
  });
  const [activeItem, setActiveItem] = createSignal(0);
  const matches = createMemo(() => filterBlockItems(items(), slash().query));
  let core: CoreEditor | undefined;

  const pick = (item: BlockItem) => core?.runItem(item);

  const onSlashKey = (event: KeyboardEvent): boolean => {
    const list = matches();
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (!list.length) return true;
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActiveItem((i) => (i + step + list.length) % list.length);
      return true;
    }
    if (event.key === "Enter" || event.key === "Tab") {
      const item = list[activeItem()];
      if (!item) return false;
      pick(item);
      return true;
    }
    return false;
  };

  // ---- mention picker ----------------------------------------------------
  const [mention, setMention] = createSignal<MentionState & { left: number; top: number }>({
    active: false,
    from: 0,
    query: "",
    left: 0,
    top: 0,
  });
  const [mentionItems, setMentionItems] = createSignal<MentionItem[]>([]);
  const [activeMention, setActiveMention] = createSignal(0);
  let searchSeq = 0;
  const searchMentions = async (query: string) => {
    const seq = ++searchSeq;
    const found = (await props.mentions?.search(query)) ?? [];
    if (seq === searchSeq) {
      setMentionItems(found.slice(0, 20));
      setActiveMention(0);
    }
  };
  const pickMention = (item: MentionItem) => {
    const v = view();
    if (!v) return;
    const tr = insertMention(v.state, item);
    if (tr) v.dispatch(tr);
    v.focus();
  };
  const onMentionKey = (event: KeyboardEvent): boolean => {
    const list = mentionItems();
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (!list.length) return true;
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActiveMention((i) => (i + step + list.length) % list.length);
      return true;
    }
    if (event.key === "Enter" || event.key === "Tab") {
      const item = list[activeMention()];
      if (!item) return false;
      pickMention(item);
      return true;
    }
    return false;
  };

  // ---- drag and drop of blocks ------------------------------------------
  let dragging: { index: number; list: number } | null = null;
  const dragPlugin = new Plugin({
    props: {
      handleDrop(v, event) {
        if (dragging === null) return false;
        const from = dragging;
        dragging = null;
        const hit = v.posAtCoords({ left: event.clientX, top: event.clientY });
        if (!hit) return true;
        // Drop into the list under the pointer: the page, or a column.
        const list = blockListAt(v.state.doc.resolve(hit.pos));
        const index = blockIndexIn(list, hit.pos);
        const dom = v.nodeDOM(blockPos(list, index)) as HTMLElement | null;
        const rect = dom?.getBoundingClientRect();
        const after = rect ? event.clientY > rect.top + rect.height / 2 : false;
        moveBlock(from.index, after ? index + 1 : index, from.list, list.start)(v.state, v.dispatch);
        event.preventDefault();
        return true;
      },
    },
  });

  // ---- block handle -------------------------------------------------------
  const [hover, setHover] = createSignal<Hover | null>(null);
  const [menuOpen, setMenuOpen] = createSignal(false);
  let menuIndex = 0;
  let menuList = 0;
  /** Columns in the columns block around the menu's block, or 0 when it is not in a column. */
  const [menuColumns, setMenuColumns] = createSignal(0);

  const blockElementAt = (x: number, y: number): HTMLElement | null => {
    const hostRect = host.getBoundingClientRect();
    // Probe inside the text column so hovering the gutter still finds the block.
    const probeX = Math.max(x, hostRect.left + 8);
    const el = document.elementFromPoint(probeX, y)?.closest(".zbe-block");
    return el && host.contains(el) ? (el as HTMLElement) : null;
  };

  // While the button is held on the handle, the handle must not move: a drag that
  // has not started yet is cancelled if its element slides out from under the pointer.
  let pressing = false;
  const release = () => (pressing = false);
  window.addEventListener("pointerup", release);
  onCleanup(() => window.removeEventListener("pointerup", release));

  const onMouseMove = (e: MouseEvent) => {
    if (menuOpen() || dragging !== null || pressing) return;
    if (handle.contains(e.target as Node)) return;
    const v = view();
    if (!v || !v.editable) return;
    const el = blockElementAt(e.clientX, e.clientY);
    if (!el) return;
    let pos: number;
    try {
      pos = v.posAtDOM(el, 0);
    } catch {
      return;
    }
    const list = blockListAt(v.state.doc.resolve(pos));
    const index = blockIndexIn(list, pos);
    const wrapRect = wrap.getBoundingClientRect();
    const first = (el.firstElementChild as HTMLElement | null) ?? el;
    const r = first.getBoundingClientRect();
    const lineHeight = Math.min(r.height, 28);
    setHover({ index, list: list.start, el, top: r.top - wrapRect.top + lineHeight / 2, left: r.left - wrapRect.left });
  };

  const addBelow = () => {
    const v = view();
    const h = hover();
    if (!v || !h) return;
    const node = blockListFrom(v.state.doc, h.list).node.child(h.index);
    selectBlock(h.index, h.list)(v.state, v.dispatch);
    if (!(node.type === schema.nodes.paragraph && node.content.size === 0)) {
      insertBlockAfter(schema.nodes.paragraph!)(v.state, v.dispatch);
    }
    openSlash(v);
  };

  const onDragStart = (e: DragEvent) => {
    const h = hover();
    const v = view();
    if (!h || !v || !e.dataTransfer) return;
    dragging = { index: h.index, list: h.list };
    e.dataTransfer.effectAllowed = "move";
    e.dataTransfer.setData("text/plain", blockListFrom(v.state.doc, h.list).node.child(h.index).textContent);
    e.dataTransfer.setDragImage(h.el, 0, 0);
  };

  const openMenu = () => {
    menuIndex = hover()?.index ?? 0;
    menuList = hover()?.list ?? 0;
    const v = view();
    // A block in a column: its menu also manages the columns.
    const $list = menuList > 0 && v ? v.state.doc.resolve(menuList) : null;
    setMenuColumns($list && $list.depth >= 2 ? $list.node(-1).childCount : 0);
    setMenuOpen(true);
  };

  const withBlock = (run: (v: EditorView, index: number, list: number) => void) => {
    const v = view();
    if (!v) return;
    run(v, menuIndex, menuList);
    v.focus();
  };

  onMount(() => {
    core = createBlockEditor(host, {
      adapter: props.adapter,
      messages: messages(),
      editable: props.editable ?? true,
      plugins: [dragPlugin, ...(props.plugins ?? [])],
      files: props.files,
      embeds: props.embeds,
      math: props.math,
      slash: {
        onKeyDown: onSlashKey,
        onChange(state, v) {
          setActiveItem(0);
          if (!state.active) {
            setSlash({ ...state, left: 0, top: 0 });
            return;
          }
          const c = v.coordsAtPos(state.from);
          setSlash({ ...state, left: c.left, top: c.bottom + 6 });
        },
      },
      mentions: props.mentions,
      mentionUi: {
        onKeyDown: onMentionKey,
        onChange(state, v) {
          if (!state.active) {
            searchSeq++;
            setMention({ ...state, left: 0, top: 0 });
            return;
          }
          const c = v.coordsAtPos(state.from);
          setMention({ ...state, left: c.left, top: c.bottom + 6 });
          void searchMentions(state.query);
        },
      },
      onUpdate: () => setVersion((n) => n + 1),
    });
    const v = core.view;
    setView(v);
    const onFocus = () => setFocused(true);
    const onBlur = () => setFocused(false);
    v.dom.addEventListener("focus", onFocus);
    v.dom.addEventListener("blur", onBlur);
    // A read-only editor never has focus: its bubble follows the page's selection.
    const onSelection = () => !v.editable && setVersion((n) => n + 1);
    document.addEventListener("selectionchange", onSelection);
    props.onReady?.(core);
    // Editable can change later (e.g. someone's access to the page changed).
    createEffect(
      on(
        () => props.editable ?? true,
        (editable) => core?.setEditable(editable),
        { defer: true },
      ),
    );
    onCleanup(() => {
      v.dom.removeEventListener("focus", onFocus);
      v.dom.removeEventListener("blur", onBlur);
      document.removeEventListener("selectionchange", onSelection);
      core?.destroy();
    });
  });

  const turnIntoItems = createMemo(() => items().filter((i) => i.turnInto));

  return (
    <div ref={wrap} class={`zbe-wrap ${props.class ?? ""}`} onMouseMove={onMouseMove} onMouseLeave={() => !menuOpen() && setHover(null)}>
      <div ref={host} class="zbe-host" />

      <div
        ref={handle}
        class="zbe-handle"
        style={{
          display: hover() ? "flex" : "none",
          top: `${hover()?.top ?? 0}px`,
          left: `${hover()?.left ?? 0}px`,
        }}
      >
        <button type="button" class="zbe-handle-btn" aria-label={messages().addBlock} title={messages().addBlock} onClick={addBelow}>
          +
        </button>
        {/* A div, not a button: browsers will not start a native drag from a <button>. */}
        <div
          role="button"
          tabIndex={0}
          class="zbe-handle-btn zbe-grip"
          draggable={true}
          aria-label={messages().blockMenu}
          aria-haspopup="menu"
          title={messages().blockMenu}
          onPointerDown={() => (pressing = true)}
          onDragStart={onDragStart}
          onDragEnd={() => {
            dragging = null;
            pressing = false;
          }}
          onClick={openMenu}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              openMenu();
            }
          }}
        >
          ⋮⋮
        </div>
      </div>

      <DropdownMenu
        open={menuOpen()}
        onOpenChange={setMenuOpen}
        getAnchorRect={() => handle.getBoundingClientRect()}
        placement="left-start"
      >
        <DropdownMenuContent class="zbe-block-menu">
          <DropdownMenuSub>
            <DropdownMenuSubTrigger>{messages().turnInto}</DropdownMenuSubTrigger>
            <DropdownMenuSubContent>
              <For each={turnIntoItems()}>
                {(item) => (
                  <DropdownMenuItem
                    onSelect={() =>
                      withBlock((v, index, list) => {
                        selectBlock(index, list)(v.state, v.dispatch);
                        item.command(v.state, v.dispatch, v);
                      })
                    }
                  >
                    <span class="zbe-menu-icon">{item.icon}</span>
                    {item.title}
                  </DropdownMenuItem>
                )}
              </For>
            </DropdownMenuSubContent>
          </DropdownMenuSub>
          <DropdownMenuItem onSelect={() => withBlock((v, i, list) => duplicateBlock(i, list)(v.state, v.dispatch))}>
            {messages().duplicate}
          </DropdownMenuItem>
          <Show when={menuColumns() > 0}>
            <DropdownMenuSeparator />
            <Show when={menuColumns() < MAX_COLUMNS}>
              <DropdownMenuItem onSelect={() => withBlock((v, _i, list) => insertColumnAt(list)(v.state, v.dispatch))}>
                {messages().addColumn}
              </DropdownMenuItem>
            </Show>
            <DropdownMenuItem onSelect={() => withBlock((v, _i, list) => removeColumnAt(list)(v.state, v.dispatch))}>
              {messages().removeColumn}
            </DropdownMenuItem>
            <DropdownMenuItem variant="destructive" onSelect={() => withBlock((v, _i, list) => deleteColumnsAt(list)(v.state, v.dispatch))}>
              {messages().deleteColumns}
            </DropdownMenuItem>
          </Show>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => withBlock((v, i, list) => deleteBlock(i, list)(v.state, v.dispatch))}>
            {messages().delete}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>

      <SlashMenu
        open={slash().active}
        left={slash().left}
        top={slash().top}
        items={matches()}
        active={activeItem()}
        emptyText={messages().slashEmpty}
        onPick={pick}
        onHover={setActiveItem}
      />
      <MentionMenu
        open={mention().active}
        left={mention().left}
        top={mention().top}
        items={mentionItems()}
        active={activeMention()}
        emptyText={messages().mentionEmpty}
        onPick={pickMention}
        onHover={setActiveMention}
      />
      <Show when={view()}>
        <FormatToolbar view={view()} version={version()} focused={focused()} messages={messages()} extra={props.toolbarExtra} />
      </Show>
    </div>
  );
}
