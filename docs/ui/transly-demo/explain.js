/* 译界功能说明页：目录、架构总览与步骤动画。
   功能内容全部来自共享目录 ./catalog.js，本页不复制第二份功能清单。 */

const THEME_KEY = 'transly-explain-theme';
const REDUCED_MOTION = window.matchMedia('(prefers-reduced-motion: reduce)');
const THEME_BUTTONS = Array.from(document.querySelectorAll('[data-theme-value]'));

const GROUPS = [
  { title: '系统', ids: ['architecture'] },
  { title: '六个功能', ids: ['subtitle', 'audio', 'web', 'voice', 'screen', 'video'] },
  { title: '界面与设置', ids: ['bar', 'models', 'glossary', 'privacy', 'history'] },
];

const ENTRY = {
  subtitle: { href: 'index.html?mode=subtitle', label: '打开「字幕」入口' },
  audio: { href: 'index.html?mode=audio', label: '打开「音频」入口' },
  web: { href: 'index.html?mode=web', label: '打开「链接」入口' },
  voice: { href: 'index.html?mode=voice', label: '打开「语音」入口' },
  screen: { href: 'index.html?mode=screen', label: '打开「屏幕」入口' },
  video: { href: 'index.html?mode=video', label: '打开「视频」入口' },
  bar: { href: 'index.html?bar=1', label: '打开字幕条示意' },
  models: { href: 'index.html?settings=models', label: '打开设置 · 模型与运行' },
  glossary: { href: 'index.html?settings=glossary', label: '打开设置 · 术语表' },
  privacy: { href: 'index.html?settings=privacy', label: '打开设置 · 隐私' },
  history: { href: 'index.html?panel=history', label: '打开历史面板' },
};

const ARCH_LAYERS = [
  {
    name: '受信 WebView',
    tag: '只持有视图状态',
    body: '启动器、结果文档、检查器、设置与历史都是这里的投影。用户动作只发送受限 command。',
    owns: '渲染视图；订阅快照与增量事件；维护当前文档的滚动、选中与抽屉状态。',
    not: '不保存 canonical Job、Document、凭据、原始 URL、绝对路径或模型地址。',
    flow: '受限 command ↓ · 摘要与有界事件 ↑',
  },
  {
    name: 'app 组装层（Rust / Tauri）',
    tag: '唯一任务裁决者',
    body: '窗口、托盘与 command 注册都在这里，任务创建、恢复、取消与结果提交也由这里收口。',
    owns: '校验输入与文件授权；固定任务快照；驱动 Stage 图；把已核验单元交 store 原子提交。',
    not: '不对 WebView 暴露 shell、socket、原始日志或模型细节。',
    flow: '阶段请求 ↓ · 校验后的摘要与事件 ↑',
  },
  {
    name: 'core · store · runtime · capture',
    tag: '四个同层 crate',
    body: '四者由 app 组装，禁止互相引用。',
    owns: 'core 维护 Stage 图、合法迁移、指纹与字幕条时钟；store 只有一条写线程，持有 SQLite WAL 与 Asset 原子提交；runtime 管理进程、队列、单 GPU 租约与模型安装；capture 提供选区、剪贴板、音频与屏幕区域。',
    not: 'store 不决定业务，runtime 不写数据库，capture 不持有任务状态。',
    flow: 'JSONL 控制 ↓ · 阶段结果与字节流 ↑',
  },
  {
    name: 'Python engine',
    tag: '提取与识别',
    body: '字幕解析、ASR、OCR、PDF、网页提取、图像处理与画面字幕抽帧都在这一层。',
    owns: '执行获准的阶段并返回带 job_id、generation 与 unit_key 的结果；跟踪取消令牌。',
    not: '不写 SQLite、不选全局资源、不启动 llama、不下载模型、不接触云 API key。',
    flow: '并列进程：Rust 分别驱动 Python 与 llama，Python 不调用模型',
  },
  {
    name: 'llama-server',
    tag: '单模型单 slot',
    body: '本地翻译由 Rust 发起请求，只服务当前获准模型。',
    owns: '加载当前模型权重与 KV；按单 slot 推理并流式返回译文与用量。',
    not: '不拥有 Document、Job、模型目录或重试决策。',
  },
];

