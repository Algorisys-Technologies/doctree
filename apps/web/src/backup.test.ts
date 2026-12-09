import { describe, expect, test } from "bun:test";
import type { Restored } from "./api";
import { restoredSummary } from "./backup";

const restored = (over: Partial<Restored> = {}): Restored => ({
  workspace_id: "w",
  name: "Team",
  docs: 12,
  files: 1,
  private_left_out: 0,
  records: { comments: 3, versions: 0, published: 1, published_left_out: 0, reminders: 0 },
  former_members: [],
  ...over,
});

describe("restoredSummary", () => {
  test("lists what came back", () => {
    expect(restoredSummary(restored())).toBe("Brought back 12 docs, 1 file, 3 comments and 1 published page.");
  });
  test("says what was left out", () => {
    const r = restored({ private_left_out: 2, records: { comments: 0, versions: 1, published: 0, published_left_out: 1, reminders: 0 } });
    expect(restoredSummary(r)).toBe(
      "Brought back 12 docs, 1 file and 1 saved version. 2 private pages of whoever made the backup were left out. 1 published page kept its content but not its address: it is taken on this server.",
    );
  });
  test("reads backups from before records", () => {
    expect(restoredSummary(restored({ records: undefined }))).toBe("Brought back 12 docs and 1 file.");
  });
});
