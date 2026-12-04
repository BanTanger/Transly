import "./styles/tokens.css";
import "./styles/shell.css";

import { applySeedTheme } from "./seed/theme";
import { mountSeedShell } from "./seed/shell";

const root = document.getElementById("app");
if (root === null) {
  throw new Error("index.html is missing #app");
}

applySeedTheme();
mountSeedShell(root);
