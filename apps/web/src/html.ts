import katex from "katex";
import { Marked, type TokenizerAndRendererExtension, type Tokens } from "marked";

/**
 * Pages as standalone HTML: their Markdown export (pictures inlined, databases
 * as tables, synced blocks in place), drawn with the same rules as the
 * server's export. Raw HTML shows as text; links keep only http(s), mailto and
 * in-page targets; pictures only web and inlined ones. Math is MathML.
 */

const escape = (s: string) =>
  s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
const safeLink = (url: string) => /^(https?:|mailto:|#)/i.test(url.trim());
const safePicture = (url: string) => /^(https?:\/\/|data:image\/[a-z0-9.+-]+;base64,)/i.test(url.trim());

function tex(source: string, display: boolean): string {
  try {
    return katex.renderToString(source, { output: "mathml", displayMode: display, throwOnError: false });
  } catch {
    return `<code>${escape(source)}</code>`;
  }
}

const mathBlock: TokenizerAndRendererExtension = {
  name: "mathBlock",
  level: "block",
  start: (src) => src.match(/^\$\$\n/m)?.index,
  tokenizer(src) {
    const m = /^\$\$\n([\s\S]+?)\n\$\$(?:\n|$)/.exec(src);
    return m ? { type: "mathBlock", raw: m[0], text: m[1]! } : undefined;
  },
  renderer: (t) => `<div class="math-display">${tex(String(t.text), true)}</div>\n`,
};

// As the editor reads it (Pandoc's rule): "$5 to $10" stays text.
const mathInline: TokenizerAndRendererExtension = {
  name: "mathInline",
  level: "inline",
  start: (src) => src.indexOf("$") >= 0 ? src.indexOf("$") : undefined,
  tokenizer(src) {
    const m = /^\$([^\s$](?:[^$]*?[^\s$\\])?)\$(?!\d)/.exec(src);
    return m ? { type: "mathInline", raw: m[0], text: m[1]! } : undefined;
  },
  renderer: (t) => tex(String(t.text), false),
};

const marked = new Marked({
  gfm: true,
  async: false,
  extensions: [mathBlock, mathInline],
  renderer: {
    html: ({ text }: Tokens.HTML | Tokens.Tag) => escape(text),
    link(this: { parser: { parseInline(t: Tokens.Link["tokens"]): string } }, { href, title, tokens }: Tokens.Link) {
      const inner = this.parser.parseInline(tokens);
      if (!safeLink(href)) return `<em>${inner}</em>`;
      return `<a href="${escape(href)}"${title ? ` title="${escape(title)}"` : ""}>${inner}</a>`;
    },
    image: ({ href, title, text }: Tokens.Image) =>
      safePicture(href) ? `<img src="${escape(href)}" alt="${escape(text)}"${title ? ` title="${escape(title)}"` : ""}>` : escape(text),
  },
});

const STYLE = `
:root { color-scheme: light dark; }
body { margin: 0; font: 16px/1.6 system-ui, -apple-system, "Segoe UI", sans-serif; color: #1f2328; background: #fff; }
article { max-width: 760px; margin: 0 auto; padding: 48px 24px 96px; }
h1, h2, h3 { line-height: 1.25; margin: 1.6em 0 0.5em; }
article > h1:first-child { margin-top: 0; font-size: 2.25rem; }
p, ul, ol, blockquote, pre, table { margin: 0.5em 0; }
a { color: #0969da; }
img { max-width: 100%; height: auto; border-radius: 6px; }
blockquote { border-left: 3px solid #d0d7de; padding: 2px 14px; color: #57606a; }
code { font: 0.875em ui-monospace, SFMono-Regular, Menlo, monospace; background: #f6f8fa; padding: 1px 4px; border-radius: 4px; }
pre { background: #f6f8fa; padding: 12px 14px; border-radius: 6px; overflow-x: auto; }
pre code { background: none; padding: 0; }
table { border-collapse: collapse; width: 100%; font-size: 0.9375rem; }
th, td { border: 1px solid #d0d7de; padding: 6px 10px; text-align: left; vertical-align: top; }
th { background: #f6f8fa; }
hr { border: 0; border-top: 1px solid #d0d7de; margin: 1.5em 0; }
li:has(> input[type=checkbox]) { list-style: none; margin-left: -1.3em; }
li input[type=checkbox] { margin-right: 6px; }
.math-display { text-align: center; margin: 0.75em 0; }
@media (prefers-color-scheme: dark) {
  body { color: #e6edf3; background: #0d1117; }
  a { color: #4493f8; }
  blockquote { border-color: #3d444d; color: #9198a1; }
  code, pre, th { background: #161b22; }
  th, td, hr { border-color: #3d444d; }
}
@media print { body { background: #fff; color: #000; } article { padding: 0; } a { color: inherit; } pre, blockquote, table, img { break-inside: avoid; } }
`;

/** A standalone HTML document from a page's Markdown (whose first line is `# title`). */
export function htmlDocument(title: string, markdown: string): string {
  const body = marked.parse(markdown) as string;
  return `<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: https: http:; style-src 'unsafe-inline'">
<title>${escape(title || "Untitled")}</title>
<style>${STYLE}</style>
</head>
<body>
<article>
${body}</article>
</body>
</html>
`;
}

