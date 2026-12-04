/**
 * The one transport-aware object the view layer talks to.
 *
 * `docs/design/21-frontend-architecture.md` §2: `call` unwraps the Result
 * envelope and is constrained by the generated command table; `subscribe`
 * owns snapshots, ordering, acks, gap recovery and stale cursors. Everything
 * below this file is Tauri-specific and is supplied as an `IpcTransport`.
 */

import type { CommandArgs, CommandData, CommandName } from "./commands.generated";
import { isCommandName } from "./commands.generated";
import { failure, parseResult } from "./envelope";
import type { Result } from "./envelope";
import type { DocumentIpc, IpcTransport, SubscribeOptions, Subscription } from "./subscription";
import { subscribeJob } from "./subscription";

export function createIpc(transport: IpcTransport): DocumentIpc {
  return {
    async call<C extends CommandName>(
      command: C,
      args: CommandArgs<C>,
    ): Promise<Result<CommandData<C>>> {
      // A command outside the frozen table never existed at compile time; a cast
      // or a stale build can still reach here, and the view gets a normal error.
      if (!isCommandName(command)) {
        return failure("INVALID_ARGUMENT", "errors.unknown_command");
      }
      return parseResult<CommandData<C>>(
        await transport.invoke(command, args as Readonly<Record<string, unknown>>),
      );
    },
    subscribe(_channel: string, options: SubscribeOptions): Subscription {
      return subscribeJob(transport, options);
    },
  };
}
