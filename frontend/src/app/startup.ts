import { mountHostShell } from "../components/host/shell";
import type { DiagnosticsClient } from "../ipc/diagnostics-client";
import { invokeCommand } from "../ipc/tauri-invoke";
import { messageText } from "./messages";

type HostStatus =
  | { kind: "ready" | "starting" | "stopped" | "disconnected" }
  | { kind: "unavailable"; messageKey: string; retriesLeft: number };

async function readStatus(command: "ui_status" | "engine_retry"): Promise<HostStatus> {
  try {
    const value = await invokeCommand<unknown>(command);
    if (typeof value === "object" && value !== null && "kind" in value) {
      const { kind } = value;
      if (kind === "ready" || kind === "starting" || kind === "stopped") return { kind };
      if (
        kind === "unavailable" &&
        "message_key" in value && typeof value.message_key === "string" &&
        "retries_left" in value && typeof value.retries_left === "number" &&
        Number.isSafeInteger(value.retries_left) && value.retries_left >= 0
      ) {
        return { kind, messageKey: value.message_key, retriesLeft: value.retries_left };
      }
    }
  } catch {
    // A lost reply does not tell us whether Rust started an attempt. Recheck first.
  }
  return { kind: "disconnected" };
}

/** Only observe an active attempt. A failed status never launches another engine. */
export async function waitForHost(root: HTMLElement, diagnostics: DiagnosticsClient): Promise<boolean> {
  let command: "ui_status" | "engine_retry" = "ui_status";
  let statusRechecksLeft = 2;
  for (;;) {
    let status = await readStatus(command);
    if (status.kind === "starting") {
      mountHostShell(root, { kind: "starting" });
      do {
        await new Promise<void>((resolve) => window.setTimeout(resolve, 250));
        status = await readStatus("ui_status");
      } while (status.kind === "starting");
    }
    if (status.kind === "ready") {
      root.replaceChildren();
      return true;
    }
    if (status.kind === "stopped") {
      mountHostShell(root, { kind: "stopped" });
      return false;
    }
    const failure = status.kind === "unavailable" ? status : null;
    command = failure ? "engine_retry" : "ui_status";
    const exhausted = (failure?.retriesLeft ?? statusRechecksLeft) === 0;
    const message = failure && messageText(failure.messageKey, "INTERNAL_ERROR");
    const reason = message && message !== failure?.messageKey
      ? message
      : exhausted ? "无法连接本机服务。" : "无法连接本机服务，请重试。";
    const retry = new Promise<void>((resolve) => {
      mountHostShell(root, {
        kind: "unavailable",
        reason,
        retry: exhausted ? null : resolve,
        reveal: () => diagnostics.reveal(),
      });
    });
    if (exhausted) return false;
    await retry;
    if (command === "ui_status") statusRechecksLeft--;
    mountHostShell(root, { kind: "starting" });
  }
}
