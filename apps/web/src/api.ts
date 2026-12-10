import type { AuditPage } from "./audit";
import type { Delivery, Webhook } from "./webhooks";
import { inTauri } from "./storage";
import { type Appearance, appearance, isAppearance, setAppearance } from "./theme";

/** What the server tells us about the signed-in user. */
export interface User {
  id: string;
  email: string;
  name: string;
}

export interface WorkspaceInfo {
  id: string;
  name: string;
  icon: string;
  role: "owner" | "admin" | "member" | "guest";
}

export interface PendingInvite {
  email: string;
  created_at: string;
  expires_at: string;
}

export interface Member {
  user_id: string;
  email: string;
  name: string;
  role: string;
  /** A workspace bot (made with an API token). */
  bot?: boolean;
}

/** A token other apps use to call the API (`/api/v1`). */
export interface ApiToken {
  id: string;
  name: string;
  /** personal: acts as its maker. bot: acts as a bot member of the workspace. */
  kind: "personal" | "bot";
  can_write: boolean;
  user_id: string;
  created_by: string | null;
  created_at: string;
  last_used_at: string | null;
}

/** A group of a workspace's members, given access to restricted pages together. */
/** A restricted page the user may open (`GET /scopes`). */
export interface ScopeInfo {
  page_id: string;
  folder_id: string;
  parent_folder: string;
  parent_id: string | null;
  position: number;
  access: AccessLevel;
}

export type AccessLevel = "view" | "comment" | "edit";

/** Someone, or a group, on a restricted page's list. */
export interface Grant {
  kind: "person" | "group";
  id: string;
  name: string;
  email: string | null;
  level: AccessLevel;
}

export interface Permissions {
  page_id: string;
  restricted: boolean;
  /** The restricted page above whose list applies. */
  restricted_by: string | null;
  access: Grant[];
  /** For a restricted page inside another restricted page: that page. */
  outer: string | null;
  /** People also need to be able to open `outer`. */
  inherit: boolean;
  your_access: AccessLevel;
  can_manage: boolean;
}

export interface Group {
  id: string;
  name: string;
  members: Array<{ user_id: string; name: string; email: string }>;
}

/** Owners and admins manage the workspace: people, groups, permissions, backups. */
export const isAdminRole = (role: string | undefined) => role === "owner" || role === "admin";

/** A workspace made again from a backup. */
/** What a Confluence import made. */
export interface ConfluenceImported {
  first_id: string | null;
  pages: number;
  /** Pictures and attachments stored. */
  files: number;
  /** Pictures and attachments the pages name that could not be stored. */
  missing_files: number;
  /** Comments made (XML exports). */
  comments: number;
  /** Pages restricted as they were in Confluence (XML exports). */
  restricted: number;
  /** People (and groups) on lists or comments who are not in this workspace. */
  people_not_found: string[];
}

export interface Restored {
  workspace_id: string;
  name: string;
  docs: number;
  files: number;
  /** Private pages of whoever made the backup, left out (someone else restored it). */
  private_left_out: number;
  /** Comments, saved versions, published pages and reminders brought back (servers before this have none). */
  records?: { comments: number; versions: number; published: number; published_left_out: number; reminders: number };
  /** The other people of the workspace when it was backed up: nobody is made a member by a restore. */
  former_members: Array<{ email: string; name: string; role: "admin" | "member" | "guest" }>;
}

/** What a bookmark shows of a web page. */
export interface LinkPreview {
  url: string;
  title: string | null;
  description: string | null;
  site_name: string | null;
  image: string | null;
  icon: string | null;
}

/** A reminder about a page, or about a row a while before one of its dates. */
export interface Reminder {
  id: string;
  page_id: string;
  oid: string;
  field_id: string | null;
  before_minutes: number;
  at_minute: number;
  time_zone: string;
  note: string;
  /** null: the row's date is empty. */
  remind_at: string | null;
  fired_at: string | null;
}

export type NewReminder =
  | { oid: string; remind_at: string; note?: string; time_zone: string }
  | { oid: string; database_id: string; field_id: string; before_minutes: number; at_minute?: number; note?: string; time_zone: string };

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

/** Kept in localStorage so the app opens signed in, and offline. */
interface Stored {
  server: string;
  user: User;
  refreshToken: string;
  workspaces: WorkspaceInfo[];
  current?: string;
  hasPassword?: boolean;
  /** The newest access token, shared with other tabs (the refresh token is stored here anyway). */
  access?: { token: string; expires: number };
}

