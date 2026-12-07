// Transly Web simulation. Static ES module, no dependencies, no network calls.
// Everything that would be model inference, capture, download or filesystem access is simulated and labelled.

import { FEATURES, FEATURE_MAP, MODE_META, MODE_FEATURES } from "./catalog.js";

const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));

const LS = {
  settings: "transly.demo.settings.v1",
  models: "transly.demo.models.v2",
  glossary: "transly.demo.glossary.v1",
  history: "transly.demo.history.v1"
};

const THEMES = [
  { id: "quiet", name: "静默中性", note: "默认" },
  { id: "liquid", name: "液态玻璃", note: "深色" },
  { id: "paper", name: "纸面", note: "宋体标题" },
  { id: "swiss", name: "瑞士网格", note: "直角" },
  { id: "terminal", name: "终端", note: "等宽" },
  { id: "bento", name: "便当", note: "大圆角" }
];

const DEFAULT_SETTINGS = {
  theme: "quiet",
  uiLanguage: "zh-Hans",
  target: "zh-Hans",
  source: "auto",
  quality: "standard",
  bilingual: false,
  subtitleFormat: "srt",
  historyEnabled: true,
  cloudEnabled: false,
  provider: "none",
  keyConfigured: false,
  audioSource: "system",
  autoSelection: false,
  startAtLogin: false,
  floatBall: false,
  shortcuts: { launcher: "⌘⇧Space", selection: "⌘⇧Y", screenshot: "未绑定", speech: "未绑定" }
};

const DEFAULT_MODELS = {
  llm: {
    id: "llm", name: "Qwen3-8B Q4_K_M", size: "4.6 GB", source: "模型清单 · Apache-2.0",
    note: "演示模型 · 硬件推荐：8B / 标准档 · 单 GPU 租约", status: "ready", progress: 100, demo: true
  },
  asr: {
    id: "asr", name: "SenseVoiceSmall int8", size: "0.9 GB", source: "模型清单 · 中文/粤语优先",
    note: "演示模型 · CPU 重任务槽 · 与 GPU 租约分离", status: "ready", progress: 100, demo: true
  }
};

function loadJSON(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return structuredClone(fallback);
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" ? parsed : structuredClone(fallback);
  } catch {
    return structuredClone(fallback);
  }
}

function saveJSON(key, value) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* storage full or blocked */ }
}

function uid() {
  return "demo-" + Math.random().toString(36).slice(2, 9);
}

function nowISO() { return new Date().toISOString(); }

function fmtClock(sec) {
  const s = Math.max(0, Math.floor(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  const mm = String(m).padStart(2, "0");
  const ss = String(r).padStart(2, "0");
  return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}

function fmtMs(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  return fmtClock(s);
}

function srtTime(ms) {
  const msSafe = Math.max(0, Math.round(ms));
  const h = String(Math.floor(msSafe / 3600000)).padStart(2, "0");
  const m = String(Math.floor((msSafe % 3600000) / 60000)).padStart(2, "0");
  const s = String(Math.floor((msSafe % 60000) / 1000)).padStart(2, "0");
  const f = String(msSafe % 1000).padStart(3, "0");
  return `${h}:${m}:${s},${f}`;
}

function vttTime(ms) {
  return srtTime(ms).replace(",", ".");
}

function assTime(ms) {
  const msSafe = Math.max(0, Math.round(ms));
  const h = Math.floor(msSafe / 3600000);
  const m = String(Math.floor((msSafe % 3600000) / 60000)).padStart(2, "0");
  const s = String(Math.floor((msSafe % 60000) / 1000)).padStart(2, "0");
  const c = String(Math.floor((msSafe % 1000) / 10)).padStart(2, "0");
  return `${h}:${m}:${s}.${c}`;
}

function escapeHTML(value) {
  return String(value ?? "").replace(/[&<>"']/g, (ch) => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"
  }[ch]));
}

function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else if (key === "html") node.innerHTML = value;
    else if (key.startsWith("on") && typeof value === "function") node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of [].concat(children)) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

/* ---------------------------------------------------------------- state -- */

const settings = Object.assign(structuredClone(DEFAULT_SETTINGS), loadJSON(LS.settings, DEFAULT_SETTINGS));
if (!settings.shortcuts || typeof settings.shortcuts !== "object") settings.shortcuts = structuredClone(DEFAULT_SETTINGS.shortcuts);
const models = Object.assign(structuredClone(DEFAULT_MODELS), loadJSON(LS.models, DEFAULT_MODELS));
const glossary = Array.isArray(loadJSON(LS.glossary, [])) ? loadJSON(LS.glossary, []) : [];
const history = Array.isArray(loadJSON(LS.history, [])) ? loadJSON(LS.history, []) : [];

const state = {
  job: null,
  jobTimer: null,
  doc: null,
  selectedCue: -1,
  inspectorOpen: false,
  settingsCategory: "general",
  historyQuery: "",
  currentMode: "subtitle",
  tasks: [],
  recording: null,
  bar: {
    cues: [], loaded: false, playing: false, time: 0, timer: null,
    pointer: 0, lastMatchAt: -99, misses: 0, status: "按时间播放",
    calibration: false,
    width: 720, fontScale: 1, opacity: 92, textColor: "follow_theme"
  }
};

function persistSettings() {
  const portable = {
    ...settings,
    shortcuts: { ...settings.shortcuts }
  };
  saveJSON(LS.settings, portable);
  saveJSON(LS.models, models);
}

function setTheme(theme) {
  if (!THEMES.some((t) => t.id === theme)) theme = "quiet";
  settings.theme = theme;
  document.body.dataset.theme = theme;
  persistSettings();
}

function modelReady(id) { return models[id] && models[id].status === "ready"; }

/* --------------------------------------------------------------- samples -- */

const SAMPLE_SRT = `1
00:00:01,000 --> 00:00:04,200
Welcome back to the harbor.

2
00:00:04,400 --> 00:00:08,900
The ferry leaves at dawn, so we should rest early.

3
00:00:09,100 --> 00:00:12,800
Do you think the weather will hold?

4
00:00:13,000 --> 00:00:17,500
It always does, right before the storm season.

5
00:00:17,800 --> 00:00:21,200
Then let's check the old lighthouse tomorrow.

6
00:00:21,500 --> 00:00:25,000
I'll bring the camera. Someone should remember this place.
`;

const SAMPLE_TRANSLATIONS = {
  "Welcome back to the harbor.": "欢迎回到港口。",
  "The ferry leaves at dawn, so we should rest early.": "渡轮天亮出发，我们该早点休息。",
  "Do you think the weather will hold?": "你觉得天气撑得住吗？",
  "It always does, right before the storm season.": "暴风季来临前，天气总是很好。",
  "Then let's check the old lighthouse tomorrow.": "那明天去看看那座老灯塔吧。",
  "I'll bring the camera. Someone should remember this place.": "我会带相机。总得有人记住这个地方。"
};

const SAMPLE_AUDIO = [
  { start: 0, end: 4200, source: "This recording was made in a small studio.", target: "这段录音是在一间小录音室里录制的。" },
  { start: 4400, end: 9200, source: "You can hear the room tone under the voice.", target: "你能听到人声下面的房间底噪。" },
  { start: 9400, end: 13800, source: "We kept the microphone about thirty centimetres away.", target: "我们把麦克风放在大约三十厘米外。" },
  { start: 14000, end: 18600, source: "The next take will be slower and quieter.", target: "下一条会放慢、放轻。" },
  { start: 18800, end: 23400, source: "Thank you for listening to this sample.", target: "谢谢你收听这段示例。" }
];

const SAMPLE_WEB = {
  title: "A Field Guide to Slow Mornings",
  blocks: [
    { source: "There is a particular kind of morning that asks nothing of you.", target: "有一种早晨，对你没有任何要求。" },
    { source: "The light arrives sideways, the kettle is louder than the street, and the day has not yet decided what it wants.", target: "光从侧面来，水壶比街道更响，这一天还没决定自己想要什么。" },
    { source: "Most advice about rest begins with a schedule. This one begins with a window.", target: "大多数关于休息的建议从日程开始，这一条从一扇窗开始。" },
    { source: "Sit where you can see the sky for ten minutes. Do not bring a second screen.", target: "在能看到天空的地方坐十分钟，不要带第二块屏幕。" }
  ],
  figure: { caption: "正文图片 · 演示占位", warning: "演示未下载图片，正文仍可阅读。" }
};

const SAMPLE_SCREEN_TEXT = [
  { source: "The morning train arrives at seven.", target: "早班列车七点到站。", confidence: 0.98 },
  { source: "Please keep your ticket ready.", target: "请准备好车票。", confidence: 0.96 },
  { source: "The platform is crowded today.", target: "今天站台很拥挤。", confidence: 0.62 },
  { source: "Mind the gap between the train and the platform.", target: "请注意列车与站台之间的空隙。", confidence: 0.97 },
  { source: "We will arrive at the harbor in twenty minutes.", target: "我们将在二十分钟后到达港口。", confidence: 0.99 }
];

const SAMPLE_COMIC = [
  { source: "Are you ready?", target: "准备好了吗？", confidence: 0.97 },
  { source: "Almost. Give me a minute.", target: "快了，给我一分钟。", confidence: 0.93 },
  { source: "We're going to be late.", target: "我们要迟到了。", confidence: 0.95 },
  { source: "The train waits for no one.", target: "列车可不等人。", confidence: 0.68 }
];

const SAMPLE_PDF = [
  { page: 1, paras: [
    { source: "Chapter One: The Long Way Home", target: "第一章：漫长的归途", overflow: false },
    { source: "The road curved along the coast for another twelve kilometres before the village appeared.", target: "道路沿着海岸又弯了十二公里，村庄才出现。", overflow: false }
  ] },
  { page: 2, paras: [
    { source: "Nobody had warned him about the wind.", target: "没有人提醒过他这里的风。", overflow: false },
    { source: "It came down the valley every afternoon, carrying salt and the sound of the bell.", target: "每天下午它都从山谷吹下来，带着盐味和钟声。", overflow: true }
  ] },
  { page: 3, paras: [
    { source: "He closed the gate and went inside.", target: "他关上院门，走了进去。", overflow: false },
    { source: "The kettle was already warm.", target: "水壶已经温了。", overflow: false }
  ] }
];

const SAMPLE_VIDEO = {
  link: {
    title: "Harbor Lights · 单条示例视频",
    summary: "链接来源摘要 · 人工字幕 · 未下载视频画面",
    sourceKind: "人工字幕",
    cues: [
      { start: 1000, end: 4200, source: "Good evening, everyone.", target: "晚上好，各位。", sourceKind: "人工字幕" },
      { start: 4400, end: 8600, source: "The last ferry is already at the pier.", target: "最后一班渡轮已经靠岸。", sourceKind: "人工字幕" },
      { start: 8800, end: 13200, source: "We have ten minutes before the tide turns.", target: "离潮水转向还有十分钟。", sourceKind: "人工字幕" },
      { start: 13400, end: 17800, source: "Take only what you can carry.", target: "只带你能拿得动的东西。", sourceKind: "人工字幕" },
      { start: 18000, end: 22400, source: "The lighthouse will stay on until morning.", target: "灯塔会一直亮到早晨。", sourceKind: "人工字幕" }
    ],
    info: "链接来源摘要：example.com · 单条 · 已结束 · 未下载视频画面"
  },
  local: {
    title: "demo-hardsub.mp4",
    summary: "本地文件 · 画面识别 · 24:00",
    sourceKind: "画面识别",
    cues: [
      { start: 2000, end: 5200, source: "Are we still on schedule?", target: "我们还按计划吗？", sourceKind: "画面识别" },
      { start: 5400, end: 9600, source: "The bridge is closed for repairs.", target: "桥在维修，封闭了。", sourceKind: "画面识别" },
      { start: 9800, end: 14200, source: "Then we take the long road.", target: "那我们走远路。", sourceKind: "画面识别" },
      { start: 14400, end: 18800, source: "Nobody said this would be easy.", target: "没人说过这会容易。", sourceKind: "画面识别" },
      { start: 19000, end: 23400, source: "Keep the headlights on.", target: "保持车灯开着。", sourceKind: "画面识别" }
    ],
    info: "本地文件摘要：24:00 · 无文本字幕轨 · 框选区域一次 · 时间取自画面 PTS"
  }
};

/* ------------------------------------------------------------ SRT tools -- */

function parseSRT(text) {
  const clean = String(text).replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
  const blocks = clean.split(/\n{2,}/).map((b) => b.trim()).filter(Boolean);
  const cues = [];
  for (let i = 0; i < blocks.length; i++) {
    const lines = blocks[i].split("\n");
    let cursor = 0;
    if (/^\d+$/.test(lines[0].trim())) cursor = 1;
    const timeLine = lines[cursor];
    if (!timeLine) throw new Error(`第 ${i + 1} 个条目缺少时间码。`);
    const match = timeLine.match(/^(\d{1,2}):(\d{2}):(\d{2})[,.](\d{3})\s*-->\s*(\d{1,2}):(\d{2}):(\d{2})[,.](\d{3})/);
    if (!match) throw new Error(`第 ${i + 1} 个条目的时间码无法解析：${timeLine}`);
    for (const [min, sec, ms] of [[match[2], match[3], match[4]], [match[6], match[7], match[8]]]) {
      if (+min > 59 || +sec > 59 || +ms > 999) throw new Error(`第 ${i + 1} 个条目的时间码超出合法范围：${timeLine}`);
    }
    const toMs = (h, m, s, ms) => (+h) * 3600000 + (+m) * 60000 + (+s) * 1000 + (+ms);
    const start = toMs(match[1], match[2], match[3], match[4]);
    const end = toMs(match[5], match[6], match[7], match[8]);
    if (!(end > start)) throw new Error(`第 ${i + 1} 个条目的结束时间不晚于开始时间。`);
    const body = lines.slice(cursor + 1).join("\n").trim();
    if (!body) throw new Error(`第 ${i + 1} 个条目没有文本。`);
    cues.push({ id: cues.length + 1, start, end, source: body, target: null, sourceKind: "SRT", stale: false, keywords: [] });
  }
  if (!cues.length) throw new Error("没有可用字幕。");
  return cues;
}

function makeCuesFromSample(text = SAMPLE_SRT) {
  return parseSRT(text).map((cue) => {
    const target = SAMPLE_TRANSLATIONS[cue.source] || null;
    return {
      ...cue,
      target,
      versions: target ? [{ target, label: "初译（模拟）", at: nowISO() }] : [],
      stale: false
    };
  });
}

function makeAudioCues() {
  return SAMPLE_AUDIO.map((c, i) => ({
    ...c,
    id: i + 1,
    sourceKind: "本地转写",
    stale: false,
    versions: [{ target: c.target, label: "初译（模拟）", at: nowISO() }]
  }));
}

function cueDocStatus(doc) {
  if (!doc || !Array.isArray(doc.cues)) return "完整";
  const missing = doc.cues.filter((c) => !c.target).length;
  const stale = doc.cues.filter((c) => c.stale).length;
  const blocked = doc.cues.reduce((n, c) => n + (c.keywords?.length || 0), 0);
  if (missing) return `部分未译 · ${missing} 条未翻译`;
  if (stale) return `部分过期 · ${stale} 条需重新翻译`;
  if (blocked) return `完整 · ${blocked} 处保留原文`;
  return "完整";
}

/* --------------------------------------------------------------- toast --- */

let toastTimer = null;
function toast(message) {
  const node = $("#toast");
  node.textContent = message;
  node.hidden = false;
  $("#live-region").textContent = message;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { node.hidden = true; }, 2200);
}

/* ------------------------------------------------------------- launcher -- */

const MODE_ICON = { subtitle: "▤", audio: "♪", web: "↗", voice: "◉", screen: "▣", video: "▶" };

