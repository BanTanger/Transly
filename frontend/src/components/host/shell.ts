/**
 * The quiet host surface. It shows no feature entry until a feature registers,
 * which is what keeps an unimplemented capability from looking available.
 */

export function mountHostShell(root: HTMLElement, title: string, status: string): void {
  root.textContent = "";
  const shell = document.createElement("main");
  shell.className = "host-shell";
  shell.setAttribute("data-host-status", status);
  const heading = document.createElement("h1");
  heading.textContent = title;
  const line = document.createElement("p");
  line.className = "host-status";
  line.textContent = status === "ready" ? "Ready" : "Service unavailable";
  shell.append(heading, line);
  root.append(shell);
}