const KEY = "doctree.session";

/** A document as ProseMirror's `toJSON` gives it. */
export type JSONContent = { type: string; [key: string]: unknown };

/** One turn of a conversation with "Ask your workspace". */
export interface AskTurn {
  role: "user" | "assistant";
  text: string;
}

/** What the server reports while it answers a question. */
export type AskEvent =
  | { type: "text"; text: string }
  /** Text so far was said before using a tool, not part of the answer. */
  | { type: "break" }
  | { type: "search"; query: string }
  | { type: "read"; id: string; name: string }
  | { type: "error"; message: string }
  | { type: "done" };

export type AiAction = "improve" | "fix" | "shorter" | "longer" | "simplify" | "summarize" | "continue" | "custom";
export interface AiWriteRequest {
  action: AiAction;
  text: string;
  instruction?: string;
}

export type AiProvider = "anthropic" | "openai" | "gemini";

/** Which AI answers in a workspace: its own key, the server's, or none. */
export interface AiSettings {
  enabled: boolean;
  source: "workspace" | "server" | null;
  provider: AiProvider | null;
  model: string | null;
  /** The saved key's last four characters (owners only). */
  keyHint?: string;
  canManage: boolean;
  server: { provider: AiProvider; model: string } | null;
  providers: Array<{ id: AiProvider; defaultModel: string }>;
}

/**
 * In the browser the app is served by (or proxied to) the server, and so is
 * the desktop or mobile app while it runs from the dev server. A packaged
 * app (served from tauri://localhost or http://tauri.localhost) needs an
 * address: a local server by default, changed on the sign-in screen.
 */
export function defaultServer(): string {
  const packaged = location.protocol === "tauri:" || location.hostname === "tauri.localhost";
  return inTauri && packaged ? "http://127.0.0.1:8730" : location.origin;
}

async function request<T>(server: string, path: string, init: RequestInit & { token?: string } = {}): Promise<T> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (init.token) headers.authorization = `Bearer ${init.token}`;
  const res = await fetch(`${server}${path}`, { ...init, headers });
  if (res.status === 204) return undefined as T;
  const body = (await res.json().catch(() => ({}))) as { error?: string; message?: string };
  if (!res.ok) throw new ApiError(res.status, body.error ?? "http_error", body.message ?? `The server answered ${res.status}.`);
  return body as T;
}

interface SessionResponse {
  user: User;
  access_token: string;
  refresh_token: string;
  expires_in: number;
  new_workspace?: string;
  open_workspace?: string;
  open_page?: string;
}

/** A page shared with a guest, and what is under it. */
export interface SharedPage {
  id: string;
  name: string;
  kind: string;
  icon: string;
  can_write: boolean;
  children: SharedPage[];
}

export interface PageAccess {
  guests: Array<{ user_id: string; email: string; name: string; can_write: boolean }>;
  invites: Array<{ email: string; can_write: boolean; expires_at: string }>;
}

/** One comment of a thread. */
export interface CommentInfo {
  id: string;
  authorId: string | null;
  body: string;
  /** The people mentioned, by id. */
  mentions: string[];
  createdAt: string;
  editedAt: string | null;
}

/** A comment thread on a range of a page's text. */
export interface ThreadInfo {
  id: string;
  /** Yjs relative positions, hex-encoded. */
  anchorStart: string;
  anchorEnd: string;
  /** The text commented on, when the thread started. */
  quote: string;
  createdBy: string | null;
  createdAt: string;
  resolvedAt: string | null;
  resolvedBy: string | null;
  comments: CommentInfo[];
}

export interface PageComments {
  threads: ThreadInfo[];
  /** Names of everyone who wrote, resolved or was mentioned. */
  people: Record<string, string>;
}

/** An entry of a person's inbox. */
export interface InboxEntry {
  id: number;
  kind: "mention" | "reply" | "reminder";
  /** The page to open. */
  oid: string;
  threadId: string | null;
  commentId: string | null;
  /** Reminders: which, and the row it is about (if a row). */
  reminderId: string | null;
  rowId: string | null;
  actorId: string | null;
  actorName: string | null;
  body: string;
  quote: string;
  createdAt: string;
  read: boolean;
}

/**
 * A signed-in account. Access tokens live in memory and are renewed with the
 * refresh token (which rotates on every use) shortly before they expire.
 */
