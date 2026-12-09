import { For, Show, createEffect, createMemo, createSignal, on, type Accessor, type JSX } from "solid-js";
import { Button, Icon } from "@algorisys/zen-ui-solid";
import type { EditorView } from "prosemirror-view";
import type { CommentInfo, ThreadInfo } from "../api";
import type { Workspace } from "../workspace";
import { resolveAnchor } from "./anchors";
import { Composer, type Mentionable } from "./Composer";
import { threadAnchor, type CommentStore } from "./store";

const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
const absolute = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

/** "3 min ago", "yesterday", or a date for older times. */
export function ago(iso: string, now = Date.now()): string {
  const t = new Date(iso).getTime();
  const s = Math.round((t - now) / 1000);
  if (Math.abs(s) < 45) return "just now";
  const m = Math.round(s / 60);
  if (Math.abs(m) < 60) return relative.format(m, "minute");
  const h = Math.round(m / 60);
  if (Math.abs(h) < 24) return relative.format(h, "hour");
  const d = Math.round(h / 24);
  if (Math.abs(d) < 7) return relative.format(d, "day");
  return absolute.format(new Date(t));
}

const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** A comment's text, with its mentions picked out. */
export function CommentBody(props: { body: string; names: string[] }): JSX.Element {
  const parts = createMemo(() => {
    const names = props.names.filter(Boolean).sort((a, b) => b.length - a.length);
    if (!names.length) return [{ text: props.body, mention: false }];
    const re = new RegExp(`(@(?:${names.map(escape).join("|")}))`, "g");
    return props.body.split(re).map((text, i) => ({ text, mention: i % 2 === 1 }));
  });
  return (
    <p class="dt-comment-body">
      <For each={parts()}>{(p) => (p.mention ? <span class="dt-mention">{p.text}</span> : p.text)}</For>
    </p>
  );
}

/**
 * The comments of a page, beside it: open threads in the order of the text
 * they are on, then threads whose text was deleted. Resolved threads on demand.
 */
export function CommentsPanel(props: {
  ws: Workspace;
  store: CommentStore;
  view: Accessor<EditorView | undefined>;
  /** Bumped when the editor changes, to re-order threads. */
  version: Accessor<number>;
  /** Select the thread's text in the page and scroll to it. */
  onJump(thread: ThreadInfo): void;
  /** Whether we may comment (viewers of a restricted page only read). */
  canComment: Accessor<boolean>;
}) {
  const s = props.store;
  const [showResolved, setShowResolved] = createSignal(false);

  /** People who can be mentioned: the workspace's members, and the threads' own people (for guests). */
  const people = createMemo<Mentionable[]>(() => {
    const list = new Map<string, string>();
    for (const p of props.ws.people()) if (p.id !== props.ws.userId && !p.bot) list.set(p.id, p.name);
    for (const [id, name] of Object.entries(s.data().people)) if (id !== props.ws.userId && !list.has(id)) list.set(id, name);
    return [...list].map(([id, name]) => ({ id, name }));
  });

  const placed = createMemo(() => {
    props.version();
    const view = props.view();
    return s.data().threads.map((t) => ({ t, at: view ? (resolveAnchor(view.state, threadAnchor(t))?.from ?? null) : null }));
  });
  const open = createMemo(() =>
    placed()
      .filter((x) => !x.t.resolvedAt)
      .sort((a, b) => (a.at ?? Infinity) - (b.at ?? Infinity)),
  );
  const resolved = createMemo(() => placed().filter((x) => x.t.resolvedAt).reverse());

  // Show the active thread.
  createEffect(
    on(s.active, (id) => {
      if (!id) return;
      if (s.data().threads.find((t) => t.id === id)?.resolvedAt) setShowResolved(true);
      queueMicrotask(() => document.getElementById(`dt-thread-${id}`)?.scrollIntoView({ block: "nearest", behavior: "smooth" }));
    }),
  );

  return (
    <aside class="dt-comments" aria-label="Comments">
      <header class="dt-comments-head">
        <h2 class="dt-comments-title">Comments</h2>
        <button type="button" class="dt-icon-btn" aria-label="Close comments" title="Close" onClick={() => s.setOpen(false)}>
          <Icon name="x" size={16} />
        </button>
      </header>
      <div class="dt-comments-list">
        <Show when={s.draft()}>
          {(d) => (
            <section class="dt-thread dt-thread-active">
              <blockquote class="dt-thread-quote">{d().quote}</blockquote>
              <Composer
                people={people()}
                placeholder="Add a comment… (@ to mention)"
                submitLabel="Comment"
                autofocus
                onSubmit={(body, mentions) => s.start(body, mentions)}
                onCancel={() => s.setDraft(null)}
              />
            </section>
          )}
        </Show>
        <Show when={s.loaded() && !s.draft() && open().length === 0}>
          <p class="dt-muted dt-small">
            <Show when={props.canComment()} fallback="No open comments. You can read this page but not comment on it.">
              No open comments. Select some text and press <strong>Comment</strong> to start a thread.
            </Show>
          </p>
        </Show>
        <For each={open()}>{(x) => <Thread ws={props.ws} store={s} thread={x.t} orphan={x.at === null && !!props.view()} people={people()} onJump={props.onJump} canComment={props.canComment} />}</For>
        <Show when={resolved().length > 0}>
          <button type="button" class="dt-link-btn dt-small dt-comments-toggle" onClick={() => setShowResolved((v) => !v)}>
            {showResolved() ? "Hide" : "Show"} {resolved().length} resolved
          </button>
          <Show when={showResolved()}>
            <For each={resolved()}>
              {(x) => <Thread ws={props.ws} store={s} thread={x.t} orphan={x.at === null && !!props.view()} people={people()} onJump={props.onJump} canComment={props.canComment} />}
            </For>
          </Show>
        </Show>
      </div>
    </aside>
  );
}

