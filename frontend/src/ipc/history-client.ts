import type { DocumentKind, Id, Label } from "../generated/types";
import { parseResult, unwrap } from "./envelope";
import type { IpcTransport } from "./subscription";
import type { RegisteredCommand } from "./command-routes.generated";

/**
 * Typed history client (T23). The searchable overlay reads at most the first
 * screen (six rows) through `history_list`; there is no pagination or bulk
 * action, so the client exposes a single query method.
 */
export interface HistorySummary {
  readonly id: Id;
  readonly kind: DocumentKind;
  readonly title: Label;
  readonly saved_at: string;
  readonly item_count: number;
  readonly snapshot_hash: string;
}

export interface HistoryClient {
  list(query?: string | null): Promise<HistorySummary[]>;
}

async function call<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Readonly<Record<string, unknown>>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

export function createHistoryClient(transport: IpcTransport): HistoryClient {
  return {
    list(query) {
      return call<{ items: HistorySummary[] }>(transport, "history_list", {
        query: query ?? null,
      }).then((reply) => reply.items);
    },
  };
}