export class Session {
  private access: { token: string; expires: number } | null = null;
  /** Set when signing in through a shared page's link: open it. Not saved. */
  openPage?: string;
  private refreshing: Promise<string | null> | null = null;

  private constructor(private stored: Stored) {}

  get server() {
    return this.stored.server;
  }
  get user() {
    return this.stored.user;
  }
  get workspaces() {
    return this.stored.workspaces;
  }
  get hasPassword() {
    return this.stored.hasPassword ?? true;
  }
  get current(): WorkspaceInfo | undefined {
    return this.stored.workspaces.find((w) => w.id === this.stored.current) ?? this.stored.workspaces[0];
  }

  static restore(): Session | null {
    try {
      const saved = localStorage.getItem(KEY);
      return saved ? new Session(JSON.parse(saved) as Stored) : null;
    } catch {
      return null;
    }
  }

  private save() {
    localStorage.setItem(KEY, JSON.stringify(this.stored));
  }

  private static async start(server: string, res: SessionResponse): Promise<Session> {
    const session = new Session({
      server,
      user: res.user,
      refreshToken: res.refresh_token,
      workspaces: [],
      current: res.open_workspace ?? res.new_workspace,
    });
    session.access = { token: res.access_token, expires: Date.now() + res.expires_in * 1000 };
    session.openPage = res.open_page;
    if (res.new_workspace) localStorage.setItem(`doctree.welcome.${res.new_workspace}`, "1");
    await session.refreshMe();
    return session;
  }

  static async signUp(server: string, email: string, password: string, name: string): Promise<Session> {
    const res = await request<SessionResponse>(server, "/api/auth/signup", {
      method: "POST",
      body: JSON.stringify({ email, password, name }),
    });
    return Session.start(server, res);
  }

  static async signIn(server: string, email: string, password: string): Promise<Session> {
    const res = await request<SessionResponse>(server, "/api/auth/login", { method: "POST", body: JSON.stringify({ email, password }) });
    return Session.start(server, res);
  }

  /** Email a sign-in link. Following it creates the account if there is none. */
  static async requestMagicLink(server: string, email: string): Promise<void> {
    await request(server, "/api/auth/magic", { method: "POST", body: JSON.stringify({ email }) });
  }

  /** A sign-in or confirmation link from an email. */
  static async followLink(server: string, token: string): Promise<Session> {
    const res = await request<SessionResponse>(server, "/api/auth/link", { method: "POST", body: JSON.stringify({ token }) });
    return Session.start(server, res);
  }

  /** An invitation link: signs in as the invited address and joins the workspace. */
  static async acceptInvite(server: string, token: string): Promise<Session> {
    const res = await request<SessionResponse>(server, "/api/invites/accept", { method: "POST", body: JSON.stringify({ token }) });
    return Session.start(server, res);
  }

  /**
   * A valid access token. Null means the session is over (sign in again);
   * a thrown error means the server could not be reached (try again later).
   */
  async accessToken(): Promise<string | null> {
    if (this.access && this.access.expires - Date.now() > 60_000) return this.access.token;
    // One tab at a time: refresh tokens rotate on every use.
    const locks = typeof navigator !== "undefined" ? navigator.locks : undefined;
    this.refreshing ??= (locks ? locks.request("doctree.refresh", () => this.renew()) : this.renew()).finally(
      () => (this.refreshing = null),
    );
    return this.refreshing;
  }

