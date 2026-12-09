/**
 * The only module a surface may reach Tauri's `invoke` through.
 *
 * `@tauri-apps/api/core` types the command as `string`, so a raw literal that
 * no `command_specs` entry defines compiles and answers `command.unknown` at
 * runtime. That is how `update_install` became unreachable while every layer
 * "had" the command. This wrapper narrows the parameter to the generated
 * `TransportCommand` union, so an unknown name is a compile error.
 *
 * `check-dependencies.py` rejects any other import of
 * `@tauri-apps/api/core` under `frontend/src`.
 */

import { invoke } from "@tauri-apps/api/core";

import type { TransportCommand } from "./subscription";

export { Channel } from "@tauri-apps/api/core";

export function invokeCommand<T>(
  command: TransportCommand,
  args?: Readonly<Record<string, unknown>>,
): Promise<T> {
  return invoke<T>(command, args);
}