const PHASES = [
  {
    title: '准备来源',
    text: '选择文件、提交链接、抓取选区或录制声音。Rust 校验授权、固定任务快照，持久文件先成为 Asset。',
  },
  {
    title: '识别与整理',
    text: '解析字幕、转写音频、OCR 画面或提取正文。Python 返回带稳定 ID 的单元，Rust 校验几何、顺序与版本后再提交。',
  },
  {
    title: '翻译',
    text: '关键词先算，命中项保留原文。其余文本带上下文与术语交给本地模型，译文按句对齐。',
  },
  {
    title: '检查与完成',
    text: '字幕 QA、图像回填或文档装配。只有原子产物落盘才显示成功，失败保留已完成部分。',
  },
];

const STAGE_CHAINS = {
  subtitle: 'ingest → parse_subtitle → segment → screen_keywords → translate → reflow_subtitles → export → cleanup',
  audio: 'ingest → vad → transcribe → segment → screen_keywords → translate → reflow_subtitles → export → cleanup',
  web: 'resolve_link → extract_web → fetch_images → segment → screen_keywords → translate → export → cleanup',
  voice: 'capture_audio → ingest → vad → transcribe → segment → screen_keywords → translate → reflow_subtitles → export → cleanup',
  screen: 'capture_input →（文本直接 segment；图像 detect_text → ocr → segment）→ screen_keywords → translate →（图像 repair_image → typeset）→ export → cleanup',
  video: 'ingest → probe_media →（命中即停：字幕轨 ｜ 图形轨 ｜ 画面字幕 ｜ 音频转写；双路时 merge_cues）→ segment → screen_keywords → translate → reflow_subtitles → export → cleanup',
};

const STEP_STAGES = {
  subtitle: [
    'ingest → parse_subtitle',
    'segment（按句与上下文切分）',
    'screen_keywords → translate',
    'reflow_subtitles → export → cleanup',
  ],
  audio: [
    'ingest → vad → transcribe',
    'segment',
    'screen_keywords → translate',
    'reflow_subtitles → export → cleanup',
  ],
  web: [
    'resolve_link → extract_web',
    'fetch_images → segment',
    'screen_keywords → translate（图片子任务另有 detect_text → ocr）',
    'export → cleanup（图片子任务含 repair_image → typeset）',
  ],
  voice: [
    'capture_audio → ingest',
    'vad → transcribe',
    'segment → screen_keywords → translate',
    'reflow_subtitles → export → cleanup',
  ],
  screen: [
    'capture_input',
    '文本直接 segment；图像 detect_text → ocr → segment',
    'screen_keywords → translate',
    '图像 repair_image → typeset，然后 export → cleanup',
  ],
  video: [
    'ingest → probe_media',
    '命中即停：字幕轨 / 图形轨 / 画面字幕 / 音频转写',
    '双路时 merge_cues；然后 segment → screen_keywords → translate（可选润色是用户显式触发的逐条文本改写，不改时间码，不是 Stage）',
    'reflow_subtitles → export → cleanup',
  ],
};

const SHARED_RULES = [
  '同一时刻只有一个重任务占用 GPU；后续任务排队并显示等待位置，不拒绝、不抢占。',
  '等待资源的阶段上限 64 个，第 65 个报 QUEUE_FULL；已提交单元不会丢失。',
  '模型缺失时进入等待并给出下载或导入，不自动联网，也不暗中转云。',
  '取消先停止再清理，已提交结果保留；迟到结果不会显示成新的成功。',
  '本地失败保留原文；视频任务在清理完成前不报告成功。',
];

const app = {
  features: [],
  byId: new Map(),
  ordered: [],
  navLinks: new Map(),
  sim: null,
};

/* ---------- 基础工具 ---------- */

