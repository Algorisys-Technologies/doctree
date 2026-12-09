/* @refresh reload */
import { render } from "solid-js/web";
// zen-ui: preflight must come before styles, or solid buttons render invisible.
import "@algorisys/zen-ui-solid/preflight";
import "@algorisys/zen-ui-solid/styles";
import "@doctree/block-editor-solid/styles.css";
import "./app.css";
import { App } from "./App";
import { PublicPage, publishedSlug } from "./PublicPage";
import { startAppearance } from "./theme";

startAppearance();

// A published page's link shows just that page: no sign-in, no workspace.
const slug = publishedSlug();
render(() => (slug ? <PublicPage slug={slug} /> : <App />), document.getElementById("root")!);
