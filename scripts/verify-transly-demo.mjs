// Deterministic click-through for docs/ui/transly-demo.
// Run from repo root: ego-browser nodejs < scripts/verify-transly-demo.mjs
// Requires: python3 -m http.server 4173 --bind 127.0.0.1 from repo root.
// Screenshots go to docs/ui/evidence/screenshots/. The script never alters product files.

const ROOT = "/Users/zz/AiProjects/Transly";
const BASE = "http://127.0.0.1:4173/docs/ui/transly-demo/";
const SHOT = `${ROOT}/docs/ui/evidence/screenshots`;
const fs = await import("node:fs/promises");
await fs.mkdir(SHOT, { recursive: true });

const task = await taskSpace("Transly 仿真逐项验收");
const page = (await task.pages())[0];
const results = [];
const errors = [];

async function shot(name) {
  const path = `${SHOT}/${name}.png`;
  await page.screenshot({ path });
  return path;
}
async function check(id, name, fn) {
  try {
    const detail = await fn();
    results.push({ id, name, status: "PASS", detail: detail ?? "" });
  } catch (error) {
    results.push({ id, name, status: "FAIL", detail: String(error?.message || error).slice(0, 400) });
  }
}
async function text(selector) {
  const value = await page.evaluate((s) => document.querySelector(s)?.innerText ?? "", selector);
  if (!value.trim()) throw new Error(`${selector} is empty`);
  return value;
}
async function waitDoc() {
  await page.waitForSelector("#view-document:not([hidden])", { timeout: 25000 });
  await page.waitForTimeout(350);
}
async function openModeHistory(mode) {
  await page.goto(`${BASE}index.html?mode=${mode}`, { timeout: 20000 });
  await page.waitForSelector("#view-mode-history:not([hidden])", { timeout: 5000 });
}
async function openModeFromLauncher(mode) {
  await page.click(`.mode-btn[data-mode=${mode}]`);
  await page.waitForSelector("#view-mode-history:not([hidden])", { timeout: 5000 });
  await page.click("#mode-history-new");
  await page.waitForSelector("#mode-overlay:not([hidden])", { timeout: 5000 });
}
async function openMode(mode) {
  await openModeHistory(mode);
  await page.click("#mode-history-new");
  await page.waitForSelector("#mode-overlay:not([hidden])", { timeout: 5000 });
}

// 1. Launcher
await page.goto(BASE + "index.html", { timeout: 20000 });
await page.evaluate(() => localStorage.clear());
await page.reload({ timeout: 20000 });
await page.waitForSelector(".mode-btn", { timeout: 5000 });
await check("D01", "启动器与空历史", async () => {
  const count = await page.evaluate(() => document.querySelectorAll(".mode-btn").length);
  if (count !== 6) throw new Error(`mode buttons=${count}`);
  const body = await text("#view-launcher");
  const cards = await page.evaluate(() => document.querySelectorAll(".recent-card").length);
  if (cards !== 0) throw new Error(`recent cards should be removed, found ${cards}`);
  if (!body.includes("要翻什么")) throw new Error("headline copy missing");
  if (!body.includes("任务进度") || !body.includes("还没有任务")) throw new Error("empty task dock missing");
  await shot("01-launcher");
  return "6 modes, empty task dock, no recent cards";
});

// 2. Subtitle sample and export
await check("D02a", "字幕历史与示例到结果", async () => {
  await openModeHistory("subtitle");
  const historyText = await text("#view-mode-history");
  if (!historyText.includes("历史只保存本机任务")) throw new Error("mode history copy missing");
  await page.click(".mode-history-row");
  await waitDoc();
  const body = await text("#doc-content");
  if (!body.includes("欢迎回到港口")) throw new Error("sample translation missing");
  await shot("02-subtitle-result");
  await page.click("#doc-back");
  await page.waitForSelector("#view-launcher:not([hidden])", { timeout: 3000 });
  const task = await text("#task-list");
  if (!task.includes("已完成")) throw new Error(`completed task missing: ${task}`);
  await shot("01b-task-progress");
  await page.click(".task-row");
  await page.waitForSelector("#view-document:not([hidden])", { timeout: 3000 });
  return "history -> sample -> completed task row";
});

