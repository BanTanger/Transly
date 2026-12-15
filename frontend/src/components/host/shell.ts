type StartupView =
  | { kind: "starting" | "stopped" }
  | {
      kind: "unavailable";
      reason: string;
      retry: (() => void) | null;
      reveal: () => Promise<void>;
    };

export function mountHostShell(root: HTMLElement, view: StartupView): void {
  const bar = document.createElement("header");
  bar.className = "window-bar";
  bar.setAttribute("data-tauri-drag-region", "");
  bar.textContent = "Transly";
  const shell = document.createElement("main");
  shell.className = "host-shell";
  shell.dataset.hostStatus = view.kind;
  const heading = document.createElement("h1");
  heading.setAttribute("role", "status");
  shell.append(heading);
  root.replaceChildren(bar, shell);
  if (view.kind !== "unavailable") {
    heading.textContent = view.kind === "starting" ? "正在启动本机服务…" : "正在退出 Transly…";
    return;
  }
  heading.textContent = "本机服务未能启动";
  const reason = document.createElement("p");
  reason.setAttribute("role", "alert");
  reason.textContent = view.reason;
  if (!view.retry) reason.append(" 已达到重试上限，请查看日志后重新启动 Transly。");
  const actions = document.createElement("div");
  const logs = document.createElement("button");
  logs.type = "button";
  logs.textContent = "打开日志文件夹";
  const hint = document.createElement("p");
  hint.setAttribute("role", "status");
  logs.onclick = async () => {
    logs.disabled = true;
    hint.textContent = "";
    try {
      await view.reveal();
    } catch {
      hint.textContent = "无法打开日志文件夹。";
    } finally {
      logs.disabled = false;
    }
  };
  actions.append(logs);
  shell.append(reason, actions, hint);
  const retry = view.retry;
  if (retry) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "host-retry";
    button.textContent = "重试";
    button.onclick = () => {
      button.disabled = true;
      retry();
    };
    actions.append(button);
    button.focus();
  } else {
    logs.focus();
  }
}