function renderModes() {
  const grid = $("#mode-grid");
  grid.innerHTML = "";
  for (const mode of MODE_FEATURES) {
    const meta = MODE_META[mode];
    grid.append(el("button", {
      type: "button",
      class: "mode-btn",
      "data-mode": mode,
      "aria-label": `查看${meta.label}历史`,
      onclick: () => openModeHistory(mode)
    }, [
      el("span", { class: "mode-icon", "aria-hidden": "true", text: MODE_ICON[mode] }),
      el("span", { class: "mode-label", text: meta.label })
    ]));
  }
}

function audioSampleCues() {
  return SAMPLE_AUDIO.map((cue, index) => ({
    ...cue,
    id: index + 1,
    sourceKind: "本地转写",
    stale: false,
    versions: [{ target: cue.target, label: "初译（模拟）", at: nowISO() }]
  }));
}

const MODE_SAMPLES = {
  subtitle: [
    { title: "harbor-morning.srt", meta: "示例 · SRT · 6 条 · 英语 → 简体中文", opts: { title: "harbor-morning.srt", cues: makeCuesFromSample() } }
  ],
  audio: [
    { title: "studio-take-03.wav", meta: "示例 · 音频 · 本地转写 · 英语 → 简体中文", opts: { title: "studio-take-03.wav", cues: audioSampleCues() } }
  ],
  web: [
    { title: SAMPLE_WEB.title, meta: "示例 · 网页正文 · 4 段 · 英语 → 简体中文", opts: { title: SAMPLE_WEB.title, url: "https://example.com/slow-mornings" } }
  ],
  voice: [
    { title: "录音 · 系统声音 · 00:01", meta: "示例 · 语音 · 1 条 · 英语 → 简体中文", opts: { title: "录音 · 系统声音 · 00:01", cues: audioSampleCues().slice(0, 1) } }
  ],
  screen: [
    { title: "屏幕选区 · 站台告示", meta: "示例 · 屏幕文字 · 5 行", opts: { title: "屏幕选区 · 站台告示", variant: "text" } },
    { title: "漫画页 · 第 12 页", meta: "示例 · 漫画 · 4 个气泡", opts: { title: "漫画页 · 第 12 页", variant: "comic" } },
    { title: "PDF · 说明书 4 页", meta: "示例 · PDF · 中英对照", opts: { title: "PDF · 说明书 4 页", variant: "pdf" } }
  ],
  video: [
    { title: SAMPLE_VIDEO.link.title, meta: "示例 · 链接视频 · 人工字幕", opts: { title: SAMPLE_VIDEO.link.title, video: SAMPLE_VIDEO.link, path: "link" } },
    { title: SAMPLE_VIDEO.local.title, meta: "示例 · 本地视频 · 画面字幕", opts: { title: SAMPLE_VIDEO.local.title, video: SAMPLE_VIDEO.local, path: "local" } }
  ]
};

function openModeHistory(mode) {
  const feature = FEATURE_MAP[mode];
  if (!feature) return;
  state.currentMode = mode;
  $("#mode-history-title").textContent = feature.title;
  $("#mode-history-sub").textContent = feature.summary;
  $("#mode-history-new").textContent = `新建 ${feature.title}`;
  renderModeHistory(mode);
  showView("view-mode-history");
}

function renderModeHistory(mode) {
  const list = $("#mode-history-list");
  if (!list) return;
  list.innerHTML = "";
  const real = history.filter((entry) => (entry.kind || "subtitle") === mode);
  const samples = MODE_SAMPLES[mode] || [];

  if (!real.length && !samples.length) {
    list.append(el("p", { class: "task-empty", text: "这个来源还没有历史。新建一次任务后会显示在这里。" }));
    return;
  }

  for (const entry of real) {
    list.append(el("button", {
      type: "button",
      class: "mode-history-row",
      onclick: () => openHistoryEntry(entry)
    }, [
      el("span", { class: "mode-history-icon", "aria-hidden": "true", text: MODE_ICON[mode] || "·" }),
      el("span", { class: "mode-history-copy" }, [
        el("span", { class: "mode-history-title-line" }, [el("strong", { text: entry.title })]),
        el("span", { class: "mode-history-meta", text: `${entry.lang || "英语 → 简体中文"} · 本机记录` })
      ]),
      el("span", { class: "mode-history-state", text: entry.state || "完整" })
    ]));
  }

  if (!real.length) {
    for (const sample of samples) {
      list.append(el("button", {
        type: "button",
        class: "mode-history-row",
        onclick: () => startJob(mode, { ...sample.opts, sample: true })
      }, [
        el("span", { class: "mode-history-icon", "aria-hidden": "true", text: MODE_ICON[mode] || "·" }),
        el("span", { class: "mode-history-copy" }, [
          el("span", { class: "mode-history-title-line" }, [
            el("strong", { text: sample.title }),
            el("span", { class: "sample-badge", text: "示例" })
          ]),
          el("span", { class: "mode-history-meta", text: sample.meta })
        ]),
        el("span", { class: "mode-history-state", text: "运行示例" })
      ]));
    }
  }
}

/* -------------------------------------------------------------- tasks ---- */

function currentTask(job) {
  return job ? state.tasks.find((task) => task.id === job.id) : null;
}

function addTask(job) {
  state.tasks.unshift({
    id: job.id,
    mode: job.mode,
    title: job.title,
    status: "running",
    created_at: job.createdAt,
    sample: Boolean(job.opts.sample),
    entry: null
  });
  if (state.tasks.length > 6) state.tasks.length = 6;
  renderTaskDock();
}

function setTaskStatus(job, status) {
  const task = currentTask(job);
  if (!task) return;
  task.status = status;
  renderTaskDock();
}

function setTaskEntry(job, entry) {
  const task = currentTask(job);
  if (!task) return;
  task.entry = entry;
  renderTaskDock();
}

function renderTaskDock() {
  const list = $("#task-list");
  if (!list) return;
  list.innerHTML = "";
  const count = $("#task-count");
  if (!state.tasks.length) {
    count.textContent = "暂无任务";
    list.append(el("p", { class: "task-empty", text: "还没有任务。开始一次翻译后，进度会显示在这里。" }));
    return;
  }
  count.textContent = `${state.tasks.length} 条`;
  for (const task of state.tasks) {
    const labels = {
      running: "任务正在处理中",
      waiting: "等待模型",
      completed: "已完成",
      error: "未完成",
      cancelled: "已取消"
    };
    const cls = task.status === "completed" ? "is-done" : task.status === "running" ? "is-running" : task.status === "error" ? "is-error" : "";
    const row = el("button", {
      type: "button",
      class: "task-row",
      onclick: () => {
        if (task.entry) {
          openTaskResult(task);
          return;
        }
        if (state.job && state.job.id === task.id) {
          state.job.backgrounded = false;
          showView("view-progress");
          renderProgress();
        }
      }
    }, [
      el("span", { class: "task-icon", "aria-hidden": "true", text: MODE_ICON[task.mode] || "·" }),
      el("span", { class: "task-copy" }, [
        el("span", { class: "task-title", text: task.title }),
        el("span", { class: "task-meta", text: `${task.sample ? "示例 · " : ""}${FEATURE_MAP[task.mode]?.title || "任务"}` })
      ]),
      el("span", { class: `task-state ${cls}`, text: labels[task.status] || "任务正在处理中" })
    ]);
    list.append(row);
  }
}

/* ---------------------------------------------------------- overlays ----- */

const overlayStack = [];

function openOverlay(id) {
  const node = document.getElementById(id);
  if (!node) return;
  node.hidden = false;
  if (!overlayStack.includes(id)) overlayStack.push(id);
}

function closeOverlay(id) {
  const node = document.getElementById(id);
  if (node) node.hidden = true;
  const idx = overlayStack.indexOf(id);
  if (idx >= 0) overlayStack.splice(idx, 1);
  if (id === "bar-overlay") stopBarClock();
  if (id === "mode-overlay" && state.recording) {
    clearInterval(state.recording.timer);
    state.recording = null;
  }
  if (id === "settings-overlay" && state.job) renderProgress();
}

function closeTopOverlay() {
  const id = overlayStack[overlayStack.length - 1];
  if (id) { closeOverlay(id); return true; }
  return false;
}

for (const node of $$("[data-close]")) {
  node.addEventListener("click", () => closeOverlay(node.dataset.close));
}
for (const overlay of $$(".overlay")) {
  overlay.addEventListener("mousedown", (event) => {
    if (event.target === overlay) closeOverlay(overlay.id);
  });
}

/* ----------------------------------------------------------- mode panel -- */

function modeActions(mode, body) {
  const actions = [];

  if (mode === "subtitle") {
    actions.push(["使用示例 SRT（6 条）", "直接载入内置样本，解析真实时间码。", () => startJob("subtitle", { title: "harbor-morning.srt", cues: makeCuesFromSample() })]);
    actions.push(["选择本地 SRT…", "实际读取并解析你选择的 UTF-8 SRT。", (card) => addFilePicker(card, ".srt,text/plain", async (file) => {
      try {
        const text = await file.text();
        const cues = parseSRT(text).map((cue) => ({ ...cue, versions: [], stale: false }));
        startJob("subtitle", { title: file.name, cues, untranslated: true });
      } catch (error) {
        showModeError(card, `字幕无法解析：${error.message} 请修复后重新选择 UTF-8 SRT。`);
      }
    })]);
  }

  if (mode === "audio") {
    actions.push(["使用示例音频（约 24 秒）", "模拟本地转写，得到 5 条分句。", () => startJob("audio", { title: "studio-take-03.wav", cues: makeAudioCues() })]);
    actions.push(["选择本地音频…", "检查扩展名并模拟解码；不会真正播放或上传。", (card) => addFilePicker(card, "audio/*,.wav,.mp3,.m4a,.flac", (file) => {
      const ok = /\.(wav|mp3|m4a|flac)$/i.test(file.name);
      if (!ok) { showModeError(card, "无法读取音轨：首版只接受 WAV、MP3、M4A、FLAC。请重新选择文件。"); return; }
      startJob("audio", { title: file.name, cues: SAMPLE_AUDIO.map((c, i) => ({ ...c, id: i + 1, sourceKind: "本地转写", stale: false, versions: [{ target: c.target, label: "初译（模拟）", at: nowISO() }] })) });
    })]);
  }

  if (mode === "web") {
    actions.push(["使用示例文章", "载入一篇内置英文文章与 4 段译文。", () => startJob("web", { title: SAMPLE_WEB.title, url: "https://example.com/slow-mornings" })]);
    actions.push(["粘贴其它链接", "在首页输入框提交；这里只接受单个公开网页。", () => { closeOverlay("mode-overlay"); $("#link-input").focus(); }]);
  }

  if (mode === "voice") {
    actions.push(["录制系统声音（演示）", "显示计时与停止；停止后进入队列。", (card) => startRecording(card, "系统声音")]);
    actions.push(["录制麦克风（演示）", "独立声源与授权；不会自动切换。", (card) => startRecording(card, "麦克风")]);
  }

  if (mode === "screen") {
    actions.push(["示例：截图文字", "5 行文字，其中 1 行低置信。", () => startJob("screen", { title: "屏幕选区 · 站台告示", variant: "text" })]);
    actions.push(["示例：图片文章", "正文图片 OCR 与回填；保留原图对照。", () => startJob("screen", { title: "article-photo.png", variant: "image" })]);
    actions.push(["示例：漫画页", "按气泡顺序翻译，一次一页。", () => startJob("screen", { title: "comic-page-04.png", variant: "comic" })]);
    actions.push(["示例：PDF（3 页）", "保持页序与页尺寸，标出溢出块。", () => startJob("screen", { title: "field-notes.pdf", variant: "pdf" })]);
    actions.push(["选择本地图片或 PDF…", "模拟 OCR；演示不读取像素内容。", (card) => addFilePicker(card, "image/png,image/jpeg,image/webp,application/pdf", (file) => {
      const variant = /\.pdf$/i.test(file.name) ? "pdf" : "image";
      startJob("screen", { title: file.name, variant });
    })]);
  }

  if (mode === "video") {
    actions.push(["示例：链接视频（人工字幕）", "只显示来源摘要，不下载视频画面。", () => startJob("video", { title: SAMPLE_VIDEO.link.title, video: SAMPLE_VIDEO.link, path: "link" })]);
    actions.push(["示例：本地视频（画面字幕）", "框选一次区域，整集复用；时间为画面 PTS。", () => startJob("video", { title: SAMPLE_VIDEO.local.title, video: SAMPLE_VIDEO.local, path: "local" })]);
    actions.push(["粘贴视频链接", "只处理单条已结束视频；输入后显示来源摘要。", (card) => addVideoLinkPrompt(card)]);
    actions.push(["选择本地视频…", "只接受 MP4/MKV/WebM/MOV；演示不解码。", (card) => addFilePicker(card, "video/mp4,video/x-matroska,video/webm,quicktime", (file) => {
      if (!/\.(mp4|mkv|webm|mov)$/i.test(file.name)) { showModeError(card, "不支持的容器：请选择 MP4、MKV、WebM 或 MOV。请重新选择文件。"); return; }
      startJob("video", { title: file.name, video: { ...SAMPLE_VIDEO.local, title: file.name, info: `本地文件摘要：${file.name} · 演示未解码` }, path: "local" });
    })]);
  }

  return actions;
}

function addFilePicker(card, accept, handler) {
  const input = el("input", { type: "file", accept, "aria-label": "选择文件" });
  input.addEventListener("change", () => {
    card.querySelector(".mode-error")?.remove();
    const file = input.files && input.files[0];
    if (file) handler(file);
    input.value = "";
  });
  card.append(el("div", { class: "file-pick" }, [input]));
}

function showModeError(card, message) {
  card.querySelector(".mode-error")?.remove();
  const fileInput = card.querySelector('input[type="file"]');
  const retry = el("button", { type: "button", class: "ghost-btn", text: "重新选择文件" });
  retry.addEventListener("click", () => fileInput?.click());
  card.append(el("div", { class: "notice mode-error", role: "alert" }, [
    el("p", { text: message }),
    fileInput ? retry : null
  ]));
}

function addVideoLinkPrompt(card) {
  const input = el("input", { type: "url", placeholder: "https://example.com/watch/…", "aria-label": "单条视频链接" });
  const submit = el("button", { type: "button", class: "primary-btn", text: "解析链接（演示）" });
  submit.addEventListener("click", () => {
    const raw = input.value.trim();
    let url;
    try { url = new URL(raw); } catch { toast("链接格式不正确。"); return; }
    if (!/^https?:$/.test(url.protocol)) { toast("只接受 HTTP/HTTPS 链接。"); return; }
    if (/(playlist|channel|@|live)/i.test(url.pathname)) { toast("不接受频道、播放列表或直播；每次只处理单条已结束视频。"); return; }
    startJob("video", {
      title: url.hostname + " · 单条视频",
      video: {
        ...SAMPLE_VIDEO.link,
        title: url.hostname + " · 单条视频",
        info: `链接来源摘要：${url.hostname} · 单条 · 演示未联网，未下载视频画面`
      },
      path: "link"
    });
  });
  card.after(el("div", { class: "file-pick" }, [input, submit]));
}