await check("D03", "检查器开关与 296px", async () => {
  await page.click("#doc-inspector-btn");
  await page.waitForTimeout(600);
  const width = await page.evaluate(() => parseFloat(getComputedStyle(document.querySelector("#inspector")).width));
  if (Math.abs(width - 296) > 1) throw new Error(`inspector computed width=${width}`);
  const top = await page.evaluate(() => document.querySelector("#inspector-body")?.scrollTop);
  if (top !== 0) throw new Error(`inspector scrollTop=${top}`);
  await shot("03-inspector");
  await page.click("#inspector-close");
  const open = await page.evaluate(() => document.querySelector("#doc-inspector-btn").getAttribute("aria-expanded"));
  if (open !== "false") throw new Error("inspector did not close");
  return "296px, top reset, closes";
});

await check("D05", "编辑译文并导出真实 SRT", async () => {
  if ((await page.evaluate(() => document.querySelector("#doc-inspector-btn")?.getAttribute("aria-expanded"))) === "true") await page.click("#inspector-close");
  await page.fill("loc=role:textbox[name='第 1 条译文']", "欢迎回到港口，这是编辑后的译文。");
  await page.waitForTimeout(400);
  await page.click("#doc-inspector-btn");
  await page.waitForSelector("#inspector[aria-hidden='false']", { timeout: 3000 });
  await page.waitForTimeout(200);
  const downloadPromise = page.waitForEvent("download", { timeout: 15000 });
  await page.click("loc=role:button[name='导出 SRT']");
  const download = await downloadPromise;
  const out = "/tmp/transly-verify-export.srt";
  await download.saveAs(out);
  const content = await fs.readFile(out, "utf8");
  if (!content.includes("这是编辑后的译文")) throw new Error("export missing edited text");
  return `${download.suggestedFilename()}, ${Buffer.byteLength(content, "utf8")} bytes`;
});

// 3. Real SRT parse and persistent invalid error
await check("D04", "非法 SRT 持久错误", async () => {
  await openMode("subtitle");
  await page.click("text=选择本地 SRT…");
  await page.waitForTimeout(200);
  await page.setInputFiles("input[aria-label='选择文件']", [`${ROOT}/docs/ui/transly-demo/samples/invalid-timecodes.srt`]);
  await page.waitForTimeout(400);
  const shown = await page.evaluate(() => {
    const toast = !document.querySelector("#toast")?.hidden;
    const inline = [...document.querySelectorAll("#mode-body .file-error, #mode-body .notice")].some((n) => n.offsetParent !== null);
    return { toast, inline };
  });
  await shot("04-invalid-import");
  if (!shown.toast && !shown.inline) throw new Error("no visible error");
  if (!shown.inline) throw new Error("error is toast-only, no persistent inline error");
  return shown;
});

// 4. Audio / web / screen / video samples
await check("D02b", "音频示例", async () => {
  await openMode("audio");
  await page.click("text=使用示例音频");
  await waitDoc();
  const body = await text("#doc-content");
  if (!body.includes("本地转写")) throw new Error("audio source label missing");
  await shot("05-audio-result");
  return "local ASR sample";
});

await check("D02c", "网页示例与缺图说明", async () => {
  await openMode("web");
  await page.click("text=使用示例文章");
  await waitDoc();
  const body = await text("#doc-content");
  if (!body.includes("图片未处理")) throw new Error("image warning missing");
  await shot("06-web-result");
  return "article + image warning";
});

await check("D02d", "截图、漫画、PDF 示例", async () => {
  await openMode("screen");
  await page.click("text=示例：截图文字");
  await waitDoc();
  if (!(await text("#doc-content")).includes("低置信")) throw new Error("low confidence missing");
  await shot("07-screen-text");
  await page.click("#doc-back");
  await openModeFromLauncher("screen");
  await page.click("text=示例：漫画页");
  await waitDoc();
  if (!(await text("#doc-content")).includes("原图对照")) throw new Error("comic comparison missing");
  await shot("08-comic-result");
  await page.click("#doc-back");
  await openModeFromLauncher("screen");
  await page.click("text=示例：PDF（3 页）");
  await waitDoc();
  const pdf = await text("#doc-content");
  if (!pdf.includes("第 2 页")) throw new Error("PDF page tabs missing");
  const overflow = await page.evaluate(() => document.querySelector("#doc-status-right")?.textContent || "");
  if (!overflow.includes("排版溢出")) throw new Error("PDF overflow status missing");
  await shot("09-pdf-result");
  return "text/comic/pdf";
});

