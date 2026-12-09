/**
 * Light or dark. Signed in, the choice is the account's (`appearance` on
 * /api/me): it is loaded with the user and saved when changed, so every
 * device shows it. Each device also keeps it (`doctree-appearance` in
 * localStorage), for local workspaces and so the page starts right before the
 * account loads. "system" follows the operating system and changes with it.
 * zen-ui's dark tokens are `[data-theme=dark]` on <html>. public/theme.js does
 * the same before the app loads, so a dark page does not flash white.
 */

export type Appearance = "system" | "light" | "dark";
export const APPEARANCE_KEY = "doctree-appearance";
export const appearances: [Appearance, string][] = [
  ["system", "Same as the system"],
  ["light", "Light"],
  ["dark", "Dark"],
];

export function isAppearance(v: unknown): v is Appearance {
  return v === "system" || v === "light" || v === "dark";
}

/** The zen-ui theme to show. */
export function themeFor(appearance: Appearance, systemDark: boolean): "dark" | "default" {
  return appearance === "dark" || (appearance === "system" && systemDark) ? "dark" : "default";
}

const query = () => (typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: dark)") : null);

export function loadAppearance(): Appearance {
  try {
    const saved = localStorage.getItem(APPEARANCE_KEY);
    return isAppearance(saved) ? saved : "system";
  } catch {
    return "system";
  }
}

function apply(appearance: Appearance) {
  const theme = themeFor(appearance, query()?.matches ?? false);
  const root = document.documentElement;
  root.dataset.theme = theme;
  root.style.colorScheme = theme === "dark" ? "dark" : "light";
}

let current: Appearance = "system";
const listeners = new Set<(a: Appearance) => void>();

/** Show the saved choice, and follow the system while it is "system". Once, at start. */
export function startAppearance() {
  current = loadAppearance();
  apply(current);
  query()?.addEventListener("change", () => current === "system" && apply(current));
  // Another window changed it.
  window.addEventListener("storage", (e) => {
    if (e.key !== APPEARANCE_KEY) return;
    current = loadAppearance();
    apply(current);
    for (const l of listeners) l(current);
  });
}

export function appearance(): Appearance {
  return current;
}

export function setAppearance(next: Appearance) {
  current = next;
  try {
    localStorage.setItem(APPEARANCE_KEY, next);
  } catch {
    // Private mode: this window only.
  }
  apply(next);
  for (const l of listeners) l(next);
}

export function onAppearance(listener: (a: Appearance) => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}
