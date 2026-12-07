/* @refresh reload */
import { render } from "solid-js/web";
// zen-ui: preflight must come before styles, or solid buttons render invisible.
import "@algorisys/zen-ui-solid/preflight";
import "@algorisys/zen-ui-solid/styles";
import "@doctree/block-editor-solid/styles.css";
import "./app.css";
import { App } from "./App";

render(() => <App />, document.getElementById("root")!);
