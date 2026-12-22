# 扫描结果快速进入目录 — 设计规格

> 日期：2026-12-22
> 主题：在扫描结果与推荐迁移列表中一键用 Windows 资源管理器打开目录
> 状态：设计已确认，待实现

## 背景

扫描分析页的目录树只展示目录路径与大小，用户想查看或清理某个目录里的具体文件时，只能手动复制路径再打开资源管理器。推荐迁移区也只有“定位”（在树内展开并滚动），无法直接进入实际目录。

## 已确认的关键决策

| 决策点 | 选择 |
|--------|------|
| “进入目录”的含义 | 用 Windows 资源管理器打开该目录 |
| 入口位置 | 扫描树表每行的操作列 + 推荐迁移列表每条 |
| 行内入口形式 | 文件夹图标按钮，悬停提示“在资源管理器中打开” |
| 是否支持双击行 | 否，仅按钮触发，避免误操作 |
| 打开方式 | `ShellExecuteW` + `explore` verb，路径直接取自扫描结果显示的原始值，不规范化 |
| 失败反馈 | 在扫描页显示“无法打开目录：…”提示，不清空扫描结果 |

## 后端设计

### `win32::open_directory(path: &Path)`

- 校验路径：非空、不含 NUL、绝对路径、存在且为目录；不合法时返回可读错误。
- 使用 `ShellExecuteW(None, "explore", lpFile = path, None, None, SW_SHOWNORMAL)` 打开目录。
- 返回值大于 32 视为成功；否则返回带 Win32 返回 code 的错误。
- 返回值分类抽成纯函数，便于单元测试且不实际启动资源管理器。
- 非 Windows 平台提供返回错误的 stub。

### `commands::open_directory(path: String) -> AppResult<()>`

- 调用 `win32::open_directory`，失败统一映射为 `AppError::Win32`。
- 在 `lib.rs` 的 `generate_handler!` 注册 `commands::open_directory`。

### 测试

- 纯函数：ShellExecute 返回值分类（成功/失败边界）。
- 路径校验：空路径、相对路径、含 NUL、不存在、目标是文件均拒绝；存在的临时目录通过校验。
- 不在自动化测试中实际启动资源管理器。

## 前端设计

### IPC

- `src/ipc/invoke.ts` 新增 `openDirectory(path: string) => invoke<void>('open_directory', { path })`。

### ScanView.vue

- 目录树每行操作列增加文件夹图标按钮（`data-testid="open-<encodeURIComponent(path)>"`），`aria-label="打开目录"`，`title="在资源管理器中打开"`；与已有的迁移/查看链接入口并排展示，不可访问节点也保留该按钮。
- “推荐迁移”列表每条在“定位”旁增加“打开目录”按钮（`data-testid="open-rec-<encodeURIComponent(path)>"`）。
- 本地 `openError` 状态：
  - 每次点击先清空；
  - 成功无提示；
  - 失败时设置 `无法打开目录：<message>`，在页面顶部已有错误提示位置下方显示 `notice notice-error`；
  - 不修改扫描快照、展开状态、高亮或迁移记录。
- 操作列用 flex 容器排列按钮，补充局部样式。

### 前端测试

- 点击行内按钮调用 `ipc.openDirectory` 并传入该节点 path。
- 点击推荐列表按钮调用 `ipc.openDirectory` 并传入推荐节点 path。
- 打开失败时显示错误提示且不销毁树表内容。
- 不可访问节点同样存在打开入口。

## 非目标

- 不在应用内新增目录下钻视图 / 面包屑导航。
- 不新增右键菜单或双击打开。
- 不新增文件级查看或清理操作。
