# 设计文档 38：Desktop 区域截屏与标注（类似微信 Alt+A）

**版本**：1.1（2026-12-13；明确 `+` 菜单与热键双入口）
**状态**：草案（待实现）
**前置**：[设计文档 14 · Desktop App](./14-desktop-app.md) · [ADR-046 统一附件条目](../../adr/zh/ADR-046-unified-attachment-entries.md)
**English counterpart**：[Design Doc 38](../en/38-desktop-screenshot-capture.md)

> 中文文档为 source of truth，英文 counterpart 按约定同 commit 维护。
>
> 本文只约束 **Desktop App** 内的截屏 / 标注 / 交回链路。Gateway、Runtime、
> 附件上传协议**不改**；完成后的图片走既有聊天附件管道。

---

## 1. 定位与已定范围

用户用**全局快捷键**或聊天输入框 **`+` 菜单里的「截屏」项**唤起同一套截屏层：
框选屏幕区域 → 在选区内标注（矩形框 / 箭头 / 文字）→ 确认后**同时**：

1. 把合成后的 PNG **挂到当前聊天输入框**的待发送附件托盘；
2. 把同一份 PNG **写入系统剪贴板**（可在其它应用 Ctrl+V）。

| 决策项 | 取值 |
|--------|------|
| 平台 | **三平台**：Windows / macOS / Linux（Desktop Tauri 目标） |
| 标注 | **含**：矩形框、箭头、文字（颜色 / 粗细；撤销） |
| 完成后交回 | **输入框 + 剪贴板**（两者都做，同一份像素） |
| 唤起入口 | **双入口**：① 全局热键；② 聊天 composer `+` 菜单「截屏」 |
| 默认快捷键 | Windows / Linux: `Alt+S`；macOS: `⌥S`（可在设置中改；菜单项旁展示；避开微信 `Alt+A`；关 Overlay 前先聚焦主窗，避免 Alt 抢焦点） |
| 产品边界 | 仅 Desktop；Mobile / 无头 Runtime **不做** |

**不做（本设计非目标）：**

- 马赛克、自由画笔、形状填充、表情贴纸（可后续 P2）
- 录屏 / GIF
- 截完自动发送（必须停在输入框，由用户点发送）
- 调用系统 Snipping Tool / 外挂截图软件（体验与标注不可控）
- Gateway / Runtime 侧任何新 API

---

## 2. 现状与复用

| 已有能力 | 位置 | 本功能怎么用 |
|----------|------|--------------|
| Ctrl+V 贴图进聊天 | [`pasteDetect.ts`](../../../apps/acowork-desktop/src/components/chat/pasteDetect.ts) | 不改；剪贴板写入后用户仍可在别处粘贴 |
| 把图塞进当前输入框 | [`chatComposerBridge.ts`](../../../apps/acowork-desktop/src/lib/chatComposerBridge.ts) `attachImageToChatComposer` | 确认截屏后的**主交回路径** |
| Blob → 临时文件 | Tauri `save_clipboard_blob` | Exec 会话上传路径可继续走它；Chat 会话直接 `File` |
| 透明主窗经验 | `tauri.conf.json` `transparent` | Overlay 窗复用同一套透明能力 |
| 区域裁切 UX 参考 | [`imageCrop.ts`](../../../apps/acowork-desktop/src/components/editor/imageCrop.ts) | 仅参考交互，**不是**抓屏 |

**缺口（本设计新增）：** 全局热键、`ComposerPlusMenu`「截屏」行、多屏抓取、
透明选区 Overlay、标注合成层、写 PNG 到剪贴板、Overlay 窗口生命周期。

---

## 3. 用户流程

