import { expect, test } from "bun:test";
import { isAppearance, themeFor } from "./theme";

test("the theme follows the choice, and the system when asked", () => {
  expect(themeFor("dark", false)).toBe("dark");
  expect(themeFor("light", true)).toBe("default");
  expect(themeFor("system", true)).toBe("dark");
  expect(themeFor("system", false)).toBe("default");
  expect(isAppearance("dark")).toBe(true);
  expect(isAppearance("blue")).toBe(false);
  expect(isAppearance(null)).toBe(false);
});
