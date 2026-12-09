import { pageMarkdown } from "./markdown";
import { htmlDocument } from "./html";
import type { Workspace } from "./workspace";

/** A page as a standalone HTML document. */
export async function pageHtml(ws: Workspace, pageId: string): Promise<string> {
  const name = ws.folder.meta(pageId)?.name || "Untitled";
  return htmlDocument(name, await pageMarkdown(ws, pageId));
}

/** Open the browser's print dialog for a page (where it can be saved as a PDF). */
export async function printPage(ws: Workspace, pageId: string): Promise<void> {
  const html = await pageHtml(ws, pageId);
  // A hidden frame: no pop-up to be blocked, and the app's page stays as it is.
  const frame = document.createElement("iframe");
  frame.setAttribute("aria-hidden", "true");
  frame.style.cssText = "position: fixed; width: 0; height: 0; border: 0; visibility: hidden;";
  frame.srcdoc = html;
  await new Promise<void>((resolve) => {
    frame.onload = () => resolve();
    document.body.append(frame);
  });
  // Pictures are inline: wait for them to be decoded so they print.
  const doc = frame.contentDocument!;
  await Promise.all([...doc.images].map((img) => img.decode().catch(() => {})));
  const win = frame.contentWindow!;
  win.addEventListener("afterprint", () => setTimeout(() => frame.remove(), 0), { once: true });
  win.focus();
  win.print();
  // Browsers that never send "afterprint": tidy up later.
  setTimeout(() => frame.isConnected && frame.remove(), 60_000);
}