function openMode(mode) {
  const feature = FEATURE_MAP[mode];
  if (!feature) return;
  $("#mode-title").textContent = `${feature.title} · 模式面板`;
  $("#mode-summary").textContent = feature.summary;
  const body = $("#mode-body");
  body.innerHTML = "";
  const steps = el("div", { class: "mode-steps" }, feature.steps.map((step) => el("span", { class: "chip", text: step.title })));
  const grid = el("div", { class: "mode-actions" });
  const actions = modeActions(mode, body);
  for (const [title, note, run] of actions) {
    const card = el("div", {
      class: "mode-action", role: "button", tabindex: "0"
    }, [
      el("strong", { text: title }), el("span", { text: note })
    ]);
    const activate = () => run(card);
    card.addEventListener("click", (event) => {
      if (event.target.closest("input, button, label, a, .mode-error")) return;
      activate();
    });
    card.addEventListener("keydown", (event) => {
      if (event.target !== card) return;
      if (event.key === "Enter" || event.key === " ") { event.preventDefault(); activate(); }
    });
    grid.append(card);
  }
  const missingToggle = el("label", { class: "file-pick" }, [
    el("input", { type: "checkbox", id: "demo-missing-model" }),
    el("span", { text: "演示：缺本地模型（查看安装与等待流程；默认模型已就绪）" })
  ]);
  const failToggle = el("label", { class: "file-pick" }, [
    el("input", { type: "checkbox", id: "simulate-failure" }),
    el("span", { text: "演示：翻译阶段模拟一次失败（用于查看重试）" })
  ]);
  const limits = el("div", { class: "mode-limits" }, [
    el("h4", { text: "边界" }),
    el("ul", {}, feature.limits.map((l) => el("li", { text: l })))
  ]);
  const videoNotice = mode === "video" ? el("p", { class: "notice", text:
    "仅处理你本人有权访问并允许下载或转换的单条内容。登录态只在本机用于本次解析，不代表网站授权下载。译界不绕过 DRM、付费墙或地域限制，不导出、不上传会话凭据，不处理合集或频道。个人使用也必须遵守来源网站条款及适用法律。本演示不读取浏览器会话、不访问网络。" }) : null;
  body.append(...[steps, videoNotice, grid, missingToggle, failToggle, limits].filter(Boolean));
  $("#mode-foot").innerHTML = "";
  $("#mode-foot").append(
    el("button", { type: "button", class: "ghost-btn", text: "关闭", onclick: () => closeOverlay("mode-overlay") }),
    el("button", { type: "button", class: "primary-btn", text: "查看功能说明", onclick: () => { window.location.href = "explain.html"; } })
  );
  openOverlay("mode-overlay");
}

function startRecording(card, sourceLabel) {
  if (state.recording) return;
  const box = el("div", { class: "notice" });
  const timer = el("strong", { text: "00:00" });
  const stop = el("button", { type: "button", class: "primary-btn", text: "停止录制" });
  const note = el("p", { class: "insp-hint", text: "演示：不采集真实声音，仅模拟计时与停止后的排队；录制中不会生成实时字幕。" });
  box.append(el("p", {}, [`声源：${sourceLabel} · `, timer, " · 录制指示"]), stop, note);
  card.after(box);
  let seconds = 0;
  state.recording = {
    source: sourceLabel,
    timer: setInterval(() => {
      seconds += 1;
      timer.textContent = fmtClock(seconds);
    }, 1000),
    seconds: () => seconds
  };
  stop.addEventListener("click", () => {
    clearInterval(state.recording.timer);
    const duration = Math.max(1, state.recording.seconds());
    state.recording = null;
    box.remove();
    closeOverlay("mode-overlay");
    const cues = SAMPLE_AUDIO.map((c, i) => ({
      ...c,
      id: i + 1,
      end: Math.min(c.end, duration * 1000),
      sourceKind: "本地转写",
      stale: false,
      versions: [{ target: c.target, label: "初译（模拟）", at: nowISO() }]
    })).filter((c) => c.start < duration * 1000);
    startJob("voice", { title: `录音 · ${sourceLabel} · ${fmtClock(duration)}`, cues });
  });
}

/* ------------------------------------------------------------- progress -- */

const STEP_TITLES = ["准备来源", "识别与整理", "翻译", "检查与完成"];
const STEP_INFO = {
  subtitle: ["解析 SRT 与时间码", "断句与阅读顺序", "按上下文翻译", "字幕 QA 与导出"],
  audio: ["解码音轨", "本地 ASR 转写", "翻译分句", "QA 与字幕导出"],
  web: ["抓取当前页", "提取正文与图片", "翻译正文", "阅读模式与导出"],
  voice: ["确认声源", "排队转写", "翻译录音", "QA 与保存策略"],
  screen: ["读取选区或文件", "OCR 与阅读顺序", "翻译文字块", "回填与导出"],
  video: ["确认单条来源", "探测字幕来源", "翻译或合并", "字幕文档与挂载"]
};

function needsModels(mode) {
  if (mode === "audio" || mode === "voice") return ["llm", "asr"];
  return ["llm"];
}

function jobMissingModels(job) {
  if (!job) return [];
  const all = needsModels(job.mode);
  if (job.forceMissing) return all;
  return all.filter((id) => !modelReady(id));
}

function showView(id) {
  for (const view of $$(".view")) view.hidden = view.id !== id;
}

function startJob(mode, opts = {}) {
  if (state.job) {
    toast("已有任务在运行。先在任务进度里查看或取消它。");
    showView("view-launcher");
    return;
  }
  if (state.jobTimer) { clearTimeout(state.jobTimer); state.jobTimer = null; }
  closeOverlay("mode-overlay");
  closeOverlay("bar-overlay");
  const title = opts.title || FEATURE_MAP[mode]?.title || "任务";
  state.job = {
    id: uid(),
    mode,
    title,
    opts,
    step: 0,
    status: "running",
    cancelled: false,
    failAt: $("#simulate-failure")?.checked ? 2 : -1,
    forceMissing: $("#demo-missing-model")?.checked ? true : false,
    note: "正在准备来源",
    backgrounded: false,
    createdAt: nowISO()
  };
  state.doc = null;
  state.selectedCue = -1;
  state.inspectorOpen = false;
  addTask(state.job);
  showView("view-progress");
  renderProgress();
  if (jobMissingModels(state.job).length) {
    state.job.status = "waiting-model";
    setTaskStatus(state.job, "waiting");
    renderProgress();
    return;
  }
  scheduleStep(0);
}

function scheduleStep(step) {
  const job = state.job;
  if (!job || job.cancelled) return;
  setTaskStatus(job, "running");
  job.step = step;
  job.note = STEP_INFO[job.mode]?.[step] || STEP_TITLES[step];
  renderProgress();
  state.jobTimer = setTimeout(() => advanceJob(), 900);
}

function advanceJob() {
  const job = state.job;
  if (!job || job.cancelled) return;
  if (job.failAt === job.step) {
    job.status = "error";
    job.note = "本地处理未完成，没有发送到云端。（演示：翻译阶段中断）";
    setTaskStatus(job, "error");
    renderProgress();
    return;
  }
  if (job.step >= 3) {
    completeJob();
    return;
  }
  scheduleStep(job.step + 1);
}

function cancelJob() {
  const job = state.job;
  if (!job) return;
  job.cancelled = true;
  if (state.jobTimer) { clearTimeout(state.jobTimer); state.jobTimer = null; }
  job.status = "cancelling";
  job.note = "正在停止并清理，清理结束后才显示“已取消”。";
  renderProgress();
  state.jobTimer = setTimeout(() => {
    job.status = "cancelled";
    job.note = "已取消。尚未生成结果文档；已提交结果（若有）仍可查看。";
    setTaskStatus(job, "cancelled");
    renderProgress();
  }, 650);
}

function retryJob() {
  const job = state.job;
  if (!job) return;
  job.status = "running";
  job.cancelled = false;
  job.failAt = -1;
  job.step = 0;
  job.note = "重试：从准备来源重新开始（演示不复用中间产物）。";
  renderProgress();
  scheduleStep(0);
}

function completeJob() {
  const job = state.job;
  if (!job) return;
  const doc = buildDocument(job);
  const task = currentTask(job);
  let entry = null;
  if (settings.historyEnabled && !job.opts.sample) {
    entry = addHistoryEntry(doc);
  } else if (!job.opts.sample) {
    toast("历史已关闭：结果仍可查看，未写入历史。");
  }
  if (!entry) {
    entry = {
      id: doc.id,
      kind: doc.kind,
      title: doc.title,
      lang: doc.lang,
      state: doc.status,
      saved_at: doc.createdAt,
      snapshot: structuredClone(doc)
    };
  }
  state.doc = doc;
  state.job = null;
  if (state.jobTimer) { clearTimeout(state.jobTimer); state.jobTimer = null; }
  if (task) {
    task.entry = entry;
    task.status = "completed";
  }
  renderTaskDock();
  if (job.backgrounded) {
    showView("view-launcher");
    toast("任务已完成。结果在任务进度里。");
    return;
  }
  renderDocument();
  showView("view-document");
}

function renderProgress() {
  const job = state.job;
  if (!job) return;
  const feature = FEATURE_MAP[job.mode];
  $("#progress-icon").textContent = MODE_ICON[job.mode] || "▤";
  $("#progress-title").textContent = `正在处理 ${job.title}`;
  $("#progress-note").textContent = job.note || (job.status === "waiting-model" ? "需要本地模型。下载或导入后继续。" : "");
  const steps = $("#progress-steps");
  steps.innerHTML = "";
  const waiting = job.status === "waiting-model" || job.status === "downloading-model";
  for (let i = 0; i < 4; i++) {
    let cls = "idle";
    if (waiting) cls = "idle";
    else if (job.status === "error" && i === job.step) cls = "now";
    else if (i < job.step) cls = "done";
    else if (i === job.step && !["cancelled", "cancelling"].includes(job.status)) cls = "now";
    steps.append(el("li", { class: `step ${cls}` }, [
      el("span", { class: "dot", text: cls === "done" ? "✓" : "" }),
      el("span", {}, [
        el("strong", { text: STEP_TITLES[i] }),
        el("span", { class: "step-skip", text: ` · ${STEP_INFO[job.mode]?.[i] || ""}` })
      ])
    ]));
  }

  const actions = $("#progress-actions");
  actions.innerHTML = "";
  const add = (label, cls, run) => actions.append(el("button", { type: "button", class: cls, text: label, onclick: run }));

  if (job.status === "waiting-model") {
    const missing = jobMissingModels(job);
    if (!missing.length) {
      add("继续", "primary-btn", () => {
        job.status = "running";
        job.note = "模型已就绪，继续任务。";
        setTaskStatus(job, "running");
        renderProgress();
        scheduleStep(0);
      });
      add("取消", "ghost-btn", cancelJob);
      return;
    }
    $("#progress-note").textContent = `需要本地模型。下载或导入后继续。`;
    add("打开模型设置", "primary-btn", () => openSettings("general", "models-section"));
    add("下载模型（演示）", "ghost-btn", () => {
      if (!jobMissingModels(job).length) {
        job.status = "running";
        job.note = "模型已就绪，继续任务。";
        setTaskStatus(job, "running");
        renderProgress();
        scheduleStep(0);
        return;
      }
      simulateQuickDownload(job);
    });
    add("导入模型（演示）", "ghost-btn", () => importModelForJob(job));
    add("取消", "ghost-btn", cancelJob);
    return;
  }

  if (job.status === "error") {
    add("重试", "primary-btn", retryJob);
    add("打开模型设置", "ghost-btn", () => openSettings("general", "models-section"));
    add("取消", "ghost-btn", cancelJob);
    return;
  }

  if (job.status === "cancelling") {
    add("正在停止并清理…", "ghost-btn", () => {});
    return;
  }

  if (job.status === "cancelled") {
    add("返回启动器", "primary-btn", resetToLauncher);
    return;
  }

  add("后台运行", "ghost-btn", () => {
    job.backgrounded = true;
    showView("view-launcher");
    renderTaskDock();
    toast("任务在后台继续，进度显示在底部。");
  });
  add("取消", "ghost-btn", cancelJob);
}

function simulateQuickDownload(job) {
  const ids = jobMissingModels(job);
  if (!ids.length) return;
  const id = ids[0];
  const model = models[id];
  model.status = "downloading";
  model.progress = 0;
  persistSettings();
  job.status = "downloading-model";
  job.note = `正在下载本地模型（演示，不访问网络）`;
  renderProgress();
  $("#progress-actions").innerHTML = "";
  const progress = el("div", { class: "progress-line" }, [el("span")]);
  $("#progress-actions").append(progress, el("button", { type: "button", class: "ghost-btn", text: "取消", onclick: cancelJob }));
  let percent = 0;
  const timer = setInterval(() => {
    percent = Math.min(100, percent + 20);
    model.progress = percent;
    progress.firstChild.style.width = percent + "%";
    if (percent >= 100) {
      clearInterval(timer);
      model.status = "verifying";
      job.note = `校验中：本地模型（演示）`;
      renderProgress();
      setTimeout(() => {
        model.status = "ready";
        model.progress = 100;
        persistSettings();
        if (state.job !== job || job.cancelled) return;
        job.forceMissing = false;
        if (jobMissingModels(job).length) {
          simulateQuickDownload(job);
          return;
        }
        job.status = "running";
        job.note = "模型已就绪，继续任务。";
        setTaskStatus(job, "running");
        renderProgress();
        scheduleStep(0);
      }, 900);
    }
  }, 260);
}

function importModelForJob(job) {
  const ids = jobMissingModels(job);
  if (!ids.length) return;
  const input = el("input", { type: "file", accept: ".gguf" });
  input.addEventListener("change", () => {
    const file = input.files?.[0];
    if (!file) return;
    if (!/\.gguf$/i.test(file.name)) { toast("格式不支持：离线导入只接受 GGUF。"); return; }
    const model = models[ids[0]];
    model.status = "verifying";
    persistSettings();
    job.note = "校验离线模型（演示，不读取文件内容）";
    renderProgress();
    setTimeout(() => {
      if (state.job !== job || job.cancelled) return;
      model.status = "ready";
      model.progress = 100;
      persistSettings();
      job.forceMissing = false;
      if (jobMissingModels(job).length) {
        job.status = "waiting-model";
        job.note = "还需要本地模型。下载或导入后继续。";
        renderProgress();
        return;
      }
      job.status = "running";
      job.note = "模型已就绪，继续任务。";
      setTaskStatus(job, "running");
      renderProgress();
      scheduleStep(0);
    }, 900);
  });
  input.click();
}

function resetToLauncher() {
  state.job = null;
  state.doc = null;
  showView("view-launcher");
  renderTaskDock();
  $("#link-input").focus();
}

/* ------------------------------------------------------------ document --- */

function addHistoryEntry(doc) {
  const entry = {
    id: doc.id,
    kind: doc.kind,
    title: doc.title,
    lang: doc.lang,
    state: doc.status,
    saved_at: doc.createdAt,
    snapshot: structuredClone(doc)
  };
  history.unshift(entry);
  if (history.length > 40) history.length = 40;
  saveJSON(LS.history, history);
  renderTaskDock();
  if (!$("#view-mode-history").hidden) renderModeHistory(state.currentMode);
  return entry;
}

function buildDocument(job) {
  const base = {
    id: job.id,
    kind: job.mode,
    title: job.title,
    lang: "英语 → 简体中文",
    quality: settings.quality === "fast" ? "快速" : settings.quality === "refine" ? "精翻" : "标准",
    createdAt: nowISO(),
    readOnly: false,
    demo: true
  };
  if (job.mode === "web") {
    return { ...base, title: SAMPLE_WEB.title, blocks: SAMPLE_WEB.blocks.map((b) => ({ ...b })), figure: { ...SAMPLE_WEB.figure }, sourceKind: "网页正文", status: "完整 · 1 张图片未处理" };
  }
  if (job.mode === "screen") {
    const variant = job.opts.variant || "text";
    const ocr = screenVariantData(variant);
    let status = "完整";
    if (variant === "pdf") {
      const overflowPages = ocr.pages.filter((p) => p.paras.some((x) => x.overflow)).map((p) => p.page);
      const overflowCount = ocr.pages.reduce((n, p) => n + p.paras.filter((x) => x.overflow).length, 0);
      status = overflowPages.length ? `完整 · 第 ${overflowPages.join("、")} 页 · ${overflowCount} 处排版溢出` : "完整";
    } else if (ocr.lines?.some((l) => l.confidence < 0.7)) {
      status = "完整 · 1 行低置信";
    }
    return { ...base, variant, sourceKind: "屏幕 OCR", ocr, status };
  }
  if (job.mode === "video") {
    const video = job.opts.video || SAMPLE_VIDEO.link;
    return {
      ...base,
      title: job.title,
      cues: video.cues.map((c, i) => ({ ...c, id: i + 1, stale: false, versions: [{ target: c.target, label: "初译（模拟）", at: nowISO() }] })),
      sourceKind: video.sourceKind,
      videoInfo: video.info,
      pathKind: job.opts.path || "link",
      status: "完整"
    };
  }
  let cues = (job.opts.cues || []).map((c, i) => ({
    ...c,
    id: i + 1,
    target: c.target || null,
    sourceKind: c.sourceKind || "SRT",
    stale: c.stale || false,
    keywords: c.keywords || [],
    versions: c.versions || (c.target ? [{ target: c.target, label: "初译（模拟）", at: nowISO() }] : [])
  }));
  const doc = { ...base, cues, sourceKind: job.mode === "audio" ? "本地转写" : job.mode === "voice" ? "本地转写" : "SRT" };
  if (job.mode === "subtitle" && job.opts.untranslated) doc.untranslatedImport = true;
  doc.status = cueDocStatus(doc);
  return doc;
}

