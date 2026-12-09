/**
 * Replay transport for IPC tests: a Tauri `invoke`/`Channel` stand-in whose
 * replies are scripted per command. It records acks and channel churn so a test
 * can assert ack batching and teardown.
 */

import type {
  FrameScheduler,
  IpcChannel,
  IpcTransport,
  TransportCommand,
} from "../../src/ipc/subscription";

export interface CallLog {
  readonly command: string;
  readonly args: Readonly<Record<string, unknown>>;
}

export interface AckLog {
  readonly subscription_id: string;
  readonly event_seq: number;
}

export class FakeChannel implements IpcChannel {
  onmessage: ((payload: unknown) => void) | null = null;
  closed = false;

  close(): void {
    this.closed = true;
    this.onmessage = null;
  }

  emit(data: unknown): void {
    this.onmessage?.(data);
  }
}

export type CommandHandler = (args: Readonly<Record<string, unknown>>) => unknown;

export class FakeTransport implements IpcTransport {
  readonly calls: CallLog[] = [];
  readonly channels: FakeChannel[] = [];
  readonly acks: AckLog[] = [];
  readonly #handlers = new Map<string, CommandHandler>();

  on(command: string, handler: CommandHandler): this {
    this.#handlers.set(command, handler);
    return this;
  }

  get latestChannel(): FakeChannel {
    const channel = this.channels[this.channels.length - 1];
    if (channel === undefined) throw new Error("no channel was opened");
    return channel;
  }

  async invoke(command: TransportCommand, args: Readonly<Record<string, unknown>>): Promise<unknown> {
    this.calls.push({ command, args });
    if (command === "desktop_ack") {
      this.acks.push({
        subscription_id: String(args["subscription_id"]),
        event_seq: Number(args["event_seq"]),
      });
    }
    const handler = this.#handlers.get(command);
    if (handler === undefined) throw new Error(`unhandled command ${command}`);
    return await handler(args);
  }

  channel(): FakeChannel {
    const channel = new FakeChannel();
    this.channels.push(channel);
    return channel;
  }

  commands(): string[] {
    return this.calls.map((call) => call.command);
  }
}

export interface ManualFrames {
  readonly schedule: FrameScheduler;
  /** Run exactly one queued frame, the way one animation frame would. */
  runFrame(): boolean;
  readonly pending: number;
}

/** Deterministic frame queue: one `runFrame` equals one animation frame. */
export function manualFrames(): ManualFrames {
  const queue: Array<() => void> = [];
  return {
    schedule(callback: () => void): () => void {
      queue.push(callback);
      return () => {
        const index = queue.indexOf(callback);
        if (index >= 0) queue.splice(index, 1);
      };
    },
    runFrame(): boolean {
      // One animation frame runs every callback queued before it started;
      // callbacks queued during the frame land in the next one.
      const batch = queue.splice(0, queue.length);
      for (const callback of batch) callback();
      return batch.length > 0;
    },
    get pending(): number {
      return queue.length;
    },
  };
}

/** Let the queued promises created by an ack/resubscribe settle. */
export async function settle(): Promise<void> {
  for (let index = 0; index < 16; index += 1) {
    await Promise.resolve();
  }
}
