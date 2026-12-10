/**
 * Confluence space exports (HTML, as a .zip): the server imports them. Here we
 * only tell them from Notion's exports.
 */
import type { ZipEntry } from "./zip";

/**
 * Whether an archive is a Confluence export: XML (an `entities.xml` in its
 * top folder), or HTML (an `index.html` there written by Confluence, its
 * "Available Pages" section, with pages beside it named by their Confluence
 * ids: `Title_123.html`, `123.html`).
 */
export async function isConfluenceExport(entries: Pick<ZipEntry, "path" | "read" | "size">[]): Promise<boolean> {
  if (entries.some((e) => /^(?:[^/]+\/)?entities\.xml$/.test(e.path))) return true;
  const index = entries.find((e) => /^(?:[^/]+\/)?index\.html$/i.test(e.path));
  if (!index || index.size > 20 * 1024 * 1024) return false;
  const dir = index.path.slice(0, index.path.length - "index.html".length);
  const own = (p: string) => p.startsWith(dir) && !p.slice(dir.length).includes("/");
  if (!entries.some((e) => own(e.path) && /(?:^|[/_])\d+\.html$/i.test(e.path))) return false;
  const html = new TextDecoder().decode(await index.read());
  return /class="pageSection|confluence/i.test(html);
}