function screenVariantData(variant) {
  if (variant === "pdf") return { variant, pages: SAMPLE_PDF.map((p) => ({ ...p, paras: p.paras.map((x) => ({ ...x })) })) };
  if (variant === "comic") return { variant, lines: SAMPLE_COMIC.map((x) => ({ ...x })), page: "第 4 页" };
  if (variant === "image") return { variant, lines: SAMPLE_SCREEN_TEXT.map((x) => ({ ...x })), imageLabel: "article-photo.png · 原图对照（演示占位）" };
  return { variant: "text", lines: SAMPLE_SCREEN_TEXT.map((x) => ({ ...x })) };
}

function renderDocument() {
  const doc = state.doc;
  if (!doc) return;
  $("#doc-title").textContent = doc.title;
  $("#doc-lang").textContent = `${doc.lang} · ${doc.quality}`;
  $("#doc-status-left").textContent = doc.readOnly ? "历史快照 · 只读 · 演示" : `来源：${doc.sourceKind || "演示"} · 模拟结果`;
  $("#doc-status-right").textContent = doc.status || (doc.cues ? cueDocStatus(doc) : "完整");
  $("#doc-export-btn").textContent = "导出";
  const content = $("#doc-content");
  content.innerHTML = "";
  content.dataset.kind = doc.kind;

  if (doc.kind === "web") renderWebDoc(content, doc);
  else if (doc.kind === "screen") renderScreenDoc(content, doc);
  else renderCueDoc(content, doc);

  if (doc.readOnly) content.prepend(el("p", { class: "notice", text: "历史快照：只读打开，不重新抓取，也不能续跑任务。" }));
  renderInspector();
  setInspector(state.inspectorOpen);
}

function renderCueDoc(container, doc) {
  if (doc.kind === "video") {
    const stage = el("div", { class: "video-stage" }, [
      el("div", {}, [
        el("p", { text: doc.pathKind === "link" ? "链接路径：只显示来源摘要，未下载视频画面。" : "本地路径：演示不渲染画面，仅显示字幕结果。" }),
        el("p", { class: "insp-hint", text: doc.videoInfo || "" })
      ])
    ]);
    container.append(stage, el("p", { class: "source-label" }, [
      el("span", { class: "tag", text: doc.sourceKind || "字幕" }),
      el("span", { text: doc.pathKind === "link" ? "未下载视频画面" : "本地文件摘要" })
    ]));
  }

  if (doc.kind === "voice") {
    container.append(el("p", { class: "notice", text: "录音默认在任务结束、取消或退出后删除；本演示不保存录音资产。显式“保存录音”才转为持久资产。" }));
  }

  if (doc.kind === "subtitle" && doc.untranslatedImport && doc.cues.some((c) => !c.target)) {
    renderUntranslatedNotice(container, doc);
  }

  const list = el("div", { class: "cue-list", role: "list" });
  doc.cues.forEach((cue, index) => {
    const target = el("div", {
      class: `cue-target${cue.target ? "" : " missing"}`,
      contenteditable: doc.readOnly ? null : "true",
      role: "textbox",
      "aria-label": `第 ${index + 1} 条译文`,
      "data-index": index,
      text: cue.target || "未翻译"
    });
    if (!doc.readOnly) {
      target.addEventListener("focus", () => {
        state.selectedCue = index;
        const row = target.closest(".cue");
        if (row) {
          $$(".cue", $("#doc-content")).forEach((r) => r.classList.remove("active"));
          row.classList.add("active");
        }
        renderInspector();
        if (!cue.target) {
          const range = document.createRange();
          range.selectNodeContents(target);
          const selection = window.getSelection();
          selection.removeAllRanges();
          selection.addRange(range);
        }
      });
      target.addEventListener("blur", () => commitCueEdit(index, target.textContent));
      target.addEventListener("keydown", (event) => {
        if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); target.blur(); }
      });
    }
    const meta = el("div", { class: "cue-meta" });
    if (cue.sourceKind) meta.append(el("span", { class: "tag warn", text: cue.sourceKind }), " ");
    if (cue.stale) meta.append(el("span", { class: "stale", text: "原文、术语或设置已变化，需重新翻译" }));
    if (cue.versions && cue.versions.length > 1) meta.append(el("span", { class: "insp-hint", text: ` · ${cue.versions.length} 个版本` }));
    const row = el("div", {
      class: `cue${state.selectedCue === index ? " active" : ""}`,
      role: "listitem",
      "data-cue": index,
      onclick: (event) => {
        if (event.target.closest("[contenteditable]")) return;
        state.selectedCue = index;
        $$(".cue", container).forEach((r) => r.classList.remove("active"));
        row.classList.add("active");
        renderInspector();
      }
    }, [
      el("time", { text: `${fmtMs(cue.start)} – ${fmtMs(cue.end)}` }),
      el("div", {}, [
        el("div", { class: "cue-source", text: cue.source }),
        target,
        meta
      ])
    ]);
    list.append(row);
  });
  container.append(list);
}

function renderUntranslatedNotice(container, doc) {
  const actions = [];
  if (!doc.readOnly) {
    actions.push(el("button", {
      type: "button", class: "ghost-btn", text: "加载示例 SRT（演示）",
      onclick: () => startJob("subtitle", { title: "harbor-morning.srt", cues: makeCuesFromSample() })
    }));
    actions.push(el("button", {
      type: "button", class: "ghost-btn", text: "填写第一条译文",
      onclick: () => {
        const first = $(".cue-target[contenteditable]", $("#doc-content"));
        if (first) { first.scrollIntoView({ block: "center" }); first.focus(); }
      }
    }));
  }
  const text = doc.readOnly
    ? `已解析 ${doc.cues.length} 条。历史快照只读；Web 仿真未生成译文。`
    : `已解析 ${doc.cues.length} 条。Web 仿真不运行模型，未生成译文；可直接编辑每条译文后导出，或加载示例 SRT 查看完整流程。`;
  container.append(el("div", { class: "notice untranslated-notice" }, [
    el("p", { text }),
    actions.length ? el("div", { class: "inline-actions" }, actions) : null
  ]));
}

function commitCueEdit(index, raw) {
  const doc = state.doc;
  if (!doc || doc.readOnly || !Array.isArray(doc.cues)) return;
  const cue = doc.cues[index];
  const next = String(raw || "").trim();
  if (!cue) return;
  if (!cue.target && next === "未翻译") return;
  if (!next) {
    cue.target = null;
    cue.stale = true;
  } else if (next !== cue.target) {
    cue.target = next;
    cue.stale = false;
    cue.versions = cue.versions || [];
    cue.versions.push({ target: next, label: "人工校正", at: nowISO() });
    cue.stale = false;
  }
  doc.status = cueDocStatus(doc);
  $("#doc-status-right").textContent = doc.status;
  const versionMeta = $(`[data-cue="${index}"] .cue-meta`, $("#doc-content"));
  if (versionMeta) {
    versionMeta.innerHTML = "";
    if (cue.sourceKind) versionMeta.append(el("span", { class: "tag warn", text: cue.sourceKind }), " ");
    if (cue.stale) versionMeta.append(el("span", { class: "stale", text: "原文、术语或设置已变化，需重新翻译" }));
    if (cue.versions && cue.versions.length > 1) versionMeta.append(el("span", { class: "insp-hint", text: ` · ${cue.versions.length} 个版本` }));
  }
  if (doc.untranslatedImport && doc.cues.every((c) => c.target)) {
    $(".untranslated-notice", $("#doc-content"))?.remove();
  }
  renderInspector();
}

function renderWebDoc(container, doc) {
  const header = el("div", { class: "doc-title-block" }, [
    el("h3", { text: doc.title }),
    el("p", { class: "doc-source-line" }, [
      el("span", { text: "阅读模式" }),
      el("span", { class: "tag", text: "网页正文" }),
      el("span", { text: "1 张图片未处理" })
    ])
  ]);
  const article = el("div", { class: "reader" });
  for (const block of doc.blocks) {
    article.append(el("div", { class: "block" }, [
      el("p", { class: "orig", text: block.source }),
      el("p", { text: block.target })
    ]));
  }
  const figure = el("div", { class: "article-figure" }, [
    el("div", { class: "figure-stage", text: "正文图片 · 演示占位（未下载）" }),
    el("p", { class: "figure-caption", text: doc.figure?.warning || "图片未处理，正文仍可阅读。" })
  ]);
  container.append(header, article, figure);
  if (!doc.readOnly) {
    container.append(el("p", { class: "notice", text: "原文与译文来自内置示例；图片区域没有真实 OCR 或回填。" }));
  }
}

function renderScreenDoc(container, doc) {
  const header = el("div", { class: "doc-title-block" }, [
    el("h3", { text: doc.title }),
    el("p", { class: "doc-source-line" }, [
      el("span", { class: "tag", text: "屏幕 OCR" }),
      el("span", { text: doc.ocr.variant === "pdf" ? "3 页 · 保持页序" : doc.ocr.variant === "comic" ? "漫画 · 按气泡顺序" : "文字块" })
    ])
  ]);
  container.append(header);

  if (doc.ocr.variant === "pdf") {
    const tabs = el("div", { class: "page-tabs" });
    const stage = el("div", { class: "ocr-canvas" });
    let active = 0;
    const draw = () => {
      tabs.innerHTML = "";
      doc.ocr.pages.forEach((page, i) => {
        const hasOverflow = page.paras.some((p) => p.overflow);
        tabs.append(el("button", {
          type: "button", class: `page-tab${i === active ? " active" : ""}${hasOverflow ? " has-overflow" : ""}`,
          text: `第 ${page.page} 页${hasOverflow ? " · 溢出" : ""}`,
          title: hasOverflow ? "该页有排版溢出" : undefined,
          onclick: () => { active = i; draw(); }
        }));
      });
      stage.innerHTML = "";
      const page = doc.ocr.pages[active];
      const pdf = el("div", { class: "pdf-page" });
      for (const para of page.paras) {
        pdf.append(el("div", { class: "pdf-para" }, [
          el("div", { class: "orig", text: para.source }),
          el("div", { text: para.target }),
          para.overflow ? el("div", { class: "overflow-mark", text: "排版溢出：该块保留原文与文本对照，未裁字。" }) : null
        ]));
      }
      stage.append(pdf);
    };
    draw();
    container.append(tabs, stage, el("p", { class: "notice", text: "PDF 演示：保持页数、页尺寸与顺序；溢出块被标出，不静默通过。" }));
    return;
  }

  const lines = doc.ocr.lines || [];
  const left = el("div", { class: "ocr-column" }, [
    el("h4", { text: doc.ocr.variant === "comic" ? "原图对照（演示占位）" : "原文与识别" }),
    el("div", { class: "ocr-canvas" }, [
      el("div", { class: "ocr-page" }, lines.map((line) => el("div", { class: `ocr-line${line.confidence < 0.7 ? " low" : ""}` }, [
        el("span", { class: "ol-src", text: line.source }),
        el("span", { class: "conf", text: line.confidence.toFixed(2) })
      ])))
    ])
  ]);
  const right = el("div", { class: "ocr-column" }, [
    el("h4", { text: doc.ocr.variant === "comic" ? "气泡回填译文" : "译文与回填" }),
    el("div", { class: "ocr-canvas" }, [
      el("div", { class: "ocr-page" }, lines.map((line) => el("div", { class: `ocr-line${line.confidence < 0.7 ? " low" : ""}` }, [
        el("span", { class: "ol-dst", text: line.target }),
        line.confidence < 0.7 ? el("span", { class: "conf", text: "低置信" }) : null
      ])))
    ])
  ]);
  container.append(el("div", { class: "ocr-layout" }, [left, right]));
  if (doc.ocr.variant === "comic") {
    container.append(el("p", { class: "notice", text: "漫画回填演示：保留原图与文本对照；不保证艺术字或拟声字完全消除。" }));
  } else if (doc.ocr.variant === "image") {
    container.append(el("p", { class: "notice", text: "图片回填演示：原图占位与译文对照并排；低置信行提示检查原文。" }));
  } else {
    container.append(el("p", { class: "notice", text: "截图文字演示：低置信行已标出，可校正原文后重翻译。" }));
  }
}
/* ------------------------------------------------------------ inspector -- */

function setInspector(open) {
  state.inspectorOpen = open;
  const aside = $("#inspector");
  aside.classList.toggle("open", open);
  aside.setAttribute("aria-hidden", open ? "false" : "true");
  $("#doc-inspector-btn").setAttribute("aria-expanded", open ? "true" : "false");
  if (open) {
    const body = $("#inspector-body");
    if (body) body.scrollTop = 0;
  }
}