```
入口 A：用户按全局热键（默认 Alt+S / ⌥S）
入口 B：聊天输入框 `+` → 「截屏」（关闭菜单后立刻开截屏）
        │
        ▼  （两条入口汇合到同一 Rust API：screenshot_start）
Rust：抓取所有显示器位图 → 拼虚拟桌面坐标系
        │
        ▼
打开 / 显示 Screenshot Overlay 窗（always-on-top、无边框、跨屏）
        │
        ├─ Esc / 右键 → 取消，关闭 Overlay，不写剪贴板、不挂输入框
        │
        ▼
拖拽橡皮筋选区（可微调手柄）→ 松手进入标注态
        │
        ├─ 工具：矩形 / 箭头 / 文字；颜色；粗细；撤销
        ├─ Esc → 回到选区态（清空标注）或二次 Esc 取消整次截屏
        │
        ▼
确认（Enter / 工具栏「完成」/ 双击选区）
        │
        ▼
合成 PNG（选区位图 ⊕ 矢量标注栅格化）
        │
        ├─► 写系统剪贴板（image/png）
        └─► File("screenshot-{ts}.png") → attachImageToChatComposer
                │
                ▼
        关闭 Overlay；若有挂载中的聊天输入框 → 出现附件 chip
        （无挂载输入框时：仅剪贴板成功，可选 toast「已复制到剪贴板」）
```

### 3.1 `+` 菜单入口（与热键等价）

落点：既有 [`ComposerPlusMenu.tsx`](../../../apps/acowork-desktop/src/components/chat/ComposerPlusMenu.tsx)
根级（level 1），与「附件」同级——点一下即关闭菜单并 `invoke("screenshot_start")`
（或调用薄封装 `startScreenshot()`），**不再**开子面板。

| 项 | 约定 |
|----|------|
| 文案 | `chatPanel.plusScreenshot`（中文「截屏」/ 英文 `Screenshot`） |
| 图标 | 截屏语义图标（如 `Crop` / `Aperture`）；与 `Paperclip` 并列 |
| 快捷键提示 | 行尾展示当前绑定（如 `Alt+S`），随设置变更刷新 |
| 出现范围 | **所有**挂了 `ComposerPlusMenu` 的 composer：1:1 Chat、群聊、Exec |
| 禁用态 | 与「附件」一致：`inputDisabled` / 只读会话时灰掉，不唤起 |
| 与热键关系 | **同一动作**；菜单不注册第二套抓屏逻辑 |

热键在「当前没有打开任何聊天」时仍可用（仅剪贴板交回）；菜单项只在
composer 可见时出现，这是预期差异，不是缺陷。

输入框目标规则（与现有 bridge 一致）：

- **当前屏幕上已挂载的那个 composer**（1:1 / 群聊 / Exec 三选一，Tab 只显示一个）
  接收 `acowork:chat-composer-request`；
- 无 composer 挂载时不报错，剪贴板侧仍成功（仅热键路径会碰到）。

---

## 4. 架构

全部落在 `apps/acowork-desktop`。不穿过 Gateway。

```
┌──────────────────────────────────────────────────────────────────┐
│ Desktop (Tauri v2)                                               │
│                                                                  │
│  ┌─ Rust ─────────────────────────────────────────────────────┐  │
│  │ global-shortcut  →  screenshot::start()                    │  │
│  │                                                            │  │
│  │ capture/{windows,macos,linux}.rs                           │  │
│  │   · 枚举显示器 · 抓位图 · 逻辑坐标 / DPI 归一              │  │
│  │                                                            │  │
│  │ overlay window (label: "screenshot")                       │  │
│  │   · transparent · always_on_top · fullscreen virtual desk  │  │
│  │                                                            │  │
│  │ clipboard_write_image(png_bytes)                           │  │
│  │   · 与既有 get_clipboard_file_paths / save_clipboard_blob  │  │
│  │     并列，平台 FFI                                         │  │
│  └───────────────────────────┬────────────────────────────────┘  │
│                              │ IPC + 事件                        │
│  ┌─ WebView (Overlay) ───────▼────────────────────────────────┐  │
│  │ ScreenshotOverlayApp                                       │  │
│  │   RegionSelect → AnnotateCanvas → Confirm                  │  │
│  │   工具：rect / arrow / text；undo stack                    │  │
│  └───────────────────────────┬────────────────────────────────┘  │
│                              │ confirm → png bytes               │
│  ┌─ WebView (Main) ──────────▼────────────────────────────────┐  │
│  │ attachImageToChatComposer(File)                            │  │
│  │   → 既有 upload → attachment chip                          │  │
│  └────────────────────────────────────────────────────────────┘  │
└──────────────────────────────────────────────────────────────────┘
```

