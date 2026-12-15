import "./styles/tokens.css";
import "./styles/shell.css";

import { applySeedTheme } from "./seed/theme";
import { startHost } from "./app/host";

const root = document.getElementById("app");
if (root === null) {
  throw new Error("index.html is missing #app");
}

applySeedTheme();
void startHost(root).then((handle) => {
  window.addEventListener("beforeunload", () => handle.unmount(), { once: true });
});
