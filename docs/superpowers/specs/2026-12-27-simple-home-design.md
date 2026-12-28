# 一键腾空间首页（简化模式）— 设计规格

> 日期：2026-12-27
> 主题：面向完全不懂电脑的用户，新增默认“一键腾空间”首页，现有五页收进“高级模式”
> 状态：设计待确认

## 背景与目标

当前界面面向“懂一点电脑”的用户：五页结构、树形目录、术语（VSS 卷影快照、MFT、软链接、仓库、预检、阻断项）、原始路径与原始错误串。目标用户（给家里人装）打开后不知道点哪、看不懂在做什么。

本次目标：**完全不懂电脑的用户只需理解三步——一键腾空间 → 一键搬家 → 完成**。现有功能不删，收进“高级模式”开关后面。

### 用户已确认

- 目标人群：完全不懂电脑的人（如给家里人装）。
- 方向：方案 B——新增“一键腾空间”首页作为默认入口，现有五页保留为高级模式；VSS、预检、仓库路径全部后台化；需确认风险的目录（Steam、Docker 等 `auto_migrate=false` 预设）不进一键列表。

## 目标 / 非目标

### 目标

1. 启动即见：C 盘已用/总量/剩余 + 一个主按钮“一键给 C 盘腾空间”。
2. 扫描完直接给可搬清单（中文预设名 + 大小 + 一句安心提示），默认勾选，显示目标盘，一个按钮“一键搬家，腾出 X GB”。
3. 搬家过程用 4 步人话 + 百分比 + 已处理大小，可停止（二次确认，停止会安全回滚当前目录）。
4. 完成后显示：已腾出多少、C 盘现在剩多少、每个目录结果；失败项用人话说明原因。
5. 完成后提供“搬错了？恢复原状”，按本次成功条目逐个还原。
6. 失败不中断：单个目录失败跳过，继续搬剩下的，最后汇总。
7. 首页不出现：VSS、MFT、NTFS、软链接、仓库、预检、阻断项、原始路径、原始错误码。
8. 高级模式保留现有五个页面与行为不变。

### 非目标

- 不改扫描引擎、迁移/还原状态机、安全规则。
- 不改高级页面的文案与结构（仅新增导航开关）。
- 不做首次启动向导（目标盘选择直接放在首页清单里）。
- 不做自动更新流程改动。
- 不新增依赖。

### 反目标

- 一键列表绝不能包含 `autoMigrate === false` 的目录或非预设目录。
- 不能静默吞掉失败项：完成页必须逐个说明。
- 不能绕过预检：每个目录仍先 `precheckMigrate`，有阻断项就跳过并记入失败。

## 约束

- Tauri 2 + Vue 3 + Pinia + Rust；前端 vitest，后端 cargo test。
- 扫描沿用 `scanStore.scan('auto')`（含 MFT 失败自动降级文件系统扫描、失效自动重扫逻辑），不新写扫描。
- 迁移沿用 `precheckMigrate` / `startMigrate(migrationId, src, presetId, enableVss)` / `cancelMigrate`；进度事件 `dayu://progress`，taskId 为 `task-{migrationId}`；VSS 降级事件 `dayu://vss-degraded`。
- 还原沿用 `startRestore(migrationId, false)`，进度 taskId 为 `restore-{migrationId}`。
- 后端目前没有盘符枚举 / C 盘容量命令，需要新增。
- 后端 `start_migrate` / `start_restore` 共用 `state.cancel_token`，同一时刻只允许一个任务——首页按顺序逐个执行，天然满足。
- 浏览器预览（非 Tauri）下新命令需有兜底，不能白屏。
- 应用现状硬编码系统盘为 C：`scan_drive` 扫描根固定 `'C'`（commands.rs:334/368/383/430），`safety.rs:152` 要求仓库不能在 C 盘。本设计沿用该假设，`is_system = (letter == "C")`，不扩展非 C 系统盘。
- 迁移失败分可回滚与不可回滚两类：源目录改名后（`migrator.rs:151-167` 之后）的取消/失败可能留下 `OldPendingDelete` 记录、`*.dayu-old-*` 目录或待恢复 journal（`get_recovery_advice` 可查）。首页不能假设所有失败都已干净回滚。

## 方案取舍（已定）

