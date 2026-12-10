import { describe, expect, test } from "bun:test";
import { actorName, describeAudit, type AuditEvent } from "./audit";

const event = (action: string, detail: Record<string, unknown>, actor: AuditEvent["actor"] = { id: "u", name: "Asha", email: "a@x" }): AuditEvent => ({
  id: 1,
  at: "2026-12-09T10:00:00Z",
  actor,
  action,
  detail,
});

describe("audit events", () => {
  test("say who", () => {
    expect(actorName(event("x", {}))).toBe("Asha");
    expect(actorName(event("x", {}, { id: "u", name: "", email: "a@x" }))).toBe("a@x");
    expect(actorName(event("x", {}, null))).toBe("Someone since removed");
  });

  test("say what, naming pages that are still there", () => {
    const names = (id: string) => (id === "p1" ? "Handbook" : undefined);
    expect(describeAudit(event("page.published", { page: "p1" }), names)).toBe('published "Handbook" on the web');
    expect(describeAudit(event("page.unpublished", { page: "gone" }), names)).toBe("took a page off the web");
    expect(describeAudit(event("guest.invited", { page: "gone", page_name: "Plan", email: "g@x", can_write: false }), names)).toBe(
      'shared "Plan" with g@x (may view)',
    );
    expect(describeAudit(event("page.privacy_changed", { private: true, pages: ["p1"] }), names)).toBe('made "Handbook" private');
    expect(describeAudit(event("page.privacy_changed", { private: false, pages: ["a", "b"] }), names)).toBe("shared 2 pages with the workspace");
    expect(describeAudit(event("page.restricted", { page: "p1", entries: 2 }), names)).toBe('restricted "Handbook" to 2 people and groups');
    expect(describeAudit(event("page.access_changed", { page: "gone", page_name: "Pay", entries: 1 }), names)).toBe(
      'changed who can open "Pay" (1 person or group)',
    );
    expect(describeAudit(event("page.unrestricted", { page: "p1" }), names)).toBe('opened "Handbook" to everyone again');
    expect(describeAudit(event("token.created", { name: "CI", kind: "bot", access: "read" }))).toBe('made the bot API token "CI" (read only)');
    expect(describeAudit(event("docs.deleted", { count: 1 }))).toBe("deleted 1 doc for good");
    expect(describeAudit(event("workspace.imported", { source: "notion", pages: 2, databases: 1, rows: 4 }))).toBe(
      "imported 2 pages, 1 database and 4 rows from Notion",
    );
    expect(describeAudit(event("member.joined", { as: "member" }))).toBe("joined the workspace");
    expect(describeAudit(event("member.role_changed", { email: "a@b.c", to: "admin" }))).toBe("made a@b.c an admin");
    expect(describeAudit(event("group.member_added", { email: "a@b.c", name: "Finance" }))).toBe(
      'added a@b.c to the group "Finance"',
    );
    expect(describeAudit(event("member.role_changed", { email: "a@b.c", to: "member" }))).toBe(
      "made a@b.c a member (no longer an admin)",
    );
    expect(describeAudit(event("member.removed", { email: "a@b.c", role: "guest" }))).toBe("removed a@b.c from the workspace");
    expect(describeAudit(event("member.left", { email: "a@b.c" }))).toBe("left the workspace");
    expect(describeAudit(event("member.made_owner", { email: "a@b.c" }))).toBe("made a@b.c the owner");
    expect(describeAudit(event("something.new", {}))).toBe("something.new");
  });
});