### 4.1 进程 / 窗口模型

| 窗口 | label | 职责 |
|------|-------|------|
| 主窗 | 现有 | 正常 UI；确认后接收 bridge 事件 |
| 截屏 Overlay | `screenshot` | Windows 启动时预建，平时**停在屏幕外**（不 `hide()`：隐藏会丢掉已绘制表面，再显示时那几帧是透明的“洞”，会透出后面的其他应用）；确认/取消后移回屏幕外。**其他平台不预建**：由需要它的那次抓屏创建，确认/取消后 `hide()` —— 屏外窗口在 macOS 不算隐藏，屏幕排列变化时 AppKit 会把它放回显示器上（事故：一块无会话可关的 “Capturing…” 框长时间挡住用户界面） |

约束：

- Overlay **独立 WebView 入口**（例如 `screenshot.html` / 路由 `#/screenshot`），
  不加载整套 App shell，避免热键唤起时拖慢。
- 单实例：热键在 Overlay 已开时再次按下 → 取消当前会话并重新抓屏（或忽略；
  **定案：重新抓屏**，避免卡住旧帧）。
- 主窗最小化 / 托盘时热键仍须生效（全局快捷键，不依赖主窗 focus）。

### 4.2 模块分层

| 层 | 模块（建议路径） | 职责 |
|----|------------------|------|
| Rust 平台 | `src-tauri/src/screenshot/capture/{windows,macos,linux}.rs` | 多屏抓取、DPI |
| Rust 编排 | `src-tauri/src/screenshot/mod.rs` | 热键回调、开窗、传帧、关窗 |
| Rust 剪贴板 | `src-tauri/src/commands/clipboard.rs` 增补 | `write_clipboard_image` |
| Overlay UI | `src/screenshot/`（React 小子树） | 选区 + 标注 + 工具栏 |
| 合成 | `src/screenshot/compose.ts` | Canvas 栅格化 → PNG Blob |
| 入口（菜单） | `ComposerPlusMenu` 根级新行 + 共享 `startScreenshot()` | 与热键共用 Rust `screenshot_start` |
| 交回 | 主窗监听 `screenshot-done` 或 Overlay 直接 invoke 后由 Rust emit 到主窗 | `attachImageToChatComposer` + 已写剪贴板 |
| 设置 | Settings 快捷键页 | 读写可配置热键；冲突提示；菜单旁快捷键文案同源 |

---

## 5. 关键设计

### 5.1 唤起入口：热键 + `+` 菜单

两条入口必须调用**同一个** `screenshot_start`（或前端 `startScreenshot()` → 该命令），
禁止分叉两套抓屏/开窗逻辑。

**全局热键**

- 引入 `tauri-plugin-global-shortcut`（或等价 OS 注册），在 Desktop 启动时注册。
- 默认：`Alt+S`（Win/Linux）、`Option+S`（macOS）。避开微信常用的 `Alt+A`。
- 可配置；持久化到既有 Desktop store（与其它设置同级）。
- 注册失败（被占用）：设置页红字提示 + toast；功能可改键后重试，不阻塞启动；
  **菜单项仍可用**（热键失败不关掉菜单入口）。
- 与应用内 `Alt+F` / `Alt+N`（树面板）共存：全局热键在**未聚焦**时也触发；
  主窗聚焦且焦点在输入控件时，Overlay 仍应弹出（微信行为），输入框不吞掉 Alt+S。
  实现上以**系统级热键**为准，不依赖前端 `keydown`。

**Composer `+` 菜单**

- 根级增加「截屏」行（见 §3.1）；点击 → 关菜单 → `startScreenshot()`。
- 三个 composer 表面凡渲染 `ComposerPlusMenu` 的都要露出该行（Chat /
  Group / Exec），不要只做 Exec。
- `onPickScreenshot` 与现有 `onPickAttachments` 同型：父组件传入、菜单只负责触发。
- i18n：`chatPanel.plusScreenshot`；快捷键 hint 读设置 store，不硬编码 `Alt+S`。

### 5.2 多屏抓取与坐标系