function renderInspector() {
  const doc = state.doc;
  const body = $("#inspector-body");
  body.innerHTML = "";
  if (!doc) return;
  const section = (title) => {
    const wrap = el("section", { class: "insp-section" }, [el("h4", { text: title })]);
    body.append(wrap);
    return wrap;
  };

  const lang = section("目标语言");
  const langs = [["zh-Hans", "简体中文"], ["ja", "日本語"], ["en", "English"]];
  const langRow = el("div", { class: "chip-row" });
  for (const [id, label] of langs) {
    langRow.append(el("button", {
      type: "button",
      class: `chip${(doc.targetLang || settings.target) === id ? " active" : ""}`,
      text: label,
      onclick: () => {
        if (doc.readOnly) { toast("历史快照只读，不能改本次任务选项。"); return; }
        doc.targetLang = id;
        doc.cues?.forEach((cue) => { cue.stale = true; });
        if (Array.isArray(doc.cues)) doc.status = cueDocStatus(doc);
        toast("目标语言已改，需显式重翻译后才更新译文。");
        renderDocument();
      }
    }));
  }
  lang.append(langRow, el("p", { class: "insp-hint", text: doc.targetLang && doc.targetLang !== "zh-Hans" ? "本次任务选项：目标语言已偏离默认，只影响导出与新译文。" : "改目标语言不会自动覆盖旧译文。" }));

  const task = section("本次任务");
  const qualityRow = el("div", { class: "chip-row" });
  for (const [id, label] of [["fast", "快速"], ["standard", "标准"], ["refine", "精翻"]]) {
    qualityRow.append(el("button", {
      type: "button",
      class: `chip${(doc.qualityId || settings.quality) === id ? " active" : ""}`,
      text: label,
      onclick: () => {
        if (doc.readOnly) return;
        doc.qualityId = id;
        doc.quality = label;
        toast("质量档只影响新任务；重翻译仍保留旧版本。");
        renderInspector();
      }
    }));
  }
  task.append(qualityRow);
  task.append(switchRow("双语输出", doc.bilingual ?? settings.bilingual, (checked) => {
    if (doc.readOnly) { toast("历史快照只读。"); return; }
    doc.bilingual = checked;
    toast(checked ? "导出字幕将带原文与译文两行。" : "导出字幕只保留译文。");
  }));

  if (doc.kind === "video") {
    task.append(switchRow("润色（默认关闭）", doc.polish === true, (checked) => {
      if (doc.readOnly) return;
      doc.polish = checked;
      toast(checked ? "润色只改单条译文文本，不改条数、行数、时间码或来源标签。" : "润色已关闭。");
    }));
    if (doc.polish) {
      task.append(el("button", {
        type: "button", class: "ghost-btn", text: "润色当前句（演示）",
        onclick: () => polishSelectedCue()
      }));
      task.append(el("p", { class: "insp-hint", text: "失败只影响该条，保留原译；与双路合并、跨句重写是不同动作。" }));
    }
  }

  if (doc.kind === "screen") {
    task.append(el("p", { class: "insp-hint", text: "导出格式：文字用 JSON；图片与漫画用 PNG；PDF 文件导出属于桌面能力。" }));
  }

  if (Array.isArray(doc.cues)) {
    const versions = section("译文版本");
    const cue = state.selectedCue >= 0 ? doc.cues[state.selectedCue] : null;
    if (!cue) {
      versions.append(el("p", { class: "insp-hint", text: "点击一条字幕查看并恢复旧版本。" }));
    } else {
      versions.append(el("p", { class: "insp-hint", text: `第 ${state.selectedCue + 1} 条 · 当前：${cue.target ? cue.target.slice(0, 24) : "未翻译"}` }));
      const list = el("div", { class: "export-stack" });
      (cue.versions || []).slice().reverse().forEach((version) => {
        list.append(el("button", {
          type: "button", class: "ghost-btn",
          text: `${version.label} · ${fmtMs(new Date(version.at).getTime() || 0)}`,
          onclick: () => {
            if (doc.readOnly) { toast("历史快照只读。"); return; }
            cue.target = version.target;
            cue.stale = false;
            cue.versions.push({ target: version.target, label: "恢复旧版本", at: nowISO() });
            renderDocument();
            toast("已恢复该版本（演示）。");
          }
        }));
      });
      versions.append(list);
      if (!doc.readOnly && !doc.untranslatedImport) {
        versions.append(el("button", {
          type: "button", class: "ghost-btn", text: "重新翻译当前句（DEMO）",
          onclick: () => retranslateCue(state.selectedCue)
        }));
      }
    }
  }

  const exportSection = section("导出");
  exportSection.id = "inspector-export";
  if (Array.isArray(doc.cues)) {
    for (const [format, label] of [["srt", "导出 SRT"], ["vtt", "导出 VTT"], ["ass", "导出 ASS"], ["json", "导出 JSON"]]) {
      exportSection.append(el("button", {
        type: "button", class: "ghost-btn", text: label,
        onclick: () => exportCueDoc(format)
      }));
    }
    if (doc.kind === "video") {
      exportSection.append(el("p", { class: "insp-hint", text: doc.pathKind === "link" ? "链接路径未下载视频画面。" : "本地路径使用文件摘要。" }));
    }
    exportSection.append(el("button", {
      type: "button", class: "ghost-btn", text: "挂载到字幕条",
      onclick: () => openBarWithCues(doc.cues)
    }));
  } else if (doc.kind === "web") {
    exportSection.append(el("button", { type: "button", class: "ghost-btn", text: "导出 JSON", onclick: () => exportStructured() }));
  } else if (doc.kind === "screen") {
    exportSection.append(el("button", { type: "button", class: "ghost-btn", text: "导出 JSON", onclick: () => exportStructured() }));
    if (doc.ocr.variant !== "pdf") {
      exportSection.append(el("button", { type: "button", class: "ghost-btn", text: "导出译文图 PNG（演示）", onclick: () => exportScreenPng() }));
    }
    exportSection.append(el("p", { class: "insp-hint", text: "PDF 保持页数与顺序，但文件导出不在 Web 演示内。" }));
  }

  if (Array.isArray(doc.cues) && !doc.readOnly) {
    const retranslate = section("重翻译");
    if (doc.untranslatedImport) {
      retranslate.append(el("p", { class: "insp-hint", text: "仿真不运行模型，无法翻译任意文本；请改用示例 SRT 查看翻译流程。" }));
      retranslate.append(el("button", {
        type: "button", class: "primary-btn", text: "加载示例 SRT（演示）",
        onclick: () => startJob("subtitle", { title: "harbor-morning.srt", cues: makeCuesFromSample() })
      }));
    } else {
      retranslate.append(el("button", {
        type: "button", class: "primary-btn", text: "重新翻译全部（DEMO）",
        onclick: () => retranslateAll()
      }));
      retranslate.append(el("p", { class: "insp-hint", text: "演示不调用模型；新译文带“（重译模拟）”标记，旧版本保留。" }));
    }
  }

  if (doc.staleNote) {
    const note = section("过期提示");
    note.append(el("p", { class: "insp-hint", text: doc.staleNote }));
  }
}

function switchRow(label, checked, onChange) {
  const button = el("button", {
    type: "button", class: "switch", role: "switch",
    "aria-checked": checked ? "true" : "false", "aria-label": label
  });
  button.addEventListener("click", () => {
    const next = button.getAttribute("aria-checked") !== "true";
    button.setAttribute("aria-checked", next ? "true" : "false");
    onChange(next);
  });
  return el("div", { class: "field-row" }, [el("label", { text: label }), button]);
}

function retranslateAll() {
  const doc = state.doc;
  if (!doc || !Array.isArray(doc.cues) || doc.readOnly) return;
  let changed = 0;
  doc.cues.forEach((cue) => {
    if (!cue.target) return;
    const next = `${cue.target}（重译模拟）`;
    cue.versions = cue.versions || [];
    cue.versions.push({ target: next, label: "模型重译（模拟）", at: nowISO() });
    cue.target = next;
    cue.stale = false;
    changed += 1;
  });
  doc.status = cueDocStatus(doc);
  renderDocument();
  toast(changed ? `已显式重翻译 ${changed} 条（演示）。` : "没有可重翻译的译文。");
}

function retranslateCue(index) {
  const doc = state.doc;
  const cue = doc?.cues?.[index];
  if (!cue || doc.readOnly) return;
  if (!cue.target) { toast("该条未翻译，演示不能凭空生成译文。"); return; }
  const next = `${cue.target}（单句重译模拟）`;
  cue.versions = cue.versions || [];
  cue.versions.push({ target: next, label: "单句重译（模拟）", at: nowISO() });
  cue.target = next;
  cue.stale = false;
  doc.status = cueDocStatus(doc);
  renderDocument();
}

function polishSelectedCue() {
  const doc = state.doc;
  const cue = doc?.cues?.[state.selectedCue];
  if (!cue) { toast("先点击一条字幕，再润色该句。"); return; }
  if (doc.readOnly) return;
  if (!cue.target) { toast("该条没有译文，润色跳过，原译文保持不变。"); return; }
  const next = `${cue.target}（润色模拟）`;
  cue.versions = cue.versions || [];
  cue.versions.push({ target: next, label: "润色（模拟）", at: nowISO() });
  cue.target = next;
  doc.status = cueDocStatus(doc);
  renderDocument();
  toast("只改了这一条译文；条数、时间码与来源标签未变。");
}

/* -------------------------------------------------------------- exports -- */

function downloadBlob(name, blob) {
  try {
    const url = URL.createObjectURL(blob);
    const a = el("a", { href: url, download: name });
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    toast(`已导出 ${name}（演示生成的真实文件）。`);
  } catch {
    toast("导出未完成，译文已保留。");
  }
}

function downloadText(name, text, type = "text/plain;charset=utf-8") {
  downloadBlob(name, new Blob([text], { type }));
}

function safeName(title, ext) {
  return String(title).replace(/[\\/:*?"<>|]+/g, "-").replace(/\s+/g, "-").slice(0, 60) + "." + ext;
}

function cueBlockReason() {
  const doc = state.doc;
  if (!doc?.cues) return false;
  const missing = doc.cues.filter((c) => !c.target).length;
  if (missing) {
    toast(`有 ${missing} 条未翻译，不能导出字幕。请先填写译文。`);
    return true;
  }
  return false;
}

function exportCueDoc(format) {
  const doc = state.doc;
  if (!doc?.cues) return;
  if (format !== "json" && cueBlockReason()) return;
  const base = doc.title.replace(/\.[^.]+$/, "");
  if (format === "json") {
    downloadText(safeName(base, "json"), JSON.stringify(toDocumentExport(doc), null, 2), "application/json");
    return;
  }
  if (format === "srt") {
    const text = doc.cues.map((cue, i) => {
      const lines = [String(i + 1), `${srtTime(cue.start)} --> ${srtTime(cue.end)}`];
      if (doc.bilingual) lines.push(cue.source);
      lines.push(cue.target);
      return lines.join("\n");
    }).join("\n\n") + "\n";
    downloadText(safeName(base, "srt"), text, "application/x-subrip;charset=utf-8");
    return;
  }
  if (format === "vtt") {
    const text = "WEBVTT\n\n" + doc.cues.map((cue, i) => {
      const lines = [String(i + 1), `${vttTime(cue.start)} --> ${vttTime(cue.end)}`];
      if (doc.bilingual) lines.push(cue.source);
      lines.push(cue.target);
      return lines.join("\n");
    }).join("\n\n") + "\n";
    downloadText(safeName(base, "vtt"), text, "text/vtt;charset=utf-8");
    return;
  }
  if (format === "ass") {
    const header = [
      "[Script Info]", "ScriptType: v4.00+", "PlayResX: 1920", "PlayResY: 1080", "",
      "[V4+ Styles]",
      "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding",
      "Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2,0,2,40,40,48,1", "",
      "[Events]",
      "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"
    ];
    const body = doc.cues.map((cue) => {
      const text = doc.bilingual ? `${cue.source}\\N${cue.target}` : cue.target;
      return `Dialogue: 0,${assTime(cue.start)},${assTime(cue.end)},Default,,0,0,0,,${text.replace(/\n/g, "\\N")}`;
    });
    downloadText(safeName(base, "ass"), header.concat(body).join("\n") + "\n", "text/x-ssa;charset=utf-8");
  }
}

function toDocumentExport(doc) {
  const items = [];
  if (Array.isArray(doc.cues)) {
    doc.cues.forEach((cue, i) => {
      items.push({
        ordinal: i + 1,
        kind: doc.kind,
        source_text: cue.source,
        target_text: cue.target || null,
        start_ms: cue.start ?? null,
        end_ms: cue.end ?? null,
        keyword_blocked: Boolean(cue.keywords && cue.keywords.length),
        stale: Boolean(cue.stale),
        page: null,
        bbox: null
      });
    });
  } else if (doc.kind === "web") {
    doc.blocks.forEach((block, i) => {
      items.push({ ordinal: i + 1, kind: "web", source_text: block.source, target_text: block.target, start_ms: null, end_ms: null, keyword_blocked: false, stale: false, page: null, bbox: null });
    });
  } else if (doc.kind === "screen") {
    if (doc.ocr.variant === "pdf") {
      let ordinal = 0;
      for (const page of doc.ocr.pages) {
        for (const para of page.paras) {
          ordinal += 1;
          items.push({ ordinal, kind: "pdf", source_text: para.source, target_text: para.target, start_ms: null, end_ms: null, keyword_blocked: false, stale: false, page: page.page, bbox: null });
        }
      }
    } else {
      doc.ocr.lines.forEach((line, i) => {
        items.push({ ordinal: i + 1, kind: doc.ocr.variant === "comic" ? "comic" : "image", source_text: line.source, target_text: line.target, start_ms: null, end_ms: null, keyword_blocked: false, stale: false, page: null, bbox: null });
      });
    }
  }
  return {
    schema_version: 1,
    kind: "document_export",
    document_id: doc.id,
    source_lang: "en",
    target_lang: doc.targetLang || "zh-Hans",
    quality: doc.qualityId || "standard",
    title: doc.title,
    reading_direction: "ltr",
    items
  };
}

function exportStructured() {
  const doc = state.doc;
  if (!doc) return;
  downloadText(safeName(doc.title.replace(/\.[^.]+$/, ""), "json"), JSON.stringify(toDocumentExport(doc), null, 2), "application/json");
}

function exportScreenPng() {
  const doc = state.doc;
  if (!doc || doc.kind !== "screen") return;
  const lines = doc.ocr.lines || [];
  const canvas = document.createElement("canvas");
  canvas.width = 900;
  canvas.height = Math.max(360, 120 + lines.length * 86);
  const ctx = canvas.getContext("2d");
  const css = getComputedStyle(document.body);
  const bg = css.getPropertyValue("--panel").trim() || "white";
  const ink = css.getPropertyValue("--ink").trim() || "black";
  const muted = css.getPropertyValue("--muted").trim() || "gray";
  ctx.fillStyle = bg;
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.fillStyle = ink;
  ctx.font = "600 22px -apple-system, sans-serif";
  ctx.fillText("Transly 回填演示 · " + doc.title, 40, 48);
  lines.forEach((line, i) => {
    const y = 100 + i * 86;
    ctx.fillStyle = muted;
    ctx.font = "14px -apple-system, sans-serif";
    ctx.fillText(line.source, 40, y);
    ctx.fillStyle = ink;
    ctx.font = "20px -apple-system, sans-serif";
    ctx.fillText(line.target, 40, y + 30);
  });
  canvas.toBlob((blob) => {
    if (!blob) { toast("导出未完成，译文已保留。"); return; }
    downloadBlob(safeName(doc.title.replace(/\.[^.]+$/, ""), "png"), blob);
  }, "image/png");
}

/* ------------------------------------------------------------- settings -- */

const SETTINGS_CATS = [
  { id: "general", label: "通用" },
  { id: "capture", label: "捕获" },
  { id: "language", label: "语言" },
  { id: "output", label: "输出" },
  { id: "shortcuts", label: "快捷键" }
];

function openSettings(category = "general", focusId = null) {
  state.settingsCategory = category;
  renderSettings();
  const panel = $("#settings-panel");
  if (panel) panel.scrollTop = 0;
  openOverlay("settings-overlay");
  if (focusId) {
    requestAnimationFrame(() => {
      const node = document.getElementById(focusId);
      if (node) node.scrollIntoView({ block: "start" });
    });
  }
}

function renderSettings() {
  const nav = $("#settings-nav");
  nav.innerHTML = "";
  for (const cat of SETTINGS_CATS) {
    nav.append(el("button", {
      type: "button",
      class: state.settingsCategory === cat.id ? "active" : "",
      text: cat.label,
      onclick: () => { state.settingsCategory = cat.id; renderSettings(); const panel = $("#settings-panel"); if (panel) panel.scrollTop = 0; }
    }));
  }
  const panel = $("#settings-panel");
  panel.innerHTML = "";
  if (state.settingsCategory === "general") renderGeneralSettings(panel);
  else if (state.settingsCategory === "capture") renderCaptureSettings(panel);
  else if (state.settingsCategory === "language") renderLanguageSettings(panel);
  else if (state.settingsCategory === "output") renderOutputSettings(panel);
  else renderShortcutSettings(panel);
  $("#settings-theme-name").textContent = THEMES.find((t) => t.id === settings.theme)?.name || "静默中性";
}

function settingsSection(panel, title, note) {
  const section = el("section", { class: "settings-section" }, [
    el("h3", { text: title }),
    note ? el("p", { text: note }) : null
  ]);
  panel.append(section);
  return section;
}

function renderGeneralSettings(panel) {
  const appearance = settingsSection(panel, "外观", "六套主题只换 token 与少量圆角/字族，不换结构。");
  const grid = el("div", { class: "theme-grid" });
  for (const theme of THEMES) {
    grid.append(el("button", {
      type: "button",
      class: `theme-swatch${settings.theme === theme.id ? " active" : ""}`,
      onclick: () => {
        setTheme(theme.id);
        renderSettings();
      }
    }, [el("b", { text: theme.name }), el("small", { text: theme.note })]));
  }
  appearance.append(grid);

  const historySection = settingsSection(panel, "历史", "关闭后新任务不生成历史快照，不删除已有历史。");
  historySection.append(switchRow("生成历史快照", settings.historyEnabled, (checked) => {
    settings.historyEnabled = checked;
    persistSettings();
    toast(checked ? "此后普通任务会写入历史。" : "此后普通任务不写入历史。");
  }));

  const modelsSection = settingsSection(panel, "模型与运行", "下载与校验均为演示，不访问网络。单 GPU 租约串行重任务，CPU 一个重任务槽。");
  modelsSection.id = "models-section";
  modelsSection.append(el("p", { class: "insp-hint", text: "硬件推荐：8B Q4 标准档 · 来源与许可见卡片；离线可导入 GGUF。" }));
  for (const id of ["llm", "asr"]) modelsSection.append(renderModelCard(id));

  const startSection = settingsSection(panel, "启动与悬浮球", "关闭悬浮球不取消任务，也不撤权限。");
  startSection.append(switchRow("登录时启动（演示）", settings.startAtLogin, (checked) => {
    settings.startAtLogin = checked;
    persistSettings();
    toast(checked ? "仅记录偏好；演示不注册登录项。" : "已关闭登录启动偏好。");
  }));
  startSection.append(switchRow("显示悬浮球（演示）", settings.floatBall, (checked) => {
    settings.floatBall = checked;
    persistSettings();
    toast("仅记录偏好；演示不创建悬浮球窗口。");
  }));

  const dataSection = settingsSection(panel, "本地数据与备份", "一次只导入一种 kind；无效整份拒绝，不留下半份数据。");
  dataSection.append(el("div", { class: "inline-actions" }, [
    el("button", { type: "button", class: "ghost-btn", text: "导出设置 JSON", onclick: exportSettings }),
    el("button", { type: "button", class: "ghost-btn", text: "导入设置 JSON", onclick: () => importKind("settings") }),
    el("button", { type: "button", class: "ghost-btn", text: "导出术语 JSON", onclick: exportGlossary }),
    el("button", { type: "button", class: "ghost-btn", text: "导入术语 JSON", onclick: () => importKind("glossary") }),
    el("button", { type: "button", class: "ghost-btn", text: "导出历史 JSON", onclick: exportHistory }),
    el("button", { type: "button", class: "ghost-btn", text: "导入历史 JSON", onclick: () => importKind("history") }),
    el("button", { type: "button", class: "ghost-btn", text: "导出本地备份（演示）", onclick: exportBackup }),
    el("button", { type: "button", class: "ghost-btn", text: "导入本地备份（演示）", onclick: () => importKind("backup") })
  ]));
  dataSection.append(el("p", { class: "insp-hint", text: "设置导入只恢复界面语言、目标语言、质量、双语与六值主题；不启用云、不带 Provider、key、cookie 或设备。" }));
}

function renderModelCard(id) {
  const model = models[id];
  const card = el("div", { class: "model-card", id: `model-${id}` });
  const head = el("div", { class: "mc-head" }, [
    el("span", { class: "mc-name", text: model.name }),
    el("span", { class: `state-pill${model.status === "ready" ? " ready" : model.status === "verifying" ? " error" : ""}`, text: modelStateLabel(model) })
  ]);
  card.append(head);
  card.append(el("div", { class: "mc-meta", text: `${model.size} · ${model.source}` }));
  card.append(el("div", { class: "mc-meta", text: model.note }));
  const line = el("div", { class: "progress-line" }, [el("span")]);
  line.firstChild.style.width = (model.status === "ready" ? 100 : model.progress || 0) + "%";
  if (model.status !== "missing") card.append(line);

  const actions = el("div", { class: "inline-actions" });
  if (model.status === "missing") {
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "下载（演示）", onclick: () => startModelDownload(id) }));
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "离线导入 GGUF", onclick: () => importModel(id) }));
  } else if (model.status === "downloading") {
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "暂停", onclick: () => pauseModel(id) }));
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "取消", onclick: () => cancelModel(id) }));
  } else if (model.status === "paused") {
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "继续", onclick: () => startModelDownload(id) }));
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "取消", onclick: () => cancelModel(id) }));
  } else if (model.status === "verifying") {
    actions.append(el("span", { class: "insp-hint", text: "校验摘要与格式；通过前不得加载。" }));
  } else if (model.status === "ready") {
    actions.append(el("span", { class: "insp-hint", text: "已校验，可被新任务使用。" }));
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "重新校验（演示）", onclick: () => verifyModel(id) }));
    actions.append(el("button", { type: "button", class: "ghost-btn", text: "标记未安装（演示）", onclick: () => {
      model.status = "missing";
      model.progress = 0;
      persistSettings();
      renderSettings();
      toast("已标记为未安装；新任务会先停在缺模型。");
    } }));
  }
  card.append(actions);
  return card;
}

