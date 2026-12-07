import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

// Tauri expects a fixed port and must not be hidden behind a random one.
export default defineConfig({
  plugins: [solid()],
  clearScreen: false,
  server: { port: 5173, strictPort: true },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: { target: "es2022" },
});