await check("D02e", "链接视频与本地视频", async () => {
  await openMode("video");
  await page.click("text=示例：链接视频");
  await waitDoc();
  if (!(await text("#doc-content")).includes("未下载视频画面")) throw new Error("link provenance missing");
  await shot("10-video-link");
  await page.click("#doc-back");
  await openModeFromLauncher("video");
  await page.click("text=示例：本地视频");
  await waitDoc();
  if (!(await text("#doc-content")).includes("画面识别")) throw new Error("hardsub source label missing");
  await shot("11-video-local");
  return "link and local paths";
});

await check("D02f", "语音录制到结果", async () => {
  await openMode("voice");
  await page.click("text=录制系统声音（演示）");
  await page.waitForTimeout(1100);
  const recording = await page.evaluate(() => document.querySelector("#mode-body")?.innerText || "");
  if (!recording.includes("录制指示")) throw new Error("recording indicator missing");
  await shot("12-voice-recording");
  await page.click("loc=role:button[name='停止录制']");
  await waitDoc();
  if (!(await text("#doc-content")).includes("本地转写")) throw new Error("voice result missing");
  await shot("13-voice-result");
  return "record then transcribe";
});

await check("D08", "任务取消与清理", async () => {
  await openMode("subtitle");
  await page.click("text=使用示例 SRT（6 条）");
  await page.waitForSelector("#view-progress:not([hidden])", { timeout: 5000 });
  await page.click("loc=role:button[name='取消']");
  await page.waitForTimeout(1600);
  const note = await text("#progress-card");
  if (!note.includes("已取消")) throw new Error(note.slice(0, 120));
  const docVisible = await page.evaluate(() => !document.querySelector("#view-document")?.hidden);
  if (docVisible) throw new Error("document opened after cancel");
  await shot("04b-cancelled");
  return "cancelled, no result document";
});

await check("D10", "网页输入非法地址", async () => {
  await page.goto(BASE + "index.html", { timeout: 20000 });
  await page.fill("#link-input", "http://127.0.0.1/secret");
  await page.press("#link-input", "Enter");
  await page.waitForTimeout(400);
  const toast = await page.evaluate(() => document.querySelector("#toast")?.textContent || "");
  const progress = await page.evaluate(() => !document.querySelector("#view-progress")?.hidden);
  if (progress || !/内网|本机|不接受|格式/.test(toast)) throw new Error(`progress=${progress}, toast=${toast}`);
  return toast;
});

await check("D18", "BYOK 默认关闭且不存 key", async () => {
  await page.goto(BASE + "index.html?settings=privacy", { timeout: 20000 });
  await page.waitForSelector("#settings-overlay:not([hidden])");
  await page.click("[aria-label='启用云 Provider（演示）']");
  await page.selectOption("#privacy-section select", "openai");
  await page.fill("input[placeholder*='不会保存']", "sk-test-secret-do-not-store");
  await page.click("text=保存到系统凭据");
  await page.waitForTimeout(250);
  const stored = await page.evaluate(() => JSON.stringify(localStorage));
  if (stored.includes("sk-test-secret")) throw new Error("key leaked to localStorage");
  if (!(await text("#settings-panel")).includes("已配置（演示，未存储）")) throw new Error("configured state missing");
  await shot("18b-byok");
  return "key not stored";
});

await check("D19", "设置 JSON 导出不含 key", async () => {
  await page.goto(BASE + "index.html?settings=models", { timeout: 20000 });
  await page.waitForSelector("#settings-overlay:not([hidden])");
  const dlPromise = page.waitForEvent("download", { timeout: 15000 });
  await page.click("text=导出设置 JSON");
  const download = await dlPromise;
  const out = "/tmp/transly-settings.json";
  await download.saveAs(out);
  const body = await fs.readFile(out, "utf8");
  if (/api_key|sk-|cookie|provider/i.test(body)) throw new Error("sensitive field in settings export");
  return `${download.suggestedFilename()}, ${Buffer.byteLength(body, "utf8")} bytes`;
});