function h(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props || {})) {
    if (value == null) continue;
    if (key === 'class') node.className = value;
    else if (key === 'text') node.textContent = value;
    else if (key === 'dataset') Object.assign(node.dataset, value);
    else if (key.startsWith('on') && typeof value === 'function') {
      node.addEventListener(key.slice(2).toLowerCase(), value);
    } else {
      node.setAttribute(key, String(value));
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child == null || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

function text(value, fallback = '') {
  if (typeof value === 'string' && value.trim()) return value.trim();
  if (typeof value === 'number') return String(value);
  if (Array.isArray(value)) {
    const joined = value.map((item) => text(item)).filter(Boolean).join('；');
    return joined || fallback;
  }
  return fallback;
}

function clear(node) {
  node.replaceChildren();
}

/* ---------- 主题 ---------- */

function applyTheme(value, persist) {
  if (!THEME_BUTTONS.some((button) => button.dataset.themeValue === value)) return;
  document.documentElement.dataset.theme = value;
  for (const button of THEME_BUTTONS) {
    button.setAttribute('aria-pressed', String(button.dataset.themeValue === value));
  }
  if (persist) {
    try {
      localStorage.setItem(THEME_KEY, value);
    } catch (error) { /* 隐私模式忽略 */ }
  }
}

function wireTheme() {
  const current = document.documentElement.dataset.theme || 'quiet';
  applyTheme(current, false);
  for (const button of THEME_BUTTONS) {
    button.addEventListener('click', () => applyTheme(button.dataset.themeValue, true));
  }
}

/* ---------- 目录 ---------- */

function normalizeFeatures(raw) {
  const list = [];
  const seen = new Set();
  for (const item of Array.isArray(raw) ? raw : []) {
    if (!item || typeof item !== 'object') continue;
    const id = typeof item.id === 'string' ? item.id.trim() : '';
    if (!id || seen.has(id)) continue;
    seen.add(id);
    list.push(item);
  }
  return list;
}

function normalizeSteps(raw) {
  return (Array.isArray(raw) ? raw : [])
    .filter((step) => step && typeof step === 'object')
    .map((step, index) => ({
      title: text(step.title, `第 ${index + 1} 步`),
      plain: text(step.plain, '这一步在本机推进，具体动作见下方职责。'),
      frontend: text(step.frontend, 'WebView 只渲染投影，不持有任务状态。'),
      backend: text(step.backend, '由 Rust 主进程与本地运行时推进这一步。'),
    }));
}

function groupOf(id) {
  for (const group of GROUPS) {
    if (group.ids.includes(id)) return group.title;
  }
  return '其他';
}

function buildNav() {
  const rail = document.querySelector('.rail');
  clear(rail);

  const linkFor = (id, title) => {
    const link = h('a', {
      class: 'rail__link',
      href: `#${id}`,
      'data-nav': id,
      text: title,
    });
    app.navLinks.set(id, link);
    return link;
  };

  const placed = new Set();

  for (const group of GROUPS) {
    const entries = [];
    for (const id of group.ids) {
      if (id === 'architecture') {
        entries.push(linkFor(id, '架构总览'));
        placed.add(id);
        continue;
      }
      const feature = app.byId.get(id);
      if (!feature) continue;
      entries.push(linkFor(id, text(feature.title, id)));
      placed.add(id);
    }
    if (!entries.length) continue;
    rail.append(
      h('div', { class: 'rail__group' },
        h('p', { class: 'rail__group-title', text: group.title }),
        entries,
      ),
    );
  }

  const leftovers = app.features.filter((feature) => !placed.has(feature.id));
  if (leftovers.length) {
    rail.append(
      h('div', { class: 'rail__group' },
        h('p', { class: 'rail__group-title', text: '其他' }),
        leftovers.map((feature) => linkFor(feature.id, text(feature.title, feature.id))),
      ),
    );
  }
}

function setActiveNav(id) {
  for (const [navId, link] of app.navLinks) {
    if (navId === id) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  }
}

/* ---------- 路由 ---------- */

function currentViewId() {
  const raw = window.location.hash.replace(/^#\/?/, '').split(/[?&]/)[0];
  if (!raw) return 'architecture';
  try {
    return decodeURIComponent(raw);
  } catch (error) {
    return 'architecture';
  }
}

function route() {
  if (!app.features.length) return;
  stopSimulation();
  const id = currentViewId();
  const feature = app.byId.get(id);
  const view = document.getElementById('view');
  clear(view);

  if (feature) {
    renderFeature(feature, view);
    setActiveNav(feature.id);
    document.title = `${text(feature.title, feature.id)} · 译界功能说明`;
  } else {
    renderArchitecture(view);
    setActiveNav('architecture');
    document.title = '译界 Transly · 功能说明';
  }

  view.focus({ preventScroll: true });
  window.scrollTo(0, 0);
}

/* ---------- 功能页 ---------- */

function renderFeature(feature, view) {
  const steps = normalizeSteps(feature.steps);
  const title = text(feature.title, feature.id);

  const meta = h('div', { class: 'feature__meta' },
    h('span', { class: 'feature__badge', text: groupOf(feature.id) }),
    h('span', { class: 'feature__badge', text: `id · ${feature.id}` }),
    h('span', { class: 'feature__badge', text: `${steps.length} 个步骤` }),
  );

  const head = h('header', { class: 'feature__head' },
    meta,
    h('h1', { text: title }),
    h('p', { class: 'lead', text: text(feature.summary, '这个功能的输入、处理与输出都在本机完成。') }),
  );

  const io = h('div', { class: 'io' },
    h('section', { class: 'io__card' },
      h('h2', { text: '输入' }),
      h('p', { text: text(feature.input, '由用户主动选择一个来源。') }),
    ),
    h('section', { class: 'io__card' },
      h('h2', { text: '输出' }),
      h('p', { text: text(feature.output, '结果以文档呈现，可检查原文与译文。') }),
    ),
  );

  const sim = buildSimulation(steps, STEP_STAGES[feature.id] || []);
  view.append(head, io, sim.el);
  sim.start();

  const limits = (Array.isArray(feature.limits) ? feature.limits : [])
    .map((item) => text(item))
    .filter(Boolean);
  if (limits.length) {
    view.append(
      h('section', { class: 'limits' },
        h('h2', { text: '边界与不做的事' }),
        h('ul', {}, limits.map((item) => h('li', { text: item }))),
      ),
    );
  }

  const entry = resolveEntry(feature);
  if (entry) {
    view.append(
      h('footer', { class: 'cta' },
        h('div', { class: 'cta__copy' },
          h('h2', { text: entry.label }),
          h('p', { class: 'cta__hint' },
            h('span', { text: '在交互原型中查看对应界面：' }),
            h('code', { text: entry.href }),
          ),
        ),
        h('a', { class: 'btn btn--primary', href: entry.href, target: '_blank', rel: 'noopener' }, entry.label),
      ),
    );
  }

  const pager = buildPager(feature.id);
  if (pager) view.append(pager);
}

function resolveEntry(feature) {
  const custom = feature.demo || feature.demoHref || feature.href;
  if (custom && typeof custom === 'object' && typeof custom.href === 'string' && custom.href.trim()) {
    return {
      href: custom.href.trim(),
      label: text(custom.label, text(feature.demoLabel, '在原型中打开')),
    };
  }
  if (typeof custom === 'string' && custom.trim()) {
    let href = custom.trim();
    if (href.startsWith('?')) href = `index.html${href}`;
    return { href, label: text(feature.demoLabel, '在原型中打开') };
  }
  const fallback = ENTRY[feature.id];
  if (!fallback) return null;
  return { href: fallback.href, label: fallback.label };
}

function buildPager(id) {
  const index = app.ordered.findIndex((feature) => feature.id === id);
  if (index < 0) return null;
  const prev = app.ordered[index - 1];
  const next = app.ordered[index + 1];
  if (!prev && !next) return null;
  const link = (feature, suffix) => {
    if (!feature) return h('span', {});
    return h('a', { href: `#${feature.id}` },
      h('span', { text: suffix }),
      h('strong', { text: text(feature.title, feature.id) }),
    );
  };
  return h('nav', { class: 'pager', 'aria-label': '相邻功能' },
    link(prev, '上一个'),
    link(next, '下一个'),
  );
}

/* ---------- 步骤动画 ---------- */

function buildSimulation(steps, stageNotes = []) {
  const safeSteps = steps.length ? steps : [{ title: '无步骤数据', plain: '功能目录没有提供步骤。', frontend: '', backend: '' }];

  const nodes = safeSteps.map((step, index) => h('li', { class: 'node' },
    h('span', { class: 'node__idx', text: String(index + 1).padStart(2, '0') }),
    h('span', { class: 'node__title', text: step.title }),
    h('span', { class: 'node__state', text: '待处理' }),
  ));

  const fill = h('span', { class: 'rail-fill' });
  const rail = h('span', { class: 'rail-line', 'aria-hidden': 'true' }, fill);
  const dot = h('span', { class: 'packet__dot' });
  const chip = h('span', { class: 'packet__chip' });
  const packet = h('div', { class: 'packet', 'aria-hidden': 'true' }, dot, chip);
  const nodeList = h('ol', { class: 'pipe__nodes' }, nodes);
  const canvas = h('div', { class: 'pipe__canvas' }, rail, nodeList, packet);
  const track = h('div', {
    class: 'pipe',
    tabindex: '0',
    role: 'group',
    'aria-label': `步骤轨道，共 ${safeSteps.length} 步，左右方向键切换`,
  }, canvas);

  const counter = h('span', { class: 'sim__counter' });
  const stepTitle = h('h3', { text: safeSteps[0].title });
  const plain = h('p', { class: 'sim__plain' });
  const frontend = h('p');
  const backend = h('p');

  const playBtn = h('button', { type: 'button', class: 'btn btn--primary', 'aria-pressed': 'false', text: '播放' });
  const nextBtn = h('button', { type: 'button', class: 'btn', text: '下一步' });
  const resetBtn = h('button', { type: 'button', class: 'btn', text: '重置' });

  const stageText = h('code');
  const stageLine = h('p', { class: 'sim__stages', hidden: '' },
    h('span', { text: '对应 Stage：' }),
    stageText,
  );

  const panel = h('div', { class: 'sim__panel' },
    h('div', { class: 'sim__step-head' }, counter, stepTitle),
    plain,
    stageLine,
    h('div', { class: 'resp' },
      h('section', { class: 'resp__card' },
        h('h3', { text: '前端 · WebView' }),
        frontend,
      ),
      h('section', { class: 'resp__card' },
        h('h3', { text: '后端 · Rust 与本地运行时' }),
        backend,
      ),
    ),
  );

  const sim = h('section', { class: 'sim', 'aria-label': '数据流示意' },
    h('div', { class: 'sim__head' },
      h('h2', { text: '数据怎么走' }),
      h('div', { class: 'sim__controls' }, playBtn, nextBtn, resetBtn),
    ),
    track,
    h('p', { class: 'sim__caption', text: '点「播放」看数据依次穿过每一步。示意动画只展示数据在哪一层被处理，不会真的调用模型、网络或文件。' }),
    panel,
  );

  let current = 0;
  let timer = 0;
  let playing = false;

  function position() {
    const activeNode = nodes[current];
    if (!activeNode) return;
    const railTop = rail.offsetTop;
    const x = activeNode.offsetLeft + activeNode.offsetWidth / 2;
    const firstX = nodes[0].offsetLeft + nodes[0].offsetWidth / 2;
    const railStart = rail.offsetLeft;

    fill.style.left = `${Math.max(0, firstX - railStart)}px`;
    fill.style.width = `${Math.max(0, x - firstX)}px`;
    dot.style.transform = `translate3d(${x}px, ${railTop + 1}px, 0) translate(-50%, -50%)`;

    chip.textContent = safeSteps[current].title;
    chip.style.maxWidth = `${Math.min(180, Math.max(96, canvas.offsetWidth / 3))}px`;
    const chipWidth = chip.offsetWidth;
    const minX = chipWidth / 2 + 8;
    const maxX = canvas.offsetWidth - chipWidth / 2 - 8;
    const chipX = maxX < minX ? x : Math.min(Math.max(x, minX), maxX);
    chip.style.transform = `translate3d(${chipX}px, ${railTop - 10}px, 0) translate(-50%, -100%)`;
  }

  function setStep(next) {
    current = Math.min(Math.max(0, next), safeSteps.length - 1);
    nodes.forEach((node, index) => {
      node.classList.toggle('is-done', index < current);
      node.classList.toggle('is-active', index === current);
      const state = node.querySelector('.node__state');
      if (state) state.textContent = index < current ? '已完成' : index === current ? '当前' : '待处理';
      if (index === current) node.setAttribute('aria-current', 'step');
      else node.removeAttribute('aria-current');
    });

    const step = safeSteps[current];
    counter.textContent = `第 ${current + 1} 步 / 共 ${safeSteps.length} 步`;
    stepTitle.textContent = step.title;
    plain.textContent = step.plain;
    const stageNote = stageNotes[current] || '';
    stageLine.hidden = !stageNote;
    stageText.textContent = stageNote;
    frontend.textContent = step.frontend;
    backend.textContent = step.backend;

    nextBtn.disabled = current >= safeSteps.length - 1;
    resetBtn.disabled = current === 0 && !playing;
    position();

    const activeNode = nodes[current];
    const target = activeNode.offsetLeft - (track.clientWidth - activeNode.offsetWidth) / 2;
    track.scrollTo({
      left: Math.max(0, target),
      behavior: REDUCED_MOTION.matches ? 'auto' : 'smooth',
    });
  }

  function stop() {
    playing = false;
    if (timer) {
      window.clearInterval(timer);
      timer = 0;
    }
    playBtn.textContent = '播放';
    playBtn.setAttribute('aria-pressed', 'false');
    resetBtn.disabled = current === 0;
  }

  function play() {
    if (playing) {
      stop();
      return;
    }
    if (current >= safeSteps.length - 1) setStep(0);
    playing = true;
    playBtn.textContent = '暂停';
    playBtn.setAttribute('aria-pressed', 'true');
    resetBtn.disabled = false;
    timer = window.setInterval(() => {
      if (current >= safeSteps.length - 1) {
        stop();
        return;
      }
      setStep(current + 1);
    }, 2000);
  }

  function next() {
    stop();
    if (current < safeSteps.length - 1) setStep(current + 1);
  }

  function prev() {
    stop();
    if (current > 0) setStep(current - 1);
  }

  playBtn.addEventListener('click', play);
  nextBtn.addEventListener('click', next);
  resetBtn.addEventListener('click', () => {
    stop();
    setStep(0);
  });

  track.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowRight') {
      event.preventDefault();
      next();
    } else if (event.key === 'ArrowLeft') {
      event.preventDefault();
      prev();
    } else if (event.key === 'Home') {
      event.preventDefault();
      stop();
      setStep(0);
    } else if (event.key === 'End') {
      event.preventDefault();
      stop();
      setStep(safeSteps.length - 1);
    }
  });

  const observer = new ResizeObserver(() => position());
  observer.observe(canvas);

  app.sim = {
    stop,
    start() {
      setStep(current);
    },
    destroy() {
      stop();
      observer.disconnect();
    },
  };

  return { el: sim, start: app.sim.start };
}

