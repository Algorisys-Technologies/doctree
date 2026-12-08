import type { MathRenderer } from "@doctree/block-editor-core";
import "katex/dist/katex.min.css";

type Katex = typeof import("katex").default;

let katex: Katex | undefined;
let loading: Promise<Katex> | undefined;

function draw(k: Katex, tex: string, el: HTMLElement, display: boolean) {
  k.render(tex, el, { displayMode: display, throwOnError: true, output: "htmlAndMathml", strict: false, trust: false });
}

/**
 * Draws equations with KaTeX. KaTeX loads the first time a page shows an
 * equation; until then the TeX shows as it is.
 */
export const renderMath: MathRenderer = (tex, el, { display }) => {
  el.dataset.tex = tex;
  if (katex) return draw(katex, tex, el, display);
  el.textContent = tex;
  el.classList.add("zbe-math-raw");
  loading ??= import("katex").then((m) => (katex = m.default));
  void loading.then((k) => {
    // Drawn again since (the TeX was edited): leave it.
    if (el.dataset.tex !== tex) return;
    el.classList.remove("zbe-math-raw");
    try {
      draw(k, tex, el, display);
    } catch {
      el.textContent = tex;
      el.classList.add("zbe-math-error");
    }
  });
};
