#!/usr/bin/env node
/**
 * CDP probe: one reusable numeric gate for every UI PR (F01/F03 baseline, then
 * F04–F13). It launches a fresh headless Chrome, connects over the DevTools
 * protocol with no third-party dependency, loads one page, and prints a JSON
 * metrics object.
 *
 *   node scripts/probe.mjs --url http://127.0.0.1:1420/ --out /tmp/probe.json
 *
 * Measured here: first frame after load, first contentful paint, DOM and heap
 * from `Performance.getMetrics`, long tasks during a settle window, built-asset
 * gzip size, and any value returned by `--eval` or `window.__translyProbe`.
 * Thresholds (`--max-first-frame-ms`, `--max-heap-mb`) turn it into a gate.
 *
 * Exit codes: 0 measured (and inside thresholds), 1 threshold or probe failure,
 * 2 bad usage.
 */

import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { gzipSync } from "node:zlib";

const USAGE = `Usage: node scripts/probe.mjs [options]

  --url <url>              page to load (default http://127.0.0.1:1420/)
  --out <path>             write the metrics JSON to this file
  --chrome <path>          Chrome binary (default: platform default)
  --dist <dir>             built asset directory for the gzip size (default ../dist)
  --width <px>             viewport width (default 1180)
  --height <px>            viewport height (default 708)
  --settle <ms>            post-load window for long tasks and heap (default 1000)
  --screenshot <path>      save a PNG screenshot
  --eval <expression>      evaluate after load; the value is reported as "eval"
  --eval-file <path>       same, reading the expression from a file
  --ready <expression>     poll until truthy (default document.readyState === "complete")
  --events <n>             pass a replay request to window.__translyProbe.replay when present
  --duration <ms>          replay duration for --events (default 60000)
  --max-first-frame-ms <n> fail when the first frame is slower
  --max-heap-mb <n>        fail when JSHeapUsedSize is larger
  --timeout <ms>           navigation and evaluation timeout (default 30000)
  --quiet                  do not print the JSON (still honours --out)
  --help                   this text
`;

function parseArgs(argv) {
  const options = {
    url: "http://127.0.0.1:1420/",
    out: null,
    chrome: null,
    dist: resolve(import.meta.dirname, "..", "dist"),
    width: 1180,
    height: 708,
    settle: 1000,
    screenshot: null,
    evalExpression: null,
    readyExpression: "document.readyState === 'complete'",
    events: null,
    duration: 60000,
    maxFirstFrameMs: null,
    maxHeapMb: null,
    timeout: 30000,
    quiet: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    const value = () => {
      index += 1;
      if (index >= argv.length) throw new Error(`${argument} needs a value`);
      return argv[index];
    };
    switch (argument) {
      case "--url":
        options.url = value();
        break;
      case "--out":
        options.out = value();
        break;
      case "--chrome":
        options.chrome = value();
        break;
      case "--dist":
        options.dist = value();
        break;
      case "--width":
        options.width = Number(value());
        break;
      case "--height":
        options.height = Number(value());
        break;
      case "--settle":
        options.settle = Number(value());
        break;
      case "--screenshot":
        options.screenshot = value();
        break;
      case "--eval":
        options.evalExpression = value();
        break;
      case "--eval-file":
        options.evalExpression = readFileSync(value(), "utf8");
        break;
      case "--ready":
        options.readyExpression = value();
        break;
      case "--events":
        options.events = Number(value());
        break;
      case "--duration":
        options.duration = Number(value());
        break;
      case "--max-first-frame-ms":
        options.maxFirstFrameMs = Number(value());
        break;
      case "--max-heap-mb":
        options.maxHeapMb = Number(value());
        break;
      case "--timeout":
        options.timeout = Number(value());
        break;
      case "--quiet":
        options.quiet = true;
        break;
      case "--help":
        process.stdout.write(USAGE);
        process.exit(0);
      default:
        throw new Error(`unknown option ${argument}`);
    }
  }
  return options;
}