function stopSimulation() {
  if (!app.sim) return;
  app.sim.destroy();
  app.sim = null;
}

/* ---------- 架构总览 ---------- */

function renderArchitecture(view) {
  const head = h('header', { class: 'feature__head' },
    h('h1', { text: '一套流水线，六个入口' }),
    h('p', { class: 'lead', text: '六个功能不是六套系统。WebView 只画界面，Rust 持有任务、数据库与资源，Python 做提取与识别，llama-server 做本地翻译。用户看到的步骤只是进度投影，真正执行的是按功能组合的 Stage 序列。' }),
  );

  const layers = h('ol', { class: 'layers' });
  ARCH_LAYERS.forEach((layer, index) => {
    const bodyId = `layer-body-${index}`;
    const body = h('div', { class: 'layer__body', id: bodyId, hidden: '' },
      h('p', { text: layer.body }),
      h('dl', {},
        h('dt', { text: '负责' }), h('dd', { text: layer.owns }),
        h('dt', { text: '不负责' }), h('dd', { text: layer.not }),
      ),
    );
    const toggle = h('span', { class: 'layer__toggle', 'aria-hidden': 'true', text: '＋' });
    const button = h('button', {
      type: 'button',
      class: 'layer__head',
      'aria-expanded': 'false',
      'aria-controls': bodyId,
      onclick: () => {
        const open = button.getAttribute('aria-expanded') === 'true';
        button.setAttribute('aria-expanded', String(!open));
        body.hidden = open;
        toggle.textContent = open ? '＋' : '－';
      },
    },
      h('span', { class: 'layer__no', text: String(index + 1) }),
      h('span', { class: 'layer__name', text: layer.name }),
      h('span', { class: 'layer__tag', text: layer.tag }),
      toggle,
    );
    layers.append(h('li', { class: 'layer' }, button, body));
    if (index < ARCH_LAYERS.length - 1) {
      layers.append(h('li', { class: 'layer__flow', 'aria-hidden': 'true', text: layer.flow }));
    }
  });

  const phases = h('ol', { class: 'phases' },
    PHASES.map((phase, index) => h('li', { class: 'phase' },
      h('span', { class: 'phase__no', text: String(index + 1).padStart(2, '0') }),
      h('h3', { text: phase.title }),
      h('p', { text: phase.text }),
    )),
  );

  const chains = h('section', { class: 'chains' },
    h('h2', { text: '真实 Stage 序列' }),
    h('p', { class: 'small muted', text: '四个用户步骤只是进度投影；真正执行的是下面这些 Stage，来自技术方案的六条管线。' }),
    h('dl', { class: 'chain-list' },
      GROUPS[1].ids.map((id) => {
        const feature = app.byId.get(id);
        if (!feature) return null;
        return h('div', { class: 'chain' },
          h('dt', { text: text(feature.title, id) }),
          h('dd', {}, h('code', { class: 'chain__code', text: STAGE_CHAINS[id] || '—' })),
        );
      }),
    ),
    h('p', { class: 'small muted', text: '字幕条是会话而不是 Job：导入 SRT 后立即按一个时钟播放，只有内存中的 cue 表与时钟；画面识别校准是可选项，不写数据库。模型下载是操作状态，也不新增 Stage。' }),
  );

  const flows = h('div', { class: 'flows' },
    GROUPS[1].ids.map((id) => {
      const feature = app.byId.get(id);
      if (!feature) return null;
      return h('article', { class: 'flow-card' },
        h('h3', { text: text(feature.title, id) }),
        h('p', { class: 'flow-card__io', text: `输入：${text(feature.input, '用户主动提交一个来源')}` }),
        h('p', { class: 'flow-card__io', text: `输出：${text(feature.output, '结果文档')}` }),
        h('a', { href: `#${id}`, text: '查看流程' }),
      );
    }),
  );

  const rules = h('section', { class: 'rules' },
    h('h2', { text: '共用的资源与失败规则' }),
    h('ul', {}, SHARED_RULES.map((rule) => h('li', { text: rule }))),
  );

  const note = h('p', { class: 'note', text: '默认本地指内容推理在设备完成，不等于应用绝不联网：下载模型会访问模型源，网页与视频任务会访问来源站点；只有显式启用并选择 BYOK 时，才向该供应商发送本次待译文本。' });

  const cta = h('div', { class: 'cta' },
    h('div', { class: 'cta__copy' },
      h('h2', { text: '在交互原型里看六个入口' }),
      h('p', { class: 'cta__hint', text: '原型展示启动器、进度卡、结果文档、检查器、设置、历史与字幕条。' }),
    ),
    h('a', { class: 'btn btn--primary', href: './index.html', target: '_blank', rel: 'noopener' }, '打开交互原型'),
  );

  view.append(head, layers, phases, chains, h('h2', { text: '六个入口的输入与输出' }), flows, rules, note, cta);
}

