import { Show, createSignal } from "solid-js";
import { Button, Icon } from "@algorisys/zen-ui-solid";
import { PageShareDialog } from "./PageShareDialog";
import { useFolderVersion } from "./reactive";
import type { Workspace } from "./workspace";

/** A page's top: "View only", the Share button, and the title (stored in the folder). */
export function PageHeader(props: {
  ws: Workspace;
  pageId: string;
  name: string;
  /** Enter or ↓ in the title: move into the page. */
  onLeaveTitle?(): void;
  titleRef?(el: HTMLInputElement): void;
}) {
  const isGuest = props.ws.role === "guest";
  const [sharing, setSharing] = createSignal(false);
  const version = useFolderVersion(props.ws.folder);
  // Private pages are mine alone: they cannot be shared with guests (move them to a space first).
  const isPrivate = () => (version(), props.ws.folder.isPrivate(props.pageId));
  return (
    <>
      <div class="dt-page-head">
        <Show when={!props.ws.canEdit(props.pageId)}>
          <span class="dt-readonly-tag">View only</span>
        </Show>
        <Show when={isPrivate()}>
          <span class="dt-readonly-tag" title="Only you can see this page">
            <Icon name="lock" size={12} /> Private
          </span>
        </Show>
        <Show when={props.ws.session && !isGuest && !isPrivate()}>
          <Button variant="ghost" size="sm" aria-label="Share this page" onClick={() => setSharing(true)}>
            <Icon name="users" size={14} /> Share
          </Button>
          <PageShareDialog
            session={props.ws.session!}
            workspaceId={props.ws.id}
            pageId={props.pageId}
            pageName={props.name}
            open={sharing()}
            onOpenChange={setSharing}
          />
        </Show>
      </div>
      <input
        ref={(el) => props.titleRef?.(el)}
        readOnly={isGuest}
        class="dt-title"
        value={props.name}
        placeholder="Untitled"
        aria-label="Page title"
        autofocus={props.name === ""}
        onInput={(e) => props.ws.folder.rename(props.pageId, e.currentTarget.value)}
        onKeyDown={(e) => {
          if (props.onLeaveTitle && (e.key === "Enter" || e.key === "ArrowDown")) {
            e.preventDefault();
            props.onLeaveTitle();
          }
        }}
      />
    </>
  );
}
