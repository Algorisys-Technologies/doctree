import { For, Show, createMemo, createSignal, onCleanup, type JSX } from "solid-js";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuLabel,
  DropdownMenuTrigger,
  Icon,
  Search,
  Sidebar as ZenSidebar,
  SidebarContent,
  SidebarFooter,
  SidebarHeader,
  SidebarHeaderLabel,
  Tree,
  type TreeNode,
  toast,
} from "@algorisys/zen-ui-solid";
import { type TreeItem } from "@doctree/model";
import { createDatabasePage } from "./database/create";
import { go, route } from "./route";
import { ProfileDialog } from "./ProfileDialog";
import { openQuickFind } from "./QuickFind";
import { canAsk, setAskOpen } from "./ai/AskPanel";
import { setInboxOpen, useUnread } from "./comments/Inbox";
import { download, importMarkdown } from "./markdown";
import { importAsDatabase } from "./database/csv";
import { isConfluenceExport } from "./confluence";
import { importNotion } from "./notionImport";
import { readZip } from "./zip";
import { parseCsv } from "@doctree/model";
import { TemplateDialog } from "./TemplateDialog";
import { ShareDialog } from "./ShareDialog";
import { ApiTokensDialog } from "./ApiTokensDialog";
import { AuditDialog } from "./AuditDialog";
import { WebhooksDialog } from "./WebhooksDialog";
import { isAdminRole, type Restored, type Session } from "./api";
import { RestoredDialog } from "./RestoredDialog";
import { GroupsDialog } from "./GroupsDialog";
import { type Appearance, appearance, appearances, isAppearance, onAppearance, setAppearance } from "./theme";
import { AiSettingsDialog } from "./ai/AiSettingsDialog";
import { useFolderVersion } from "./reactive";
import type { Workspace } from "./workspace";

/** Files imported as databases. */
const CSV = /\.(csv|tsv)$/i;
const ZIP = /\.zip$/i;

/** A small icon button inside a tree row; it must not select the row. */
function RowButton(props: { label: string; icon: "plus" | "trash" | "chart" | "upload" | "book"; onClick: () => void }) {
  return (
    <button
      type="button"
      class="dt-row-btn"
      aria-label={props.label}
      title={props.label}
      onClick={(e) => {
        e.stopPropagation();
        props.onClick();
      }}
      onKeyDown={(e) => e.stopPropagation()}
    >
      <Icon name={props.icon} size={14} />
    </button>
  );
}

const STATUS_TEXT = {
  local: "Saved on this device",
  online: "Synced",
  connecting: "Offline: changes are saved and will sync",
  unauthorized: "Not syncing: sign in again",
  forbidden: "You no longer have access",
  closed: "Not syncing",
} as const;

