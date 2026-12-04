# 后端流程图

这 8 张 SVG 从 [后端流程](../../../backend-flows.md) 的 Mermaid 源图导出，并由 `mmdc` 实际渲染验证。源图的文字与后端流程文档保持一致；修改流程时先改 Markdown，再重新导出。

| 文件 | 内容 |
|---|---|
| `01-system-architecture.svg` | WebView、Rust app、store、runtime、Python engine、llama-server 的调用方向 |
| `02-subtitle-flow.svg` | 字幕解析、翻译、重排、导出 |
| `03-audio-flow.svg` | 音频 VAD、转写、翻译、字幕 |
| `04-web-flow.svg` | 正文提取、图片子任务、阅读结果 |
| `05-speech-recording-flow.svg` | 录制临时 WAV、停止入队、转写与保存 |
| `06-capture-flow.svg` | 截图、图片、漫画、PDF 与回填 |
| `07-video-flow.svg` | 文本轨、图形轨、画面字幕、音频转写的判定与合并 |
| `08-subtitle-bar-session.svg` | SRT 挂载、时钟、可选画面校准 |

重新生成：

```bash
mmdc -i <源.mmd> -o docs/ui/evidence/diagrams/<名称>.svg -b white
```
