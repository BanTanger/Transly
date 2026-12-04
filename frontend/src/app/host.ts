/**
 * The installed-app host: Tauri invoke/Channel transport, the frozen IPC
 * adapter and the mount registry. `main.ts` only calls `startHost`.
 */

import { Channel, invoke } from "@tauri-apps/api/core";

import { createIpc } from "../ipc/adapter";
import type { IpcChannel, IpcTransport } from "../ipc/subscription";
import { MountRegistry } from "./mount-registry";
import type { MountContext } from "./mount-contract";

export function tauriTransport(): IpcTransport {
  return {
    invoke: (command, args) => invoke(command, args),
    channel(): IpcChannel {
      return new Channel<unknown>();
    },
  };
}

export interface HostHandle {
  readonly registry: MountRegistry;
  readonly status: "ready" | "unavailable" | "unknown";
  unmount(): void;
}

export async function startHost(root: HTMLElement, registry = new MountRegistry()): Promise<HostHandle> {
  const ipc = createIpc(tauriTransport());
  let status: HostHandle["status"] = "unknown";
  try {
    const reported = await invoke<string>("ui_status");
    status = reported === "ready" ? "ready" : "unavailable";
  } catch {
    status = "unavailable";
  }
  const context: MountContext = { root, ipc, title: "Transly" };
  registry.mountAll(context);
  return {
    registry,
    status,
    unmount: () => registry.unmountAll(),
  };
}