/** The workspace name; with an account, a menu to switch between workspaces. */
function WorkspaceMenu(props: { ws: Workspace; onSwitch(id: string): void }) {
  const [list, setList] = createSignal(props.ws.session?.workspaces ?? []);
  let restorePicker!: HTMLInputElement;
  const [auditOpen, setAuditOpen] = createSignal(false);
  const [hooksOpen, setHooksOpen] = createSignal(false);
  const [groupsOpen, setGroupsOpen] = createSignal(false);
  const backup = async () => {
    const session = props.ws.session;
    if (!session) return;
    const busy = toast.loading("Making a backup…");
    try {
      const { blob, name } = await session.backup(props.ws.id);
      download(name, blob, "application/zip");
      toast.success("Backup downloaded. Restore it on a server that does not have this workspace.");
    } catch (e) {
      toast.error(`Could not make a backup: ${(e as Error).message}`);
    } finally {
      toast.dismiss(busy);
    }
  };
  const [restored, setRestored] = createSignal<Restored | null>(null);
  const closeRestored = () => {
    const r = restored();
    setRestored(null);
    if (r) props.onSwitch(r.workspace_id);
  };
  const restore = async (file: File) => {
    const session = props.ws.session;
    if (!session) return;
    const busy = toast.loading(`Restoring ${file.name}…`);
    try {
      const r = await session.restoreBackup(file);
      await session.refreshMe();
      setList(session.workspaces);
      // Show what came back and who to invite again; open it once that is closed.
      setRestored(r);
    } catch (e) {
      toast.error(`Could not restore: ${(e as Error).message}`);
    } finally {
      toast.dismiss(busy);
    }
  };
  const refresh = (open: boolean) => {
    const session = props.ws.session;
    // Someone may have added us to a workspace since we opened this one.
    if (open && session)
      void session.refreshMe().then(
        () => setList(session.workspaces),
        () => {},
      );
  };
  return (
    <Show when={props.ws.session} fallback={<SidebarHeaderLabel>{props.ws.name}</SidebarHeaderLabel>}>
      <DropdownMenu onOpenChange={refresh}>
        <DropdownMenuTrigger class="dt-ws-switch" aria-label="Switch workspace">
          <span class="dt-ws-name">{props.ws.name}</span>
          <Icon name="chevrons-up-down" size={14} />
        </DropdownMenuTrigger>
        <DropdownMenuContent>
          <DropdownMenuLabel>Workspaces</DropdownMenuLabel>
          <For each={list()}>
            {(w) => (
              <DropdownMenuItem onSelect={() => w.id !== props.ws.id && props.onSwitch(w.id)}>
                <span class="dt-ws-item">
                  <span>{w.name}</span>
                  <Show when={w.role === "guest"}>
                    <span class="dt-muted dt-role-tag">Guest</span>
                  </Show>
                  <Show when={w.id === props.ws.id}>
                    <Icon name="check" size={14} />
                  </Show>
                </span>
              </DropdownMenuItem>
            )}
          </For>
          <DropdownMenuSeparator />
          <Show when={isAdminRole(props.ws.role)}>
            <DropdownMenuItem onSelect={() => setAuditOpen(true)}>
              <Icon name="clock" size={14} /> Audit log
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => setGroupsOpen(true)}>
              <Icon name="users" size={14} /> Groups
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => setHooksOpen(true)}>
              <Icon name="external-link" size={14} /> Webhooks
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => void backup()}>
              <Icon name="download" size={14} /> Download a backup
            </DropdownMenuItem>
          </Show>
          <DropdownMenuItem onSelect={() => restorePicker.click()}>
            <Icon name="upload" size={14} /> Restore from a backup…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <AuditDialog ws={props.ws} open={auditOpen()} onOpenChange={setAuditOpen} />
      <Show when={props.ws.session}>
        {(session) => (
          <>
            <WebhooksDialog session={session()} workspaceId={props.ws.id} open={hooksOpen()} onOpenChange={setHooksOpen} />
            <GroupsDialog session={session()} workspaceId={props.ws.id} open={groupsOpen()} onOpenChange={setGroupsOpen} />
            <RestoredDialog session={session()} restored={restored()} onClose={closeRestored} />
          </>
        )}
      </Show>
      <input
        ref={restorePicker}
        type="file"
        hidden
        accept=".zip,application/zip"
        aria-label="A Doctree backup to restore"
        onChange={(e) => {
          const file = e.currentTarget.files?.[0];
          e.currentTarget.value = "";
          if (file) void restore(file);
        }}
      />
    </Show>
  );
}

