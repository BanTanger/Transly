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
import type { ActivityDetail, ActivityLog } from "../app/activity";

function now(): number {
  return typeof performance === "undefined" ? Date.now() : performance.now();
}

/**
 * The canonical target one command read or changed, for the audit log. A
 * failure carries the target from its arguments, because no result id exists;
 * a success carries the id the command returned. Only canonical ids leave this
 * function, never a path, title or selection.
 */
function targetOf(
  command: string,
  result: Result<unknown>,
  args: Readonly<Record<string, unknown>>,
): ActivityDetail {
  const arg = (key: string): string | undefined => {
    const value = args[key];
    return typeof value === "string" ? value : undefined;
  };
  if (!result.ok) {
    const jobId = arg("job_id");
    if (jobId !== undefined) return { targetKind: "job", targetId: jobId, errorCode: result.error.code };
    const documentId = arg("document_id");
    if (documentId !== undefined) {
      return { targetKind: "document", targetId: documentId, errorCode: result.error.code };
    }
    return { errorCode: result.error.code };
  }
  const data = result.data as unknown;
  const id =
    typeof data === "object" &&
    data !== null &&
    "id" in data &&
    typeof (data as { id?: unknown }).id === "string"
      ? (data as { id: string }).id
      : undefined;
  if (id !== undefined) {
    if (
      command === "get_job" ||
      command === "resume_job" ||
      command === "cancel_job" ||
      command === "export_document" ||
      command === "retranslate" ||
      command.endsWith("_job")
    ) {
      return { targetKind: "job", targetId: id };
    }
    if (command.startsWith("models_")) return { targetKind: "model", targetId: id };
    if (command.startsWith("provider_")) return { targetKind: "profile", targetId: id };
    if (command === "get_document" || command.startsWith("create_")) {
      return { targetKind: "document", targetId: id };
    }
  }
  if (command.startsWith("settings_")) return { targetKind: "settings" };
  if (command.startsWith("update_")) return { targetKind: "update" };
  return {};
}

export function createIpc(transport: IpcTransport, activity?: ActivityLog): DocumentIpc {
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
      const started = now();
      const current = activity?.current;
      let result: Result<CommandData<C>>;
      try {
        result = parseResult<CommandData<C>>(
          await transport.invoke(command, args as Readonly<Record<string, unknown>>),
        );
      } catch (error) {
        activity?.recordCommand(current, command, started, "failed", {
          errorCode: "TRANSPORT",
        });
        throw error;
      }
      activity?.recordCommand(
        current,
        command,
        started,
        result.ok ? "ok" : "failed",
        targetOf(command, result, args as Readonly<Record<string, unknown>>),
      );
      return result;
    },
    subscribe(_channel: string, options: SubscribeOptions): Subscription {
      return subscribeJob(transport, options);
    },
  };
}