统一使用 **逻辑像素坐标系**（与 Tauri / WebView CSS 像素对齐）：

1. 枚举显示器（位置、size、scale_factor）；**单位按平台不同**：macOS 的
   `CGDisplayBounds` 已是逻辑点，Windows / Linux 给的是物理像素。换算只在
   `monitor_logical_rect` 一处做，系数取 `MONITOR_GEOMETRY_IS_LOGICAL`
   （在 2x 屏上再除一次 scale_factor 会把 Overlay 缩成四分之一屏）；
2. 每屏抓**物理像素**位图；
3. Overlay 用一张「虚拟桌面」画布：各屏 bitmap 按逻辑坐标摆放；命中测试与
   选区矩形一律用逻辑坐标；窗口定位同样用 `LogicalPosition` / `LogicalSize`，
   保证窗口视口与帧数据的逻辑尺寸一致；
4. 导出时按选区从各屏物理图裁切并拼接，再按目标缩放合成到 PNG
  （导出分辨率 = 选区覆盖的物理像素，避免糊）。

平台抓取后端（实现选型，可替换但接口稳定）：

| OS | 首选 API | 备注 |
|----|----------|------|
| Windows | DXGI Desktop Duplication；失败回退 GDI `BitBlt` | 混 DPI 必测 |
| macOS | `CGDisplayCreateImage` / ScreenCaptureKit | 需 Screen Recording 权限；首次系统弹窗 |
| Linux | X11：`XGetImage`；Wayland：门户 `xdg-desktop-portal` Screenshot / 区域协议 | Wayland 无全局任意区域抓取时，降级为「交互式门户选区」或提示权限；**标注仍在 Overlay 内完成**（若门户只返回已裁图，则跳过自研选区步，直接进标注） |

Linux Wayland 降级策略必须在 UI 上可感知（横幅：「系统仅允许门户截屏」），
避免静默失败。

### 5.3 Overlay 交互

**Capturing 态（帧未到）**

- 必须**随时可关**：Overlay 是一块盖住整个桌面的置顶窗，而 Esc 只在窗口拿到键盘焦点时才生效（没有会话时它不会拿到）。所以该态至少要有三条出口：点击 / 右键任意位置即取消；Rust 已宣告开拍却迟迟没有帧时按超时（10s）自动取消；未开拍的空闲预热窗口（仅 Windows 有）不装超时。
- 超时由 Rust 的「开拍 / 帧就绪」通告触发，帧一到即撤；不要按「进过 loading 态」计时。

**选区态**

- 帧就绪后**立即**以整块虚拟桌面为默认选区，画出全屏选框（描边 / 手柄用设置里的全局高亮色 `--color-accent`，对齐微信：见到框即知已进入截屏）；工具栏同步出现，可直接「完成」截全屏。
- 鼠标拖出新橡皮筋时，全屏默认框消失，仅保留新选区；单击 / 过短拖拽则恢复全屏默认框。
- 全屏暗化（半透明黑罩，选区外）；四角 / 边手柄微调；非默认选区时显示宽×高（逻辑像素）。
- 跨屏选区允许（矩形可跨 monitor 边界）。
- 工具栏**可拖动**：按住工具条空白处拖走，位置夹在视口内；按钮上的按下仍是点击，不会拖走。工具栏默认贴在选区下方，挡住待标注区域时用户自己挪开（微信同款）。

**标注态**

| 工具 | 行为 |
|------|------|
| 矩形 | 拖拽描边矩形；不填充（或极浅填充，默认描边） |
| 箭头 | 起点→终点直线 + 箭头头部；长度过短忽略 |
| 文字 | 点击落点 → 行内输入（IME 可用）→ Enter/失焦提交；Esc 放弃当前编辑 |
| 撤销 | Ctrl+Z / 工具栏；栈深 ≥ 50 |
| 颜色 / 粗细 | 预设色板 + 2–3 档线宽 |

标注数据为**矢量列表**叠在选区位图上；确认时一次性栅格化，避免导出糊边策略分叉。

**确认 / 取消**

