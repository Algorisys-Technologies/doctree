import { fromMarkdown } from "@doctree/block-editor-core";
import { CollabKind, Database } from "@doctree/model";
import { duplicatePage } from "./duplicate";
import { newPage } from "./markdown";
import type { Workspace } from "./workspace";

export interface Template {
  id: string;
  name: string;
  icon: string;
  description: string;
  kind: "document" | "database";
  /** Make a page from it under `parentId`; returns the new page's id. */
  create(ws: Workspace, parentId: string): Promise<string>;
}

const doc = (id: string, name: string, icon: string, description: string, markdown: string): Template => ({
  id,
  name,
  icon,
  description,
  kind: "document",
  create: (ws, parentId) => newPage(ws, parentId, { name, icon }, fromMarkdown(markdown)),
});

/** The templates that come with Doctree. */
export const BUILT_IN: Template[] = [
  doc(
    "meeting",
    "Meeting notes",
    "📝",
    "Attendees, agenda, notes and action items.",
    `**Date:** \n\n**Attendees:** \n\n## Agenda\n\n1. \n\n## Notes\n\n- \n\n## Decisions\n\n- \n\n## Action items\n\n- [ ] \n`,
  ),
  doc(
    "brief",
    "Project brief",
    "🎯",
    "Why, what, who and when, on one page.",
    `> 💡 One page that says why this project exists and what done looks like.\n\n## Problem\n\nWhat is wrong today, and for whom?\n\n## Goal\n\nWhat changes when we are done? How will we know?\n\n## Scope\n\n- In: \n- Out: \n\n## Plan\n\n- [ ] \n\n## Risks\n\n- \n\n## People\n\n- Owner: \n- Reviewers: \n`,
  ),
  doc(
    "weekly",
    "Weekly plan",
    "🗓️",
    "This week's priorities, day by day.",
    `## Top three\n\n1. \n2. \n3. \n\n## Monday\n\n- [ ] \n\n## Tuesday\n\n- [ ] \n\n## Wednesday\n\n- [ ] \n\n## Thursday\n\n- [ ] \n\n## Friday\n\n- [ ] \n\n## Looking back\n\nWhat went well? What would I change?\n`,
  ),
  doc(
    "decision",
    "Decision record",
    "⚖️",
    "Context, options and the choice made.",
    `**Status:** Proposed\n\n## Context\n\nWhat is the situation, and what forces are at play?\n\n## Options\n\n### Option A\n\n- Pros: \n- Cons: \n\n### Option B\n\n- Pros: \n- Cons: \n\n## Decision\n\nWe will …\n\n## Consequences\n\nWhat becomes easier, and what becomes harder?\n`,
  ),
  {
    id: "tasks",
    name: "Task tracker",
    icon: "✅",
    description: "Tasks with status, priority, owner and due date, as a table, a board and a calendar.",
    kind: "database",
    async create(ws, parentId) {
      const id = crypto.randomUUID();
      const h = ws.openCollab(id, CollabKind.Database, { fresh: true });
      await h.ready;
      const db = new Database(h.doc);
      db.init(ws.userId, { viewName: "All tasks", rows: 0 });
      const priority = db.addField("Priority", "select");
      for (const [name, color] of [
        ["High", "red"],
        ["Medium", "yellow"],
        ["Low", "gray"],
      ] as const)
        db.addOption(priority, name, color);
      db.addField("Owner", "person");
      const due = db.addField("Due", "date");
      db.addField("Done", "checkbox");
      db.addView("Board", "board");
      db.setDateField(db.addView("Calendar", "calendar"), due);
      await h.destroy();
      return ws.folder.addPage(parentId, { id, name: "Task tracker", icon: "✅", kind: "database" }, ws.userId);
    },
  },
];

/** Make a page from a template of the workspace (a page marked as one): a copy of it. */
export function fromPageTemplate(ws: Workspace, templateId: string, parentId: string): Promise<string> {
  return duplicatePage(ws, templateId, parentId);
}
