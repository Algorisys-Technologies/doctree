import { expect, test } from "bun:test";
import { htmlDocument } from "./html";

test("pages become standalone HTML", () => {
  const md = "# Offsite <2027>\n\n## Agenda\n\n- [x] Rooms\n\n| Who | When |\n| --- | --- |\n| Ana | 9am |\n\nCosts $5 to $10, area $\\pi r^2$.\n\n$$\nE = mc^2\n$$\n\n![Map](data:image/png;base64,AAAA)\n";
  const html = htmlDocument("Offsite <2027>", md);
  expect(html).toContain("<title>Offsite &lt;2027&gt;</title>");
  expect(html).toContain("<h1>Offsite &lt;2027&gt;</h1>");
  expect(html).toContain("<h2>Agenda</h2>");
  expect(html).toContain('type="checkbox"');
  expect(html).toContain("<td>Ana</td>");
  expect(html).toContain("Costs $5 to $10");
  expect(html).toContain("<math");
  expect(html).toContain('<div class="math-display">');
  expect(html).toContain('<img src="data:image/png;base64,AAAA" alt="Map">');
});

test("nothing unsafe gets through", () => {
  const md =
    "<script>alert(1)</script>\n\nHi <img src=x onerror=alert(1)> [click](javascript:alert(1)) [ok](https://example.com)\n\n![x](javascript:alert(1)) ![y](doctree-file:ws/1)\n";
  const body = htmlDocument("t", md).split("<article>")[1]!;
  expect(body).not.toContain("<script");
  expect(body).not.toContain("<img src=x");
  expect(body.toLowerCase()).not.toContain("javascript:");
  expect(body).toContain("&lt;script&gt;");
  expect(body).toContain("<em>click</em>");
  expect(body).toContain('<a href="https://example.com">ok</a>');
  expect(body).not.toContain("doctree-file:");
});
