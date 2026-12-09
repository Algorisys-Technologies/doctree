import { expect, test } from "bun:test";
import { describeEvents } from "./webhooks";

test("a webhook's events, in words", () => {
  expect(describeEvents([])).toBe("Every event");
  expect(describeEvents(["member", "comment"])).toBe("Members invited and joining, Comments");
  expect(describeEvents(["member.joined"])).toBe("member.joined");
});
