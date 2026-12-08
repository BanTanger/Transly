import type { GlossaryTerm, Id, Lang, MatchMode } from "../generated/types";
import { parseResult, unwrap } from "./envelope";
import type { IpcTransport } from "./subscription";
import type { RegisteredCommand } from "./command-routes.generated";

/**
 * Typed glossary client (T23).
 *
 * Glossary commands are transport primitives, not part of the §2.9 business
 * command table, so they are called through the raw transport and unwrapped
 * with the same envelope parser. The feature never owns the transport.
 */
export interface GlossaryTermInput {
  readonly id?: Id | null;
  readonly source_lang: Lang;
  readonly target_lang: Lang;
  readonly source: string;
  readonly target: string;
  readonly match_mode: MatchMode;
  readonly case_sensitive?: boolean;
  readonly note?: string;
  readonly enabled?: boolean;
}

export interface GlossaryConflict {
  readonly local: GlossaryTerm;
  readonly imported: GlossaryTerm;
}

export interface GlossaryImportReport {
  readonly inserted: number;
  readonly unchanged: number;
  readonly conflicts: GlossaryConflict[];
}

export interface GlossaryClient {
  list(source_lang?: Lang | null, target_lang?: Lang | null): Promise<GlossaryTerm[]>;
  upsert(input: GlossaryTermInput): Promise<GlossaryTerm>;
  remove(id: Id): Promise<void>;
}

async function call<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Readonly<Record<string, unknown>>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

export function createGlossaryClient(transport: IpcTransport): GlossaryClient {
  return {
    list(source_lang, target_lang) {
      return call<{ items: GlossaryTerm[] }>(transport, "glossary_list", {
        source_lang: source_lang ?? null,
        target_lang: target_lang ?? null,
      }).then((reply) => reply.items);
    },
    upsert(input) {
      const args: Readonly<Record<string, unknown>> = {
        id: input.id ?? null,
        source_lang: input.source_lang,
        target_lang: input.target_lang,
        source: input.source,
        target: input.target,
        match_mode: input.match_mode,
        case_sensitive: input.case_sensitive ?? false,
        note: input.note ?? "",
        enabled: input.enabled ?? true,
      };
      return call<GlossaryTerm>(transport, "glossary_upsert", args);
    },
    async remove(id) {
      await call<{ deleted: boolean }>(transport, "glossary_delete", { id });
    },
  };
}