| 方案 | 说明 | 取舍 | 结论 |
|------|------|------|------|
| A 原结构打磨 | 只改文案、补按钮 | 用户仍要面对树、五个标签页、VSS 勾选框；修不到根 | 否 |
| B 一键首页 + 高级模式 | 新默认首页，五页收进高级模式 | 家里人只需三步；高级功能零损失；工作量中等 | **选 B** |
| C B + 首次启动向导 | 首次多一步选目标盘 | 多一个步骤；首页内联目标盘下拉即可覆盖 | 否 |

## 已定决策

| 决策点 | 选择 | 来源 |
|--------|------|------|
| 默认入口 | `/` 重定向到 `/home`（新页面） | 方案 B |
| 一键列表范围 | `scanStore.recommended` 中 `autoMigrate === true` 的项 | 方案 B（用户确认） |
| 列表默认勾选 | 全部勾选，可取消 | 设计者决定（待用户确认） |
| 列表名称 | `config.presets` 中按 `matchedPreset` 查到 `preset.name`（如“微信文件”），查不到回退 `displayName` | 设计者决定 |
| 安心提示 | 按预设类别给一句：通讯类“搬走后聊天记录照常能看”，缓存/开发工具类“只是缓存，搬走不影响使用” | 设计者决定 |
| 目标盘自动选择 | 优先沿用 `config.repository` 所在盘（若为合格盘），否则选合格盘中剩余空间最大的 | 设计者决定 |
| 合格目标盘 | 固定盘（DRIVE_FIXED）、NTFS、非系统盘（非 C）、可访问 | 与 safety 预检一致 |
| 改目标盘 | 首页下拉选择，立即 `saveConfig`，`repository = "<盘>:/Migrated"`（保留其余配置字段） | 设计者决定 |
| 无合格目标盘 | 首页显示人话提示 + “去设置”按钮，主按钮禁用 | 设计者决定 |
| VSS 与授权弹窗 | 用户选 A：保留 Windows 授权弹窗（扫描用 `auto` 模式、搬家 `enableVss = precheck.vssAvailable`），首页在 idle 与 review 主按钮附近加一句人话说明“如果 Windows 弹出授权提示，请点‘是’；点‘否’也能用，只是慢一点”；点“否”自动退回普通方式（扫描降级 `filesystem`、搬家收到 `dayu://vss-degraded` 继续） | 用户确认 |
| 首页扫描降级 | 快速扫描不可用时**不弹**技术确认框，自动改用普通扫描；首页扫描文案统一为“正在看看 C 盘里哪些东西可以搬走…”（`scanStore.scan` 增加静默降级选项，高级扫描页行为不变） | 设计者决定（实现者审阅提出） |
| 扫描中再次开始 | 若 `scanStore.loading` 已为真，等待/复用进行中的扫描结果，不重复启动 | 设计者决定 |
| 取消搬家 | 二次确认：“确定停止吗？已经复制一半的文件会自动清理，不会损坏原来的数据。”取消后以后端实际返回为准：未过可取消窗口的当前项回滚为已取消；已进入不可取消阶段的当前项照常完成并记为成功；剩余勾选项标记为已取消 | 设计者决定（实现者审阅提出） |
| 单个目录失败分类 | 以 `startMigrate` 返回为准：`Ok`（含 `old_pending_delete`）算成功，`old_pending_delete` 附注“旧文件稍后清理”；`Err(Cancelled)` 且用户点了停止 → 已取消；其余 `Err` → 失败。失败后调 `listLinks()`，若该源存在 `old_pending_delete` 记录则改判成功并附注；若 `get_recovery_advice()` 非空，完成页加一句“有目录需要修复，请到高级模式查看”+ 入口 | 设计者决定（实现者审阅提出） |
| 切换目标盘语义 | 只影响之后的迁移；已有迁移记录保留各自的 `target`，链接/历史/还原不受影响（与设置页改仓库一致） | 设计者决定（实现者审阅提出） |
| 空列表 | 扫描成功但没有 `autoMigrate=true` 项 → 显示“没有找到可以一键搬走的目录”+ 说明 + “去高级模式看看所有目录”+“重新扫描”，不显示禁用的一键搬家按钮 | 设计者决定（实现者审阅提出） |
| 恢复原状失败 | 逐项收集 `undoFailures`（人话原因，如记录不存在→“找不到这条搬移记录，请到高级模式处理”），部分失败留在完成页展示 | 设计者决定（实现者审阅提出） |
| 完成后 | 显示已腾出总量（成功项 `sizeBytes` 之和）与重新查询后的 C 盘剩余；按钮“完成”（回 idle）与“搬错了？恢复原状”（二次确认后逐个还原本次成功项） | 设计者决定 |
| 高级模式开关 | 侧边栏底部开关；**不持久化**，每次启动回到简化模式；打开后显示原五项导航（首页仍保留），关闭时若在高级页则跳回 `/home` | 设计者决定 |
| 首页状态归属 | 新建 `src/stores/home.ts` 管流程；扫描复用 `useScanStore` | 设计者决定 |
| 关闭窗口确认 | `App.vue` 的 `confirmClose` 同时考虑 `homeStore.migrating`（与 `scanStore.loading`、`migrateStore.running`） | 设计者决定 |
| 空间不足文案 | 后端 `safety.rs` 改为人类单位（GB/MB）输出，不再显示原始字节数 | 设计者决定 |

