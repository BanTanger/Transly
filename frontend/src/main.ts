import "./styles/tokens.css";
import "./styles/shell.css";

import { applySeedTheme } from "./seed/theme";
import { mountHostShell } from "./components/host/shell";
import { startHost } from "./app/host";

const root = document.getElementById("app");
if (root === null) {
  throw new Error("index.html is missing #app");
}

applySeedTheme();
void startHost(root).then((handle) => {
  // A window whose feature did not mount keeps the quiet status shell, so a
  // build with no product surface never looks like a working one.
  if (handle.registry.ids().length === 0) {
    mountHostShell(root, "Transly", handle.status);
  }
  window.addEventListener("beforeunload", () => handle.unmount(), { once: true });
});
