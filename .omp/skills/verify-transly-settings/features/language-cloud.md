# Language and cloud

The 语言 category: pick the source and target language, turn bilingual output on,
and configure an explicit cloud translation provider. The API key is held in the
OS credential store; it is never written to the database and never echoed back.

## Sub-features

- `LG-1` 源语言 popup (default 自动检测) and 目标语言 popup (default 简体中文).
- `LG-2` 双语对照 switch writing `settings.bilingual`.
- `LG-3` 云翻译服务: nine preset chips visible at once (Google 翻译（免费）,
  Microsoft 翻译（免费）, DeepSeek, OpenAI, Anthropic, Gemini, Google 翻译,
  Microsoft 翻译, 自定义; the active one is pressed), Base URL, 模型, 认证方式,
  API Key, and the 允许云端翻译 switch writing `settings.cloud_enabled`. The two
  免费 presets (`google-web`, `microsoft-edge`) are keyless: the API Key row and the
  删除密钥 button are absent, and saving reports `已保存，无需密钥` without writing a
  secret. Their note warns that the free endpoint is undocumented and can stop
  working at any time.
- `LG-4` The note under the heading: API Key 只保存在系统凭据中，不写入数据库，也不回显。

## How to get to it (user POV)

1. Open `Preferences` (launcher `设置` button or ⌘,).
2. Click `语言` in the left rail.

## Driving it with verify.mjs

**Preconditions:** instance up, doctor green, `verify.mjs window Preferences` set.

```bash
S=.cursor/skills/verify-transly/scripts/verify.mjs
node $S window Preferences
node $S ax click 语言
node $S ax dump | grep -E 'AXButton|AXPopUpButton|AXTextField|AXCheckBox'
# chips Google 翻译（免费） | Microsoft 翻译（免费） | DeepSeek | OpenAI | Anthropic
# | Gemini | Google 翻译 | Microsoft 翻译 | 自定义 ;
# 源语言 | 自动检测 ; 目标语言 | 简体中文 ; 双语对照 ; Base URL ; 模型 ;
# 认证方式 ; API Key ; 允许云端翻译
# (a 免费 preset hides API Key and 删除密钥; saving says 已保存，无需密钥)
node $S ax focus 双语对照
osascript -e 'tell application "System Events" to keystroke " "'
node $S db "SELECT json_extract(value_json,'$.bilingual') b, revision FROM settings"
```

Expected: `bilingual` flips 0→1 with `revision` +1; the popups keep their stored
labels after reopening the window.

## Gotchas

- The isolated launch injects the app's smoke provider profile: `Base URL`
  `http://127.0.0.1:<mock port>`, 模型 `verify-mock`, 认证方式 `x-api-key`. That is
  the harness's loopback stand-in (`scripts/mock-llm.mjs`), not user data. Never
  type a real key into this window; the adapter accepts the loopback URL on
  purpose for verification.
- The 认证方式 / 语言 popups open native menus on click; drive them only if you then
  read the reopened menu, and never assert the menu as a settings write. The 预设
  chips are plain buttons: click one by label and assert the pressed chip, not a
  menu.
- `允许云端翻译` defaults off. With it off, cloud requests are refused before the
  network; that refusal is the correct behaviour, not a broken provider.
- Typing into `Base URL` / `模型` / `API Key` uses `verify.mjs ax type-into <label> <text>`
  (clipboard paste); WKWebView ignores raw CGEvent keystroke typing.