function Thread(props: {
  ws: Workspace;
  store: CommentStore;
  thread: ThreadInfo;
  orphan: boolean;
  people: Mentionable[];
  onJump(thread: ThreadInfo): void;
  canComment: Accessor<boolean>;
}) {
  const s = props.store;
  const t = () => props.thread;
  const isActive = () => s.active() === t().id;
  return (
    <section
      id={`dt-thread-${t().id}`}
      class="dt-thread"
      classList={{ "dt-thread-active": isActive(), "dt-thread-resolved": !!t().resolvedAt }}
      onClick={(e) => {
        if ((e.target as HTMLElement).closest("button, textarea, a, input")) return;
        s.setActive(t().id);
        if (!props.orphan) props.onJump(t());
      }}
    >
      <div class="dt-thread-top">
        <blockquote class="dt-thread-quote" title={props.orphan ? "The text this was about was deleted" : "Show in the page"}>
          <Show when={props.orphan}>
            <span class="dt-muted">(deleted) </span>
          </Show>
          {t().quote || "…"}
        </blockquote>
        <Show when={props.canComment()}>
        <Button
          size="sm"
          variant="ghost"
          aria-label={t().resolvedAt ? "Reopen the thread" : "Resolve the thread"}
          title={t().resolvedAt ? "Reopen" : "Resolve"}
          onClick={() => void s.resolve(t().id, !t().resolvedAt)}
        >
          <Icon name={t().resolvedAt ? "repeat" : "check"} size={14} />
        </Button>
        </Show>
      </div>
      <Show when={t().resolvedAt}>
        <p class="dt-muted dt-small">Resolved by {s.nameOf(t().resolvedBy)}</p>
      </Show>
      <For each={t().comments}>{(c) => <Comment ws={props.ws} store={s} thread={t()} comment={c} people={props.people} />}</For>
      <Show when={isActive() && props.canComment()}>
        <Composer people={props.people} placeholder="Reply… (@ to mention)" submitLabel="Reply" onSubmit={(body, mentions) => s.reply(t().id, body, mentions)} />
      </Show>
    </section>
  );
}

function Comment(props: { ws: Workspace; store: CommentStore; thread: ThreadInfo; comment: CommentInfo; people: Mentionable[] }) {
  const s = props.store;
  const c = () => props.comment;
  const [editing, setEditing] = createSignal(false);
  const mine = () => c().authorId === props.ws.userId;
  const mentioned = createMemo(() =>
    c().mentions.map((id) => ({ id, name: props.ws.people().find((p) => p.id === id)?.name ?? s.data().people[id] ?? "" })),
  );
  return (
    <div class="dt-comment-item">
      <div class="dt-comment-meta">
        <strong>{s.nameOf(c().authorId)}</strong>
        <span class="dt-muted dt-small" title={absolute.format(new Date(c().createdAt))}>
          {ago(c().createdAt)}
          {c().editedAt ? " · edited" : ""}
        </span>
        <Show when={mine() && !editing()}>
          <span class="dt-comment-tools">
            <button type="button" class="dt-row-btn" aria-label="Edit the comment" title="Edit" onClick={() => setEditing(true)}>
              <Icon name="edit" size={13} />
            </button>
            <button
              type="button"
              class="dt-row-btn"
              aria-label="Delete the comment"
              title="Delete"
              onClick={() => {
                const last = props.thread.comments.length === 1;
                if (confirm(last ? "Delete this comment and its thread?" : "Delete this comment?")) void s.remove(props.thread.id, c().id);
              }}
            >
              <Icon name="trash" size={13} />
            </button>
          </span>
        </Show>
      </div>
      <Show
        when={editing()}
        fallback={<CommentBody body={c().body} names={mentioned().map((m) => m.name)} />}
      >
        <Composer
          people={props.people}
          placeholder="Edit the comment"
          submitLabel="Save"
          initial={c().body}
          initialMentions={mentioned()}
          autofocus
          onSubmit={async (body, mentions) => {
            const ok = await s.edit(props.thread.id, c().id, body, mentions);
            if (ok) setEditing(false);
            return ok;
          }}
          onCancel={() => setEditing(false)}
        />
      </Show>
    </div>
  );
}