| 动作 | 结果 |
|------|------|
| Enter / 「完成」/ 双击 | 合成 → 剪贴板 + 输入框 → 关 Overlay |
| Esc（标注态） | 清标注，回选区态 |
| Esc（选区态）/ 右键 | 整次取消 |
| Overlay 失焦被其它全屏抢走 | 保持 always-on-top；若 OS 强制失去置顶，下一次热键重建 |

### 5.4 合成与交回

```
compose(selection_bitmap, annotations[]) → PNG bytes
  ├─ write_clipboard_image(bytes)          // Rust，必须先于或并行于 bridge
  └─ new File([bytes], `screenshot-${ts}.png`, { type: "image/png" })
         → attachImageToChatComposer(file) // 主窗
```

不变量：

1. **同一份像素**写剪贴板与挂输入框，禁止两条路径各自再编码导致色差。
2. 文件名 `screenshot-{unix_ms}.png`，与现有粘贴截图命名风格一致。
3. 体积受既有附件上限约束（PRD / ADR-046 / 50 MiB 预检）；超大选区在合成后
   若超限 → toast 失败，**仍写剪贴板**（剪贴板不受聊天上传上限绑死），输入框不挂。
4. Gateway 上传、缩略图、发送 `attachment_ids` —— **零改动**，走 composer 既有路径。

### 5.5 权限与隐私

| 平台 | 权限 |
|------|------|
| macOS | Screen Recording；设置页链到系统偏好 |
| Windows | 一般无需额外能力；企业策略禁用 DXGI 时走 GDI 回退 |
| Linux | X11 通常可用；Wayland 依赖 portal，按发行版差异处理 |

**macOS 屏幕录制授权（一次性，必须自己兜底）**：系统只会在第一次请求时弹一次
授权框，之后无论允许还是被关掉都不再询问，抓屏静默失败（`xcap` 分不清"没权限"
和"屏幕上没内容"）。因此 `src-tauri/src/screenshot/permission.rs` 在**任何窗口
创建之前**先判 `CGPreflightScreenCaptureAccess`：

| 状态 | 行为 |
|------|------|
| 已授权 | 正常抓屏 |
| 本进程尚未请求过 | 交给系统弹框（`CGRequestScreenCaptureAccess`，同时把 ACowork 注册进「屏幕录制」列表），**我们自己不弹任何东西**——系统弹框旁边出现我们的 overlay 或报错会抢走它的焦点，macOS 记为拒绝，此后永不再问 |
| 请求过且仍被拒 | 发 `desktop://screenshot-permission` → `ScreenPermissionDialog`：分步引导 +「打开系统设置」深链 +「我已打开」实时复查；撤销不能再问，这是唯一恢复路径 |

截屏位图**只活在本机内存 / 临时 Overlay**；确认后 PNG 进入剪贴板与聊天上传
（用户显式动作）。取消则丢弃帧，不落盘。

调试日志不得 dump 位图像素。

---

## 6. Tauri / 工程触点

| 项 | 变更 |
|----|------|
| Cargo / npm | 增加 `tauri-plugin-global-shortcut`（及前端绑定） |
| `capabilities/default.json` | Overlay 建窗、always-on-top、global-shortcut、剪贴板写图 |
| `tauri.conf.json` | 注册 `screenshot` 窗口模板（或运行时 `WebviewWindow::new`） |
| 主入口 | 启动时 `register_screenshot_hotkey()`；监听配置变更重新注册 |
| 前端路由 / 入口 | Overlay 专用轻量 bundle，避免拖入主应用全部 store |
| 设置 UI | 「快捷键 → 截屏」；冲突与 macOS 权限说明 |

建议 IPC 命令（命名可微调，语义冻结）：

| Command | 方向 | 说明 |
|---------|------|------|
| `screenshot_start` | FE/热键 → Rust | 抓屏并显示 Overlay（热键直接调 Rust，不经 FE） |
| `screenshot_get_frame` | Overlay → Rust | 取当前虚拟桌面帧元数据 + 资源句柄 / 路径 |
| `screenshot_confirm` | Overlay → Rust | 传入 PNG bytes（或 Overlay 写临时文件路径）；Rust 写剪贴板并 emit 主窗 |
| `screenshot_cancel` | Overlay → Rust | 关窗丢帧 |
| `write_clipboard_image` | 任意 → Rust | 底层写 PNG；亦可被其它功能复用 |

