import { describe, expect, test } from "bun:test";
import { isConfluenceExport } from "./confluence";

const INDEX = `<div class="pageSection"><h2 class="pageSectionTitle">Available Pages:</h2></div>`;
const files = (index: string, ...p: string[]) =>
  [index, ...p].map((path, n) => {
    const text = n === 0 && path.endsWith("index.html") ? INDEX : "<p>page</p>";
    const bytes = new TextEncoder().encode(text);
    return { path, size: bytes.length, read: async () => bytes };
  });

describe("isConfluenceExport", () => {
  test("knows a space export", async () => {
    expect(await isConfluenceExport(files("TEAM/index.html", "TEAM/Home_1.html", "TEAM/attachments/1/2.png"))).toBe(true);
    expect(await isConfluenceExport(files("index.html", "12.html"))).toBe(true);
    // Attachments, and other files, may be anything: Markdown and CSV too.
    expect(await isConfluenceExport(files("Docs/index.html", "Docs/12.html", "Docs/attachments/12/3.csv", "Docs/x.md"))).toBe(true);
    // The XML export.
    expect(await isConfluenceExport(files("entities.xml", "exportDescriptor.properties", "attachments/1/2/1"))).toBe(true);
    expect(await isConfluenceExport(files("a/b/entities.xml"))).toBe(false);
  });
  test("is not fooled by Notion's exports or lone pages", async () => {
    // Notion's index.html is not Confluence's.
    const notion = files("Home abc.md", "Home abc/index.html", "Home abc/12.html");
    expect(await isConfluenceExport(notion)).toBe(false);
    expect(await isConfluenceExport(files("TEAM/index.html"))).toBe(false);
    expect(await isConfluenceExport(files("index.html", "about.html"))).toBe(false);
    expect(await isConfluenceExport(files("a/b/index.html", "a/b/c_1.html"))).toBe(false);
  });
});
