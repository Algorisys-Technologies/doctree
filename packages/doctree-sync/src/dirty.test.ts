import { describe, expect, test } from "bun:test";
import { LocalDirtyStore } from "./dirty";

/** A Storage that counts writes. */
function storage() {
  const data = new Map<string, string>();
  let writes = 0;
  const s = {
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => {
      writes++;
      data.set(k, v);
    },
    writes: () => writes,
  };
  return s;
}

describe("LocalDirtyStore", () => {
  test("many changes in one tick are written once, and survive a restart", async () => {
    const s = storage();
    const store = new LocalDirtyStore("k", s as unknown as Storage);
    for (let i = 0; i < 5000; i++) store.add(`row-${i}`, 4);
    store.delete("row-7");
    expect(store.has("row-1")).toBe(true);
    expect(store.has("row-7")).toBe(false);
    expect(s.writes()).toBe(0);
    await Promise.resolve();
    expect(s.writes()).toBe(1);
    const again = new LocalDirtyStore("k", s as unknown as Storage);
    expect(again.all().size).toBe(4999);
    expect(again.all().get("row-1")).toBe(4);
  });

  test("an unchanged add writes nothing", async () => {
    const s = storage();
    const store = new LocalDirtyStore("k", s as unknown as Storage);
    store.add("a", 1);
    await Promise.resolve();
    store.add("a", 1);
    await Promise.resolve();
    expect(s.writes()).toBe(1);
  });
});