## 后端设计

### 1. `win32::disk_space(path) -> AppResult<(u64, u64)>`

- 新增：`GetDiskFreeSpaceExW` 一次取 `(total_bytes, free_to_caller_bytes)`；`disk_free_bytes` 改为复用它的 `.1`，行为不变。
- 复用现有 `existing_path_for_probe`、`to_long_path`、`volume_info`（返回文件系统名与是否 NTFS）。

### 2. `win32::list_drives() -> AppResult<Vec<DriveSpace>>`

- 枚举 `A..=Z`，`GetDriveTypeW` 只保留 `DRIVE_FIXED`。
- 对每个固定盘取 `disk_space("<盘>:\\")` 与 `volume_info`；构造：

```rust
pub struct DriveSpace {
    pub letter: String,       // "C"
    pub root: String,         // "C:\\"
    pub total_bytes: u64,
    pub free_bytes: u64,      // free_to_caller
    pub is_system: bool,      // 系统盘（GetWindowsDirectory 所在盘，通常为 C）
    pub is_ntfs: bool,
    pub is_fixed: bool,
}
```

- 单个盘读取失败跳过该盘，不整体失败；全部失败返回空 Vec（由前端显示“没有找到其他盘”）。
- 非 Windows 返回空 Vec（浏览器预览不白屏）。
- 分类规则抽纯函数（输入盘符、类型、文件系统、容量），便于单测。

### 3. `commands::list_drives` 与注册

- 新命令 `list_drives(state) -> AppResult<Vec<DriveSpace>>`，注册进 `lib.rs` 的 `generate_handler!`。
- 前端 `src/ipc/invoke.ts` 增加 `listDrives()`；`src/ipc/types.ts` 增加 `DriveSpace`。

### 4. `safety.rs` 空间不足文案

- 新增 `format_bytes(u64) -> String`（如 `34.5 GB`、`820 MB`）。
- 阻断项改为：`目标盘空间不足：需要约 {需}（含余量），目标盘只剩 {实有}`。
- 仅改文案格式，判定逻辑与阈值不变；现有断言 `contains("空间")` 继续通过。

### 5. 后端测试

- `format_bytes` 边界（B/KB/MB/GB/TB）。
- 盘分类纯函数：固定盘+NTFS+非系统 → 合格目标；C 盘、非 NTFS、可移动盘、网络盘 → 不合格。
- Windows 真机 smoke：`list_drives()` 至少包含系统盘且 `total_bytes > 0`。

## 前端设计

### 1. 路由与导航

- `src/router/index.ts`：新增 `{ path: '/home', name: 'home', component: HomeView }`；`/` 重定向改为 `/home`。
- `src/App.vue`：
  - 简化模式（默认）：侧边栏只显示品牌、“一键腾空间”、底部“高级模式”开关。
  - 高级模式：显示“一键腾空间” + 原五项导航（扫描分析/迁移/软链接管理/操作历史/设置），开关文案变为“退出高级模式”。
  - 开关状态放内存（模块级 ref 或 Pinia），刷新/重启回到简化模式。
  - 关闭确认：`confirmClose(scanStore.loading, migrateStore.running || homeStore.migrating)`。