function defaultChrome() {
  const candidates =
    process.platform === "darwin"
      ? [
          "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
          "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ]
      : process.platform === "win32"
        ? [
            join(process.env["PROGRAMFILES"] ?? "", "Google/Chrome/Application/chrome.exe"),
            join(process.env["LOCALAPPDATA"] ?? "", "Google/Chrome/Application/chrome.exe"),
          ]
        : ["/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser"];
  return candidates.find((candidate) => candidate.length > 0 && existsSync(candidate)) ?? null;
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

async function launch(chrome, url) {
  const userDataDir = mkdtempSync(join(tmpdir(), "transly-probe-"));
  const args = [
    "--headless=new",
    "--remote-debugging-port=0",
    `--user-data-dir=${userDataDir}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-gpu",
    "--hide-scrollbars",
    "--force-device-scale-factor=1",
    "--disable-extensions",
    "about:blank",
  ];
  if (url.startsWith("file:")) args.push("--allow-file-access-from-files");
  const process_ = spawn(chrome, args, { stdio: "ignore" });
  const portFile = join(userDataDir, "DevToolsActivePort");
  for (let attempt = 0; attempt < 150; attempt += 1) {
    await sleep(100);
    try {
      const text = await readFile(portFile, "utf8");
      const port = Number(text.split("\n")[0]);
      if (Number.isInteger(port) && port > 0) return { process: process_, port };
    } catch {
      // Chrome has not written the port yet.
    }
  }
  process_.kill("SIGKILL");
  throw new Error("Chrome did not open a DevTools port");
}

class Cdp {
  constructor(socket) {
    this.socket = socket;
    this.nextId = 0;
    this.pending = new Map();
    this.listeners = new Map();
    socket.addEventListener("message", (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== undefined && this.pending.has(message.id)) {
        const { resolve: resolve_, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(message.error.message));
        else resolve_(message.result);
        return;
      }
      if (message.method !== undefined) {
        for (const listener of this.listeners.get(message.method) ?? []) listener(message.params);
      }
    });
  }

  on(method, listener) {
    const list = this.listeners.get(method) ?? [];
    list.push(listener);
    this.listeners.set(method, list);
  }

  send(method, params = {}) {
    const id = (this.nextId += 1);
    this.socket.send(JSON.stringify({ id, method, params }));
    return new Promise((resolve_, reject) => this.pending.set(id, { resolve: resolve_, reject }));
  }

  async eval(expression, { timeout = 30000 } = {}) {
    const result = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
      timeout,
    });
    if (result.exceptionDetails) {
      const description = result.exceptionDetails.exception?.description ?? "evaluation failed";
      throw new Error(description);
    }
    return result.result.value;
  }
}

async function bundleSize(directory) {
  const totals = { rawBytes: 0, gzipBytes: 0, files: 0 };
  const walk = async (path) => {
    let entries;
    try {
      entries = await readdir(path, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const child = join(path, entry.name);
      if (entry.isDirectory()) await walk(child);
      else if (/\.(?:js|css|html)$/.test(entry.name)) {
        const content = await readFile(child);
        totals.rawBytes += content.length;
        totals.gzipBytes += gzipSync(content).length;
        totals.files += 1;
      }
    }
  };
  await walk(directory);
  if (totals.files === 0) return null;
  return {
    files: totals.files,
    rawKB: Number((totals.rawBytes / 1024).toFixed(1)),
    gzipKB: Number((totals.gzipBytes / 1024).toFixed(1)),
  };
}

async function waitForLoad(cdp, url, timeout) {
  const loaded = new Promise((resolve_, reject) => {
    const timer = setTimeout(() => reject(new Error("navigation timed out")), timeout);
    cdp.on("Page.loadEventFired", () => {
      clearTimeout(timer);
      resolve_();
    });
  });
  await cdp.send("Page.navigate", { url });
  await loaded;
}

async function pollReady(cdp, expression, timeout) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const ready = await cdp.eval(`(async () => { try { return Boolean(${expression}); } catch { return false; } })()`, {
      timeout,
    });
    if (ready === true) return;
    await sleep(25);
  }
  throw new Error(`page never satisfied: ${expression}`);
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const chrome = options.chrome ?? defaultChrome();
  if (chrome === null) throw new Error("no Chrome binary found; pass --chrome <path>");
  const started = Date.now();
  const { process: chromeProcess, port } = await launch(chrome, options.url);
  let exitCode = 0;
  let metrics;
  try {
    const target = await (
      await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: "PUT" })
    ).json();
    const socket = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((resolve_, reject) => {
      socket.addEventListener("open", resolve_, { once: true });
      socket.addEventListener("error", () => reject(new Error("DevTools socket failed")), {
        once: true,
      });
    });
    const cdp = new Cdp(socket);

    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Performance.enable");
    await cdp.send("HeapProfiler.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: options.width,
      height: options.height,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await cdp.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `window.__translyProbe = { longTasks: [] };
        try {
          new PerformanceObserver((list) => {
            for (const entry of list.getEntries()) {
              window.__translyProbe.longTasks.push({ start: entry.startTime, duration: entry.duration });
            }
          }).observe({ type: "longtask", buffered: true });
        } catch {}
        try {
          new PerformanceObserver((list) => {
            for (const entry of list.getEntries()) window.__translyProbe.lcp = entry.startTime;
          }).observe({ type: "largest-contentful-paint", buffered: true });
        } catch {}
        window.__translyProbe.firstFrame = new Promise((done) => {
          requestAnimationFrame(() => done({ at: performance.now() }));
        });`,
    });

    await waitForLoad(cdp, options.url, options.timeout);
    await pollReady(cdp, options.readyExpression, options.timeout);
    const firstFrame = await cdp.eval("window.__translyProbe.firstFrame");
    await sleep(options.settle);

    const paint = await cdp.eval(`(() => {
      const entry = (name) => performance.getEntriesByName(name)[0]?.startTime ?? null;
      const navigation = performance.getEntriesByType("navigation")[0] ?? null;
      return {
        firstContentfulPaintMs: entry("first-contentful-paint"),
        largestContentfulPaintMs: (window.__translyProbe && window.__translyProbe.lcp) ?? entry("largest-contentful-paint"),
        domContentLoadedMs: navigation ? navigation.domContentLoadedEventEnd : null,
        loadEventMs: navigation ? navigation.loadEventEnd : null,
      };
    })()`);
    const longTasks = await cdp.eval(`(() => {
      const tasks = (window.__translyProbe && window.__translyProbe.longTasks) || [];
      return { count: tasks.length, totalMs: tasks.reduce((sum, task) => sum + task.duration, 0) };
    })()`);

    let replay = null;
    if (options.events !== null) {
      replay = await cdp.eval(
        `(async () => {
          const api = window.__translyProbe;
          if (!api || typeof api.replay !== "function") return null;
          return await api.replay(${JSON.stringify({ events: options.events, durationMs: options.duration })});
        })()`,
        { timeout: options.duration + options.timeout },
      );
    }

    let evaluated = null;
    if (options.evalExpression !== null) {
      evaluated = await cdp.eval(options.evalExpression, { timeout: options.timeout });
    }

    await cdp.send("HeapProfiler.collectGarbage");
    const performanceMetrics = await cdp.send("Performance.getMetrics");
    const table = Object.fromEntries(performanceMetrics.metrics.map((entry) => [entry.name, entry.value]));
    const heapMb = Number(((table["JSHeapUsedSize"] ?? 0) / 1024 / 1024).toFixed(2));

    if (options.screenshot !== null) {
      const shot = await cdp.send("Page.captureScreenshot", { format: "png" });
      await mkdir(dirname(resolve(options.screenshot)), { recursive: true });
      await writeFile(resolve(options.screenshot), Buffer.from(shot.data, "base64"));
    }

    const failures = [];
    if (
      options.maxFirstFrameMs !== null &&
      typeof firstFrame?.at === "number" &&
      firstFrame.at > options.maxFirstFrameMs
    ) {
      failures.push(`firstFrameMs ${firstFrame.at.toFixed(1)} > ${options.maxFirstFrameMs}`);
    }
    if (options.maxHeapMb !== null && heapMb > options.maxHeapMb) {
      failures.push(`heapMB ${heapMb} > ${options.maxHeapMb}`);
    }

    metrics = {
      ok: failures.length === 0,
      url: options.url,
      viewport: { width: options.width, height: options.height },
      firstFrameMs: typeof firstFrame?.at === "number" ? Number(firstFrame.at.toFixed(2)) : null,
      firstContentfulPaintMs:
        typeof paint?.firstContentfulPaintMs === "number"
          ? Number(paint.firstContentfulPaintMs.toFixed(2))
          : null,
      largestContentfulPaintMs: paint?.largestContentfulPaintMs ?? null,
      domContentLoadedMs: paint?.domContentLoadedMs ?? null,
      loadEventMs: paint?.loadEventMs ?? null,
      longTasks,
      heapMB: heapMb,
      nodes: table["Nodes"] ?? null,
      documents: table["Documents"] ?? null,
      jsEventListeners: table["JSEventListeners"] ?? null,
      bundle: await bundleSize(resolve(options.dist)),
      replay,
      eval: evaluated,
      failures,
      probeMs: Date.now() - started,
      chrome,
      screenshot: options.screenshot,
      evidenceFile: options.out ? resolve(options.out) : null,
    };

    if (options.out) {
      await mkdir(dirname(resolve(options.out)), { recursive: true });
      await writeFile(resolve(options.out), `${JSON.stringify(metrics, null, 2)}\n`, "utf8");
    }
    if (!options.quiet) process.stdout.write(`${JSON.stringify(metrics, null, 2)}\n`);
    if (failures.length > 0) exitCode = 1;
  } catch (error) {
    exitCode = 1;
    metrics = { ok: false, url: options.url, error: String(error?.message ?? error), failures: [] };
    process.stderr.write(`${metrics.error}\n`);
    if (!options.quiet) process.stdout.write(`${JSON.stringify(metrics, null, 2)}\n`);
  } finally {
    chromeProcess.kill("SIGKILL");
  }
  process.exit(exitCode);
}

main().catch((error) => {
  process.stderr.write(`${error?.message ?? error}\n`);
  process.exit(2);
});
