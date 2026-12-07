# Transly 仿真验收结果

验收对象是 `docs/ui/transly-demo/` 的静态 Web 仿真，不代替产品安装包验收。机器可读结果在 `docs/ui/evidence/verification-report.json`，截图在 `docs/ui/evidence/screenshots/`。

## 运行条件

- 仓库根启动 `python3 -m http.server 4173 --bind 127.0.0.1`。
- 用 ego-browser 打开 `http://127.0.0.1:4173/docs/ui/transly-demo/index.html`。
- 自动验收命令：`ego-browser nodejs < scripts/verify-transly-demo.mjs`。
- 最近一次结果：22 项自动检查全部通过，0 失败；另补测 VTT、ASS、JSON 三种导出。仿真验证不等同 P28 双路合并或 P29 润色的真实产品验收。包含取消、输入校验和 BYOK 检查。

本页保留既有运行的场景编号，并非 `acceptance-matrix.md` 的逐项覆盖表。这里的 D03 对应基线 D06，D23 对应基线 D02a，D22b 属于基线 D22。基线 D03 的合法用户 SRT 保真、D07 的术语与重译、D24 的完整证据覆盖没有独立运行记录，仍为未验证；录像检查见本页“体验录像”。22 项通过不表示基线全部通过。

## 结果

| 场景 | 断言 | 证据 | 结果 |
|---|---|---|---|
| D01 | 首页 6 个模式；没有最近记录卡片墙；任务区空状态 | `01-launcher.png` | PASS |
| D02a | 点模式进入该来源历史；示例 SRT 解析、翻译并进入结果；任务行显示已完成 | `02-subtitle-result.png`、`01b-task-progress.png` | PASS |
| D03 | 检查器打开、296px、滚动归零、关闭无占位 | `03-inspector.png` | PASS |
| D05 | 编辑译文后导出 SRT，下载文件包含编辑文本 | 导出文件 458 bytes / 288 字符 | PASS |
| D05+ | 补充检查 VTT、ASS、JSON 下载 | 三个文件均可读，JSON 为 document_export | PASS |
| D04 | 非法 SRT 保留原面板并显示条目级持久错误 | `04-invalid-import.png` | PASS |
| D02b | 音频示例得到本地转写结果 | `05-audio-result.png` | PASS |
| D02c | 网页正文与缺图提示 | `06-web-result.png` | PASS |
| D02d | 截图、漫画、PDF 三种结果 | `07-screen-text.png`、`08-comic-result.png`、`09-pdf-result.png` | PASS |
| D02e | 链接视频不下载画面；本地视频标注画面识别 | `10-video-link.png`、`11-video-local.png` | PASS |
| D02f | 语音先录制、停止后出结果，不显示实时字幕 | `12-voice-recording.png`、`13-voice-result.png` | PASS |
| D16 | `⌘J` 打开历史并本地搜索 | `14-history.png` | PASS |
| D13/D14 | 字幕条按时间播放到 00:01 并显示当前句；开启校准后模糊输入命中，状态“已按识别校准” | `15-bar.png`；补充手测 | PASS |
| D15 | 设置 720×520、五分类；六个主题逐个切换为 quiet→liquid→paper→swiss→terminal→bento | `16-settings-general.png`；补充手测 | PASS |
| D17 | 缺模型卡出现，点击演示下载后自动继续 | `18-model-missing.png` | PASS |
| D08 | 取消后显示已取消，不打开结果文档 | `04b-cancelled.png` | PASS |
| D10 | 本机 URL 被拒绝，不创建任务 | 报告 detail | PASS |
| D18 | 保存 key 后只显示已配置，`localStorage` 不含 key | `18b-byok.png` | PASS |
| D19 | 设置 JSON 导出 197 bytes，不含 key、cookie 或 Provider | 导出文件 | PASS |
| D20/D21 | 说明页 12 个链接；视频步骤动画前进；重置可用 | `19-explain-architecture.png`、`20-explain-video.png` | PASS |
| D22 | 900px 宽窗口无横向溢出 | `21-narrow.png` | PASS |
| D22b | 字幕完整流程中无未处理 JS 错误 | 控制台注入监听 | PASS |
| D23 | 运行中任务“后台运行”回首页，任务行显示“任务正在处理中”，完成后变“已完成” | `01c-task-running.png` | PASS |

## 发现并修复的问题

| 问题 | 修复 | 复验 |
|---|---|---|
| 示例任务默认停在缺模型，用户看不到功能 | 演示模型默认就绪；缺模型改为显式开关 | D02a、D17 |
| 检查器打开时顶部被裁掉 | 打开时重置滚动，标题栏不覆盖内容 | D03 |
| 每条译文常驻虚线框，像一排焦点框 | 只在悬停和聚焦时出现边界 | 结果截图 |
| 字幕条关闭校准时仍显示“仅按时间” | 关闭时显示“按时间播放”，警告只在开启校准后出现 | D13/D14 |
| 非法 SRT 只有 2.2 秒 toast | 改为面板内持久错误并给重选文件动作 | D04 |
| 历史面板出现评审用说明文字 | 从产品界面移除 | D16 |
| PDF 只写“1 处溢出”，不指出页码 | 状态与页签标出第 2 页 | D02d |
| 自定义 SRT 只有“未翻译”，重译按钮无路可走 | 增加说明与示例入口；不伪造任意文本译文 | 自定义 SRT 手测 |

## 覆盖边界

以下只验证了 Web 交互，未验证真实产品能力：

- 模型翻译质量、吞吐、显存和 OOM 降级。
- 真实 ASR、OCR、PDF 解析质量。
- 系统声音、麦克风、屏幕捕获与系统权限。
- 原生置顶字幕条、鼠标穿透、托盘、全局快捷键。
- macOS 与 Windows 安装包的签名、进程清理和数据根保留。

这些仍由 `docs/spec.md` P01–P29、`docs/verification-plan.md` 和真实安装包验收承担。 仿真的 22 项不覆盖 P28 双路合并的数据正确性和 P29 润色的真实模型质量。

## 体验录像

- 交付文件：`docs/ui/evidence/video/transly-walkthrough.mp4`，78.2 秒，H.264，1240×804。
- PixPin 原始文件：`docs/ui/evidence/video/transly-walkthrough-pixpin-original.mp4`（功能段）与 `transly-walkthrough-home-pixpin-original.mp4`（首页段）。
- 录制说明与覆盖清单：`docs/ui/evidence/video/README.md`。
- 缩略图：`docs/ui/evidence/video/contact-sheet.png`。
- 已抽取开头、中段、结尾画面确认不是黑屏或静止占位；视频内容来自可见浏览器窗口，不使用截图拼接冒充操作。