- `src/ipc/humanize.ts`（新）：`humanizeError(message)` 去掉 `IO 错误:`、`Win32 错误:`、`store 错误:`、`迁移失败:`、`VSS 错误:`、`junction 错误:`、`safety 预检失败:`、`任务冲突:` 等前缀；已知模式映射（如含“空间不足”→ “目标盘空间不够了，换一个盘或清理空间后再试”；含“占用”/“正在使用”→ “文件正在被使用，请关闭相关程序后再试”；含“用户取消”→ “已取消”）；兜底“出了点问题，可以到高级模式查看详情”。首页所有错误/失败原因都经它转换。

### 2. `src/stores/home.ts`（新）

状态：

```ts
type HomePhase = 'idle' | 'scanning' | 'review' | 'migrating' | 'done'
interface HomeItem {
  path: string
  presetId: string | null
  name: string            // preset.name，回退 displayName
  sizeBytes: number
  hint: string            // 安心提示
  checked: boolean
  status: 'pending' | 'running' | 'ok' | 'failed' | 'cancelled'
  reason?: string         // 人话失败原因
  migrationId?: string
}
```

状态字段：`phase`、`drives`、`selectedDrive`、`items`、`currentPath`、`progress`、`cancelling`、`freedBytes`、`cFreeBytes`、`cTotalBytes`、`vssDegraded`、`undoing`、`undoFailures`、`error`。

动作：

- `loadDrives()`：`ipc.listDrives()` → 取系统盘（`is_system`，缺省按 `C`）算已用/总量/剩余；候选目标盘 = `is_fixed && is_ntfs && !is_system && free_bytes > 0`；`selectedDrive` 按“已配置仓库所在盘优先，否则剩余最大”确定。
- `selectDrive(letter)`：`getConfig()` → 改 `repository = "<letter>:/Migrated"` → `saveConfig`；失败回滚选中并显示人话错误。
- `startScan()`：`phase='scanning'`；若 `scanStore.loading` 已为真，等待进行中的扫描结束并复用其结果，不重复启动；否则 `await scanStore.scan('auto', { silentFallback: true })`（`scanStore.scan` 新增可选参数：快速扫描不可用时直接改用 `filesystem` 模式，不弹 `globalThis.confirm`；高级扫描页不传该参数，行为不变）。`auto` 模式下若无提权助手会触发一次 UAC（用户选 A），用户拒绝时后端自动退回 `filesystem` 扫描。失败（`scanStore.error` 非空）→ `phase='idle'` + `error=humanizeError`；成功 → 用 `scanStore.recommended` 过滤 `autoMigrate === true`，按 `matchedPreset` 从 `getConfig().presets` 取 `name`，生成 `items`（默认全勾选，按 `sizeBytes` 降序），`phase='review'`（空列表也进 `review`，由视图显示空状态）。
- `toggleItem(path)`。
- `startMigrate()`：`phase='migrating'`；订阅 `onProgress` 与 `onVssDegraded`；按 `items` 顺序对每个勾选项：
  1. `report = await ipc.precheckMigrate(path)`；`!report.ok` → 记 `failed`，`reason = humanizeError(report.blockers[0])`，继续下一项；
  2. `migrationId = crypto.randomUUID()`；监听 `task-{migrationId}` 的进度更新 `progress`/`currentPath`；
  3. `result = await ipc.startMigrate(migrationId, path, presetId, report.vssAvailable)`（Windows 上恒为 `true`，触发 UAC；拒绝时收到 `vssDegraded` 并按普通方式继续）：
     - `Ok(migration)` → `ok`；`migration.status === 'old_pending_delete'` 时附注“旧文件稍后清理”；记录 `migrationId`、累加 `freedBytes`；
     - `Err(e)`：若用户已点停止且错误为取消 → `cancelled`；否则调 `ipc.listLinks()` 查找 `source` 匹配且 `status === 'old_pending_delete'` 的记录，找到则改判 `ok`（附注“旧文件稍后清理”并累加 `freedBytes`），找不到则 `failed` + `reason = humanizeError(e)`；
  4. 每项之间检查取消标记：用户点过停止则剩余勾选项全部记 `cancelled`，跳出循环。
  - 若本轮出现失败项，结束前调 `ipc.getRecoveryAdvice()`；非空则置 `needsRecovery=true`，完成页显示“有目录需要修复，请到高级模式查看”+ 入口。
  - 结束后 `phase='done'`，`await loadDrives()` 刷新 C 盘剩余，取消订阅。
