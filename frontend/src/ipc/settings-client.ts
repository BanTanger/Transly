import type { Settings } from "../generated/types";
import type { IpcTransport } from "./subscription";
import { parseResult, unwrap } from "./envelope";
import type { RegisteredCommand } from "./command-routes.generated";

/**
 * Typed settings client (T22).
 *
 * Settings commands are transport primitives, not part of the §2.9 business
 * command table, so they are called through the raw transport and unwrapped
 * with the same envelope parser. One instance is shared by the host.
 */
export interface SettingsClient {
  get(): Promise<Settings>;
  set(value: Settings): Promise<Settings>;
  reset(): Promise<Settings>;
}

async function read(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Record<string, unknown>,
): Promise<Settings> {
  return unwrap(parseResult<Settings>(await transport.invoke(command, args)));
}

export function createSettingsClient(transport: IpcTransport): SettingsClient {
  return {
    get: () => read(transport, "settings_get", {}),
    set: (value) => read(transport, "settings_set", { value }),
    reset: () => read(transport, "settings_reset", {}),
  };
}
