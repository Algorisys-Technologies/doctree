/** Audit log events, and what they say in words. */

export interface AuditEvent {
  id: number;
  /** RFC 3339. */
  at: string;
  actor: { id: string; name: string; email: string } | null;
  action: string;
  detail: Record<string, unknown>;
}

export interface AuditPage {
  events: AuditEvent[];
  next_before: number | null;
}

/** The filters the log offers: an action prefix, and its label. */
export const auditFilters: [string, string][] = [
  ["", "Everything"],
  ["member", "Members"],
  ["guest", "Guests"],
  ["group", "Groups"],
  ["page", "Publishing, privacy and permissions"],
  ["token", "API tokens"],
  ["workspace", "Backups and imports"],
  ["docs", "Deleted for good"],
  ["ai", "AI settings"],
  ["webhook", "Webhooks"],
];

const str = (v: unknown) => (typeof v === "string" ? v : "");
const num = (v: unknown) => (typeof v === "number" ? v : 0);
const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** Who did it, for people: their name, else their email, else "Someone". */
export function actorName(e: AuditEvent): string {
  return e.actor ? e.actor.name || e.actor.email || "Someone" : "Someone since removed";
}

/** What was done, as the end of a sentence after the actor's name. */
export function describeAudit(e: AuditEvent, pageName: (id: string) => string | undefined = () => undefined): string {
  const d = e.detail;
  const page = (id: unknown) => {
    const name = pageName(str(id)) || str(d.page_name);
    return name ? `"${name}"` : "a page";
  };
  switch (e.action) {
    case "workspace.created":
      return `made the workspace "${str(d.name)}"`;
    case "workspace.backed_up":
      return `downloaded a backup (${plural(num(d.docs), "doc")}, ${plural(num(d.files), "file")})`;
    case "workspace.restored":
      return `restored the workspace from a backup made ${new Date(str(d.exported_at)).toLocaleString()}`;
    case "member.invited":
      return `invited ${str(d.email)} to the workspace`;
    case "member.invite_revoked":
      return `cancelled the invitation of ${str(d.email)}`;
    case "member.joined":
      return d.as === "guest"
        ? `joined as a guest of ${page(d.page)}${d.can_write ? ", who may edit" : ""}`
        : "joined the workspace";
    case "member.made_owner":
      return `made ${str(d.email)} the owner`;
    case "member.removed":
      return `removed ${str(d.email)} from the workspace`;
    case "member.left":
      return "left the workspace";
    case "member.role_changed":
      return d.to === "admin" ? `made ${str(d.email)} an admin` : `made ${str(d.email)} a member (no longer an admin)`;
    case "group.created":
      return `made the group "${str(d.name)}"`;
    case "group.renamed":
      return `renamed the group "${str(d.from)}" to "${str(d.name)}"`;
    case "group.deleted":
      return `deleted the group "${str(d.name)}"`;
    case "group.member_added":
      return `added ${str(d.email) || "someone"} to the group "${str(d.name)}"`;
    case "group.member_removed":
      return `took ${str(d.email) || "someone"} out of the group "${str(d.name)}"`;
    case "guest.invited":
      return `shared ${page(d.page)} with ${str(d.email)} (${d.can_write ? "may edit" : "may view"})`;
    case "guest.removed":
      return `stopped sharing ${page(d.page)} with ${str(d.email) || "a guest"}`;
    case "page.published":
      return `published ${page(d.page)} on the web`;
    case "page.unpublished":
      return `took ${page(d.page)} off the web`;
    case "page.privacy_changed": {
      const pages = Array.isArray(d.pages) ? d.pages : [];
      const what = pages.length === 1 ? page(pages[0]) : plural(pages.length, "page");
      return d.private ? `made ${what} private` : `shared ${what} with the workspace`;
    }
    case "page.restricted":
      return `restricted ${page(d.page)} to ${plural(num(d.entries), "person or group", "people and groups")}`;
    case "page.access_changed":
      return `changed who can open ${page(d.page)} (${plural(num(d.entries), "person or group", "people and groups")})`;
    case "page.unrestricted":
      return `opened ${page(d.page)} to everyone again`;
    case "workspace.imported":
      if (d.source === "confluence")
        return `imported ${plural(num(d.pages), "page")}, ${plural(num(d.files), "file")} and ${plural(num(d.comments), "comment")} from Confluence`;
      return `imported ${plural(num(d.pages), "page")}, ${plural(num(d.databases), "database")} and ${plural(num(d.rows), "row")} from ${d.source === "notion" ? "Notion" : "a file"}`;
    case "docs.deleted":
      return `deleted ${plural(num(d.count), "doc")} for good`;
    case "token.created":
      return `made the ${d.kind === "bot" ? "bot" : "personal"} API token "${str(d.name)}" (${d.access === "read" ? "read only" : "read and write"})`;
    case "token.deleted":
      return `deleted the ${d.kind === "bot" ? "bot" : "personal"} API token "${str(d.name)}"`;
    case "ai.settings_changed":
      return `set the workspace's AI to ${str(d.provider)} ${str(d.model)}`;
    case "ai.settings_cleared":
      return "removed the workspace's AI key";
    case "webhook.created":
      return `added a webhook to ${str(d.url)}`;
    case "webhook.updated":
      return d.active === false ? `turned off the webhook to ${str(d.url)}` : `changed the webhook to ${str(d.url)}`;
    case "webhook.deleted":
      return `deleted the webhook to ${str(d.url)}`;
    default:
      return e.action;
  }
}