- `cancelMigrate()`：`cancelling=true`；`ipc.cancelMigrate()`（后端只在可取消窗口内生效；当前项结果以 `startMigrate` 实际返回为准）。
- `undo()`：二次确认由视图层做；`undoing=true`；对每个 `status==='ok'` 的项顺序 `ipc.startRestore(migrationId, false)`（订阅 `restore-{id}` 进度）；全部成功 → 刷新 `loadDrives()` 与 `scanStore` 相关状态后回到 `idle` 并提示“已恢复原状”；任一项失败 → 留在 `done`，`undoFailures` 列人话原因（记录不存在→“找不到这条搬移记录，请到高级模式处理”），其余项继续尝试。
- `reset()`：回到 `idle`，清空 items/progress/error，重新 `loadDrives()`。

实现注意：
- `scanStore.scan()` 内部已处理 `loading`、进度、失效重扫；首页扫描阶段直接读 `scanStore.loading` 与 `scanStore.progress` 显示文案（映射为“正在看看 C 盘里哪些东西可以搬走…”），不另建进度监听。
- 取消扫描复用 `scanStore.cancelScan()`。
- 进度阶段映射为 4 步人话：
  1. `preparing`（precheck / 准备）→“检查能不能搬”
  2. `copying` →“复制文件”
  3. `verifying` / `renaming_source` / `syncing` →“检查复制结果”
  4. `creating_junction` / `recording` / `cleaning` →“完成”

### 3. `src/views/HomeView.vue`（新）

文案与结构（按 `phase` 切换）：

- **idle**
  - 标题“一键腾空间”。
  - 容量卡：`C 盘已用 380 GB / 共 512 GB，只剩 132 GB` + 进度条；取不到盘信息时显示“暂时读不到 C 盘信息”。
  - 主按钮：“一键给 C 盘腾空间”（`data-testid="home-start"`）。
  - 小字：“扫描只查看，不会改动任何文件”。
  - UAC 说明（`data-testid="home-uac-hint"`）：“如果 Windows 弹出授权提示，请点‘是’；点‘否’也能用，只是慢一点”。
  - 有 `error` 时显示人话错误 + “重试”。
- **scanning**
  - “正在看看 C 盘里哪些东西可以搬走…” + 已用时（复用扫描页计时方式）+ “停止扫描”（确认后 `scanStore.cancelScan()`，回 idle）。
- **review**
  - 标题：“发现 N 个可以搬走的目录，共 X GB”。
  - 列表：每行 checkbox + 预设名（如“微信文件”）+ 大小 + 安心提示；不显示原始路径。
  - 目标盘：`要搬到：[D 盘（还剩 210 GB）▾]`（`<select>`，选项来自候选目标盘；`data-testid="home-target"`）。无候选时显示“没有找到可以搬去的其他盘（需要 NTFS 格式的非系统盘）” + “去设置”按钮（进入高级模式并跳 `/settings`）。
  - 主按钮：“一键搬家，腾出 X GB”（随勾选实时变化；无勾选或无目标盘时禁用；`data-testid="home-migrate"`）。
  - 同一条 UAC 说明小字（若扫描后助手已退出，搬家仍可能弹授权）。
  - 空列表：不显示清单/目标盘/搬家按钮，只显示“没有找到可以一键搬走的目录”+ 一句说明（“C 盘里没有发现常见的大目录，比如微信、QQ 文件”）+ “去高级模式看看所有目录”+“重新扫描”。
- **migrating**
  - 头部：“正在搬家：第 i/N 个 · {name}”。
  - 4 步进度条（人话标签）+ 百分比 + `已完成 / 总大小`（有 `transfer.totalBytes` 时）+ 当前文件路径不显示（避免技术感；仅保留“已处理 X / Y”）。
  - “停止搬家”按钮（`data-testid="home-cancel"`），点击弹系统确认框：标题“停止搬家”，正文“确定停止吗？已经复制一半的文件会自动清理，不会损坏原来的数据。”确认后 `cancelMigrate()`。