function modelStateLabel(model) {
  if (model.status === "ready") return model.demo ? "演示模型 · 已就绪（模拟）" : "就绪";
  return { missing: "未安装", downloading: `下载中 ${model.progress || 0}%`, paused: "已暂停", verifying: "校验中" }[model.status] || model.status;
}

function startModelDownload(id) {
  const model = models[id];
  if (state.modelTimers && state.modelTimers[id]) return;
  model.status = "downloading";
  model.progress = model.progress || 0;
  persistSettings();
  renderSettings();
  const timer = setInterval(() => {
    model.progress = Math.min(100, (model.progress || 0) + 7);
    const card = document.getElementById(`model-${id}`);
    if (card) {
      const bar = card.querySelector(".progress-line > span");
      if (bar) bar.style.width = model.progress + "%";
      const pill = card.querySelector(".state-pill");
      if (pill) pill.textContent = modelStateLabel(model);
    }
    if (model.progress >= 100) {
      clearInterval(timer);
      delete state.modelTimers[id];
      model.status = "verifying";
      model.progress = 100;
      persistSettings();
      renderSettings();
      setTimeout(() => {
        model.status = "ready";
        persistSettings();
        renderSettings();
        toast(`${model.name} 校验通过，已就绪（演示）。`);
      }, 900);
    }
  }, 240);
  state.modelTimers = state.modelTimers || {};
  state.modelTimers[id] = timer;
}

function pauseModel(id) {
  const timer = state.modelTimers?.[id];
  if (timer) clearInterval(timer);
  if (state.modelTimers) delete state.modelTimers[id];
  models[id].status = "paused";
  persistSettings();
  renderSettings();
  toast("下载已暂停，未完成文件已保留（演示）。");
}

function cancelModel(id) {
  const timer = state.modelTimers?.[id];
  if (timer) clearInterval(timer);
  if (state.modelTimers) delete state.modelTimers[id];
  models[id].status = "missing";
  models[id].progress = 0;
  persistSettings();
  renderSettings();
  toast("已取消下载，未完成分片保留（演示）。");
}

function verifyModel(id) {
  const model = models[id];
  model.status = "verifying";
  persistSettings();
  renderSettings();
  setTimeout(() => {
    model.status = "ready";
    persistSettings();
    renderSettings();
    toast("校验通过（演示）。");
  }, 800);
}

function importModel(id) {
  const input = el("input", { type: "file", accept: ".gguf" });
  input.addEventListener("change", () => {
    const file = input.files?.[0];
    if (!file) return;
    if (!/\.gguf$/i.test(file.name)) { toast("格式不支持：离线导入只接受 GGUF。"); return; }
    const model = models[id];
    model.status = "verifying";
    persistSettings();
    renderSettings();
    setTimeout(() => {
      model.status = "ready";
      persistSettings();
      renderSettings();
      toast(`离线导入 ${file.name} 校验通过（演示，未读取文件内容）。`);
    }, 900);
  });
  input.click();
}

function renderCaptureSettings(panel) {
  const source = settingsSection(panel, "声源与设备", "开始前展示声源；运行时不会静默换设备或麦克风。");
  source.append(el("div", { class: "settings-row" }, [
    el("div", { class: "s-label" }, [el("span", { text: "默认声源" }), el("small", { text: "系统声音与麦克风分别授权" })]),
    el("select", { onchange: (e) => { settings.audioSource = e.target.value; persistSettings(); } }, [
      el("option", { value: "system", text: "系统声音", selected: settings.audioSource === "system" }),
      el("option", { value: "mic", text: "麦克风", selected: settings.audioSource === "mic" })
    ])
  ]));
  source.append(el("p", { class: "insp-hint", text: "权限状态：未授权（演示）。真实应用以 OS 实测为准，不把旧状态当作当前授权。" }));

  const selection = settingsSection(panel, "选中与剪贴板", "不在后台轮询剪贴板，不自动读取整屏。");
  selection.append(switchRow("选中后显示（演示）", settings.autoSelection, (checked) => {
    settings.autoSelection = checked;
    persistSettings();
    toast(checked ? "仅记录偏好；演示不注册全局监听。" : "已关闭偏好。");
  }));
  selection.append(el("button", { type: "button", class: "ghost-btn", text: "打开系统权限设置（演示）", onclick: () => toast("演示不打开系统设置；真实应用会跳到对应权限页。") }));

  const rec = settingsSection(panel, "录制与临时文件", "录音默认写临时资产，任务结束、取消或退出即删；显式保存才持久。");
  rec.append(el("p", { class: "insp-hint", text: "单次最长 4 小时、音频不超过 2 GiB；开始前检查磁盘空间。" }));
}

function renderLanguageSettings(panel) {
  const lang = settingsSection(panel, "语言与质量", "语言与质量只影响新任务；运行中的任务使用自己的快照。");
  lang.append(el("div", { class: "settings-row" }, [
    el("div", { class: "s-label" }, [el("span", { text: "目标语言" }), el("small", { text: "检查器改当前目标需显式重翻译" })]),
    el("select", { onchange: (e) => { settings.target = e.target.value; persistSettings(); } }, [
      el("option", { value: "zh-Hans", text: "简体中文", selected: settings.target === "zh-Hans" }),
      el("option", { value: "ja", text: "日本語", selected: settings.target === "ja" }),
      el("option", { value: "en", text: "English", selected: settings.target === "en" })
    ])
  ]));
  lang.append(el("div", { class: "settings-row" }, [
    el("div", { class: "s-label" }, [el("span", { text: "源语言" }), el("small", { text: "中、日、英；无法识别时要求选择" })]),
    el("select", { onchange: (e) => { settings.source = e.target.value; persistSettings(); } }, [
      el("option", { value: "auto", text: "自动识别", selected: settings.source === "auto" }),
      el("option", { value: "en", text: "英语", selected: settings.source === "en" }),
      el("option", { value: "ja", text: "日语", selected: settings.source === "ja" }),
      el("option", { value: "zh", text: "中文", selected: settings.source === "zh" })
    ])
  ]));
  const quality = el("div", { class: "chip-row" });
  for (const [id, label] of [["fast", "快速"], ["standard", "标准"], ["refine", "精翻"]]) {
    quality.append(el("button", {
      type: "button", class: `chip${settings.quality === id ? " active" : ""}`, text: label,
      onclick: () => { settings.quality = id; persistSettings(); renderSettings(); }
    }));
  }
  lang.append(el("div", { class: "settings-row" }, [el("span", { text: "默认质量" }), quality]));

  const terms = settingsSection(panel, "术语表", "保存即更新版本并标旧译文过期；不自动重翻译、不覆盖人工译文。");
  terms.id = "glossary-section";
  renderGlossaryList(terms);

  const provider = settingsSection(panel, "Provider 与 BYOK", "默认本地。启用云不等于本次任务选云；演示不存 key、不发请求。");
  provider.id = "privacy-section";
  provider.append(switchRow("启用云 Provider（演示）", settings.cloudEnabled, (checked) => {
    settings.cloudEnabled = checked;
    persistSettings();
    renderSettings();
    toast(checked ? "仍需选择 Provider 并在请求前确认发送范围。" : "已关闭云开关，新云请求被阻止。");
  }));
  provider.append(el("div", { class: "settings-row" }, [
    el("span", { text: "Provider" }),
    el("select", { onchange: (e) => { settings.provider = e.target.value; persistSettings(); } }, [
      el("option", { value: "none", text: "未选择", selected: settings.provider === "none" }),
      el("option", { value: "openai", text: "OpenAI 兼容（演示）", selected: settings.provider === "openai" }),
      el("option", { value: "anthropic", text: "Anthropic（演示）", selected: settings.provider === "anthropic" })
    ])
  ]));
  const keyRow = el("div", { class: "settings-row" });
  if (settings.keyConfigured) {
    keyRow.append(el("span", { class: "state-pill ready", text: "已配置（演示，未存储）" }));
    keyRow.append(el("button", { type: "button", class: "ghost-btn", text: "清除凭据", onclick: () => {
      settings.keyConfigured = false; persistSettings(); renderSettings(); toast("已清除“已配置”状态（演示未存 key）。");
    } }));
  } else {
    const keyInput = el("input", { type: "password", placeholder: "sk-…（不会保存）", autocomplete: "off" });
    const save = el("button", { type: "button", class: "ghost-btn", text: "保存到系统凭据", onclick: () => {
      if (!keyInput.value.trim()) { toast("没有输入 key。"); return; }
      keyInput.value = "";
      settings.keyConfigured = true;
      persistSettings();
      renderSettings();
      toast("已显示为已配置；演示不写入任何存储。");
    } });
    keyRow.append(keyInput, save);
  }
  provider.append(keyRow);
  provider.append(el("ul", { class: "privacy-list" }, [
    el("li", { text: "本地失败不转云；OCR/ASR 仍本地，不上传截图、整份 PDF、原始音频或浏览器凭据。" }),
    el("li", { text: "每次云请求前展示供应商与发送范围；关闭云开关立即阻止新请求。" }),
    el("li", { text: "没有 Transly 内容服务器；启动与空闲不遥测、不自动更新、不后台下载模型。" })
  ]));
  provider.append(el("p", { class: "insp-hint", text: "演示状态：key 未写入 localStorage、DOM 或日志。" }));
}

function renderGlossaryList(container) {
  const list = el("div", { class: "glossary-list" });
  if (!glossary.length) {
    list.append(el("p", { class: "insp-hint", text: "还没有术语。添加术语或导入本地 JSON。" }));
  } else {
    for (const term of glossary) {
      list.append(el("div", { class: "glossary-row" }, [
        el("span", { class: "g-term", text: `${term.source} → ${term.target}` }),
        el("span", { class: "g-pair", text: `${term.source_lang}→${term.target_lang} · ${term.match_mode}` }),
        el("button", {
          type: "button", class: "switch", role: "switch", "aria-checked": term.enabled ? "true" : "false", "aria-label": `启用术语 ${term.source}`,
          onclick: (event) => {
            term.enabled = !term.enabled;
            persistSettings();
            saveJSON(LS.glossary, glossary);
            renderSettings();
          }
        })
      ]));
    }
  }
  container.append(list);
  const form = el("div", { class: "glossary-form" });
  const src = el("input", { type: "text", placeholder: "原文，例如 harbor" });
  const dst = el("input", { type: "text", placeholder: "译文，例如 港口" });
  form.append(src, dst, el("button", { type: "button", class: "ghost-btn", text: "添加术语", onclick: () => {
    const source = src.value.trim();
    const target = dst.value.trim();
    if (!source || !target) { toast("术语两侧都必须非空。"); return; }
    const key = `en|zh-Hans|${source.toLowerCase()}`;
    if (glossary.some((t) => `${t.source_lang}|${t.target_lang}|${t.source.toLowerCase()}` === key)) {
      toast("同键术语已存在，保留本地版本。");
      return;
    }
    glossary.push({
      id: uid(), source_lang: "en", target_lang: "zh-Hans", source, target,
      match_mode: "exact", case_sensitive: false, note: "", enabled: true, revision: 1, updated_at: nowISO()
    });
    saveJSON(LS.glossary, glossary);
    markStaleByTerm(source);
    renderSettings();
    toast("术语已保存；命中的旧译文标为需重新翻译。");
  } }));
  container.append(form);
  container.append(el("div", { class: "inline-actions" }, [
    el("button", { type: "button", class: "ghost-btn", text: "导出术语 JSON", onclick: exportGlossary }),
    el("button", { type: "button", class: "ghost-btn", text: "导入术语 JSON", onclick: () => importKind("glossary") })
  ]));
}

