/**
 * The window event fired when the server says a page's comments changed
 * (workspace.ts sends it). `oid` null means any page: fetch again after a
 * reconnect, as pushes may have been missed.
 */
export const COMMENTS_CHANGED = "dt-comments-changed";

export interface CommentsChanged {
  workspace: string;
  oid: string | null;
}

/** Call `run` when the comments of `pageId` in `workspace` may have changed. Returns a stop function. */
export function onCommentsChanged(workspace: string, pageId: string, run: () => void): () => void {
  const listener = (e: Event) => {
    const d = (e as CustomEvent<CommentsChanged>).detail;
    if (d?.workspace === workspace && (d.oid === null || d.oid === pageId)) run();
  };
  window.addEventListener(COMMENTS_CHANGED, listener);
  return () => window.removeEventListener(COMMENTS_CHANGED, listener);
}
