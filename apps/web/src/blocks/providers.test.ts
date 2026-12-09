import { expect, test } from "bun:test";
import { embedTarget } from "./providers";

test("video links become their players", () => {
  expect(embedTarget("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s")?.src).toBe("https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?start=42");
  expect(embedTarget("https://youtu.be/dQw4w9WgXcQ")?.src).toBe("https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ");
  expect(embedTarget("https://m.youtube.com/shorts/abc_DEF-1")?.src).toBe("https://www.youtube-nocookie.com/embed/abc_DEF-1");
  expect(embedTarget("https://vimeo.com/channels/staff/76979871")?.src).toBe("https://player.vimeo.com/video/76979871");
  expect(embedTarget("https://www.loom.com/share/0281766fa2d04bb788eaf19e65135184")?.src).toBe("https://www.loom.com/embed/0281766fa2d04bb788eaf19e65135184");
});

test("design, code, music and documents", () => {
  const figma = embedTarget("https://www.figma.com/design/AbC123/My-file?node-id=1-2");
  expect(figma?.src).toBe(`https://www.figma.com/embed?embed_host=doctree&url=${encodeURIComponent("https://www.figma.com/design/AbC123/My-file?node-id=1-2")}`);
  expect(embedTarget("https://codepen.io/someone/pen/xYzAbC")?.src).toBe("https://codepen.io/someone/embed/xYzAbC?default-tab=result");
  expect(embedTarget("https://open.spotify.com/intl-de/track/4uLU6hMCjMI75M1A2tKUQC")).toEqual({
    provider: "Spotify",
    src: "https://open.spotify.com/embed/track/4uLU6hMCjMI75M1A2tKUQC",
    height: 152,
  });
  expect(embedTarget("https://docs.google.com/document/d/1AbC_dEf/edit?usp=sharing")?.src).toBe("https://docs.google.com/document/d/1AbC_dEf/preview");
  expect(embedTarget("https://www.google.com/maps/embed?pb=!1m18")?.provider).toBe("Google Maps");
});

test("anything else is not embedded", () => {
  for (const link of [
    "https://example.com/watch?v=dQw4w9WgXcQ",
    "https://www.youtube.com/watch?v=<script>",
    "https://www.youtube.com/@channel",
    "javascript:alert(1)",
    "https://www.google.com/maps/place/Paris",
    "not a link",
  ]) {
    expect(embedTarget(link)).toBeNull();
  }
});
