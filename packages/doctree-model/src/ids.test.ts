import { expect, test } from "bun:test";
import { rowBodyId, uuidv5 } from "./ids";

test("uuidv5 matches the RFC example", async () => {
  expect(await uuidv5("www.example.com", "6ba7b810-9dad-11d1-80b4-00c04fd430c8")).toBe("2ed6657d-e927-568b-95e1-2665a8aea6a2");
});

test("a row's body id is stable and differs from the row id", async () => {
  const row = "0b6f1a52-3c3e-4f7c-9f43-0a3f2b9f5e11";
  expect(await rowBodyId(row)).toBe(await rowBodyId(row));
  expect(await rowBodyId(row)).not.toBe(row);
});