/** Light, dark, or as the system is: this device's choice. */
/** Light or dark: saved to the account when signed in (every device), else on this device. */
function AppearanceMenu(props: { session?: Session }) {
  const [choice, setChoice] = createSignal<Appearance>(appearance());
  onCleanup(onAppearance(setChoice));
  const choose = (v: Appearance) => {
    setAppearance(v);
    props.session?.saveAppearance(v).catch(() => toast.error("Saved on this device only: your account could not be reached."));
  };
  return (
    <DropdownMenu>
      <DropdownMenuTrigger class="dt-footer-btn" aria-label="Appearance">
        <Icon name="eye" size={16} /> Appearance
      </DropdownMenuTrigger>
      <DropdownMenuContent>
        <DropdownMenuRadioGroup value={choice()} onChange={(v) => isAppearance(v) && choose(v)}>
          <For each={appearances}>{([value, label]) => <DropdownMenuRadioItem value={value}>{label}</DropdownMenuRadioItem>}</For>
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function Sidebar(props: { ws: Workspace; onSignIn(): void; onSignOut(): void; onSwitch(id: string): void }) {
  const folder = props.ws.folder;
  const version = useFolderVersion(folder);
  // Guests cannot change the page tree: no adding, moving or deleting pages.
  const canArrange = props.ws.role !== "guest";
  const [expanded, setExpanded] = createSignal<string[]>([]);
  const [filter, setFilter] = createSignal("");
  const [sharing, setSharing] = createSignal(false);
  const [tokens, setTokens] = createSignal(false);
  const [aiSettings, setAiSettings] = createSignal(false);
  const isAdmin = () => isAdminRole(props.ws.role);
  const [profile, setProfile] = createSignal(false);
  // We left this workspace: open another one, or sign out if there is none.
  const leftWorkspace = async () => {
    const session = props.ws.session;
    if (!session) return;
    const name = props.ws.name;
    await session.refreshMe().catch(() => {});
    const next = session.workspaces.find((w) => w.id !== props.ws.id);
    if (next) {
      toast.success(`You left ${name}.`);
      props.onSwitch(next.id);
    } else {
      toast.success(`You left ${name}. You are not in any other workspace.`);
      props.onSignOut();
    }
  };
  // The space a template is being picked for.
  const [templateFor, setTemplateFor] = createSignal<string | null>(null);
  const mac = /Mac|iPhone|iPad/.test(navigator.platform);
  // Re-read the name after a rename (the session object is not reactive).
  const [nameVersion, setNameVersion] = createSignal(0);

  // The workspace's spaces, then my private folder as one more space at the end.
  const spaces = createMemo<TreeItem[]>(() => {
    version();
    const root = folder.privateRootId;
    const shared = folder.tree();
    return root ? [...shared, { id: root, name: "Private", kind: "space", icon: "", children: folder.tree(root) }] : shared;
  });

  /** Move a page to the top level of another space (Private included). */
  const moveTo = (id: string, spaceId: string) => {
    try {
      folder.move(id, spaceId);
    } catch (e) {
      toast.error(folder.isRestricted(id) ? "A restricted page moves among the pages it is shown with. Change its permissions to share it elsewhere." : `Could not move the page: ${(e as Error).message}`);
      return;
    }
    setExpanded((e) => (e.includes(spaceId) ? e : [...e, spaceId]));
  };
  const spaceOf = (id: string): string | undefined => {
    let p: string | undefined = id;
    while (p !== undefined) {
      const parent = folder.parentOf(p);
      if (parent === folder.rootId || parent === folder.privateRootId) return p === id ? undefined : p;
      p = parent;
    }
    return undefined;
  };

  const selected = () => {
    const r = route();
    return r.name === "page" ? r.id : null;
  };

  const addPage = (parentId: string) => {
    const id = folder.addPage(parentId, { name: "", kind: "document" }, props.ws.userId);
    if (parentId !== folder.rootId) setExpanded((e) => (e.includes(parentId) ? e : [...e, parentId]));
    go({ name: "page", id });
  };

  const addDatabase = async (parentId: string) => {
    const { id, ready } = createDatabasePage(props.ws, parentId);
    if (parentId !== folder.rootId) setExpanded((e) => (e.includes(parentId) ? e : [...e, parentId]));
    await ready;
    go({ name: "page", id });
  };

  // Import: the space the picked Markdown files go into.
  let picker!: HTMLInputElement;
  let importInto = "";
  const pickImport = (spaceId: string) => {
    importInto = spaceId;
    picker.value = "";
    picker.click();
  };
  const runImport = async (files: File[]) => {
    if (!files.length || !importInto) return;
    const parent = importInto;
    try {
      // Notion exports (.zip) become their pages and databases; CSV files
      // databases; Markdown files (and their pictures) pages.
      const ids: string[] = [];
      for (const file of files.filter((f) => ZIP.test(f.name))) {
        const busy = toast.loading(`Importing ${file.name}…`);
        try {
          const session = props.ws.session;
          if (session && (await isConfluenceExport(readZip(new Uint8Array(await file.arrayBuffer()))))) {
            const mine = parent === folder.privateRootId;
            const r = await session.importConfluence(props.ws.id, file, mine ? { private: true } : { parentId: parent });
            const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;
            const parts = [plural(r.pages, "page", "pages")];
            if (r.comments) parts.push(plural(r.comments, "comment", "comments"));
            const restricted = r.restricted ? ` ${plural(r.restricted, "page is", "pages are")} restricted as in Confluence.` : "";
            const missing = r.missing_files ? ` ${plural(r.missing_files, "attachment", "attachments")} could not be stored.` : "";
            toast.success(`Imported ${parts.join(" and ")} from Confluence.${restricted}${missing}`);
            if (r.people_not_found.length)
              toast(
                `Not in this workspace: ${r.people_not_found.slice(0, 5).join(", ")}${r.people_not_found.length > 5 ? ` and ${r.people_not_found.length - 5} more` : ""}. Their comments are under your name, starting with theirs, and they are not on any restricted page.`,
                { duration: 20000 },
              );
            if (r.first_id) ids.push(r.first_id);
            continue;
          }
          const r = await importNotion(props.ws, parent, file);
          const parts = [`${r.pages} ${r.pages === 1 ? "page" : "pages"}`];
          if (r.databases) parts.push(`${r.databases} ${r.databases === 1 ? "database" : "databases"} (${r.rows} ${r.rows === 1 ? "row" : "rows"})`);
          toast.success(`Imported ${parts.join(" and ")} from Notion.${r.missing ? ` ${r.missing} pictures could not be read.` : ""}`);
          if (r.first) ids.push(r.first);
        } finally {
          toast.dismiss(busy);
        }
      }
      files = files.filter((f) => !ZIP.test(f.name));
      const csv = files.filter((f) => CSV.test(f.name));
      for (const file of csv) {
        const { id, rows } = await importAsDatabase(props.ws, parent, file, parseCsv(await file.text()));
        toast.success(`Imported ${file.name}: ${rows === 1 ? "1 row" : `${rows} rows`}.`);
        ids.push(id);
      }
      const pages = await importMarkdown(
        props.ws,
        parent,
        files.filter((f) => !CSV.test(f.name)),
      );
      if (pages.length) toast.success(pages.length === 1 ? "Imported 1 page." : `Imported ${pages.length} pages.`);
      ids.push(...pages);
      if (!ids.length) return toast.error("Pick Markdown (.md), CSV (.csv), or Notion or Confluence export (.zip) files to import.");
      go({ name: "page", id: ids[0]! });
    } catch (e) {
      toast.error(`Could not import: ${(e as Error).message}`);
    }
  };

  const trash = (id: string) => {
    folder.moveToTrash(id, props.ws.userId);
    const r = route();
    if (r.name === "page" && folder.isTrashed(r.id)) go({ name: "home" });
  };

  const matches = (item: TreeItem, q: string): boolean => item.name.toLowerCase().includes(q) || item.children.some((c) => matches(c, q));

  const toNodes = (items: TreeItem[]): TreeNode[] => {
    const q = filter().trim().toLowerCase();
    return items
      .filter((item) => !q || matches(item, q))
      .map((item) => ({
        id: item.id,
        label: (
          <span class="dt-row">
            <span class="dt-row-name">
              {item.icon ? `${item.icon} ` : ""}
              {item.name || "Untitled"}
            </span>
            <Show when={item.restricted}>
              <span class="dt-tree-lock" title="Restricted: only the people and groups on its list see it">
                <Icon name="lock" size={11} aria-label="Restricted" />
              </span>
            </Show>
            <Show when={canArrange && props.ws.canEdit(item.id)}>
              <span class="dt-row-actions">
                <RowButton label="Add a page inside" icon="plus" onClick={() => addPage(item.id)} />
                <RowButton label="Add a database inside" icon="chart" onClick={() => void addDatabase(item.id)} />
                <DropdownMenu>
                  <DropdownMenuTrigger
                    class="dt-row-btn"
                    aria-label="Move to another space"
                    title="Move to another space"
                    onClick={(e: MouseEvent) => e.stopPropagation()}
                    onKeyDown={(e: KeyboardEvent) => e.stopPropagation()}
                  >
                    <Icon name="arrow-right" size={14} />
                  </DropdownMenuTrigger>
                  <DropdownMenuContent>
                    <DropdownMenuLabel>Move to</DropdownMenuLabel>
                    <For each={spaces().filter((sp) => sp.id !== spaceOf(item.id))}>
                      {(sp) => (
                        <DropdownMenuItem onSelect={() => moveTo(item.id, sp.id)}>
                          <Icon name={sp.id === folder.privateRootId ? "lock" : "folder"} size={13} /> {sp.name}
                        </DropdownMenuItem>
                      )}
                    </For>
                  </DropdownMenuContent>
                </DropdownMenu>
                <RowButton label="Move to trash" icon="trash" onClick={() => trash(item.id)} />
              </span>
            </Show>
          </span>
        ) as JSX.Element,
        icon: (item.icon ? undefined : item.kind === "database" ? "chart" : "file") as TreeNode["icon"],
        children: item.children.length ? toNodes(item.children) : undefined,
      }));
  };

  // While filtering, show every match expanded.
  const allIds = (items: TreeItem[]): string[] => items.flatMap((i) => [i.id, ...allIds(i.children)]);
  const shownExpanded = () => (filter().trim() ? allIds(spaces()) : expanded());

  const unread = useUnread(props.ws);
  return (
    <ZenSidebar class="dt-sidebar">
      <SidebarHeader>
        <div class="dt-ws-head">
          <WorkspaceMenu ws={props.ws} onSwitch={props.onSwitch} />
          <span class="dt-status" data-status={props.ws.status()} role="status">
            <span class="dt-status-dot" aria-hidden="true" />
            {STATUS_TEXT[props.ws.status()]}
          </span>
        </div>
      </SidebarHeader>
      <SidebarContent>
        <div class="dt-search">
          <Search size="sm" placeholder="Filter pages" aria-label="Filter pages" value={filter()} onValueChange={setFilter} />
          <button
            type="button"
            class="dt-row-btn dt-find-btn"
            aria-label="Find a page"
            title={`Find a page (${mac ? "⌘" : "Ctrl+"}P)`}
            onClick={openQuickFind}
          >
            <Icon name="search" size={15} />
          </button>
          <Show when={canAsk(props.ws)}>
            <button
              type="button"
              class="dt-row-btn dt-find-btn"
              aria-label="Ask your workspace"
              title={`Ask your workspace (${mac ? "⌘" : "Ctrl+"}J)`}
              onClick={() => setAskOpen(true)}
            >
              <Icon name="star" size={15} />
            </button>
          </Show>
          <Show when={props.ws.session}>
            <button
              type="button"
              class="dt-row-btn dt-find-btn dt-inbox-btn"
              aria-label={unread() ? `Inbox, ${unread()} unread` : "Inbox"}
              title="Inbox: mentions and replies"
              onClick={() => setInboxOpen(true)}
            >
              <Icon name="bell" size={15} />
              <Show when={unread() > 0}>
                <span class="dt-badge" aria-hidden="true">
                  {unread() > 99 ? "99+" : unread()}
                </span>
              </Show>
            </button>
          </Show>
        </div>
        <TemplateDialog ws={props.ws} parentId={templateFor()} onClose={() => setTemplateFor(null)} />
        <input
          ref={picker}
          type="file"
          multiple
          hidden
          accept=".md,.markdown,.mdown,.txt,.csv,.tsv,.zip,text/markdown,text/plain,text/csv,application/zip,image/*"
          aria-label="Markdown, CSV, Notion or Confluence export files to import"
          onChange={(e) => void runImport([...(e.currentTarget.files ?? [])])}
        />
        <For each={spaces()}>
          {(space) => (
            <section class="dt-space">
              <div class="dt-space-head">
                <h2 class="dt-space-title" title={space.id === folder.privateRootId ? "Only you can see these pages" : undefined}>
                  {space.name}
                  <Show when={space.restricted}>
                    <Icon name="lock" size={11} aria-label="Restricted: only the people and groups on its list see it" />
                  </Show>
                  <Show when={space.id === folder.privateRootId}>
                    <Icon name="lock" size={11} aria-label="Only you can see these pages" />
                  </Show>
                </h2>
                <Show when={canArrange && props.ws.canEdit(space.id)}>
                  <span class="dt-space-actions">
                    <RowButton label={`New page from a template in ${space.name}`} icon="book" onClick={() => setTemplateFor(space.id)} />
                    <RowButton label={`Import Markdown, CSV, or a Notion or Confluence export into ${space.name}`} icon="upload" onClick={() => pickImport(space.id)} />
                    <RowButton label={`Add a database to ${space.name}`} icon="chart" onClick={() => void addDatabase(space.id)} />
                    <RowButton label={`Add a page to ${space.name}`} icon="plus" onClick={() => addPage(space.id)} />
                  </span>
                </Show>
              </div>
              <Show when={!canArrange && space.children.length === 0}>
                <p class="dt-muted dt-small dt-pad">Nothing is shared with you here any more.</p>
              </Show>
              <Tree
                aria-label={space.name}
                density="compact"
                items={toNodes(space.children)}
                expanded={shownExpanded()}
                onExpandedChange={setExpanded}
                selected={selected()}
                onSelectedChange={(id) => go({ name: "page", id })}
              />
            </section>
          )}
        </For>
      </SidebarContent>
      <SidebarFooter>
        <div class="dt-footer">
          <Show when={canArrange}>
            <button
              type="button"
              class="dt-footer-btn"
              aria-current={route().name === "trash" ? "page" : undefined}
              onClick={() => go({ name: "trash" })}
            >
              <Icon name="trash" size={16} /> Trash
            </button>
          </Show>
          <AppearanceMenu session={props.ws.session} />
          {props.ws.session ? (
            <>
              <Show when={canArrange}>
                <button type="button" class="dt-footer-btn" onClick={() => setSharing(true)}>
                  <Icon name="users" size={16} /> Share
                </button>
                <button type="button" class="dt-footer-btn" onClick={() => setTokens(true)}>
                  <Icon name="lock" size={16} /> API tokens
                </button>
                <ApiTokensDialog session={props.ws.session} workspaceId={props.ws.id} open={tokens()} onOpenChange={setTokens} />
              </Show>
              <Show when={isAdmin()}>
                <button type="button" class="dt-footer-btn" onClick={() => setAiSettings(true)}>
                  <Icon name="star" size={16} /> AI settings
                </button>
                <AiSettingsDialog
                  session={props.ws.session}
                  workspaceId={props.ws.id}
                  open={aiSettings()}
                  onOpenChange={setAiSettings}
                  onChanged={() => props.ws.refreshAi?.()}
                />
              </Show>
              <div class="dt-account">
                <button
                  type="button"
                  class="dt-account-name dt-plain-btn"
                  title={`${props.ws.session.user.email}: profile and password`}
                  onClick={() => setProfile(true)}
                >
                  {(nameVersion(), props.ws.session.user.name || props.ws.session.user.email)}
                </button>
                <button type="button" class="dt-link" onClick={props.onSignOut}>
                  Sign out
                </button>
              </div>
              <ShareDialog
                session={props.ws.session}
                workspaceId={props.ws.id}
                open={sharing()}
                onOpenChange={setSharing}
                onLeft={() => void leftWorkspace()}
                onOwnerChanged={() => {
                  const session = props.ws.session;
                  if (!session) return;
                  toast.success("You handed the workspace over. You are an admin now.");
                  // Open it again with our new role.
                  void session.refreshMe().finally(() => props.onSwitch(props.ws.id));
                }}
              />
              <ProfileDialog
                session={props.ws.session}
                open={profile()}
                onOpenChange={setProfile}
                onRenamed={() => {
                  setNameVersion((v) => v + 1);
                  props.ws.refreshPresence?.();
                }}
              />
            </>
          ) : (
            <button type="button" class="dt-footer-btn" onClick={props.onSignIn}>
              <Icon name="lock" size={16} /> Sign in to sync
            </button>
          )}
        </div>
      </SidebarFooter>
    </ZenSidebar>
  );
}