主窗事件：`desktop://screenshot-ready`（payload：临时路径或由主窗再 `read` 成 File）。
**定案倾向**：Rust 写剪贴板成功后，把 PNG 落到 `%TEMP%/acowork-shot-*.png`，
主窗用既有读文件 / `convertFileSrc` + `fetch` → `File` → `attachImageToChatComposer`；
随后删除临时文件。避免把数 MB base64 塞进 IPC。

---

## 7. 分阶段交付

| 阶段 | 范围 | 验收 |
|------|------|------|
| **M1** | Win：热键 + `+` 菜单「截屏」+ 单/多屏选区 + 确认 → 剪贴板 + 输入框（**无标注**） | Alt+S 与菜单均可闭环；混 DPI 双屏 |
| **M2** | 标注：矩形 / 箭头 / 文字 + 撤销 + 色/粗细 | 导出图含标注；撤销正确 |
| **M3** | macOS + Linux 抓取与热键；权限文案；Wayland 降级 | 三平台冒烟；设置页可改键；菜单 hint 跟随 |
| **M4** | 打磨：手柄微调、跨屏选区、失败 toast、快捷键冲突、性能（大屏 4K/5K） | 无主路径回归 |

M1 即可对内试用；**对外宣称「微信级」以 M2+M3 为准**。

---

## 8. 测试计划（摘要）

| 类 | 用例 |
|----|------|
| 热键 | 主窗聚焦 / 失焦 / 托盘；改键；占用失败提示；失败后菜单仍可开截屏 |
| `+` 菜单 | Chat / Group / Exec 三表面均有「截屏」；点击关菜单并开 Overlay；禁用态与附件一致；hint 随改键更新 |
| 抓取 | 单屏；双屏并排；混 100%/150% DPI；主屏在副屏右侧（负坐标） |
| 选区 | 最小尺寸；全屏；跨屏；Esc 取消不留剪贴板残留（相对本次写入） |
| 标注 | 三工具组合；IME 中文；撤销到底；空选区禁止确认 |
| 交回 | 有 composer：chip 出现且剪贴板可粘到画图；无 composer：仅剪贴板 + toast |
| 上限 | 超大 PNG 触发上传预检失败时剪贴板仍可用 |
| 回归 | 既有 Ctrl+V 贴图、拖放、paperclip 上传三路径不变 |

自动化：纯函数（坐标变换、合成边界、热键解析）单测；Overlay 交互以组件测 +
手工多屏清单为主（CI 无真实多屏）。

---

## 9. 替代方案（未采纳）

| 方案 | 结论 |
|------|------|
| 只唤起系统截图工具 | 无标注、无「直接进输入框」闭环 |
| 主窗内全屏遮罩代替独立 Overlay | 主窗最小化 / 其它虚空桌面时不可用；多屏覆盖困难 |
| 标注在主窗二次编辑 | 多一步，打断微信式心流 |
| 截屏能力放进 Gateway | 违反 Desktop 边界；远程节点无权看本机屏 |

---

## 10. 开放问题

1. **Linux Wayland**：各发行版 portal 能力不一；M3 是否接受「部分环境仅门户选区、无自研橡皮筋」作为正式支持面，需产品点头。
2. **默认快捷键冲突**：Win 上其它软件占用 `Alt+A` 的比例；是否首启探测并建议备用键（如 `Ctrl+Shift+A`）。
3. **HDR / 色域**：DXGI 抓到的色是否需色彩管理后再显示；M1 可先 sRGB 假设，问题严重再开项。
4. **是否写 ADR**：若热键插件与 Overlay 窗口模型要进长期约束，实现前可补 `ADR-NNN-desktop-screenshot-overlay.md`；本设计文档足够开工时可后补。

---

## 11. 回滚

功能由 Desktop 独立开关（设置「启用截屏热键」，默认开）。关闭则不注册热键、
不建 Overlay。代码回滚为去掉 `screenshot/` 模块与插件依赖，不影响 Gateway /
附件协议 / 既有粘贴路径。