function markStaleByTerm(source) {
  const doc = state.doc;
  if (!doc?.cues) return;
  let count = 0;
  const needle = source.toLowerCase();
  for (const cue of doc.cues) {
    if (cue.source.toLowerCase().includes(needle)) { cue.stale = true; count += 1; }
  }
  if (count) {
    doc.status = cueDocStatus(doc);
    if (state.inspectorOpen) renderDocument();
    toast(`术语更新：${count} 条旧译文标为需重新翻译。`);
  }
}

function renderOutputSettings(panel) {
  const output = settingsSection(panel, "输出默认", "双语与格式只影响此后输出选择；执行导出才写文件。");
  output.append(switchRow("双语输出默认关闭", settings.bilingual, (checked) => {
    settings.bilingual = checked;
    persistSettings();
    toast(checked ? "此后导出默认带原文与译文。" : "此后导出默认只保留译文。");
  }));
  output.append(el("div", { class: "settings-row" }, [
    el("span", { text: "字幕导出格式" }),
    el("select", { onchange: (e) => { settings.subtitleFormat = e.target.value; persistSettings(); } }, [
      el("option", { value: "srt", text: "SRT", selected: settings.subtitleFormat === "srt" }),
      el("option", { value: "ass", text: "ASS", selected: settings.subtitleFormat === "ass" }),
      el("option", { value: "vtt", text: "VTT", selected: settings.subtitleFormat === "vtt" })
    ])
  ]));
  output.append(el("p", { class: "insp-hint", text: "图像默认 PNG；PDF 保持 PDF；结构化结果导出 DocumentExport JSON。演示可实际导出 SRT/VTT/ASS/JSON 与 PNG。" }));
}

function renderShortcutSettings(panel) {
  const sc = settingsSection(panel, "快捷键", "注册成功即时替换旧绑定；冲突保留旧值并提示改键。");
  const rows = [
    ["launcher", "显示启动器"], ["selection", "划词翻译"], ["screenshot", "截图翻译"], ["speech", "系统声音"]
  ];
  for (const [key, label] of rows) {
    const input = el("input", { type: "text", value: settings.shortcuts[key] });
    input.addEventListener("blur", () => {
      const value = input.value.trim() || "未绑定";
      const others = Object.entries(settings.shortcuts).filter(([k]) => k !== key).map(([, v]) => v);
      if (value !== "未绑定" && others.includes(value)) {
        toast("快捷键已被占用，原绑定未改变。");
        input.value = settings.shortcuts[key];
        return;
      }
      settings.shortcuts[key] = value;
      persistSettings();
      toast("已记录快捷键偏好（演示不注册全局热键）。");
    });
    sc.append(el("div", { class: "settings-row" }, [
      el("span", { text: label }),
      input
    ]));
  }
  sc.append(el("p", { class: "insp-hint", text: "默认显示启动器 ⌘⇧Space、划词 ⌘⇧Y；截图与系统声音首版未绑定。" }));
}

/* --------------------------------------------------- import and export --- */

function exportSettings() {
  const value = {
    ui_language: settings.uiLanguage,
    target_lang: settings.target,
    quality: settings.quality,
    bilingual: settings.bilingual,
    theme: settings.theme
  };
  downloadText("transly-settings.json", JSON.stringify({ schema_version: 1, kind: "settings", value }, null, 2), "application/json");
}

function exportGlossary() {
  downloadText("transly-glossary.json", JSON.stringify({ schema_version: 1, kind: "glossary", terms: glossary }, null, 2), "application/json");
}

function exportHistory() {
  downloadText("transly-history.json", JSON.stringify({
    schema_version: 1,
    kind: "history",
    entries: history.map((entry) => ({
      id: entry.id, document_id: null, kind: entry.kind, title: entry.title,
      snapshot: entry.snapshot, snapshot_hash: null, saved_at: entry.saved_at
    }))
  }, null, 2), "application/json");
}

function exportBackup() {
  downloadText("transly-backup-demo.json", JSON.stringify({
    schema_version: 1,
    kind: "backup",
    note: "演示备份：不含 key、cookie、Provider 凭据、设备、热键授权、模型或文件路径。",
    settings: { ui_language: settings.uiLanguage, target_lang: settings.target, quality: settings.quality, bilingual: settings.bilingual, theme: settings.theme },
    glossary,
    history: history.map((entry) => ({ id: entry.id, kind: entry.kind, title: entry.title, snapshot: entry.snapshot, saved_at: entry.saved_at }))
  }, null, 2), "application/json");
}

function importKind(kind) {
  const input = el("input", { type: "file", accept: ".json,application/json" });
  input.addEventListener("change", async () => {
    const file = input.files?.[0];
    if (!file) return;
    try {
      const text = await file.text();
      const data = JSON.parse(text);
      importPayload(kind, data);
    } catch (error) {
      toast(`导入被整份拒绝：${error.message}`);
    }
  });
  input.click();
}

function importPayload(kind, data) {
  if (!data || data.kind !== kind) throw new Error(`文件 kind 不是 ${kind}`);
  if (kind === "settings") {
    const value = data.value || {};
    if (value.theme && !THEMES.some((t) => t.id === value.theme)) throw new Error("未知 theme");
    settings.uiLanguage = value.ui_language || settings.uiLanguage;
    settings.target = value.target_lang || settings.target;
    settings.quality = ["fast", "standard", "refine"].includes(value.quality) ? value.quality : settings.quality;
    settings.bilingual = Boolean(value.bilingual);
    if (value.theme) setTheme(value.theme);
    persistSettings();
    renderSettings();
    toast("设置已导入；云与 Provider 未被启用。");
    return;
  }
  if (kind === "glossary") {
    if (!Array.isArray(data.terms)) throw new Error("terms 必须是数组");
    for (const term of data.terms) {
      if (!term || !term.source || !term.target) throw new Error("术语缺少 source/target");
    }
    const existing = new Set(glossary.map((t) => `${t.source_lang}|${t.target_lang}|${t.source.toLowerCase()}`));
    const additions = [];
    for (const term of data.terms) {
      const key = `${term.source_lang || "en"}|${term.target_lang || "zh-Hans"}|${String(term.source).toLowerCase()}`;
      if (existing.has(key)) continue;
      existing.add(key);
      additions.push({ ...term, id: term.id || uid(), enabled: term.enabled !== false, revision: term.revision || 1, updated_at: term.updated_at || nowISO() });
    }
    glossary.push(...additions);
    saveJSON(LS.glossary, glossary);
    renderSettings();
    toast(additions.length ? `已导入 ${additions.length} 条术语；同键保留本地。` : "没有新增术语；同键保留本地。");
    return;
  }
  if (kind === "history") {
    if (!Array.isArray(data.entries)) throw new Error("entries 必须是数组");
    for (const entry of data.entries) {
      if (!entry || !entry.id || !entry.kind || !entry.title || !entry.snapshot) throw new Error("历史条目缺少字段");
    }
    const existing = new Set(history.map((h) => h.id));
    const additions = [];
    for (const entry of data.entries) {
      if (existing.has(entry.id)) continue;
      existing.add(entry.id);
      additions.push({ id: entry.id, kind: entry.kind, title: entry.title, lang: entry.snapshot.lang, state: entry.snapshot.status, saved_at: entry.saved_at || nowISO(), snapshot: entry.snapshot });
    }
    history.push(...additions);
    history.sort((a, b) => String(b.saved_at).localeCompare(String(a.saved_at)));
    saveJSON(LS.history, history);
    renderTaskDock();
    renderHistory();
    toast(additions.length ? `已导入 ${additions.length} 条历史；重复 id 未增加。` : "没有新增历史。");
    return;
  }
  if (kind === "backup") {
    if (data.settings) {
      const value = data.settings;
      if (value.theme && THEMES.some((t) => t.id === value.theme)) setTheme(value.theme);
      settings.target = value.target_lang || settings.target;
      settings.quality = value.quality || settings.quality;
      settings.bilingual = Boolean(value.bilingual);
    }
    if (Array.isArray(data.glossary)) importPayload("glossary", { kind: "glossary", terms: data.glossary });
    if (Array.isArray(data.history)) importPayload("history", { kind: "history", entries: data.history });
    persistSettings();
    renderSettings();
    toast("备份已导入（演示）。未启用云，也未恢复 key、设备或模型。");
    return;
  }
  throw new Error("未知 kind");
}

/* --------------------------------------------------------------- history -- */

function openHistory() {
  renderHistory();
  const foot = $(".history-foot");
  foot.innerHTML = "";
  foot.append(
    el("div", { class: "inline-actions" }, [
      el("button", { type: "button", class: "ghost-btn", text: "导出历史 JSON", onclick: exportHistory }),
      el("button", { type: "button", class: "ghost-btn", text: "导入历史 JSON", onclick: () => importKind("history") }),
      el("button", { type: "button", class: "ghost-btn", text: "导出本地备份（演示）", onclick: exportBackup })
    ]),
    el("span", { text: "只读本地记录，保存在当前浏览器的 localStorage。" })
  );
  openOverlay("history-overlay");
  const list = $("#history-list");
  if (list) list.scrollTop = 0;
  requestAnimationFrame(() => $("#history-search").focus());
}

function renderHistory() {
  const list = $("#history-list");
  list.innerHTML = "";
  const q = state.historyQuery.trim().toLowerCase();
  const entries = history.filter((entry) => {
    if (!q) return true;
    return [entry.title, entry.lang, FEATURE_MAP[entry.kind]?.title, entry.state].some((v) => String(v || "").toLowerCase().includes(q));
  });
  $("#history-count").textContent = `${entries.length} 条`;
  if (!entries.length) {
    list.append(el("p", { class: "history-empty", text: history.length ? "没有匹配的任务。" : "还没有历史。开始一次翻译。" }));
    return;
  }
  for (const entry of entries.slice(0, 30)) {
    list.append(el("button", {
      type: "button", class: "history-row", onclick: () => openHistoryEntry(entry)
    }, [
      el("span", { class: "h-icon", text: MODE_ICON[entry.kind] || "▤" }),
      el("span", { class: "h-main" }, [
        el("span", { class: "h-title", text: entry.title }),
        el("span", { class: "h-meta", text: `${FEATURE_MAP[entry.kind]?.title || entry.kind} · ${entry.lang || "英语 → 简体中文"}` })
      ]),
      el("span", { class: "h-state", text: entry.state || "完整" })
    ]));
  }
}

function openTaskResult(task) {
  if (!task?.entry?.snapshot) return;
  const snapshot = structuredClone(task.entry.snapshot);
  snapshot.readOnly = false;
  state.doc = snapshot;
  state.selectedCue = -1;
  state.inspectorOpen = false;
  renderDocument();
  showView("view-document");
}

function openHistoryEntry(entry) {
  const snapshot = structuredClone(entry.snapshot || {});
  snapshot.readOnly = true;
  state.doc = snapshot;
  state.selectedCue = -1;
  state.inspectorOpen = false;
  closeOverlay("history-overlay");
  renderDocument();
  showView("view-document");
}

/* ------------------------------------------------------------ subtitle bar */

function normalizeMatch(text) {
  return String(text).normalize("NFKC").toLowerCase().replace(/[\s\p{P}\p{S}]+/gu, "");
}

function bigrams(text) {
  const out = new Set();
  for (let i = 0; i < text.length - 1; i++) out.add(text.slice(i, i + 2));
  return out;
}

function similarity(a, b) {
  const x = normalizeMatch(a);
  const y = normalizeMatch(b);
  if (!x || !y) return 0;
  if (x === y) return 1;
  if (x.includes(y) || y.includes(x)) return 0.9;
  const A = bigrams(x);
  const B = bigrams(y);
  let inter = 0;
  for (const g of A) if (B.has(g)) inter += 1;
  return (2 * inter) / (A.size + B.size || 1);
}

function openBar() {
  renderBar();
  openOverlay("bar-overlay");
}

function openBarWithCues(cues) {
  state.bar.cues = cues.map((c, i) => ({
    id: i + 1, start: c.start, end: c.end,
    source: c.source, target: c.target || null,
    sourceKind: c.sourceKind
  }));
  state.bar.loaded = true;
  state.bar.time = 0;
  state.bar.pointer = 0;
  state.bar.lastMatchAt = -99;
  state.bar.misses = 0;
  state.bar.status = "按时间播放";
  closeOverlay("mode-overlay");
  closeOverlay("history-overlay");
  renderBar();
  openOverlay("bar-overlay");
}

function loadBarSample() {
  state.bar.cues = makeCuesFromSample().map((c) => ({ id: c.id, start: c.start, end: c.end, source: c.source, target: c.target, sourceKind: c.sourceKind }));
  state.bar.loaded = true;
  state.bar.time = 0;
  state.bar.pointer = 0;
  state.bar.lastMatchAt = -99;
  state.bar.misses = 0;
  state.bar.status = "按时间播放";
  renderBar();
}

function stopBarClock() {
  if (state.bar.timer) clearInterval(state.bar.timer);
  state.bar.timer = null;
  state.bar.playing = false;
}

function toggleBarPlay() {
  if (!state.bar.loaded) { toast("先导入一份 SRT 或从结果挂载。"); return; }
  if (state.bar.playing) { stopBarClock(); }
  else {
    state.bar.playing = true;
    state.bar.timer = setInterval(() => {
      state.bar.time += 0.1;
      const last = state.bar.cues.reduce((m, c) => Math.max(m, c.end), 0) / 1000;
      if (state.bar.time > last + 1) { stopBarClock(); state.bar.time = last; }
      syncBarPointer();
      if (state.bar.calibration && state.bar.status !== "字幕可能不对应" && state.bar.time - state.bar.lastMatchAt > 10) state.bar.status = "仅按时间";
      renderBarTimeOnly();
    }, 100);
  }
  renderBar();
}

function syncBarPointer() {
  const ms = state.bar.time * 1000;
  const idx = state.bar.cues.findIndex((c) => ms >= c.start && ms < c.end);
  if (idx >= 0) state.bar.pointer = idx;
}

function barCueNow() {
  const ms = state.bar.time * 1000;
  return state.bar.cues.find((c) => ms >= c.start && ms < c.end) || null;
}

function barStatusText() {
  return state.bar.calibration ? state.bar.status : "按时间播放";
}

function renderBarTimeOnly() {
  const now = barCueNow();
  const source = $(".bar-line-source");
  const target = $(".bar-line-target");
  const clock = $(".bar-time");
  const status = $(".bar-status");
  if (!source || !target || !clock) return;
  source.textContent = now ? now.source : "当前时间没有字幕";
  target.textContent = now ? (now.target || "未翻译") : "—";
  clock.textContent = fmtClock(state.bar.time);
  if (status) status.textContent = barStatusText();
  target.classList.toggle("bar-current", Boolean(now));
  const list = $(".bar-cue-list");
  if (list) {
    $$(".bc-row", list).forEach((row) => row.classList.toggle("now", Number(row.dataset.i) === state.bar.cues.indexOf(now)));
  }
}