// 5. Settings, model state, themes
await check("D15", "设置 720×520 与六主题", async () => {
  await page.goto(BASE + "index.html", { timeout: 20000 });
  await page.cdp("Emulation.setDeviceMetricsOverride", { width: 1180, height: 708, deviceScaleFactor: 1, mobile: false });
  await page.click("#open-settings");
  await page.waitForSelector("#settings-overlay:not([hidden])");
  const size = await page.evaluate(() => {
    const box = document.querySelector(".settings-modal").getBoundingClientRect();
    return [box.width, box.height, document.querySelectorAll("#settings-nav button").length];
  });
  if (Math.abs(size[0] - 720) > 2 || Math.abs(size[1] - 520) > 2 || size[2] !== 5) throw new Error(JSON.stringify(size));
  await page.click(".theme-swatch:nth-child(5)");
  await page.waitForTimeout(200);
  if ((await page.evaluate(() => document.body.dataset.theme)) !== "terminal") throw new Error("theme did not switch");
  await page.click(".theme-swatch:nth-child(1)");
  await shot("16-settings-general");
  await page.keyboard.press("Escape");
  await page.cdp("Emulation.clearDeviceMetricsOverride");
  return "720x520, 5 categories, themes switch";
});

await check("D17", "缺模型状态与一键恢复", async () => {
  await page.click("#open-settings");
  await page.waitForSelector("#settings-overlay:not([hidden])");
  await page.evaluate(() => document.querySelector("#model-llm")?.scrollIntoView({ block: "center" }));
  await page.waitForTimeout(200);
  await shot("17-settings-models");
  await page.click("#model-llm button:has-text(\"标记未安装\")");
  await page.keyboard.press("Escape");
  await openMode("subtitle");
  await page.click("text=使用示例 SRT（6 条）");
  await page.waitForSelector("#view-progress:not([hidden])", { timeout: 5000 });
  const note = await text("#progress-note");
  if (!note.includes("需要本地模型")) throw new Error(note);
  await shot("18-model-missing");
  await page.click("loc=role:button[name='下载模型（演示）']");
  await waitDoc();
  return "missing model card, demo download resumes";
});

// 6. History
await check("D16", "历史搜索与打开", async () => {
  await page.keyboard.press("ControlOrMeta+j");
  await page.waitForSelector("#history-overlay:not([hidden])");
  await page.fill("#history-search", "harbor");
  await page.waitForTimeout(300);
  const list = await text("#history-list");
  if (list.includes("没有匹配")) throw new Error("expected a match for harbor");
  await shot("14-history");
  await page.keyboard.press("Escape");
  return "local search";
});

// 7. Subtitle bar
await check("D13/D14", "字幕条播放与可选校准", async () => {
  await openMode("subtitle");
  await page.click("text=使用示例 SRT（6 条）");
  await waitDoc();
  await page.click("#doc-inspector-btn");
  await page.click("loc=role:button[name='挂载到字幕条']");
  await page.waitForSelector("#bar-overlay:not([hidden])");
  let status = await page.evaluate(() => document.querySelector("#bar-body")?.innerText || "");
  if (!status.includes("按时间播放")) throw new Error("clock-only status missing");
  await page.click("loc=role:button[name='播放']");
  await page.waitForTimeout(1600);
  await page.click("loc=role:button[name='暂停']");
  await shot("15-bar");
  await page.click("[aria-label='画面校准（可选，演示）']");
  await page.fill("#bar-ocr-input", "welcome back to the harbr");
  await page.click("loc=role:button[name='按识别结果校准时钟']");
  await page.waitForTimeout(300);
  const calibrated = await page.evaluate(() => document.querySelector("#bar-body")?.innerText || "");
  if (!/校准|相似度|命中|歧义/.test(calibrated)) throw new Error("calibration result not shown");
  await page.click("[aria-label='退出挂载']");
  return "clock-only then OCR calibration";
});