/* ---------- 启动 ---------- */

function renderError(message) {
  const view = document.getElementById('view');
  const rail = document.querySelector('.rail');
  if (rail) clear(rail);
  clear(view);
  view.append(
    h('div', { class: 'error-card' },
      h('h1', { text: '目录不可用' }),
      h('p', { class: 'lead', text: message }),
    ),
  );
}

async function boot() {
  wireTheme();
  const skip = document.querySelector('.skip-link');
  if (skip) {
    skip.addEventListener('click', (event) => {
      event.preventDefault();
      document.getElementById('view').focus();
    });
  }
  try {
    const module = await import('./catalog.js');
    const raw = module.FEATURES
      || module.features
      || (Array.isArray(module.default) ? module.default : module.default && module.default.FEATURES);
    app.features = normalizeFeatures(raw);
  } catch (error) {
    renderError('缺少共享目录 ./catalog.js。说明页的功能列表、输入输出与步骤均由该文件提供，本页不维护第二份副本。');
    return;
  }

  if (!app.features.length) {
    renderError('catalog.js 已加载，但没有可用的 FEATURES。请确认导出名与字段格式。');
    return;
  }

  for (const feature of app.features) app.byId.set(feature.id, feature);
  app.ordered = GROUPS.slice(1).flatMap((group) => group.ids)
    .map((id) => app.byId.get(id))
    .filter(Boolean);
  for (const feature of app.features) {
    if (!app.ordered.includes(feature)) app.ordered.push(feature);
  }

  buildNav();
  window.addEventListener('hashchange', route);
  route();
}

boot();
