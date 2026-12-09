// Before the app loads: dark pages start dark (see src/theme.ts).
(function () {
  var a = "system";
  try {
    a = localStorage.getItem("doctree-appearance") || "system";
  } catch (e) {}
  var dark = a === "dark" || (a !== "light" && window.matchMedia && matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "default";
  document.documentElement.style.colorScheme = dark ? "dark" : "light";
})();