// 8. Explanation page
await check("D20/D21", "说明页功能与动画", async () => {
  await page.goto(BASE + "explain.html#architecture", { timeout: 20000 });
  await page.waitForSelector(".feature__head, .page-head", { timeout: 5000 });
  await page.waitForTimeout(300);
  await shot("19-explain-architecture");
  await page.goto(BASE + "explain.html#video", { timeout: 20000 });
  await page.waitForSelector(".sim", { timeout: 5000 });
  const h1 = await text(".feature__head h1");
  if (!h1.includes("视频")) throw new Error(h1);
  const before = await page.evaluate(() => document.querySelector(".sim__step-head")?.innerText || "");
  await page.click("loc=role:button[name='播放']");
  await page.waitForTimeout(2800);
  const after = await page.evaluate(() => document.querySelector(".sim__step-head")?.innerText || "");
  if (before === after) throw new Error("animation step did not advance");
  await page.click("loc=role:button[name='重置']");
  await shot("20-explain-video");
  const nav = await page.evaluate(() => document.querySelectorAll(".rail__link").length);
  if (nav < 11) throw new Error(`nav=${nav}`);
  return `h1=${h1}, step advanced, ${nav} links`;
});

// 9. Background task progress
await check("D23", "后台任务与进度状态", async () => {
  await page.goto(BASE + "index.html?demo=subtitle", { timeout: 20000 });
  await page.waitForSelector("#view-progress:not([hidden])", { timeout: 5000 });
  await page.click("loc=role:button[name='后台运行']");
  await page.waitForSelector("#view-launcher:not([hidden])", { timeout: 3000 });
  const running = await text("#task-list");
  if (!running.includes("任务正在处理中")) throw new Error(`running row missing: ${running}`);
  await shot("01c-task-running");
  await page.waitForFunction(() => document.querySelector(".task-state")?.textContent.includes("已完成"), undefined, { timeout: 10000 });
  const done = await text("#task-list");
  if (!done.includes("已完成")) throw new Error(`completed row missing: ${done}`);
  return "running -> completed in task dock";
});

// 9. Narrow viewport
await check("D22", "窄窗口无横向溢出", async () => {
  await page.goto(BASE + "index.html", { timeout: 20000 });
  await page.cdp("Emulation.setDeviceMetricsOverride", { width: 900, height: 800, deviceScaleFactor: 1, mobile: false });
  await page.waitForTimeout(300);
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  await shot("21-narrow");
  await page.cdp("Emulation.clearDeviceMetricsOverride");
  if (overflow > 2) throw new Error(`horizontal overflow=${overflow}`);
  return "width 900";
});

// 10. Console errors
await check("D22b", "无未处理 JS 错误", async () => {
  await page.goto(BASE + "index.html", { timeout: 20000 });
  await page.evaluate(() => {
    window.__errors = [];
    window.addEventListener("error", (e) => window.__errors.push(String(e.error?.stack || e.message)));
    window.addEventListener("unhandledrejection", (e) => window.__errors.push(String(e.reason?.stack || e.reason)));
  });
  await page.click(".mode-btn[data-mode=subtitle]");
  await page.waitForSelector("#view-mode-history:not([hidden])");
  await page.click("#mode-history-new");
  await page.waitForSelector("#mode-overlay:not([hidden])");
  await page.click("text=使用示例 SRT（6 条）");
  await waitDoc();
  const list = await page.evaluate(() => window.__errors);
  if (list.length) throw new Error(JSON.stringify(list));
  return "0 errors";
});

const report = {
  generatedAt: new Date().toISOString(),
  base: BASE,
  spaceId: task.spaceId,
  page: page.label,
  results,
  passed: results.filter((r) => r.status === "PASS").length,
  failed: results.filter((r) => r.status === "FAIL").length,
};
await fs.writeFile(`${ROOT}/docs/ui/evidence/verification-report.json`, JSON.stringify(report, null, 2));
console.log(JSON.stringify(report, null, 2));
console.log("Space kept open for the walkthrough recording:", task.spaceId);
