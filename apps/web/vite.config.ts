import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

// In development the API runs separately (cargo run -p doctree-server); the
// proxy makes it same-origin, as it is when the server serves the built app.
const api = process.env.DOCTREE_API ?? "http://127.0.0.1:8730";
const proxy = { "/api": { target: api, ws: true }, "/health": api };

// Tauri expects a fixed port and must not be hidden behind a random one.
export default defineConfig({
  plugins: [solid()],
  clearScreen: false,
  server: { port: 5173, strictPort: true, proxy },
  preview: { proxy },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: { target: "es2022" },
});
