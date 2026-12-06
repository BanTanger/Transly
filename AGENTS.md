# Transly / 译界

跨平台翻译工具：视频字幕、音频、网页正文、实时语音、图片/漫画、视频 ASR。
四端：Windows、macOS、Android、Web。

## Agent skills

### Issue tracker

Issues and specs live as GitHub issues in `BanTanger/Transly`, managed with the `gh` CLI.
See `docs/agents/issue-tracker.md`.

### Triage labels

Five canonical triage roles: `needs-triage`, `needs-info`, `ready-for-agent`,
`ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` + `docs/adr/`. See `docs/agents/domain.md`.

## Agent mode

非平凡任务（多文件改动、迁移、定位不清的 bug）先读 `skill://poteto-mode`，按它匹配的 playbook 执行；它负责读原则、开子代理和验证。简单问答、单命令操作不触发。
