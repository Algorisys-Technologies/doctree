/**
 * Sites whose pages can be shown inside a page: the address to put in an
 * iframe for a link people paste, and how tall to make it. Other links become
 * bookmarks.
 */
export interface EmbedTarget {
  provider: string;
  src: string;
  /** Width over height, or a fixed height in pixels. */
  ratio?: number;
  height?: number;
}

const id = /^[\w-]+$/;

export function embedTarget(link: string): EmbedTarget | null {
  let url: URL;
  try {
    url = new URL(link.trim());
  } catch {
    return null;
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") return null;
  const host = url.hostname.replace(/^(www|m)\./, "");
  const parts = url.pathname.split("/").filter(Boolean);

  if (host === "youtube.com" || host === "youtu.be" || host === "youtube-nocookie.com") {
    const video =
      host === "youtu.be" ? parts[0] : url.searchParams.get("v") ?? (["shorts", "embed", "live"].includes(parts[0] ?? "") ? parts[1] : undefined);
    if (!video || !id.test(video)) return null;
    const t = url.searchParams.get("t") ?? url.searchParams.get("start");
    const start = t ? parseInt(t, 10) : NaN;
    return {
      provider: "YouTube",
      src: `https://www.youtube-nocookie.com/embed/${video}${Number.isFinite(start) && start > 0 ? `?start=${start}` : ""}`,
      ratio: 16 / 9,
    };
  }
  if (host === "vimeo.com" || host === "player.vimeo.com") {
    const video = parts.find((p) => /^\d+$/.test(p));
    return video ? { provider: "Vimeo", src: `https://player.vimeo.com/video/${video}`, ratio: 16 / 9 } : null;
  }
  if (host === "loom.com" && (parts[0] === "share" || parts[0] === "embed") && parts[1] && id.test(parts[1])) {
    return { provider: "Loom", src: `https://www.loom.com/embed/${parts[1]}`, ratio: 16 / 9 };
  }
  if (host === "figma.com" && ["file", "design", "proto", "board", "slides"].includes(parts[0] ?? "")) {
    return { provider: "Figma", src: `https://www.figma.com/embed?embed_host=doctree&url=${encodeURIComponent(url.href)}`, ratio: 4 / 3 };
  }
  if (host === "codepen.io" && parts[1] === "pen" && parts[0] && parts[2] && id.test(parts[2])) {
    return { provider: "CodePen", src: `https://codepen.io/${parts[0]}/embed/${parts[2]}?default-tab=result`, height: 420 };
  }
  if (host === "open.spotify.com") {
    const at = parts[0]?.startsWith("intl-") ? 1 : 0;
    const [kind, item] = [parts[at], parts[at + 1]];
    if (kind && item && ["track", "album", "playlist", "episode", "show", "artist"].includes(kind) && id.test(item)) {
      return { provider: "Spotify", src: `https://open.spotify.com/embed/${kind}/${item}`, height: kind === "track" || kind === "episode" ? 152 : 352 };
    }
    return null;
  }
  if (host === "docs.google.com" && ["document", "spreadsheets", "presentation", "forms"].includes(parts[0] ?? "") && parts[1] === "d" && parts[2]) {
    // Published (d/e/…) and shared (d/…) documents both have a preview page.
    const doc = parts[2] === "e" ? `e/${parts[3]}` : parts[2];
    if (!doc || !/^[\w/-]+$/.test(doc)) return null;
    const tail = parts[0] === "forms" ? "viewform?embedded=true" : parts[2] === "e" ? "pubhtml?widget=true&headers=false" : "preview";
    return { provider: "Google Docs", src: `https://docs.google.com/${parts[0]}/d/${doc}/${tail}`, ratio: 4 / 3 };
  }
  if ((host === "google.com" || host.startsWith("google.")) && parts[0] === "maps" && parts[1] === "embed") {
    return { provider: "Google Maps", src: url.href.replace(/^http:/, "https:"), ratio: 4 / 3 };
  }
  return null;
}
