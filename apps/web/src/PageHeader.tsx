import { Show, createResource, createSignal, type JSX } from "solid-js";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  Icon,
  toast,
} from "@algorisys/zen-ui-solid";
import { download, fileName, pageMarkdown } from "./markdown";
import { pageHtml, printPage } from "./export";
import { duplicatePage } from "./duplicate";
import { go } from "./route";
import { PageShareDialog } from "./PageShareDialog";
import { PermissionsDialog } from "./PermissionsDialog";
import { useFolderVersion } from "./reactive";
import type { Workspace } from "./workspace";
import { VersionHistory } from "./VersionHistory";
import { PageReminderDialog } from "./reminders/Reminders";

/** A page's top: "View only", the Share button, and the title (stored in the folder). */
export function PageHeader(props: {
  ws: Workspace;
  pageId: string;
  name: string;
  /** Enter or ↓ in the title: move into the page. */
  onLeaveTitle?(): void;
  titleRef?(el: HTMLInputElement): void;
  /** More buttons for the top row, before the page menu. */
  actions?: JSX.Element;
}) {
  const isGuest = props.ws.role === "guest";
  const [sharing, setSharing] = createSignal(false);
  const version = useFolderVersion(props.ws.folder);
  // Private pages are mine alone: they cannot be shared with guests (move them to a space first).
  const isPrivate = () => (version(), props.ws.folder.isPrivate(props.pageId));
  const canEdit = () => props.ws.canEdit(props.pageId);
  // In a restricted page's subtree: only the people and groups on its list see it.
  const restrictedBy = () => (version(), props.ws.folder.sectionOf(props.pageId)?.pageId);
  const hasPermissions = () => !!props.ws.session && !isGuest && !isPrivate();
  const [permissions, setPermissions] = createSignal(false);
  // Publishing: for members of a cloud workspace, on pages of text that are not private.
  const canPublish = () => !!props.ws.session && !isGuest && !isPrivate() && canEdit() && props.ws.folder.meta(props.pageId)?.kind === "document";
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [reminding, setReminding] = createSignal(false);
  const [slug, { mutate: setSlug }] = createResource(
    () => menuOpen() && canPublish(),
    async () => (await props.ws.session!.published(props.ws.id)).find((p) => p.oid === props.pageId)?.slug ?? null,
  );
  const copyLink = async (s: string) => {
    const link = props.ws.session!.publicLink(s);
    try {
      await navigator.clipboard.writeText(link);
      toast.success("Public link copied.");
    } catch {
      toast(link);
    }
  };
  const publish = async () => {
    try {
      const { slug: s } = await props.ws.session!.publish(props.ws.id, props.pageId);
      setSlug(s);
      await copyLink(s);
    } catch (e) {
      toast.error(`Could not publish: ${(e as Error).message}`);
    }
  };
  const unpublish = async () => {
    try {
      await props.ws.session!.unpublish(props.ws.id, props.pageId);
      setSlug(null);
      toast.success("The page is no longer on the web.");
    } catch (e) {
      toast.error(`Could not stop publishing: ${(e as Error).message}`);
    }
  };

  // Versions are kept on the server, for members' pages.
  const hasHistory = () => !!props.ws.session && !isGuest && props.ws.folder.meta(props.pageId)?.kind === "document";
  const [history, setHistory] = createSignal(false);
  const isTemplate = () => (version(), props.ws.folder.meta(props.pageId)?.template === true);
  const duplicate = async () => {
    const parent = props.ws.folder.parentOf(props.pageId);
    if (!parent) return;
    try {
      const id = await duplicatePage(props.ws, props.pageId, parent, { name: `${props.name || "Untitled"} (copy)`, afterId: props.pageId });
      go({ name: "page", id });
    } catch (e) {
      toast.error(`Could not duplicate the page: ${(e as Error).message}`);
    }
  };

  const exportPage = async (as: "md" | "html" | "pdf") => {
    try {
      if (as === "md") download(fileName(props.name, "md"), await pageMarkdown(props.ws, props.pageId));
      else if (as === "html") download(fileName(props.name, "html"), await pageHtml(props.ws, props.pageId), "text/html");
      else await printPage(props.ws, props.pageId);
    } catch (e) {
      toast.error(`Could not export the page: ${(e as Error).message}`);
    }
  };
  return (
    <>
      <div class="dt-page-head">
        <Show when={!canEdit()}>
          <span class="dt-readonly-tag">{!isGuest && props.ws.canComment(props.pageId) ? "Can comment" : "View only"}</span>
        </Show>
        <Show when={restrictedBy()}>
          <button
            type="button"
            class="dt-readonly-tag dt-tag-btn"
            title="Only the people and groups on its list can open this page"
            onClick={() => setPermissions(true)}
          >
            <Icon name="lock" size={12} /> Restricted
          </button>
        </Show>
        <Show when={isPrivate()}>
          <span class="dt-readonly-tag" title="Only you can see this page">
            <Icon name="lock" size={12} /> Private
          </span>
        </Show>
        <Show when={props.ws.session && !isGuest && !isPrivate() && canEdit()}>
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
        {props.actions}
        <DropdownMenu open={menuOpen()} onOpenChange={setMenuOpen}>
          <DropdownMenuTrigger class="dt-icon-btn" aria-label="More page actions" title="More">
            <Icon name="more-vertical" size={16} />
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <Show when={hasPermissions()}>
              <DropdownMenuItem onSelect={() => setPermissions(true)}>
                <Icon name="lock" size={14} /> Permissions…
              </DropdownMenuItem>
            </Show>
            <Show when={!isGuest && canEdit()}>
              <DropdownMenuItem onSelect={() => void duplicate()}>
                <Icon name="file" size={14} /> Duplicate
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => props.ws.folder.setTemplate(props.pageId, !isTemplate())}>
                <Icon name="book" size={14} /> {isTemplate() ? "Stop using as a template" : "Use as a template"}
              </DropdownMenuItem>
            </Show>
            <Show when={props.ws.session && !isGuest}>
              <DropdownMenuItem onSelect={() => setReminding(true)}>
                <Icon name="bell" size={14} /> Remind me…
              </DropdownMenuItem>
            </Show>
            <DropdownMenuItem onSelect={() => void exportPage("md")}>
              <Icon name="download" size={14} /> Export as Markdown
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => void exportPage("html")}>
              <Icon name="download" size={14} /> Export as HTML
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => void exportPage("pdf")}>
              <Icon name="file" size={14} /> Print or save as PDF…
            </DropdownMenuItem>
            <Show when={hasHistory()}>
              <DropdownMenuItem onSelect={() => setHistory(true)}>
                <Icon name="clock" size={14} /> Version history
              </DropdownMenuItem>
            </Show>
            <Show when={canPublish()}>
              <DropdownMenuSeparator />
              <Show
                when={slug()}
                fallback={
                  <DropdownMenuItem disabled={slug.loading} onSelect={() => void publish()}>
                    <Icon name="external-link" size={14} /> Publish to the web
                  </DropdownMenuItem>
                }
              >
                {(s) => (
                  <>
                    <DropdownMenuItem onSelect={() => void copyLink(s())}>
                      <Icon name="external-link" size={14} /> Copy public link
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => void unpublish()}>
                      <Icon name="x" size={14} /> Stop publishing
                    </DropdownMenuItem>
                  </>
                )}
              </Show>
            </Show>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      <Show when={props.ws.session && !isGuest}>
        <PageReminderDialog ws={props.ws} pageId={props.pageId} open={reminding()} onOpenChange={setReminding} />
      </Show>
      <Show when={hasPermissions()}>
        <PermissionsDialog ws={props.ws} pageId={props.pageId} pageName={props.name} open={permissions()} onOpenChange={setPermissions} />
      </Show>
      <Show when={hasHistory()}>
        <VersionHistory ws={props.ws} pageId={props.pageId} open={history()} onOpenChange={setHistory} />
      </Show>
      <input
        ref={(el) => props.titleRef?.(el)}
        readOnly={isGuest || !canEdit()}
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