  private async renew(): Promise<string | null> {
    // Another tab may have rotated the token, and left a fresh access token, while we waited.
    const latest = Session.restore();
    if (latest?.user.id === this.user.id) {
      this.stored.refreshToken = latest.stored.refreshToken;
      const shared = latest.stored.access;
      if (shared && shared.expires - Date.now() > 60_000) {
        this.access = shared;
        return shared.token;
      }
    }
    try {
      const res = await request<SessionResponse>(this.server, "/api/auth/refresh", {
        method: "POST",
        body: JSON.stringify({ refresh_token: this.stored.refreshToken }),
      });
      this.stored.refreshToken = res.refresh_token;
      this.access = { token: res.access_token, expires: Date.now() + res.expires_in * 1000 };
      this.stored.access = this.access; // for the other tabs
      this.save();
      return res.access_token;
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) return null;
      throw err;
    }
  }

  private async authed<T>(path: string, init: RequestInit = {}): Promise<T> {
    const token = await this.accessToken();
    if (!token) throw new ApiError(401, "unauthorized", "Sign in again.");
    return request<T>(this.server, path, { ...init, token });
  }

  /**
   * Upload a file to a workspace; returns its id. Without a name it must be a
   * picture; with one, any file goes (for file blocks). With an id (a fresh
   * UUID), the file gets that one; sending it again is safe.
   */
  async uploadFile(workspaceId: string, file: Blob, name?: string, id?: string): Promise<string> {
    const token = await this.accessToken();
    if (!token) throw new ApiError(401, "unauthorized", "Sign in again.");
    const params = new URLSearchParams();
    if (name !== undefined) params.set("name", name);
    if (id !== undefined) params.set("id", id);
    const query = params.size ? `?${params}` : "";
    const res = await fetch(`${this.server}/api/workspaces/${workspaceId}/files${query}`, {
      method: "POST",
      headers: { authorization: `Bearer ${token}`, "content-type": "application/octet-stream" },
      body: file,
    });
    const body = (await res.json().catch(() => ({}))) as { id?: string; error?: string; message?: string };
    if (res.status === 413) throw new ApiError(413, "too_large", body.message ?? "The file is too large.");
    if (!res.ok || !body.id)
      throw new ApiError(res.status, body.error ?? "http_error", body.message ?? `The server answered ${res.status}.`);
    return body.id;
  }

  async downloadFile(workspaceId: string, id: string): Promise<Blob> {
    const token = await this.accessToken();
    if (!token) throw new ApiError(401, "unauthorized", "Sign in again.");
    const res = await fetch(`${this.server}/api/workspaces/${workspaceId}/files/${id}`, { headers: { authorization: `Bearer ${token}` } });
    if (!res.ok) throw new ApiError(res.status, "http_error", `The server answered ${res.status}.`);
    return res.blob();
  }

  /** The workspace's webhooks (owners only). */
  webhooks(workspaceId: string) {
    return this.authed<Webhook[]>(`/api/v1/workspaces/${workspaceId}/webhooks`);
  }

  /** Add a webhook; its signing secret comes back this once. */
  createWebhook(workspaceId: string, hook: { url: string; events: string[] }) {
    return this.authed<Webhook & { secret: string }>(`/api/v1/workspaces/${workspaceId}/webhooks`, {
      method: "POST",
      body: JSON.stringify(hook),
    });
  }

  updateWebhook(workspaceId: string, id: string, change: { url?: string; events?: string[]; active?: boolean }) {
    return this.authed<Webhook>(`/api/v1/workspaces/${workspaceId}/webhooks/${id}`, {
      method: "PATCH",
      body: JSON.stringify(change),
    });
  }

  deleteWebhook(workspaceId: string, id: string) {
    return this.authed<void>(`/api/v1/workspaces/${workspaceId}/webhooks/${id}`, { method: "DELETE" });
  }

  webhookDeliveries(workspaceId: string, id: string) {
    return this.authed<Delivery[]>(`/api/v1/workspaces/${workspaceId}/webhooks/${id}/deliveries`);
  }

  /** Send a `webhook.ping` to it now. */
  testWebhook(workspaceId: string, id: string) {
    return this.authed<void>(`/api/v1/workspaces/${workspaceId}/webhooks/${id}/test`, { method: "POST" });
  }

  /** The workspace's audit log, newest first (owners only). */
  auditLog(workspaceId: string, q: { action?: string; before?: number; limit?: number } = {}) {
    const params = new URLSearchParams();
    if (q.action) params.set("action", q.action);
    if (q.before !== undefined) params.set("before", String(q.before));
    if (q.limit !== undefined) params.set("limit", String(q.limit));
    const query = params.size ? `?${params}` : "";
    return this.authed<AuditPage>(`/api/v1/workspaces/${workspaceId}/audit${query}`);
  }

  /** A backup of a workspace (owners only): a ZIP, and the name the server gives it. */
  async backup(workspaceId: string): Promise<{ blob: Blob; name: string }> {
    const token = await this.accessToken();
    if (!token) throw new ApiError(401, "unauthorized", "Sign in again.");
    const res = await fetch(`${this.server}/api/v1/workspaces/${workspaceId}/backup`, { headers: { authorization: `Bearer ${token}` } });
    if (!res.ok) {
      const body = (await res.json().catch(() => ({}))) as { error?: string; message?: string };
      throw new ApiError(res.status, body.error ?? "http_error", body.message ?? `The server answered ${res.status}.`);
    }
    const name = /filename="([^"]+)"/.exec(res.headers.get("content-disposition") ?? "")?.[1] ?? "doctree-backup.zip";
    return { blob: await res.blob(), name };
  }

  /**
   * Import a Confluence space export (HTML, a .zip) on the server: under the
   * page `parentId`, or at the top of my private pages with `private`.
   */
  async importConfluence(workspaceId: string, file: Blob, at: { parentId?: string; private?: boolean }): Promise<ConfluenceImported> {
    const params = new URLSearchParams();
    if (at.parentId) params.set("parent_id", at.parentId);
    if (at.private) params.set("private", "true");
    const query = params.size ? `?${params}` : "";
    return this.authed<ConfluenceImported>(`/api/v1/workspaces/${workspaceId}/import/confluence${query}`, {
      method: "POST",
      headers: { "content-type": "application/zip" },
      body: file,
    });
  }

  /** Make a workspace again from a backup (on a server that does not have it); we become its owner. */
  async restoreBackup(file: Blob): Promise<Restored> {
    return this.authed<Restored>("/api/v1/workspaces/restore", {
      method: "POST",
      headers: { "content-type": "application/zip" },
      body: file,
    });
  }

  /** Reload the user and their workspaces. Offline, the saved copy stays. */
  async refreshMe(): Promise<void> {
    const me = await this.authed<{ user: User; has_password: boolean; workspaces: WorkspaceInfo[]; appearance?: string }>("/api/me");
    this.stored.user = me.user;
    this.stored.hasPassword = me.has_password;
    this.stored.workspaces = me.workspaces;
    this.save();
    // The account's appearance wins over this device's.
    if (isAppearance(me.appearance) && me.appearance !== appearance()) setAppearance(me.appearance);
  }

  /** Light, dark or as the system is, on every device of this account. */
  async saveAppearance(value: Appearance): Promise<void> {
    await this.authed<User>("/api/me", { method: "PATCH", body: JSON.stringify({ appearance: value }) });
  }

  async rename(name: string): Promise<User> {
    const user = await this.authed<User>("/api/me", { method: "PATCH", body: JSON.stringify({ name }) });
    this.stored.user = user;
    this.save();
    return user;
  }

  /** Set or change the password. Other sessions end; this one gets fresh tokens. */
  async changePassword(currentPassword: string | null, newPassword: string): Promise<void> {
    const res = await this.authed<SessionResponse>("/api/me/password", {
      method: "POST",
      body: JSON.stringify({ current_password: currentPassword, new_password: newPassword }),
    });
    this.stored.refreshToken = res.refresh_token;
    this.stored.hasPassword = true;
    this.access = { token: res.access_token, expires: Date.now() + res.expires_in * 1000 };
    this.save();
  }

  select(workspaceId: string) {
    this.stored.current = workspaceId;
    this.save();
  }

  syncUrl(workspaceId: string): string {
    return `${this.server.replace(/^http/, "ws")}/api/workspaces/${workspaceId}/sync`;
  }

  members(workspaceId: string) {
    return this.authed<Member[]>(`/api/workspaces/${workspaceId}/members`);
  }

  /** Make a member an admin, or an admin a member again (the owner only). */
  /** Hand the workspace over to a member or admin; we become an admin. */
  transferOwner(workspaceId: string, userId: string) {
    return this.authed<void>(`/api/v1/workspaces/${workspaceId}/owner`, { method: "PUT", body: JSON.stringify({ user_id: userId }) });
  }

  /** Take someone out of the workspace; with our own id, leave it. */
  removeMember(workspaceId: string, userId: string) {
    return this.authed<void>(`/api/v1/workspaces/${workspaceId}/members/${userId}`, { method: "DELETE" });
  }

  setRole(workspaceId: string, userId: string, role: "admin" | "member") {
    return this.authed<Member>(`/api/v1/workspaces/${workspaceId}/members/${userId}`, {
      method: "PATCH",
      body: JSON.stringify({ role }),
    });
  }

  groups(workspaceId: string) {
    return this.authed<{ groups: Group[] }>(`/api/v1/workspaces/${workspaceId}/groups`).then((r) => r.groups);
  }

  createGroup(workspaceId: string, name: string) {
    return this.authed<Group>(`/api/v1/workspaces/${workspaceId}/groups`, { method: "POST", body: JSON.stringify({ name }) });
  }

  renameGroup(workspaceId: string, groupId: string, name: string) {
    return this.authed<Group>(`/api/v1/workspaces/${workspaceId}/groups/${groupId}`, {
      method: "PATCH",
      body: JSON.stringify({ name }),
    });
  }

  deleteGroup(workspaceId: string, groupId: string) {
    return this.authed<void>(`/api/v1/workspaces/${workspaceId}/groups/${groupId}`, { method: "DELETE" });
  }

  /** Put someone in a group (`true`) or take them out. */
  setInGroup(workspaceId: string, groupId: string, userId: string, member: boolean) {
    return this.authed<Group>(`/api/v1/workspaces/${workspaceId}/groups/${groupId}/members/${userId}`, {
      method: member ? "PUT" : "DELETE",
    });
  }

  /** The restricted pages we may open. */
  scopes(workspaceId: string) {
    return this.authed<{ scopes: ScopeInfo[] }>(`/api/v1/workspaces/${workspaceId}/scopes`).then((r) => r.scopes);
  }

  permissions(workspaceId: string, pageId: string) {
    return this.authed<Permissions>(`/api/v1/workspaces/${workspaceId}/pages/${pageId}/permissions`);
  }

  /** Restrict a page to people and groups (`restricted`), or open it again. */
  setPermissions(
    workspaceId: string,
    pageId: string,
    restricted: boolean,
    access: Array<{ user_id?: string; group_id?: string; level: AccessLevel }>,
    inherit?: boolean,
  ) {
    return this.authed<Permissions>(`/api/v1/workspaces/${workspaceId}/pages/${pageId}/permissions`, {
      method: "PUT",
      body: JSON.stringify({ restricted, access, inherit }),
    });
  }

  /** Move a page under another (`null`: the top of the workspace). */
  movePage(workspaceId: string, pageId: string, parentId: string | null) {
    return this.authed<unknown>(`/api/v1/workspaces/${workspaceId}/pages/${pageId}`, {
      method: "PATCH",
      body: JSON.stringify(parentId ? { parent_id: parentId } : { to_top: true }),
    });
  }

  invites(workspaceId: string) {
    return this.authed<PendingInvite[]>(`/api/workspaces/${workspaceId}/invites`);
  }

  invite(workspaceId: string, email: string) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/invites`, { method: "POST", body: JSON.stringify({ email }) });
  }

  /** A web page's title, description, picture and icon (the server reads it). */
  linkPreview(workspaceId: string, url: string) {
    return this.authed<LinkPreview>(`/api/v1/workspaces/${workspaceId}/link-preview?url=${encodeURIComponent(url)}`);
  }

  /** Your reminders, optionally about one page or row. */
  reminders(workspaceId: string, oid?: string) {
    return this.authed<{ reminders: Reminder[] }>(
      `/api/v1/workspaces/${workspaceId}/reminders${oid ? `?oid=${oid}` : ""}`,
    ).then((r) => r.reminders);
  }

  createReminder(workspaceId: string, reminder: NewReminder) {
    return this.authed<Reminder>(`/api/v1/workspaces/${workspaceId}/reminders`, { method: "POST", body: JSON.stringify(reminder) });
  }

  deleteReminder(workspaceId: string, id: string) {
    return this.authed<void>(`/api/v1/workspaces/${workspaceId}/reminders/${id}`, { method: "DELETE" });
  }

  /** The workspace's bots and your own API tokens (never the secrets). */
  apiTokens(workspaceId: string) {
    return this.authed<ApiToken[]>(`/api/workspaces/${workspaceId}/api-tokens`);
  }

  /** Make a token; the secret comes back this once. Bots: owners only. */
  createApiToken(workspaceId: string, token: { name: string; kind: "personal" | "bot"; access: "read" | "write" }) {
    return this.authed<ApiToken & { token: string }>(`/api/workspaces/${workspaceId}/api-tokens`, {
      method: "POST",
      body: JSON.stringify(token),
    });
  }

  deleteApiToken(workspaceId: string, id: string) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/api-tokens/${id}`, { method: "DELETE" });
  }

  revokeInvite(workspaceId: string, email: string) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/invites?email=${encodeURIComponent(email)}`, { method: "DELETE" });
  }

  /** For guests: the pages shared with them. */
  sharedPages(workspaceId: string) {
    return this.authed<SharedPage[]>(`/api/workspaces/${workspaceId}/shared`);
  }

  pageAccess(workspaceId: string, pageId: string) {
    return this.authed<PageAccess>(`/api/workspaces/${workspaceId}/pages/${pageId}/access`);
  }

  inviteToPage(workspaceId: string, pageId: string, email: string, canWrite: boolean) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/pages/${pageId}/invites`, {
      method: "POST",
      body: JSON.stringify({ email, can_write: canWrite }),
    });
  }

  /** Stop sharing with a guest (`user`) or cancel an invitation (`email`). */
  revokePageAccess(workspaceId: string, pageId: string, who: { user?: string; email?: string }) {
    const q = who.user ? `user=${encodeURIComponent(who.user)}` : `email=${encodeURIComponent(who.email ?? "")}`;
    return this.authed<void>(`/api/workspaces/${workspaceId}/pages/${pageId}/access?${q}`, { method: "DELETE" });
  }

  /** Publish a page to the web (or get its link again): returns its public slug. */
  publish(workspaceId: string, pageId: string) {
    return this.authed<{ slug: string }>(`/api/workspaces/${workspaceId}/pages/${pageId}/publish`, { method: "POST" });
  }

  unpublish(workspaceId: string, pageId: string) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/pages/${pageId}/publish`, { method: "DELETE" });
  }

  /** A page's saved versions, newest first. */
  versions(workspaceId: string, pageId: string) {
    return this.authed<{ versions: Array<{ id: number; createdAt: string }> }>(`/api/workspaces/${workspaceId}/docs/${pageId}/versions`);
  }

  /** One version's content, ProseMirror-shaped. */
  version(workspaceId: string, pageId: string, id: number) {
    return this.authed<{ doc: JSONContent }>(`/api/workspaces/${workspaceId}/docs/${pageId}/versions/${id}`);
  }

  /** Save the page as it is now as a version. */
  saveVersion(workspaceId: string, pageId: string) {
    return this.authed<{ id: number | null }>(`/api/workspaces/${workspaceId}/docs/${pageId}/versions`, { method: "POST" });
  }

  /** Every comment thread on a page. */
  /** Pages that link to a page (among those the caller may open). */
  backlinks(workspaceId: string, pageId: string) {
    return this.authed<{ pages: string[] }>(`/api/workspaces/${workspaceId}/docs/${pageId}/backlinks`);
  }

  comments(workspaceId: string, pageId: string) {
    return this.authed<PageComments>(`/api/workspaces/${workspaceId}/docs/${pageId}/comments`);
  }

  startThread(
    workspaceId: string,
    pageId: string,
    t: { anchorStart: string; anchorEnd: string; quote: string; body: string; mentions: string[] },
  ) {
    return this.authed<{ thread: string; comment: string }>(`/api/workspaces/${workspaceId}/docs/${pageId}/comments`, {
      method: "POST",
      body: JSON.stringify(t),
    });
  }

  reply(workspaceId: string, threadId: string, body: string, mentions: string[]) {
    return this.authed<{ thread: string; comment: string }>(`/api/workspaces/${workspaceId}/comments/${threadId}`, {
      method: "POST",
      body: JSON.stringify({ body, mentions }),
    });
  }

  resolveThread(workspaceId: string, threadId: string, resolved: boolean) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/comments/${threadId}`, {
      method: "PATCH",
      body: JSON.stringify({ resolved }),
    });
  }

  editComment(workspaceId: string, threadId: string, commentId: string, body: string, mentions: string[]) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/comments/${threadId}/${commentId}`, {
      method: "PATCH",
      body: JSON.stringify({ body, mentions }),
    });
  }

  deleteComment(workspaceId: string, threadId: string, commentId: string) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/comments/${threadId}/${commentId}`, { method: "DELETE" });
  }

  /** The inbox, newest first; with `countOnly`, just the number unread. */
  inbox(workspaceId: string, countOnly = false) {
    return this.authed<{ notifications: InboxEntry[]; unread: number }>(
      `/api/workspaces/${workspaceId}/inbox${countOnly ? "?count=true" : ""}`,
    );
  }

  /** Mark inbox entries read: these ids, a thread's, or (with neither) all. */
  aiSettings(workspaceId: string) {
    return this.authed<AiSettings>(`/api/workspaces/${workspaceId}/ai`);
  }

  /** Use a provider, model and key; an empty key keeps the saved one. The server checks the key first. */
  setAiSettings(workspaceId: string, change: { provider: AiProvider; model: string; key: string }) {
    return this.authed<AiSettings>(`/api/workspaces/${workspaceId}/ai`, { method: "PUT", body: JSON.stringify(change) });
  }

  clearAiSettings(workspaceId: string) {
    return this.authed<AiSettings>(`/api/workspaces/${workspaceId}/ai`, { method: "DELETE" });
  }

  markRead(workspaceId: string, which: { ids?: number[]; thread?: string } = {}) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/inbox/read`, { method: "POST", body: JSON.stringify(which) });
  }

  published(workspaceId: string) {
    return this.authed<Array<{ oid: string; slug: string }>>(`/api/workspaces/${workspaceId}/published`);
  }

  /** The link anyone can open to read a published page. */
  publicLink(slug: string) {
    return `${this.server}/#/pub/${slug}`;
  }

  /** Pages whose text matches, best first; in each snippet matches are between \u0002 and \u0003. */
  /**
   * A writer action, streamed: yields the answer's text as it comes.
   * Fails with an ApiError (say, AI is off or busy) before the first piece.
   */
  async *aiWrite(workspaceId: string, req: AiWriteRequest, signal?: AbortSignal): AsyncGenerator<string> {
    const token = await this.accessToken();
    if (!token) throw new ApiError(401, "unauthorized", "Sign in again.");
    const res = await fetch(`${this.server}/api/workspaces/${workspaceId}/ai/write`, {
      method: "POST",
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify(req),
      signal,
    });
    if (!res.ok || !res.body) {
      const body = (await res.json().catch(() => ({}))) as { error?: string; message?: string };
      throw new ApiError(res.status, body.error ?? "http_error", body.message ?? `The server answered ${res.status}.`);
    }
    const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return;
        if (value) yield value;
      }
    } finally {
      reader.releaseLock();
    }
  }

  /**
   * Ask a question about the workspace: Claude searches and reads its pages.
   * Yields what happens as it happens. Fails with an ApiError before the first event.
   */
  async *aiAsk(workspaceId: string, messages: AskTurn[], signal?: AbortSignal): AsyncGenerator<AskEvent> {
    const token = await this.accessToken();
    if (!token) throw new ApiError(401, "unauthorized", "Sign in again.");
    const res = await fetch(`${this.server}/api/workspaces/${workspaceId}/ai/ask`, {
      method: "POST",
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify({ messages }),
      signal,
    });
    if (!res.ok || !res.body) {
      const body = (await res.json().catch(() => ({}))) as { error?: string; message?: string };
      throw new ApiError(res.status, body.error ?? "http_error", body.message ?? `The server answered ${res.status}.`);
    }
    const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
    let buf = "";
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (value) buf += value;
        let nl: number;
        while ((nl = buf.indexOf("\n")) >= 0) {
          const line = buf.slice(0, nl).trim();
          buf = buf.slice(nl + 1);
          if (line) yield JSON.parse(line) as AskEvent;
        }
        if (done) return;
      }
    } finally {
      reader.releaseLock();
    }
  }

  search(workspaceId: string, q: string, signal?: AbortSignal) {
    return this.authed<{ hits: Array<{ oid: string; snippet: string }> }>(
      `/api/workspaces/${workspaceId}/search?q=${encodeURIComponent(q)}`,
      {
        signal,
      },
    );
  }

  /** Make pages private to me, or the workspace's again (databases take their rows along). */
  setPrivacy(workspaceId: string, docs: Array<{ oid: string; kind: "document" | "database" }>, isPrivate: boolean) {
    return this.authed<{ changed: number }>(`/api/workspaces/${workspaceId}/docs/privacy`, {
      method: "POST",
      body: JSON.stringify({ docs, private: isPrivate }),
    });
  }

  /** Delete docs on the server for good (pages emptied from the trash). */
  deleteDocs(workspaceId: string, oids: string[]) {
    return this.authed<void>(`/api/workspaces/${workspaceId}/docs/delete`, { method: "POST", body: JSON.stringify({ oids }) });
  }

  async signOut() {
    localStorage.removeItem(KEY);
    await request(this.server, "/api/auth/logout", {
      method: "POST",
      body: JSON.stringify({ refresh_token: this.stored.refreshToken }),
    }).catch(() => {});
  }
}

/** A stable colour per user, for cursors and avatars. */
export function colorFor(id: string): string {
  const palette = ["#e5484d", "#f76b15", "#ffc53d", "#46a758", "#12a594", "#0090ff", "#6e56cf", "#d6409f"];
  let h = 0;
  for (const c of id) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return palette[h % palette.length]!;
}
