import type { AuthStyle, Id, Protocol, ProviderProfile } from "../generated/types";
import type { IpcTransport } from "./subscription";
import { parseResult, unwrap } from "./envelope";
import type { RegisteredCommand } from "./command-routes.generated";

/**
 * Typed BYOK provider client (T24).
 *
 * Like the settings client, provider commands are preferences-scope rather than
 * part of the §2.9 business table, so they ride the raw transport and share the
 * envelope parser. The key only ever travels towards Rust: nothing returned by
 * this client carries it, and `ProviderProfile.api_key_ref` is an opaque
 * reference.
 */
export interface ProviderInput {
  readonly id?: Id;
  readonly name: string;
  readonly protocol: Protocol;
  readonly base_url: string;
  readonly model: string;
  /** Optional override of the protocol's default header style. */
  readonly auth_style?: AuthStyle;
  /** Azure Translator resource region; stored only for `azure-translator`. */
  readonly region?: string;
}

export interface ProviderList {
  readonly items: ProviderProfile[];
  readonly default_profile_id: Id | null;
}

/** `provider_test` route check; `status` is the HTTP answer from a reachability
 * probe when the caller asked for one, `null` for the route-only check. */
export interface ProviderRouteCheck {
  readonly profile_id: Id;
  readonly protocol: Protocol;
  readonly auth_style: AuthStyle;
  readonly chat_path: string;
  readonly cloud_enabled: boolean;
  readonly has_secret: boolean;
  readonly status: number | null;
}

export interface ProviderClient {
  list(): Promise<ProviderList>;
  get(profileId: Id): Promise<ProviderProfile>;
  upsert(input: ProviderInput): Promise<ProviderProfile>;
  setSecret(profileId: Id, secret: string): Promise<void>;
  clearSecret(profileId: Id): Promise<void>;
  test(profileId: Id): Promise<ProviderRouteCheck>;
}

export function createProviderClient(transport: IpcTransport): ProviderClient {
  return {
    list: () => read<ProviderList>(transport, "provider_list", {}),
    get: (profileId) => read<ProviderProfile>(transport, "provider_get", { profile_id: profileId }),
    upsert: (input) => read<ProviderProfile>(transport, "provider_upsert", { ...input }),
    setSecret: (profileId, secret) =>
      write(transport, "provider_set_secret", { profile_id: profileId, secret }),
    clearSecret: (profileId) => write(transport, "provider_clear_secret", { profile_id: profileId }),
    test: (profileId) =>
      read<ProviderRouteCheck>(transport, "provider_test", { profile_id: profileId, probe: true }),
  };
}

async function read<T>(transport: IpcTransport, command: RegisteredCommand, args: Record<string, unknown>): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

async function write(transport: IpcTransport, command: RegisteredCommand, args: Record<string, unknown>): Promise<void> {
  unwrap(parseResult<null>(await transport.invoke(command, args)));
}
