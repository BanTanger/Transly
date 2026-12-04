// Minimal Node builtin declarations for the IPC tests.
//
// `@types/node` is not a frontend dependency (frontend/package.json belongs to
// F01), so only the members these tests use are declared: the drift test reads
// design documents and the replay writes its evidence JSON.
declare module "node:fs" {
  export function readFileSync(path: string | URL, encoding: "utf8"): string;
  export function writeFileSync(path: string | URL, data: string, encoding: "utf8"): void;
  export function mkdirSync(path: string, options?: { recursive?: boolean }): void;
}

declare module "node:path" {
  export function resolve(...parts: string[]): string;
}

declare const process: {
  readonly cwd(): string;
  readonly env: Record<string, string | undefined>;
  memoryUsage(): { heapUsed: number };
};
