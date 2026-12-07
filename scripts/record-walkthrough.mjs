// Human-paced walkthrough for a screen recording. Uses the visible demo tab.
// Start PixPin recording first, then run:
//   ego-browser nodejs < scripts/record-walkthrough.mjs
// It performs no file writes and no network requests.

const SPACE_ID = 152;
const BASE = "http://127.0.0.1:4173/docs/ui/transly-demo/";
const task = await taskSpace(SPACE_ID);
const page = task.page("p1");
const pause = (ms) => page.waitForTimeout(ms);
const hover = (sel) => page.hover(sel).catch(() => {});
async function waitDoc() {
  await page.waitForSelector("#view-document:not([hidden])", { timeout: 25000 });
  await page.waitForTimeout(500);
}

await page.cdp("Page.bringToFront");
await page.goto(BASE + "index.html", { timeout: 20000 });
await page.evaluate(() => localStorage.clear());
await page.reload({ timeout: 20000 });
await pause(2200);
await hover(".mode-grid");

// Explain the system, then one animated feature.
await page.goto(BASE + "explain.html#architecture", { timeout: 20000 });
await page.waitForSelector(".layers", { timeout: 5000 });
await pause(2600);
await page.click(".layer__head >> nth=0");
await pause(2600);
await page.click(".rail__link[href='#subtitle']");
await pause(1200);
await page.click("loc=role:button[name='播放']");
await pause(5200);
await page.click("loc=role:button[name='重置']");
await pause(600);

// Subtitle: sample, result, inspector.
await page.goto(BASE + "index.html?mode=subtitle", { timeout: 20000 });
await page.waitForSelector("#mode-overlay:not([hidden])");
await pause(1200);
await page.click("text=使用示例 SRT（6 条）");
await waitDoc();
await pause(1600);
await page.fill("loc=role:textbox[name='第 1 条译文']", "欢迎回到港口。");
await pause(800);
await page.click("#doc-inspector-btn");
await pause(1800);
await page.click("#inspector-close");
await pause(600);

// Audio.
await page.goto(BASE + "index.html?mode=audio", { timeout: 20000 });
await page.waitForSelector("#mode-overlay:not([hidden])");
await pause(900);
await page.click("text=使用示例音频");
await waitDoc();
await pause(1600);

// Web.
await page.goto(BASE + "index.html?mode=web", { timeout: 20000 });
await page.waitForSelector("#mode-overlay:not([hidden])");
await pause(900);
await page.click("text=使用示例文章");
await waitDoc();
await pause(1600);

// Voice: record then stop.
await page.goto(BASE + "index.html?mode=voice", { timeout: 20000 });
await page.waitForSelector("#mode-overlay:not([hidden])");
await pause(900);
await page.click("text=录制系统声音（演示）");
await pause(2600);
await page.click("loc=role:button[name='停止录制']");
await waitDoc();
await pause(1500);

// Screen: PDF with a marked overflow page.
await page.goto(BASE + "index.html?mode=screen", { timeout: 20000 });
await page.waitForSelector("#mode-overlay:not([hidden])");
await pause(900);
await page.click("text=示例：PDF（3 页）");
await waitDoc();
await pause(1000);
await page.click(".page-tab.has-overflow");
await pause(1800);

// Video: local hardsub result.
await page.goto(BASE + "index.html?mode=video", { timeout: 20000 });
await page.waitForSelector("#mode-overlay:not([hidden])");
await pause(1000);
await page.click("text=示例：本地视频");
await waitDoc();
await pause(1800);

// Subtitle bar: play, then optional calibration.
await page.goto(BASE + "index.html?bar=1", { timeout: 20000 });
await page.waitForSelector("#bar-overlay:not([hidden])");
await pause(900);
await page.click("loc=role:button[name='使用示例 SRT']");
await pause(600);
await page.click("loc=role:button[name='播放']");
await pause(2800);
await page.click("loc=role:button[name='暂停']");
await pause(700);
await page.click("[aria-label='画面校准（可选，演示）']");
await page.fill("#bar-ocr-input", "welcome back to the harbr");
await pause(900);
await page.click("loc=role:button[name='按识别结果校准时钟']");
await pause(1600);
await page.click("[aria-label='退出挂载']");
await pause(600);

// Settings and models.
await page.goto(BASE + "index.html?settings=models", { timeout: 20000 });
await page.waitForSelector("#settings-overlay:not([hidden])");
await pause(2600);
await page.keyboard.press("Escape");
await pause(600);

// History search.
await page.keyboard.press("ControlOrMeta+j");
await page.waitForSelector("#history-overlay:not([hidden])");
await pause(700);
await page.fill("#history-search", "harbor");
await pause(1600);
await page.keyboard.press("Escape");
await pause(500);

// End on the video explanation animation.
await page.goto(BASE + "explain.html#video", { timeout: 20000 });
await page.waitForSelector(".sim", { timeout: 5000 });
await pause(900);
await page.click("loc=role:button[name='播放']");
await pause(4200);
console.log("WALKTHROUGH_DONE");
