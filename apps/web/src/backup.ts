import type { Restored } from "./api";

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** What a restore brought back, in a sentence or two. */
export function restoredSummary(r: Restored): string {
  const parts = [plural(r.docs, "doc"), plural(r.files, "file")];
  const rec = r.records;
  if (rec) {
    if (rec.comments) parts.push(plural(rec.comments, "comment"));
    if (rec.versions) parts.push(plural(rec.versions, "saved version"));
    if (rec.published) parts.push(plural(rec.published, "published page"));
    if (rec.reminders) parts.push(plural(rec.reminders, "reminder"));
  }
  const last = parts.pop();
  let text = `Brought back ${parts.length ? `${parts.join(", ")} and ${last}` : last}.`;
  if (r.private_left_out) text += ` ${plural(r.private_left_out, "private page")} of whoever made the backup ${r.private_left_out === 1 ? "was" : "were"} left out.`;
  if (rec?.published_left_out)
    text += ` ${plural(rec.published_left_out, "published page")} kept ${rec.published_left_out === 1 ? "its" : "their"} content but not ${rec.published_left_out === 1 ? "its" : "their"} address: it is taken on this server.`;
  return text;
}
