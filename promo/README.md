# promo/ — 大禹磁盘管理器宣传片

成片：`out/dayu-disk-manager-promo.mp4`（1920×1080 / 30fps / 约 78.8s / H.264 + AAC）
海报：`out/poster.png`

## 目录结构

```
promo/
├─ out/
│  ├─ dayu-disk-manager-promo.mp4   # 成片
│  ├─ promo-preview.gif             # README 顶部自动播放的无声高光预览（29.7s / 720p / 12fps）
│  └─ poster.png                    # 封面帧（01:14 定格）
├─ src/
│  ├─ stage.html / stage.js         # 确定性时间轴舞台（window.__seek(t) 逐帧驱动）
│  ├─ icon.png                      # 应用图标
│  ├─ shots/                        # 真实 UI 截图（由 capture 工具生成，2x）
│  └─ audio/                        # 配音分段 vo-0..6.mp3、配乐与混音预览
├─ tools/
│  ├─ mock-tauri.js                 # 浏览器内模拟 Tauri IPC，让真实 Vue 界面跑起来
│  ├─ capture.py                    # 截取扫描/预检/软链接/历史/设置等页面
│  ├─ capture_stages.py             # 逐阶段定格截取迁移进度（复制…清理）
│  ├─ make_thumbs.py                # 生成治理卡片缩略图
│  ├─ make_music.py                 # 合成配乐+音效，与配音混音（ducking/断电静音）
│  ├─ make_preview_gif.py           # 从成片截取高光片段生成 README 预览 GIF
│  └─ render_frames.py              # Playwright 逐帧截图 → ffmpeg 编码 → 混流成片
├─ script.md                        # 分镜脚本、旁白、时间轴、音效点
└─ README.md
```

## 重新生成

```powershell
# 0) 前置：node/pnpm、python + playwright(chromium)、numpy、Pillow、ffmpeg 在 PATH 中；系统已装 Noto Sans SC、Bahnschrift 字体

# 1) 截取真实界面（需要 Vite dev server）
pnpm dev    # 另开一个终端，http://localhost:1420
python promo/tools/capture.py
python promo/tools/capture_stages.py
python promo/tools/make_thumbs.py

# 2) 合成配乐并混入配音（配音 vo-0..6.mp3 已随仓库提交；如需重录可替换后重跑）
python promo/tools/make_music.py      # 输出 %TEMP%\dayu-promo\audio\mix.wav 及 src/audio/mix.mp3

# 3) 启动静态服务并逐帧渲染成片
python -m http.server 8765 --bind 127.0.0.1 --directory promo/src
python promo/tools/render_frames.py   # 2364 帧 → out/dayu-disk-manager-promo.mp4

# 4) 生成 README 内嵌预览动图（GitHub README 不能直接内嵌仓库 MP4，用无声高光 GIF 自动播放）
python promo/tools/make_preview_gif.py  # → out/promo-preview.gif（720px / 12fps / 约 5 MB）
```

`render_frames.py` 支持 `--start/--end` 渲染片段、`--no-audio` 只出视频、`--crf` 调质量。

## 设计说明

- **画面**：深色（痛点/品牌/透明链接/收尾）与浅色（产品功能）交替；配色沿用应用主色 `#147ef5`，辅以图标中的青色 `#38c6e8`、琥珀 `#f5b335` 与告警红 `#ff5a4f`。
- **真实界面**：所有产品截图都由真实的 Vue 3 界面渲染（`mock-tauri.js` 在 Chromium 里模拟 `__TAURI_INTERNALS__` 的 IPC 与事件），不是手绘 mock；示例数据中的路径/用户名/容量为演示数据。
- **确定性渲染**：`stage.js` 暴露 `window.__seek(t)`，所有动画状态由时间 `t` 直接计算（含粒子、水波、镜头推拉、光标与点击环），因此逐帧截图与实时播放结果一致。
- **音频**：`make_music.py` 用 NumPy 合成 102.3 BPM、D 大调的配乐（Pad／Pluck 琶音／Bass／鼓组／Bell）与音效；按旁白包络对配乐做 ducking，并在 42.2s "突然断电"处做短暂静音再回升。