function renderBar() {
  const body = $("#bar-body");
  body.innerHTML = "";
  body.append(el("p", { class: "notice", text: "Web 仿真：没有原生置顶窗口、鼠标穿透或屏幕捕获。导入的 SRT 只解析进内存，不复制、不落库、不记路径。" }));
  const importRow = el("div", { class: "inline-actions" }, [
    el("button", { type: "button", class: "ghost-btn", text: "使用示例 SRT", onclick: loadBarSample }),
    el("button", { type: "button", class: "ghost-btn", text: "从当前结果挂载", onclick: () => {
      if (state.doc?.cues?.length) openBarWithCues(state.doc.cues);
      else toast("当前没有可挂载的字幕结果。");
    } }),
    el("label", { class: "file-pick" }, [
      el("span", { class: "insp-hint", text: "导入本地 SRT（仅内存）：" }),
      (() => {
        const input = el("input", { type: "file", accept: ".srt,text/plain", "aria-label": "导入 SRT 到字幕条" });
        input.addEventListener("change", async () => {
          const file = input.files?.[0];
          if (!file) return;
          try {
            const text = await file.text();
            const cues = parseSRT(text).map((c) => ({ ...c, target: SAMPLE_TRANSLATIONS[c.source] || null }));
            state.bar.cues = cues;
            state.bar.loaded = true;
            state.bar.time = 0;
            state.bar.pointer = 0;
            state.bar.lastMatchAt = -99;
            state.bar.misses = 0;
            state.bar.status = "按时间播放";
            renderBar();
            toast("SRT 已解析进内存（演示），未复制文件。");
          } catch (error) {
            toast(`字幕无法解析：${error.message}`);
          }
        });
        return input;
      })()
    ])
  ]);
  body.append(importRow);

  const now = barCueNow();
  const style = `--bar-width:${state.bar.width}px; opacity:${state.bar.opacity / 100};`;
  const barWindow = el("div", {
    class: `bar-window${now ? " has-cue" : ""}`,
    "data-color": state.bar.textColor,
    style
  }, [
    el("div", { class: "bar-line-source", text: now ? now.source : (state.bar.loaded ? "当前时间没有字幕" : "尚未导入字幕") }),
    el("div", { class: "bar-line-target" + (now ? " bar-current" : ""), text: now ? (now.target || "未翻译") : "—" }),
    el("div", { class: "bar-note", text: now?.sourceKind ? `来源：${now.sourceKind}` : "" })
  ]);
  barWindow.style.setProperty("--bar-scale", state.bar.fontScale);
  body.append(barWindow);

  const controls = el("div", { class: "bar-controls" }, [
    el("button", { type: "button", class: "primary-btn", text: state.bar.playing ? "暂停" : "播放", onclick: toggleBarPlay }),
    el("button", { type: "button", class: "ghost-btn", text: "−0.5 秒", onclick: () => { state.bar.time = Math.max(0, state.bar.time - 0.5); syncBarPointer(); renderBar(); } }),
    el("button", { type: "button", class: "ghost-btn", text: "+0.5 秒", onclick: () => { state.bar.time += 0.5; syncBarPointer(); renderBar(); } }),
    el("span", { class: "bar-time", text: fmtClock(state.bar.time) }),
    el("span", { class: "bar-status", text: barStatusText() })
  ]);
  body.append(controls);

  const calibration = switchRow("画面校准（可选，演示）", state.bar.calibration, (checked) => {
    state.bar.calibration = checked;
    state.bar.misses = 0;
    state.bar.lastMatchAt = checked ? state.bar.time : -99;
    state.bar.status = checked ? "等待画面校准" : "按时间播放";
    toast(checked ? "已启用画面校准；演示用输入框模拟 OCR，不请求真实屏幕捕获。" : "已关闭画面校准，按时间播放。");
    renderBar();
  });
  const calibrationNote = el("p", { class: "bar-note", text: state.bar.calibration
    ? "演示用输入框模拟画面识别；真实应用此时才请求屏幕捕获并选择区域。连续 10 秒无命中会标“仅按时间”。"
    : "默认按时间播放，不请求屏幕捕获，也不需要选择字幕区域。不显示对齐警告。" });
  body.append(el("div", {}, [calibration, calibrationNote]));

  if (state.bar.calibration) {
    const fuzzy = el("div", { class: "bar-grid" }, [
      el("div", { class: "bar-field" }, [
        el("label", { text: "画面识别文字（模糊匹配，模拟 OCR 输入）" }),
        el("input", { type: "text", id: "bar-ocr-input", placeholder: "例如 Welcome back to the harbor" })
      ])
    ]);
    fuzzy.append(el("div", { class: "bar-field" }, [
      el("label", { text: "校准" }),
      el("button", { type: "button", class: "ghost-btn", text: "按识别结果校准时钟", onclick: () => {
        const input = $("#bar-ocr-input");
        if (!state.bar.loaded) { toast("先导入字幕。"); return; }
        const result = calibrateBar(input.value);
        if (result.match) {
          state.bar.time = result.cue.start / 1000;
          state.bar.pointer = result.index;
          state.bar.lastMatchAt = state.bar.time;
          state.bar.misses = 0;
          state.bar.status = "已按识别校准";
          toast(`命中第 ${result.index + 1} 条，时钟已校准到该条起点。`);
        } else {
          state.bar.misses += 1;
          state.bar.status = state.bar.misses >= 2 ? "字幕可能不对应" : "未唯一匹配，保持当前时钟";
          toast(result.reason || "未能唯一匹配，保持当前时钟。");
        }
        renderBar();
      } })
    ]));
    body.append(fuzzy);
  }

  const styleGrid = el("div", { class: "bar-grid" }, [
    rangeField("宽度", 360, 1200, 10, state.bar.width, (v) => { state.bar.width = v; renderBar(); }),
    rangeField("字号", 0.85, 1.6, 0.05, state.bar.fontScale, (v) => { state.bar.fontScale = v; renderBar(); }),
    rangeField("不透明度", 40, 100, 1, state.bar.opacity, (v) => { state.bar.opacity = v; renderBar(); })
  ]);
  const colorField = el("div", { class: "bar-field" }, [
    el("label", { text: "文字色" }),
    el("select", { onchange: (e) => { state.bar.textColor = e.target.value; renderBar(); } }, [
      el("option", { value: "follow_theme", text: "跟随主题", selected: state.bar.textColor === "follow_theme" }),
      el("option", { value: "white", text: "白", selected: state.bar.textColor === "white" }),
      el("option", { value: "black", text: "黑", selected: state.bar.textColor === "black" }),
      el("option", { value: "warm_yellow", text: "暖黄", selected: state.bar.textColor === "warm_yellow" })
    ])
  ]);
  styleGrid.append(colorField);
  body.append(styleGrid);

  const cueList = el("div", { class: "bar-cue-list" });
  if (state.bar.loaded) {
    state.bar.cues.forEach((cue, i) => {
      cueList.append(el("div", { class: `bc-row${barCueNow() === cue ? " now" : ""}`, "data-i": i, onclick: () => { state.bar.time = cue.start / 1000; syncBarPointer(); renderBar(); } }, [
        el("time", { text: `${fmtMs(cue.start)}` }),
        el("span", { text: `${cue.source}${cue.target ? ` / ${cue.target}` : ""}` })
      ]));
    });
  } else {
    cueList.append(el("p", { class: "insp-hint", text: "尚未导入字幕。" }));
  }
  body.append(cueList);
  body.append(el("p", { class: "bar-note", text: "规则：默认按时间播放；开启画面校准后，指针在附近 6 条内模糊匹配，唯一性不足保持当前时钟；连续两条对不上标“字幕可能不对应”；连续 10 秒无命中标“仅按时间”。" }));
}

function rangeField(label, min, max, step, value, onInput) {
  const out = el("span", { class: "insp-hint", text: String(value) });
  const input = el("input", {
    type: "range", min, max, step, value,
    oninput: (event) => { out.textContent = event.target.value; }
  });
  input.addEventListener("change", () => onInput(Number(input.value)));
  return el("div", { class: "bar-field" }, [el("label", {}, [`${label} `, out]), input]);
}

function calibrateBar(text) {
  const needle = String(text || "").trim();
  if (!needle) return { match: false, reason: "先输入画面识别到的文字。" };
  const cues = state.bar.cues;
  const pointer = state.bar.pointer;
  const candidates = [];
  for (let i = Math.max(0, pointer - 1); i <= Math.min(cues.length - 1, pointer + 4); i++) {
    const cue = cues[i];
    const score = similarity(needle, cue.source) - Math.min(0.3, Math.abs(state.bar.time - cue.start / 1000) / 30 * 0.2);
    candidates.push({ index: i, cue, score });
  }
  candidates.sort((a, b) => b.score - a.score);
  const best = candidates[0];
  const second = candidates[1];
  if (!best || best.score < 0.82) return { match: false, reason: `相似度 ${best ? best.score.toFixed(2) : "0.00"} 低于 0.82，保持当前时钟。` };
  if (second && best.score - second.score < 0.1) return { match: false, reason: "最佳候选不够唯一，视为歧义，保持当前时钟。" };
  return { match: true, cue: best.cue, index: best.index };
}

/* ------------------------------------------------------------------ init -- */

function bindGlobals() {
  $("#link-form").addEventListener("submit", (event) => {
    event.preventDefault();
    submitLink();
  });
  const dropZone = $("#view-launcher");
  const handleDrop = async (event) => {
    event.preventDefault();
    dropZone.classList.remove("is-dragging");
    const files = event.dataTransfer?.files;
    if (!files || !files.length) return;
    if (files.length > 1) { toast("每次处理一个来源。"); return; }
    const file = files[0];
    const name = file.name;
    if (/\.srt$/i.test(name)) {
      try {
        const cues = parseSRT(await file.text()).map((cue) => ({ ...cue, versions: [], stale: false }));
        startJob("subtitle", { title: name, cues, untranslated: true });
      } catch (error) { toast(`字幕无法解析：${error.message}`); }
      return;
    }
    if (/\.(wav|mp3|m4a|flac)$/i.test(name)) {
      startJob("audio", { title: name, cues: SAMPLE_AUDIO.map((c, i) => ({ ...c, id: i + 1, sourceKind: "本地转写", stale: false, versions: [{ target: c.target, label: "初译（模拟）", at: nowISO() }] })) });
      return;
    }
    if (/\.pdf$/i.test(name)) { startJob("screen", { title: name, variant: "pdf" }); return; }
    if (/\.(png|jpe?g|webp)$/i.test(name)) { startJob("screen", { title: name, variant: "image" }); return; }
    if (/\.(mp4|mkv|webm|mov)$/i.test(name)) {
      startJob("video", { title: name, video: { ...SAMPLE_VIDEO.local, title: name, info: `本地文件摘要：${name} · 演示未解码` }, path: "local" });
      return;
    }
    toast("拖入 SRT、音频、图片、PDF 或视频。");
  };
  dropZone.addEventListener("dragover", (event) => { event.preventDefault(); dropZone.classList.add("is-dragging"); });
  dropZone.addEventListener("dragleave", () => dropZone.classList.remove("is-dragging"));
  dropZone.addEventListener("drop", handleDrop);

  $("#link-input").addEventListener("keydown", (event) => {
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      submitLink();
    }
  });
  $("#open-history").addEventListener("click", openHistory);
  $("#open-settings").addEventListener("click", () => openSettings("general"));
  $("#doc-back").addEventListener("click", resetToLauncher);
  $("#mode-history-back").addEventListener("click", resetToLauncher);
  $("#mode-history-new").addEventListener("click", () => openMode(state.currentMode));
  $("#doc-inspector-btn").addEventListener("click", () => setInspector(!state.inspectorOpen));
  $("#inspector-close").addEventListener("click", () => setInspector(false));
  $("#doc-export-btn").addEventListener("click", () => {
    if (!state.doc) return;
    setInspector(true);
    requestAnimationFrame(() => $("#inspector-export")?.scrollIntoView({ block: "start" }));
  });
  $("#history-search").addEventListener("input", (event) => {
    state.historyQuery = event.target.value;
    renderHistory();
  });

  document.addEventListener("keydown", (event) => {
    const meta = event.metaKey || event.ctrlKey;
    if (meta && event.key.toLowerCase() === "j") {
      event.preventDefault();
      openHistory();
      return;
    }
    if (meta && event.key === ",") {
      event.preventDefault();
      openSettings(state.settingsCategory || "general");
      return;
    }
    if (event.key === "Escape") {
      if (closeTopOverlay()) { event.preventDefault(); return; }
      if (state.inspectorOpen) { setInspector(false); event.preventDefault(); }
    }
  });
}

function submitLink() {
  const raw = $("#link-input").value.trim();
  if (!raw) { toast("先输入一个网页链接。"); return; }
  let url;
  try { url = new URL(raw); } catch { toast("链接格式不正确，请粘贴完整的 http/https 地址。"); return; }
  if (!/^https?:$/.test(url.protocol)) { toast("只接受 HTTP/HTTPS 网页链接。"); return; }
  if (url.hostname === "localhost" || /^(127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(url.hostname)) {
    toast("不接受本机或内网地址。"); return;
  }
  if (raw.split(/\s+/).length > 1) { toast("每次只处理一个来源。"); return; }
  $("#link-input").value = "";
  startJob("web", { title: url.hostname + " · 网页正文", url: raw });
}

function ensureDemoModelsReady() {
  for (const id of ["llm", "asr"]) {
    models[id].status = "ready";
    models[id].progress = 100;
    models[id].demo = true;
  }
  persistSettings();
}

function runDemoRoute(demo) {
  if (demo === "bar") {
    openBarWithCues(makeCuesFromSample());
    return true;
  }
  ensureDemoModelsReady();
  if (demo === "subtitle") {
    startJob("subtitle", { title: "harbor-morning.srt", cues: makeCuesFromSample() });
    return true;
  }
  if (demo === "audio") {
    startJob("audio", { title: "studio-take-03.wav", cues: makeAudioCues() });
    return true;
  }
  if (demo === "web") {
    startJob("web", { title: SAMPLE_WEB.title, url: "https://example.com/slow-mornings" });
    return true;
  }
  if (demo === "voice") {
    startJob("voice", { title: "模拟录音 · 系统声音 · 00:24", cues: makeAudioCues() });
    return true;
  }
  if (demo === "screen-text") {
    startJob("screen", { title: "屏幕选区 · 站台告示", variant: "text" });
    return true;
  }
  if (demo === "comic") {
    startJob("screen", { title: "comic-page-04.png", variant: "comic" });
    return true;
  }
  if (demo === "pdf") {
    startJob("screen", { title: "field-notes.pdf", variant: "pdf" });
    return true;
  }
  if (demo === "video-link") {
    startJob("video", { title: SAMPLE_VIDEO.link.title, video: SAMPLE_VIDEO.link, path: "link" });
    return true;
  }
  if (demo === "video-local") {
    startJob("video", { title: SAMPLE_VIDEO.local.title, video: SAMPLE_VIDEO.local, path: "local" });
    return true;
  }
  return false;
}

function applyQueryParams() {
  const params = new URLSearchParams(window.location.search);
  const demo = params.get("demo");
  if (demo && runDemoRoute(demo)) return;
  const mode = params.get("mode");
  if (mode && MODE_FEATURES.includes(mode)) openModeHistory(mode);
  if (params.get("bar") === "1") openBar();
  const settingsTarget = params.get("settings");
  if (settingsTarget) {
    const category = settingsTarget === "models" ? "general" : "language";
    const focusId = settingsTarget === "models" ? "models-section" : settingsTarget === "glossary" ? "glossary-section" : settingsTarget === "privacy" ? "privacy-section" : null;
    openSettings(category, focusId);
  }
  if (params.get("panel") === "history") openHistory();
}

renderModes();
setTheme(settings.theme);
renderTaskDock();
bindGlobals();
applyQueryParams();
if (!overlayStack.length && !$("#view-launcher").hidden) $("#link-input").focus();


