/** Webhooks: a workspace's events, sent to a URL. */

export interface Webhook {
  id: string;
  url: string;
  /** Event names or groups; empty: every event. */
  events: string[];
  active: boolean;
  failures: number;
  created_at: string;
}

export interface Delivery {
  id: string;
  event: string;
  attempts: number;
  state: "waiting" | "sending" | "delivered" | "retrying" | "failed";
  status: number | null;
  error: string | null;
  created_at: string;
  next_at: string | null;
}

/** The groups of events a webhook can take, and what they are. */
export const webhookGroups: [string, string][] = [
  ["content", "Pages and rows edited"],
  ["comment", "Comments"],
  ["member", "Members invited and joining"],
  ["guest", "Pages shared with guests"],
  ["page", "Pages published, or made private"],
  ["docs", "Pages deleted for good"],
  ["token", "API tokens"],
  ["workspace", "Backups"],
  ["ai", "AI settings"],
  ["webhook", "Webhooks"],
];

/** What a webhook takes, in words. */
export function describeEvents(events: string[]): string {
  if (!events.length) return "Every event";
  const label = new Map(webhookGroups);
  return events.map((e) => label.get(e) ?? e).join(", ");
}
