#!/usr/bin/env node
/**
 * Loopback stand-in for the cloud LLM boundary.
 *
 * Transly accepts an `http://127.0.0.1:<port>` base URL explicitly for a
 * fault-injection listener (`crates/runtime/src/llm/cloud.rs`, `messages_url`),
 * so this server is the sanctioned way to prove the translation pipeline
 * without a real key or network. It speaks the `anthropic-messages` shape the
 * app's adapter posts to and answers the strict `{"translations":[...]}` JSON
 * the adapter validates: one entry per requested segment id, no extras.
 *
 *   node mock-llm.mjs --port 18471 --log <run>/mock-requests.jsonl
 *
 * GET /health answers `{"ok":true}`; every POST is appended to the log with its
 * path, model and the segment ids it answered, so the evidence shows the app
 * really reached this boundary.
 */

import { createServer } from "node:http";
import { appendFileSync, existsSync, mkdirSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";
import { dirname, resolve } from "node:path";

const args = { port: 18471, log: null, translate: null };
for (let index = 2; index < process.argv.length; index += 1) {
  const next = () => process.argv[++index];
  switch (process.argv[index]) {
    case "--port": args.port = Number(next()); break;
    case "--log": args.log = next(); break;
    // The window journey asserts the echoed source, so the default stays
    // `【验证】<source>`. The headless driver asserts a real translation (no
    // kana, has Han), so it passes a template instead.
    case "--translate": args.translate = next(); break;
    default: break;
  }
}

const PREFIX = "【验证】";

/** Pull the stable ids and their source text out of the rendered prompt. */
function segmentsFrom(user) {
  const found = [];
  const pattern = /^=== (.+?) ===$/gm;
  let match;
  const marks = [];
  while ((match = pattern.exec(user)) !== null) marks.push({ id: match[1], at: match.index, end: pattern.lastIndex });
  for (let index = 0; index < marks.length; index += 1) {
    const stop = index + 1 < marks.length ? marks[index + 1].at : user.length;
    const block = user.slice(marks[index].end, stop);
    const sourceAt = block.indexOf("source:\n");
    const text = sourceAt >= 0
      ? block.slice(sourceAt + "source:\n".length).trim()
      : block.trim();
    found.push({ id: marks[index].id, text });
  }
  return found;
}

function record(entry) {
  if (args.log === null) return;
  mkdirSync(dirname(resolve(args.log)), { recursive: true });
  appendFileSync(args.log, `${JSON.stringify(entry)}\n`);
}

const server = createServer((request, response) => {
  if (request.method === "GET" && request.url === "/health") {
    response.writeHead(200, { "content-type": "application/json" });
    response.end(JSON.stringify({ ok: true, pid: process.pid }));
    return;
  }
  const chunks = [];
  request.on("data", (chunk) => chunks.push(chunk));
  request.on("end", async () => {
    const hold = process.env.TRANSLY_TEST_HOLD_REPLY;
    if (hold && existsSync(hold)) {
      const deadline = Date.now() + 10_000;
      while (existsSync(hold) && !response.destroyed) {
        if (Date.now() >= deadline) {
          response.destroy();
          return;
        }
        await delay(10);
      }
      if (response.destroyed) return;
    }
    let body = {};
    try {
      body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
    } catch {
      /* answered below as an empty batch */
    }
    const path = request.url ?? "";
    const user = promptText(path, body);
    const segments = segmentsFrom(user);
    const translations = segments.map((segment, index) => ({
      id: segment.id,
      text:
        args.translate === null
          ? `${PREFIX}${segment.text}`
          : args.translate.replaceAll("{n}", String(index + 1)),
    }));
    const answer = JSON.stringify({ translations });
    record({
      at: new Date().toISOString(),
      path,
      protocol: protocolOf(path),
      model: body.model ?? null,
      segments: segments.map((segment) => segment.id),
      answered: translations.length,
    });
    response.writeHead(200, { "content-type": "application/json" });
    response.end(JSON.stringify(replyFor(path, body, answer)));
  });
});

function protocolOf(path) {
  if (path.includes("/chat/completions")) return "openai-chat";
  if (path.includes("/responses")) return "openai-responses";
  if (path.includes(":generateContent")) return "gemini-native";
  return "anthropic-messages";
}

/** The user text of the one prompt turn each protocol carries. */
function promptText(path, body) {
  if (path.includes("/chat/completions")) {
    return (body.messages ?? []).map((message) => String(message.content ?? "")).join("\n");
  }
  if (path.includes("/responses")) {
    return (body.input ?? [])
      .flatMap((item) => (Array.isArray(item.content) ? item.content : []))
      .map((part) => String(part.text ?? ""))
      .join("\n");
  }
  if (path.includes(":generateContent")) {
    return (body.contents ?? [])
      .flatMap((content) => (Array.isArray(content.parts) ? content.parts : []))
      .map((part) => String(part.text ?? ""))
      .join("\n");
  }
  return (body.messages ?? [])
    .flatMap((message) => (Array.isArray(message.content) ? message.content : []))
    .filter((block) => block?.type === "text")
    .map((block) => block.text ?? "")
    .join("\n");
}

/** The protocol-shaped envelope around the same strict translation object. */
function replyFor(path, body, answer) {
  if (path.includes("/chat/completions")) {
    return {
      id: "chatcmpl_verify_mock",
      object: "chat.completion",
      model: body.model ?? "verify-mock",
      choices: [{ index: 0, message: { role: "assistant", content: answer }, finish_reason: "stop" }],
      usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
    };
  }
  if (path.includes("/responses")) {
    return {
      id: "resp_verify_mock",
      object: "response",
      model: body.model ?? "verify-mock",
      output: [
        {
          type: "message",
          role: "assistant",
          content: [{ type: "output_text", text: answer }],
        },
      ],
      usage: { input_tokens: 1, output_tokens: 1 },
    };
  }
  if (path.includes(":generateContent")) {
    return {
      candidates: [
        {
          content: { role: "model", parts: [{ text: answer }] },
          finishReason: "STOP",
        },
      ],
      usageMetadata: { promptTokenCount: 1, candidatesTokenCount: 1, totalTokenCount: 2 },
    };
  }
  return {
    id: "msg_verify_mock",
    type: "message",
    role: "assistant",
    model: body.model ?? "verify-mock",
    content: [{ type: "text", text: answer }],
    stop_reason: "end_turn",
    usage: { input_tokens: 1, output_tokens: 1 },
  };
}

server.listen(args.port, "127.0.0.1", () => {
  record({ at: new Date().toISOString(), event: "listening", port: args.port, pid: process.pid });
  console.log(`mock-llm listening on http://127.0.0.1:${args.port} pid=${process.pid}`);
});

for (const signal of ["SIGTERM", "SIGINT"]) {
  process.on(signal, () => {
    record({ at: new Date().toISOString(), event: "stopping", signal, pid: process.pid });
    server.close(() => process.exit(0));
    setTimeout(() => process.exit(0), 1000).unref();
  });
}