- **done**
  - 成功：“✅ 已腾出 X GB，C 盘现在剩 Y GB”。
  - 成功项清单：名称 + 大小（`old_pending_delete` 项附注“旧文件稍后清理”）；失败项清单：“没搬成：{name}（{reason}）”；取消项：“已停止，剩余 N 个没有搬”。
  - `needsRecovery` 时显示：“有目录需要修复，请到高级模式查看”+ 入口按钮（打开高级模式并跳 `/links`）。
  - `vssDegraded` 时补一行：“有文件正在使用，已自动用普通方式完成，不影响结果。”
  - 按钮：“完成”（`reset()`，`data-testid="home-done"`）、“搬错了？恢复原状”（仅当有成功项；`data-testid="home-undo"`；二次确认“确定把刚搬走的目录搬回原来的位置吗？”）。
  - `undoing` 时显示“正在恢复原状…”并禁用按钮；`undoFailures` 列出失败项。
- 样式沿用现有全局样式变量与 `.button` 等类；页面宽度单列，主按钮大号（`button-large`）。

### 4. 前端测试

- `src/stores/home.test.ts`（mock `ipc`）：
  - 扫描后只保留 `autoMigrate=true` 的推荐项，名称取 preset.name，默认全勾选、按大小降序。
  - 扫描传 `silentFallback: true`；无 `autoMigrate=true` 项时进入 `review` 空状态。
  - 预检阻断 → 该项 failed 且不调用 `startMigrate`，其余继续。
  - `startMigrate` 抛错 → 该项 failed，继续下一项，`freedBytes` 不含它；若 `listLinks()` 存在 `old_pending_delete` 记录 → 改判成功并附注。
  - 取消 → 未完成项 cancelled、后续 cancelled，`phase='done'`；当前项返回 `Ok` 时仍记为成功。
  - `getRecoveryAdvice()` 非空 → `needsRecovery=true`。
  - 全部成功 → `phase='done'`、`freedBytes` 正确、`loadDrives` 被再次调用。
  - `undo` 对每个成功项调用 `startRestore(id, false)`；部分失败记录 `undoFailures`。
  - 目标盘默认选择（已配置盘优先 / 剩余最大兜底）与 `selectDrive` 写回 `repository`。
  - 无合格目标盘时 `selectedDrive=null`。
- `src/views/HomeView.test.ts`：idle 显示容量与主按钮；review 显示清单/目标盘/总大小按钮；migrating 显示 4 步与停止按钮；done 显示已腾出、失败原因、完成与恢复按钮；空列表文案。
- `src/App.test.ts` 增补：默认只显示“一键腾空间”导航；点“高级模式”出现原五项；关闭高级模式时若在高级页跳回 `/home`；`/` 重定向到 `/home`；首页迁移中关闭窗口触发确认。
- `src/ipc/humanize.test.ts`：前缀剥离与已知模式映射。
- 现有高级页面测试不应被改动。

## 已确认：Windows 管理员授权（UAC）

现状：快速扫描与 VSS 快照依赖一个提权隐藏助手（`helper.rs:1665` 以 `runas` 启动，Windows 会弹“是否允许此应用对你的设备进行更改”）；助手空闲 45 秒自动退出（`helper.rs:997`），所以每次扫描或启用快照的搬家都可能再次弹 UAC。

**用户选择 A**：保留弹窗，首页在 idle 与 review 的主按钮附近用一句人话提前说明（“如果 Windows 弹出授权提示，请点‘是’；点‘否’也能用，只是慢一点”）。扫描用 `auto` 模式；搬家 `enableVss = report.vssAvailable`。用户点“否”时后端自动降级（扫描退回 `filesystem`、搬家发 `dayu://vss-degraded` 并按普通方式继续），首页不报错，完成页加一句“有文件正在使用，已自动用普通方式完成，不影响结果”。

答案决定：首页扫描用 `auto` 模式、`startMigrate` 的 `enableVss = report.vssAvailable`、上述提示文案与测试。

## 留给实现者决定

- 组件拆分（HomeView 单文件或拆子组件）、具体 CSS、图标选择。
- `humanizeError` 已知模式的完整清单（以现有后端错误字符串为准补充）。
- `home.ts` 内部订阅/清理的实现细节（`onUnmounted` 或 store `cleanup()`）。
- 扫描计时文案的刷新实现方式（复用 ScanView 的 0.5s 定时器写法）。
- 盘符枚举在测试环境（非 Windows）的 stub 形态。
