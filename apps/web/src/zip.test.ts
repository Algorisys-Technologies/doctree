import { expect, test } from "bun:test";
import { readZip, readZipDeep, ZipError } from "./zip";
import { makeZip } from "./zip.testkit";

const text = async (e: { read(): Promise<Uint8Array> }) => new TextDecoder().decode(await e.read());

test("stored and deflated entries, with UTF-8 names", async () => {
  const zip = await makeZip([
    { path: "Notes 1a2b/Café plan.md", data: "# Café plan\n\nHello", deflate: true },
    { path: "raw.txt", data: "plain" },
  ]);
  const entries = readZip(zip);
  expect(entries.map((e) => e.path)).toEqual(["Notes 1a2b/Café plan.md", "raw.txt"]);
  expect(await text(entries[0]!)).toBe("# Café plan\n\nHello");
  expect(await text(entries[1]!)).toBe("plain");
});

test("archives inside archives are opened", async () => {
  const inner = await makeZip([{ path: "Page.md", data: "inside", deflate: true }]);
  const outer = await makeZip([{ path: "Export-Part-1.zip", data: inner }]);
  const entries = await readZipDeep(outer);
  expect(entries.map((e) => e.path)).toEqual(["Page.md"]);
  expect(await text(entries[0]!)).toBe("inside");
});

test("damaged archives are refused", async () => {
  expect(() => readZip(new TextEncoder().encode("not a zip at all, sorry"))).toThrow(ZipError);
  // An entry that unpacks to other than it claims.
  const lying = await makeZip([{ path: "a.md", data: "x".repeat(1000), deflate: true, claim: 10 }]);
  await expect(readZip(lying)[0]!.read()).rejects.toThrow(ZipError);
});
