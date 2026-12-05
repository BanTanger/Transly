import "./styles/tokens.css";
import "./styles/shell.css";

import { applySeedTheme } from "./seed/theme";
import { mountHostShell } from "./components/host/shell";
import { PREFERENCES_LABEL, startHost } from "./app/host";

const root = document.getElementById("app");
if (root === null) {
  throw new Error("index.html is missing #app");
}

applySeedTheme();
void startHost(root).then((handle) => {
  // The preferences window is owned by its feature mount; the launcher keeps
  // the quiet host shell until T21 adds entries.
  if (handle.windowLabel !== PREFERENCES_LABEL) {
    mountHostShell(root, "Transly", handle.status);
  }
  window.addEventListener("beforeunload", () => handle.unmount(), { once: true });
});
