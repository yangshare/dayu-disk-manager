# 一键腾空间首页（简化模式）实现计划

> **面向 AI 代理的工作者：** 必需子技能：使用 superpowers:subagent-driven-development（推荐）或 superpowers:executing-plans 逐任务实现此计划。步骤使用复选框（`- [ ]`）语法来跟踪进度。

**目标：** 面向完全不懂电脑的用户，新增默认“一键腾空间”首页（C 盘余量 → 一键扫描 → 一键搬家 → 完成/恢复原状），现有五页收进“高级模式”开关。

**架构：** 新增后端命令 `list_drives` 提供固定盘容量；前端新增 `HomeView.vue` + `stores/home.ts` 编排流程（复用 `useScanStore` 与现有 precheck/startMigrate/cancelMigrate/startRestore/`listLinks`/`getRecoveryAdvice` IPC）；`src/ipc/humanize.ts` 把错误转为非技术文案；`App.vue` 侧边栏默认只显示“一键腾空间”+“高级模式”开关。

**技术栈：** Tauri 2 + Rust（`windows` crate 0.62）+ Vue 3 + Pinia + Vue Router + Vitest

**规格：** `docs/superpowers/specs/2026-12-27-simple-home-design.md`

## 全局约束

- 首页任何可见文案不得出现：VSS、MFT、NTFS、软链接、仓库、预检、阻断项、原始路径、原始错误码。
- 一键列表只包含 `autoMigrate === true` 的推荐项；绝不包含 `autoMigrate === false` 或非预设目录。
- 每个目录仍先 `ipc.precheckMigrate`，有阻断项就跳过并记失败，不得绕过。
- 现有五个高级页面行为不变；现有前端/后端测试必须继续通过。
- 应用假设系统盘为 C 盘：`is_system = (letter == "C")`；不改扫描根 `'C'` 与 `safety` 的 C 盘仓库检查。
- 不新增依赖。
- 测试命令：Rust 从仓库根运行 `cargo test --manifest-path src-tauri/Cargo.toml <过滤名>`；前端定向 `pnpm exec vitest run <文件>`；全量 `pnpm test`；类型与构建 `pnpm build`。
- 提交信息用仓库现有风格（`feat(...)` / `fix(...)` / `test(...)`），只暂存本任务涉及的文件。

## Review Focus

以下输入/失败模式规格隐含但任务需显式钉住，各自测试挂在括号内任务中：

1. 扫描中点“停止扫描” → 必须回 `idle`，不能拿旧推荐列表进入清单页（任务 5）。
2. 非 Windows / 浏览器预览下 `listDrives` 返回空或抛错 → 首页不白屏：idle 显示“暂时读不到 C 盘信息”，review 显示“没有找到可以搬去的其他盘”（任务 7）。
3. 预检调用本身抛错（目录被手动删除/无权限）→ 该项 `failed` 并继续下一项，不中断整批（任务 6）。
4. 首页改目标盘时 `saveConfig` 失败 → `selectedDrive` 回滚到原值并显示人话错误（任务 5）。
5. 搬家途中离开首页再回来（组件卸载后重新挂载）→ 仍显示搬家进度，不重置流程（任务 8）。

---

## 文件结构

- 修改 `src-tauri/src/win32.rs`：`DriveSpace`、`build_drive_space`、`disk_space`、`list_drives` 及单测。
- 修改 `src-tauri/src/commands.rs`：`list_drives` Tauri 命令及单测。
- 修改 `src-tauri/src/lib.rs`：注册 `commands::list_drives`。
- 修改 `src-tauri/src/safety.rs`：`format_bytes` 与空间不足文案。
- 修改 `src/ipc/types.ts`：`DriveSpace` 接口。
- 修改 `src/ipc/invoke.ts`：`listDrives()`。
- 新建 `src/ipc/humanize.ts` + `src/ipc/humanize.test.ts`：`humanizeError`。
- 修改 `src/stores/scan.ts` + `src/stores/scan.test.ts`：`scan(..., { silentFallback })`。
- 新建 `src/stores/home.ts` + `src/stores/home.test.ts`：首页流程 store。
- 新建 `src/composables/advancedMode.ts`：高级模式开关（内存态）。
- 新建 `src/views/HomeView.vue` + `src/views/HomeView.test.ts`：首页视图。
- 修改 `src/router/index.ts` + 新建 `src/router/index.test.ts`：`/home` 与 `/` 重定向。
- 修改 `src/App.vue` + `src/App.test.ts`：侧边栏简化/高级切换、关闭确认。

---

### Task 1: 后端盘符容量命令

**文件：**
- 修改：`src-tauri/src/win32.rs`
- 修改：`src-tauri/src/commands.rs`
- 修改：`src-tauri/src/lib.rs`
- 测试：`src-tauri/src/win32.rs` 的 `#[cfg(test)] mod tests`、`src-tauri/src/commands.rs` 的 `mod tests`

**接口（产出）：**
```rust
// win32.rs
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveSpace {
    pub letter: String,       // "C"
    pub root: String,         // "C:\\"
    pub total_bytes: u64,
    pub free_bytes: u64,      // free_to_caller
    pub is_system: bool,      // letter == 'C'
    pub is_ntfs: bool,
    pub is_fixed: bool,
}
pub fn build_drive_space(letter: char, is_fixed: bool, fs_name: &str, total_bytes: u64, free_bytes: u64) -> DriveSpace
pub fn disk_space(path: &Path) -> AppResult<(u64, u64)> // (total_bytes, free_bytes)
pub fn list_drives() -> AppResult<Vec<DriveSpace>>
// commands.rs
#[tauri::command] pub fn list_drives() -> AppResult<Vec<crate::win32::DriveSpace>>
```

- [ ] **步骤 1：编写失败的测试**

在 `src-tauri/src/win32.rs` 的 `mod tests` 末尾加入：

```rust
    #[test]
    fn build_drive_space_classifies_system_ntfs_fixed_drive() {
        let drive = build_drive_space('c', true, "NTFS", 512_000_000_000, 132_000_000_000);
        assert_eq!(drive.letter, "C");
        assert_eq!(drive.root, "C:\\");
        assert!(drive.is_system);
        assert!(drive.is_ntfs);
        assert!(drive.is_fixed);
        assert_eq!(drive.total_bytes, 512_000_000_000);
        assert_eq!(drive.free_bytes, 132_000_000_000);
    }

    #[test]
    fn build_drive_space_marks_non_system_non_ntfs_drive() {
        let drive = build_drive_space('d', true, "exFAT", 100, 40);
        assert_eq!(drive.letter, "D");
        assert!(!drive.is_system);
        assert!(!drive.is_ntfs);
        assert!(drive.is_fixed);
    }

    #[cfg(windows)]
    #[test]
    fn list_drives_smoke_contains_system_drive() {
        let drives = list_drives().expect("list_drives 应成功");
        assert!(drives
            .iter()
            .any(|d| d.letter == "C" && d.total_bytes > 0 && d.free_bytes <= d.total_bytes));
    }
```

在 `src-tauri/src/commands.rs` 的 `mod tests` 末尾加入：

```rust
    #[test]
    fn list_drives_command_returns_system_drive() {
        let drives = list_drives().expect("list_drives");
        assert!(drives.iter().any(|d| d.letter == "C" && d.total_bytes > 0));
    }
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml build_drive_space`
预期：编译失败，报 `cannot find function build_drive_space`。

- [ ] **步骤 3：实现 win32 能力**

在 `src-tauri/src/win32.rs`：
- 把现有 `disk_free_bytes` 的 `GetDiskFreeSpaceExW` 主体抽成 `disk_space(path) -> AppResult<(u64, u64)>`（返回 `(total, free_to_caller)`），`disk_free_bytes` 改为 `disk_space(path).map(|(_, free)| free)`；非 Windows 的 `disk_space` 返回 `Err(AppError::Win32("仅支持 Windows".into()))`。
- 新增 `build_drive_space`：`letter.to_ascii_uppercase()`，`root = format!("{}:\\", 大写盘符)`，`is_system = 大写盘符 == 'C'`，`is_ntfs = fs_name.eq_ignore_ascii_case("ntfs")`。
- 新增 `#[cfg(windows)] pub fn list_drives()`：遍历 `b'A'..=b'Z'`，用 `GetDriveTypeW`（与 `scanner.rs:1733` 相同常量 `DRIVE_FIXED = 3`）只保留固定盘；对每个盘 `disk_space` 与 `volume_info`（失败时按非 NTFS 处理），任一步失败跳过该盘；返回 `Ok(Vec)`。
- 非 Windows：`pub fn list_drives() -> AppResult<Vec<DriveSpace>> { Ok(Vec::new()) }`。

在 `src-tauri/src/commands.rs` 新增命令：
```rust
#[tauri::command]
pub fn list_drives() -> AppResult<Vec<crate::win32::DriveSpace>> {
    crate::win32::list_drives()
}
```
在 `src-tauri/src/lib.rs` 的 `generate_handler!` 末尾（`commands::get_recovery_advice,` 之后）加入 `commands::list_drives,`。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml build_drive_space`
运行：`cargo test --manifest-path src-tauri/Cargo.toml list_drives`
预期：全部 PASS。

- [ ] **步骤 5：提交**

```bash
git add src-tauri/src/win32.rs src-tauri/src/commands.rs src-tauri/src/lib.rs
git commit -m "feat(backend): 新增盘符容量枚举命令 list_drives"
```

---

### Task 2: 空间不足阻断项改人话单位

**文件：**
- 修改：`src-tauri/src/safety.rs`

**接口（产出）：**
```rust
pub fn format_bytes(bytes: u64) -> String // 0 -> "0 B"; 1024 -> "1.0 KB"; 1024^3*5 -> "5.0 GB"
```

- [ ] **步骤 1：编写失败的测试**

在 `src-tauri/src/safety.rs` 的 `mod tests` 末尾加入：

```rust
    #[test]
    fn format_bytes_uses_human_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(format_bytes(2 * 1024u64.pow(4)), "2.0 TB");
    }
```

并扩展现有 `blocks_when_space_insufficient`，在 `assert!(!report.ok);` 之后加：

```rust
        assert!(report.blockers.iter().any(|b| b.contains("需要约 1.1 GB") && b.contains("只剩 97.7 KB")), "blockers: {:?}", report.blockers);
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml format_bytes_uses_human_units`
运行：`cargo test --manifest-path src-tauri/Cargo.toml blocks_when_space_insufficient`
预期：前者编译失败 `cannot find function format_bytes`；后者断言失败（文案仍是原始字节）。

- [ ] **步骤 3：实现**

在 `src-tauri/src/safety.rs` 新增 `format_bytes`（`< 1024` 输出 `"{bytes} B"`；否则除以 1024 依次 `KB/MB/GB/TB`，`format!("{:.1} {}", v, unit)`）。把第 184-187 行阻断项文案改为：

```rust
            "目标盘空间不足：需要约 {}（含余量），目标盘只剩 {}",
            format_bytes(need),
            format_bytes(free)
```

判定逻辑与 `need` 计算不变。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml safety::`
预期：全部 PASS。

- [ ] **步骤 5：提交**

```bash
git add src-tauri/src/safety.rs
git commit -m "fix(safety): 空间不足提示改用 GB/MB 人话单位"
```

---

### Task 3: 前端 IPC 类型与 humanizeError

**文件：**
- 修改：`src/ipc/types.ts`
- 修改：`src/ipc/invoke.ts`
- 新建：`src/ipc/humanize.ts`
- 测试：`src/ipc/humanize.test.ts`

**接口（产出）：**
```ts
// types.ts
export interface DriveSpace {
  letter: string
  root: string
  totalBytes: number
  freeBytes: number
  isSystem: boolean
  isNtfs: boolean
  isFixed: boolean
}
// invoke.ts
listDrives: () => invoke<DriveSpace[]>('list_drives')
// humanize.ts
export function humanizeError(message: unknown): string
```

- [ ] **步骤 1：编写失败的测试**

新建 `src/ipc/humanize.test.ts`：

```ts
import { describe, expect, it } from 'vitest'
import { humanizeError } from './humanize'

describe('humanizeError', () => {
  it('剥离错误前缀并把空间不足转成人话', () => {
    expect(humanizeError('迁移失败: 目标盘空间不足：需要约 34.5 GB（含余量），目标盘只剩 12.1 GB'))
      .toBe('目标盘空间不够了，换一个盘或清理空间后再试')
  })

  it('被占用转成关闭程序提示', () => {
    expect(humanizeError('Win32 错误: 源目录被进程占用，请先关闭 微信：wechat'))
      .toBe('文件正在被使用，请关闭相关程序后再试')
  })

  it('迁移记录不存在', () => {
    expect(humanizeError('store 错误: 迁移记录不存在')).toBe('找不到这条搬移记录，请到高级模式处理')
  })

  it('用户取消', () => {
    expect(humanizeError('用户取消')).toBe('已取消')
  })

  it('未知错误与空值走统一兜底', () => {
    expect(humanizeError('IO 错误: 拒绝访问 (os error 5)')).toBe('出了点问题，可以到高级模式查看详情')
    expect(humanizeError('')).toBe('出了点问题，可以到高级模式查看详情')
    expect(humanizeError(null)).toBe('出了点问题，可以到高级模式查看详情')
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/ipc/humanize.test.ts`
预期：失败，`Failed to resolve import "./humanize"`。

- [ ] **步骤 3：实现**

- `src/ipc/types.ts`：在 `Config` 之前新增 `DriveSpace` 接口（字段同上方接口块）。
- `src/ipc/invoke.ts`：import `DriveSpace`，在 `ipc` 对象末尾加 `listDrives: () => invoke<DriveSpace[]>('list_drives'),`。
- `src/ipc/humanize.ts`：

```ts
const PREFIXES = ['IO 错误', 'Win32 错误', 'store 错误', '迁移失败', 'VSS 错误', 'junction 错误', 'safety 预检失败', '任务冲突']

/** 把后端/系统错误转成不懂电脑也能看懂的文案。 */
export function humanizeError(message: unknown): string {
  let text = (message instanceof Error ? message.message : String(message ?? '')).trim()
  let changed = true
  while (changed) {
    changed = false
    for (const prefix of PREFIXES) {
      if (text.startsWith(prefix)) {
        text = text.slice(prefix.length).replace(/^[\s:：]+/, '').trim()
        changed = true
      }
    }
  }
  if (!text) return '出了点问题，可以到高级模式查看详情'
  if (text.includes('空间不足')) return '目标盘空间不够了，换一个盘或清理空间后再试'
  if (text.includes('占用') || text.includes('正在使用')) return '文件正在被使用，请关闭相关程序后再试'
  if (text.includes('用户取消')) return '已取消'
  if (text.includes('迁移记录不存在')) return '找不到这条搬移记录，请到高级模式处理'
  return '出了点问题，可以到高级模式查看详情'
}
```

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/ipc/humanize.test.ts`
预期：PASS。

- [ ] **步骤 5：提交**

```bash
git add src/ipc/types.ts src/ipc/invoke.ts src/ipc/humanize.ts src/ipc/humanize.test.ts
git commit -m "feat(ipc): 新增 listDrives 封装与错误人话化 humanizeError"
```

---

### Task 4: scanStore 静默降级选项

**文件：**
- 修改：`src/stores/scan.ts`
- 测试：`src/stores/scan.test.ts`

**接口（产出）：**
```ts
scan(requestedMode?: ScanMode, options?: { silentFallback?: boolean }): Promise<void>
// silentFallback=true 时 fast_scan_unavailable 直接改用 'filesystem'，不弹 confirm
```

- [ ] **步骤 1：编写失败的测试**

在 `src/stores/scan.test.ts` 的 `describe('scan 状态机', ...)` 内新增：

```ts
  it('silentFallback 时快速扫描失败直接改用 filesystem，不弹确认框', async () => {
    mocks.scanDrive.mockReset()
      .mockResolvedValueOnce({
        kind: 'fast_scan_unavailable',
        reason: { kind: 'unsupported_filesystem', actual: 'fat32' },
      })
      .mockResolvedValueOnce(complete('fs', 'filesystem'))
    const store = useScanStore()

    await store.scan('auto', { silentFallback: true })

    expect(globalThis.confirm).not.toHaveBeenCalled()
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(store.source).toBe('filesystem')
    expect(store.loading).toBe(false)
  })
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/stores/scan.test.ts -t "silentFallback"`
预期：失败（`confirm` 被调用 / 测试期望未满足）。

- [ ] **步骤 3：实现**

`src/stores/scan.ts` 的 `scan` 签名改为 `async function scan(requestedMode: ScanMode = 'auto', options: { silentFallback?: boolean } = {})`；在 `const reason = failureDescription(result.reason)` 之后、`userConfirm` 之前加入：

```ts
        if (options.silentFallback) {
          mode = 'filesystem'
          continue
        }
```

其余逻辑与高级扫描页调用方式不变。

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/stores/scan.test.ts`
预期：全部 PASS。

- [ ] **步骤 5：提交**

```bash
git add src/stores/scan.ts src/stores/scan.test.ts
git commit -m "feat(scan): scanStore 支持静默降级到文件系统扫描"
```

---

### Task 5: home store（扫描、清单、目标盘）

**文件：**
- 新建：`src/stores/home.ts`
- 新建：`src/stores/home.test.ts`

**接口（产出）：**
```ts
export type HomePhase = 'idle' | 'scanning' | 'review' | 'migrating' | 'done'
export type HomeItemStatus = 'pending' | 'running' | 'ok' | 'failed' | 'cancelled'
export interface HomeItem {
  path: string; presetId: string | null; name: string; sizeBytes: number; hint: string
  checked: boolean; status: HomeItemStatus; note: string | null; reason: string | null; migrationId: string | null
}
export function hintForCategory(category: string | undefined): string
// useHomeStore() 状态：phase, drives, selectedDrive, items, currentPath, progress, cancelling,
//   freedBytes, cFreeBytes, cTotalBytes, vssDegraded, needsRecovery, undoing, undoFailures,
//   error, statusMessage, currentIndex, runTotal
// 计算：targetCandidates, selectedTarget, checkedItems, checkedTotalBytes, migrating
// 动作：loadDrives(), selectDrive(letter), startScan(), cancelScan(), toggleItem(path),
//   startMigrate(), cancelMigrate(), undo(), reset()
```

本任务只实现扫描/清单/目标盘/`reset`；`startMigrate`/`cancelMigrate`/`undo` 在任务 6 实现（先留空函数使类型完整，或在本任务中直接按任务 6 的接口声明）。

`hintForCategory` 返回值：`communication` → `搬走后聊天记录照常能看`；`dev_cache` → `只是缓存，搬走不影响使用`；`ide` → `搬走后设置和配置照常生效`；其它 → `搬走后程序照常使用`。

- [ ] **步骤 1：编写失败的测试**

新建 `src/stores/home.test.ts`：

```ts
// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useHomeStore } from './home'
import type { Config, DriveSpace, TreeNode } from '../ipc/types'

const scanMock = vi.hoisted(() => ({
  loading: false,
  error: null as string | null,
  recommended: [] as TreeNode[],
  scan: vi.fn(),
  cancelScan: vi.fn(),
}))

const mocks = vi.hoisted(() => ({
  listDrives: vi.fn(),
  getConfig: vi.fn(),
  saveConfig: vi.fn(),
  precheckMigrate: vi.fn(),
  startMigrate: vi.fn(),
  cancelMigrate: vi.fn(),
  listLinks: vi.fn(),
  startRestore: vi.fn(),
  getRecoveryAdvice: vi.fn(),
  onProgress: vi.fn(),
  onVssDegraded: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    listDrives: mocks.listDrives,
    getConfig: mocks.getConfig,
    saveConfig: mocks.saveConfig,
    precheckMigrate: mocks.precheckMigrate,
    startMigrate: mocks.startMigrate,
    cancelMigrate: mocks.cancelMigrate,
    listLinks: mocks.listLinks,
    startRestore: mocks.startRestore,
    getRecoveryAdvice: mocks.getRecoveryAdvice,
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress,
  onVssDegraded: mocks.onVssDegraded,
}))
vi.mock('./scan', () => ({ useScanStore: () => scanMock }))

const GB = 1024 ** 3

function drive(letter: string, freeBytes: number, overrides: Partial<DriveSpace> = {}): DriveSpace {
  return { letter, root: `${letter}:\\`, totalBytes: freeBytes * 2, freeBytes, isSystem: letter === 'C', isNtfs: true, isFixed: true, ...overrides }
}

function treeNode(path: string, overrides: Partial<TreeNode> = {}): TreeNode {
  return {
    path, displayName: path.split('\\').filter(Boolean).pop() ?? path, sizeBytes: 1024,
    linkedTargetSizeBytes: null, fileCount: 1, dirCount: 1, depth: 0, isReparse: false,
    reparseTag: null, isJunction: false, accessState: 'accessible', matchedPreset: null,
    category: null, autoMigrate: false, scanStatus: null, migrationId: null, childCount: 0,
    filteredChildCount: 0, ...overrides,
  }
}

function config(overrides: Partial<Config> = {}): Config {
  return {
    schemaVersion: 1,
    repository: 'D:/Migrated',
    scan: { minSizeMb: 500, excludePaths: [] },
    presets: [
      { id: 'wechat', name: '微信文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'wechat' },
      { id: 'qq', name: 'QQ 文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'qq' },
      { id: 'steam', name: 'Steam 游戏库', category: 'game_library', matchPaths: [], matchProcesses: [], autoMigrate: false, targetSubdir: 'steam' },
    ],
    ...overrides,
  }
}

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  scanMock.loading = false
  scanMock.error = null
  scanMock.recommended = []
  scanMock.scan.mockReset().mockResolvedValue(undefined)
  scanMock.cancelScan.mockReset().mockResolvedValue(true)
  mocks.listDrives.mockReset().mockResolvedValue([
    drive('C', 132 * GB, { totalBytes: 512 * GB }),
    drive('D', 210 * GB),
    drive('E', 900 * GB),
  ])
  mocks.getConfig.mockReset().mockResolvedValue(config())
  mocks.saveConfig.mockReset().mockResolvedValue(undefined)
  mocks.precheckMigrate.mockReset().mockResolvedValue({ ok: true, warnings: [], blockers: [], sourceSizeBytes: 1024, targetFreeBytes: 1e9, vssAvailable: true })
  mocks.startMigrate.mockReset().mockResolvedValue({ id: 'm-1', status: 'active' })
  mocks.cancelMigrate.mockReset().mockResolvedValue(true)
  mocks.listLinks.mockReset().mockResolvedValue([])
  mocks.startRestore.mockReset().mockResolvedValue(true)
  mocks.getRecoveryAdvice.mockReset().mockResolvedValue([])
  mocks.onProgress.mockReset().mockResolvedValue(vi.fn())
  mocks.onVssDegraded.mockReset().mockResolvedValue(vi.fn())
})

describe('home store 扫描与清单', () => {
  it('扫描后只保留一键迁移项，使用预设中文名、按大小降序并默认全勾选', async () => {
    scanMock.recommended = [
      treeNode('C:\\wechat', { sizeBytes: 300, matchedPreset: 'wechat', autoMigrate: true }),
      treeNode('C:\\steam', { sizeBytes: 900, matchedPreset: 'steam', autoMigrate: false }),
      treeNode('C:\\qq', { sizeBytes: 500, matchedPreset: 'qq', autoMigrate: true }),
    ]
    const store = useHomeStore()
    await store.startScan()

    expect(scanMock.scan).toHaveBeenCalledWith('auto', { silentFallback: true })
    expect(store.phase).toBe('review')
    expect(store.items.map((i) => i.name)).toEqual(['QQ 文件', '微信文件'])
    expect(store.items.every((i) => i.checked)).toBe(true)
    expect(store.items[0]?.hint).toBe('搬走后聊天记录照常能看')
    expect(store.checkedTotalBytes).toBe(800)
  })

  it('扫描失败回到 idle 并显示人话错误', async () => {
    scanMock.error = 'Win32 错误: 拒绝访问 (os error 5)'
    const store = useHomeStore()
    await store.startScan()

    expect(store.phase).toBe('idle')
    expect(store.error).toBe('出了点问题，可以到高级模式查看详情')
  })

  it('没有可一键搬走的目录时进入 review 空状态', async () => {
    scanMock.recommended = [treeNode('C:\\steam', { matchedPreset: 'steam', autoMigrate: false })]
    const store = useHomeStore()
    await store.startScan()

    expect(store.phase).toBe('review')
    expect(store.items).toEqual([])
  })

  it('停止扫描后回到 idle，不拿旧推荐列表进入清单页', async () => {
    let resolveScan: () => void = () => {}
    scanMock.scan.mockReturnValueOnce(new Promise<void>((resolve) => { resolveScan = resolve }))
    scanMock.recommended = [treeNode('C:\\wechat', { matchedPreset: 'wechat', autoMigrate: true })]
    const store = useHomeStore()

    const pending = store.startScan()
    await Promise.resolve()
    await store.cancelScan()
    resolveScan()
    await pending

    expect(scanMock.cancelScan).toHaveBeenCalled()
    expect(store.phase).toBe('idle')
  })

  it('目标盘默认选已配置仓库所在盘，否则选剩余空间最大的合格盘', async () => {
    const store = useHomeStore()
    await store.loadDrives()
    expect(store.selectedDrive).toBe('D')
    expect(store.targetCandidates.map((d) => d.letter)).toEqual(['D', 'E'])

    mocks.getConfig.mockResolvedValue(config({ repository: 'C:/Migrated' }))
    await store.loadDrives()
    expect(store.selectedDrive).toBe('E')
  })

  it('没有合格目标盘时 selectedDrive 为 null', async () => {
    mocks.listDrives.mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB })])
    const store = useHomeStore()
    await store.loadDrives()
    expect(store.selectedDrive).toBeNull()
    expect(store.targetCandidates).toEqual([])
  })

  it('selectDrive 写回 repository；保存失败时回滚并显示人话错误', async () => {
    const store = useHomeStore()
    await store.loadDrives()
    await store.selectDrive('E')
    expect(mocks.saveConfig).toHaveBeenCalledWith(expect.objectContaining({ repository: 'E:/Migrated' }))
    expect(store.selectedDrive).toBe('E')

    mocks.saveConfig.mockRejectedValueOnce(new Error('store 错误: 磁盘只读'))
    await store.selectDrive('D')
    expect(store.selectedDrive).toBe('E')
    expect(store.error).toBe('出了点问题，可以到高级模式查看详情')
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/stores/home.test.ts`
预期：失败，找不到 `./home`。

- [ ] **步骤 3：实现 `src/stores/home.ts`**

要点（`defineStore('home', () => {...})`）：
- 状态：`phase = ref<HomePhase>('idle')`、`drives = ref<DriveSpace[]>([])`、`selectedDrive = ref<string | null>(null)`、`items = ref<HomeItem[]>([])`、`currentPath = ref<string | null>(null)`、`progress = ref<ProgressEvent | null>(null)`、`cancelling = ref(false)`、`freedBytes = ref(0)`、`cFreeBytes = ref<number | null>(null)`、`cTotalBytes = ref<number | null>(null)`、`vssDegraded = ref(false)`、`needsRecovery = ref(false)`、`undoing = ref(false)`、`undoFailures = ref<string[]>([])`、`error = ref<string | null>(null)`、`statusMessage = ref<string | null>(null)`、`currentIndex = ref(0)`、`runTotal = ref(0)`；内部 `scanCancelled = ref(false)`。
- 计算：`targetCandidates = drives.filter(d => d.isFixed && d.isNtfs && !d.isSystem && d.freeBytes > 0)`；`selectedTarget` 按 `selectedDrive` 查找；`checkedItems`、`checkedTotalBytes`、`migrating = phase === 'migrating'`。
- `loadDrives()`：并行 `ipc.listDrives()` 与 `ipc.getConfig()`；设置 `drives`、按 `isSystem`（兜底 `letter === 'C'`）设置 `cFreeBytes`/`cTotalBytes`；`selectedDrive` 优先取 `cfg.repository` 盘符（正则 `/^[A-Za-z]:/` 取首字母大写）在 `targetCandidates` 中的项，否则取 `freeBytes` 最大的候选，否则 `null`；异常时清空驱动相关状态并 `error = humanizeError(e)`。
- `selectDrive(letter)`：不在候选内直接返回；记住旧值，先改 `selectedDrive`，再 `getConfig` → `saveConfig({ ...cfg, repository: `${letter}:/Migrated` })`；失败回滚并 `error = humanizeError(e)`。
- `startScan()`：`phase='scanning'`，清空 `error/statusMessage/scanCancelled`；取 `scan = useScanStore()`：
  - 若 `scan.loading`，等其变为 false（`scan.$subscribe` 或等价 watch，立即检查一次），否则 `await scan.scan('auto', { silentFallback: true })`；
  - 若 `scanCancelled` → 复位并 `phase='idle'`（不读推荐列表）；
  - 若 `scan.error` → `error = humanizeError(scan.error)`，`phase='idle'`；
  - 读 `cfg = await ipc.getConfig()`，`presetById = Map(cfg.presets.map(p => [p.id, p]))`；`items` = `scan.recommended.filter(n => n.autoMigrate)` 映射为 `HomeItem`（`presetId: n.matchedPreset`，`name: preset?.name ?? n.displayName`，`hint: hintForCategory(preset?.category)`，`checked: true`，`status: 'pending'`，`note/reason/migrationId: null`），按 `sizeBytes` 降序；`phase='review'`；
  - `catch` → `error = humanizeError(e)`，`phase='idle'`。
- `cancelScan()`：仅 `phase === 'scanning'` 时：`scanCancelled = true`，`await useScanStore().cancelScan()`（抛错则 `error = humanizeError(e)`）。
- `toggleItem(path)`：翻转对应项 `checked`。
- `reset()`：`phase='idle'`，清空 `items/progress/currentPath/error/freedBytes/vssDegraded/needsRecovery/undoFailures/currentIndex/runTotal`，并 `void loadDrives()`（不清 `statusMessage`）。
- `startMigrate`/`cancelMigrate`/`undo` 先按任务 6 接口签名占位（空实现也可，任务 6 填实）。

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/stores/home.test.ts`
预期：全部 PASS。

- [ ] **步骤 5：提交**

```bash
git add src/stores/home.ts src/stores/home.test.ts
git commit -m "feat(home): 新增首页状态 store（扫描、可搬清单与目标盘）"
```

---

### Task 6: home store（批量搬家、取消、完成、恢复原状）

**文件：**
- 修改：`src/stores/home.ts`
- 修改：`src/stores/home.test.ts`

**接口（产出）：**
- `startMigrate(): Promise<void>`、`cancelMigrate(): Promise<void>`、`undo(): Promise<void>`（同任务 5 列表）。
- 行为规则（与规格一致）：
  - 每个勾选项：`precheckMigrate` → 阻断记 `failed`（`reason = humanizeError(blockers[0])`）继续；再 `startMigrate(migrationId, path, presetId, report.vssAvailable)`。
  - `Ok(migration)` → `ok`；`migration.status === 'old_pending_delete'` 时 `note = '旧文件稍后清理'`；`freedBytes += sizeBytes`。
  - `Err(e)`：若 `cancelling && String(e).includes('用户取消')` → `cancelled` 并停止后续；否则 `listLinks()` 找 `source` 不区分大小写匹配且 `status === 'old_pending_delete'` 的记录，找到 → `ok` + `migrationId = rec.id` + `note` + `freedBytes += sizeBytes`；找不到 → `failed` + `reason = humanizeError(e)`，继续下一项。
  - 取消：`cancelling = true` 且调 `ipc.cancelMigrate()`；循环中每项开始前与预检后检查 `cancelling`，剩余勾选项标 `cancelled`。
  - 有失败项时调 `getRecoveryAdvice()`，非空置 `needsRecovery = true`。
  - 结束 `phase='done'`，取消事件订阅，`await loadDrives()`。
  - 订阅 `onProgress`：仅 `event.taskId === 'task-' + 当前 migrationId` 时写入 `progress`；订阅 `onVssDegraded` 置 `vssDegraded = true`。
  - `undo()`：二次确认在视图层；对 `status === 'ok' && migrationId` 的项逐个 `startRestore(migrationId, false)`；失败进 `undoFailures`（`"${name}：${humanizeError(e)}"`）并继续；全部成功 → `await loadDrives()`、`reset()`、`statusMessage = '已恢复原状'`；有失败 → 留在 `done`。

- [ ] **步骤 1：编写失败的测试**

在 `src/stores/home.test.ts` 追加（顶部补 `import { flushPromises } from '@vue/test-utils'`）：

```ts
describe('home store 搬家、取消与恢复原状', () => {
  async function ready(store: ReturnType<typeof useHomeStore>) {
    scanMock.recommended = [
      treeNode('C:\\wechat', { sizeBytes: 300, matchedPreset: 'wechat', autoMigrate: true }),
      treeNode('C:\\qq', { sizeBytes: 500, matchedPreset: 'qq', autoMigrate: true }),
    ]
    await store.loadDrives()
    await store.startScan()
  }

  it('全部成功：累加已腾出、刷新 C 盘剩余并进入完成页', async () => {
    let driveCalls = 0
    mocks.listDrives.mockImplementation(async () => {
      driveCalls += 1
      return [
        drive('C', driveCalls === 1 ? 132 * GB : 200 * GB, { totalBytes: 512 * GB }),
        drive('D', 210 * GB),
      ]
    })
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()

    expect(mocks.startMigrate).toHaveBeenCalledTimes(2)
    expect(mocks.startMigrate).toHaveBeenNthCalledWith(1, expect.any(String), 'C:\\qq', 'qq', true)
    expect(store.phase).toBe('done')
    expect(store.freedBytes).toBe(800)
    expect(store.cFreeBytes).toBe(200 * GB)
    expect(store.runTotal).toBe(2)
    expect(store.items.every((i) => i.status === 'ok')).toBe(true)
  })

  it('预检阻断跳过该项并继续其余项，原因转成人话', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.precheckMigrate.mockImplementation(async (path: string) => path === 'C:\\wechat'
      ? { ok: false, warnings: [], blockers: ['目标盘空间不足：需要约 34.5 GB（含余量），目标盘只剩 12.1 GB'], sourceSizeBytes: 300, targetFreeBytes: 100, vssAvailable: true }
      : { ok: true, warnings: [], blockers: [], sourceSizeBytes: 500, targetFreeBytes: 1e9, vssAvailable: true })

    await store.startMigrate()

    const wechat = store.items.find((i) => i.path === 'C:\\wechat')!
    expect(wechat.status).toBe('failed')
    expect(wechat.reason).toBe('目标盘空间不够了，换一个盘或清理空间后再试')
    expect(mocks.startMigrate).toHaveBeenCalledTimes(1)
    expect(store.freedBytes).toBe(500)
    expect(store.phase).toBe('done')
  })

  it('预检本身抛错时记该项失败并继续下一项', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.precheckMigrate.mockImplementation(async (path: string) => {
      if (path === 'C:\\wechat') throw new Error('Win32 错误: 系统找不到指定的路径')
      return { ok: true, warnings: [], blockers: [], sourceSizeBytes: 1024, targetFreeBytes: 1e9, vssAvailable: true }
    })

    await store.startMigrate()

    expect(store.items.find((i) => i.path === 'C:\\wechat')!.status).toBe('failed')
    expect(store.items.find((i) => i.path === 'C:\\qq')!.status).toBe('ok')
  })

  it('startMigrate 抛错但有 old_pending_delete 记录时改判成功并附注', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.startMigrate.mockRejectedValueOnce(new Error('迁移失败: 记录写入失败，oldPath 保留'))
    mocks.listLinks.mockResolvedValue([{
      id: 'm-9', source: 'C:\\qq', target: 'D:\\Migrated\\qq\\m-9\\data', preset: 'qq',
      createdAt: '', status: 'old_pending_delete', valid: true, broken: false,
    }])

    await store.startMigrate()

    const qq = store.items.find((i) => i.path === 'C:\\qq')!
    expect(qq.status).toBe('ok')
    expect(qq.migrationId).toBe('m-9')
    expect(qq.note).toBe('旧文件稍后清理')
    expect(store.freedBytes).toBe(800)
  })

  it('startMigrate 抛错且无记录记失败，继续下一项', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.startMigrate.mockRejectedValueOnce(new Error('迁移失败: 目标盘空间不足'))

    await store.startMigrate()

    expect(store.items.find((i) => i.path === 'C:\\qq')!.status).toBe('failed')
    expect(store.items.find((i) => i.path === 'C:\\qq')!.reason).toBe('目标盘空间不够了，换一个盘或清理空间后再试')
    expect(store.items.find((i) => i.path === 'C:\\wechat')!.status).toBe('ok')
    expect(store.freedBytes).toBe(300)
  })

  it('存在待恢复任务时 needsRecovery 为 true', async () => {
    const store = useHomeStore()
    await ready(store)
    mocks.startMigrate.mockRejectedValueOnce(new Error('迁移失败: 建链失败'))
    mocks.getRecoveryAdvice.mockResolvedValue([['task-1', 'C:\\qq', 'D:/x']])

    await store.startMigrate()

    expect(store.needsRecovery).toBe(true)
  })

  it('停止搬家后当前项照常完成，剩余项标记为已取消', async () => {
    const store = useHomeStore()
    await ready(store)
    let resolveFirst: (value: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveFirst = resolve }))

    const pending = store.startMigrate()
    await flushPromises()
    await store.cancelMigrate()
    resolveFirst({ id: 'm-1', status: 'active' })
    await pending

    expect(mocks.cancelMigrate).toHaveBeenCalled()
    expect(store.items.find((i) => i.path === 'C:\\qq')!.status).toBe('ok')
    expect(store.items.find((i) => i.path === 'C:\\wechat')!.status).toBe('cancelled')
    expect(store.phase).toBe('done')
  })

  it('收到 vss-degraded 事件时置 vssDegraded', async () => {
    let degraded: (() => void) | null = null
    mocks.onVssDegraded.mockImplementation(async (cb: () => void) => { degraded = cb; return vi.fn() })
    mocks.startMigrate.mockImplementationOnce(async () => { degraded?.(); return { id: 'm-1', status: 'active' } })
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()

    expect(store.vssDegraded).toBe(true)
  })

  it('undo 逐个还原成功项，全部成功后回到 idle 并提示已恢复原状', async () => {
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()
    await store.undo()

    expect(mocks.startRestore).toHaveBeenCalledTimes(2)
    expect(mocks.startRestore).toHaveBeenNthCalledWith(1, expect.any(String), false)
    expect(store.phase).toBe('idle')
    expect(store.statusMessage).toBe('已恢复原状')
  })

  it('undo 部分失败记录 undoFailures 并留在完成页', async () => {
    const store = useHomeStore()
    await ready(store)
    await store.startMigrate()
    mocks.startRestore.mockRejectedValueOnce(new Error('store 错误: 迁移记录不存在'))
    await store.undo()

    expect(store.phase).toBe('done')
    expect(store.undoFailures).toHaveLength(1)
    expect(store.undoFailures[0]).toContain('找不到这条搬移记录，请到高级模式处理')
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/stores/home.test.ts`
预期：新增用例失败（`startMigrate` 尚未实现）。

- [ ] **步骤 3：实现**

按上方“行为规则”补全 `startMigrate` / `cancelMigrate` / `undo`。实现细节：
- `startMigrate` 开头 `if (phase.value !== 'review' || selectedDrive.value === null) return`；重置 `cancelling/freedBytes/progress/vssDegraded/needsRecovery/undoFailures/statusMessage/error`；`runTotal = targets.length`；`currentIndex` 在每项开始时更新为 `idx + 1`。
- 订阅：`const unlistenProgress = await onProgress(...)`、`const unlistenVss = await onVssDegraded(...)`，`finally` 中必须调用两个 unlisten 并把 `progress/currentPath` 清空、`phase='done'`、`await loadDrives()`。
- `migrationId = crypto.randomUUID?.() ?? \`m-${Date.now()}-${idx}\``（与 `MigrateView.vue:14` 兜底一致）。
- 预检后若 `cancelling` 为真：标 `cancelled` 并置循环取消标志，不调用 `startMigrate`。
- `catch` 中 `const cancelledByUser = cancelling.value && String(e).includes('用户取消')`。
- `undo()`：`if (undoing.value) return`；成功后 `await loadDrives(); reset(); statusMessage.value = '已恢复原状'`。

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/stores/home.test.ts`
预期：全部 PASS。

- [ ] **步骤 5：提交**

```bash
git add src/stores/home.ts src/stores/home.test.ts
git commit -m "feat(home): 首页批量搬家、取消、完成与恢复原状"
```

---

### Task 7: HomeView（空闲、扫描、清单、空状态）

**文件：**
- 新建：`src/composables/advancedMode.ts`
- 新建：`src/views/HomeView.vue`
- 新建：`src/views/HomeView.test.ts`

**接口（产出）：**
- `advancedMode: Ref<boolean>`（每次启动 `false`）。
- `HomeView.vue` 元素与文案（`data-testid` 固定）：
  - idle 容器 `home-idle`：容量行 `C 盘已用 {formatSize(total-free)} / 共 {formatSize(total)}，只剩 {formatSize(free)}`（取不到显示 `暂时读不到 C 盘信息`）；错误 `notice notice-error` + “重试”；`statusMessage` 显示为 `notice notice-success`；主按钮 `home-start` 文案 `一键给 C 盘腾空间`；小字 `扫描只查看，不会改动任何文件`；`home-uac-hint` 文案 `如果 Windows 弹出授权提示，请点“是”；点“否”也能用，只是慢一点`。
  - scanning 容器 `home-scanning`：`正在看看 C 盘里哪些东西可以搬走…` + `已用时 {elapsedText}`（0.5s 定时器，复用 `scanStore.scanStartedAt` 写法）+ `home-scan-cancel` 按钮 `停止扫描`（`ask('确定停止扫描吗？', { title: '停止扫描', okLabel: '停止', cancelLabel: '继续', kind: 'warning' })` 确认后 `store.cancelScan()`）。
  - review（`store.items.length > 0`）容器 `home-review`：标题 `发现 {items.length} 个可以搬走的目录，共 {formatSize(checkedTotalBytes)}`；每条 `home-item` 含 checkbox（`:checked` + `@change="store.toggleItem(item.path)"`）、`item.name`、`SizeCell`、`item.hint`；目标盘 `home-target` `<select>`（`:value="store.selectedDrive ?? ''"`，`@change` 调 `store.selectDrive(value)`），选项文案 `{letter} 盘（还剩 {formatSize(freeBytes)}）`；无候选时 `home-no-target` 文案 `没有找到可以搬去的其他盘（需要 NTFS 格式的非系统盘）` + `home-go-settings` 按钮 `去设置`；主按钮 `home-migrate` 文案 `一键搬家，腾出 {formatSize(checkedTotalBytes)}`，`:disabled="store.checkedItems.length === 0 || !store.selectedDrive"`；同样显示 `home-uac-hint`。
  - 空列表容器 `home-empty`：`没有找到可以一键搬走的目录` + `C 盘里没有发现常见的大目录，比如微信、QQ 文件。` + `home-go-advanced` 按钮 `去高级模式看看所有目录`（`advancedMode.value = true; router.push('/scan')`）+ `home-rescan` 按钮 `重新扫描`（`store.startScan()`）。
  - `home-go-settings`：`advancedMode.value = true; router.push('/settings')`。
  - 组件 `onMounted(() => store.loadDrives())`；`useRouter()`。

- [ ] **步骤 1：编写失败的测试**

新建 `src/views/HomeView.test.ts`：

```ts
// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import type { Config, DriveSpace, ScanDriveResult, ScanSnapshot, TreeNode } from '../ipc/types'

const mocks = vi.hoisted(() => ({
  listDrives: vi.fn(), getConfig: vi.fn(), saveConfig: vi.fn(),
  scanDrive: vi.fn(), listRecommended: vi.fn(), cancelScan: vi.fn(),
  precheckMigrate: vi.fn(), startMigrate: vi.fn(), cancelMigrate: vi.fn(),
  listLinks: vi.fn(), startRestore: vi.fn(), getRecoveryAdvice: vi.fn(),
  onProgress: vi.fn(), onVssDegraded: vi.fn(),
  onScanProgress: vi.fn(), onScanInvalidated: vi.fn(), onScanPatched: vi.fn(),
  ask: vi.fn(), push: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    listDrives: mocks.listDrives, getConfig: mocks.getConfig, saveConfig: mocks.saveConfig,
    scanDrive: mocks.scanDrive, listRecommended: mocks.listRecommended, cancelScan: mocks.cancelScan,
    precheckMigrate: mocks.precheckMigrate, startMigrate: mocks.startMigrate, cancelMigrate: mocks.cancelMigrate,
    listLinks: mocks.listLinks, startRestore: mocks.startRestore, getRecoveryAdvice: mocks.getRecoveryAdvice,
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress, onVssDegraded: mocks.onVssDegraded,
  onScanProgress: mocks.onScanProgress, onScanInvalidated: mocks.onScanInvalidated, onScanPatched: mocks.onScanPatched,
}))
vi.mock('@tauri-apps/plugin-dialog', () => ({ ask: mocks.ask }))
vi.mock('vue-router', () => ({ useRouter: () => ({ push: mocks.push }) }))

import HomeView from './HomeView.vue'
import { advancedMode } from '../composables/advancedMode'

const GB = 1024 ** 3

function drive(letter: string, freeBytes: number, overrides: Partial<DriveSpace> = {}): DriveSpace {
  return { letter, root: `${letter}:\\`, totalBytes: freeBytes * 2, freeBytes, isSystem: letter === 'C', isNtfs: true, isFixed: true, ...overrides }
}

function treeNode(path: string, overrides: Partial<TreeNode> = {}): TreeNode {
  return {
    path, displayName: path.split('\\').filter(Boolean).pop() ?? path, sizeBytes: 1024,
    linkedTargetSizeBytes: null, fileCount: 1, dirCount: 1, depth: 0, isReparse: false,
    reparseTag: null, isJunction: false, accessState: 'accessible', matchedPreset: null,
    category: null, autoMigrate: false, scanStatus: null, migrationId: null, childCount: 0,
    filteredChildCount: 0, ...overrides,
  }
}

function config(): Config {
  return {
    schemaVersion: 1, repository: 'D:/Migrated', scan: { minSizeMb: 500, excludePaths: [] },
    presets: [
      { id: 'wechat', name: '微信文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'wechat' },
      { id: 'qq', name: 'QQ 文件', category: 'communication', matchPaths: [], matchProcesses: [], autoMigrate: true, targetSubdir: 'qq' },
    ],
  }
}

const snapshot: ScanSnapshot = {
  scanId: 's1', source: 'mft', roots: [], filteredRootCount: 0,
  rootFileSummary: { directFileSizeBytes: 0, directFileCount: 0, systemMetadataSizeBytes: null, totalKnownSizeBytes: 0, incomplete: false },
  diagnostics: { scannedRecords: 0, scannedDirs: 0, scannedFiles: 0, skippedRecords: 0, orphanEntries: 0, hardLinkEntries: 0, unresolvedExtensions: 0 },
}

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  advancedMode.value = false
  mocks.listDrives.mockReset().mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB }), drive('D', 210 * GB)])
  mocks.getConfig.mockReset().mockResolvedValue(config())
  mocks.saveConfig.mockReset().mockResolvedValue(undefined)
  mocks.scanDrive.mockReset().mockResolvedValue({ kind: 'complete', snapshot } as ScanDriveResult)
  mocks.listRecommended.mockReset().mockResolvedValue([
    treeNode('C:\\Users\\x\\Documents\\WeChat Files', { sizeBytes: 32 * GB, matchedPreset: 'wechat', autoMigrate: true }),
    treeNode('C:\\Users\\x\\Documents\\Tencent Files', { sizeBytes: 8 * GB, matchedPreset: 'qq', autoMigrate: true }),
  ])
  mocks.cancelScan.mockReset().mockResolvedValue(true)
  mocks.precheckMigrate.mockReset().mockResolvedValue({ ok: true, warnings: [], blockers: [], sourceSizeBytes: 1024, targetFreeBytes: 1e9, vssAvailable: true })
  mocks.startMigrate.mockReset().mockResolvedValue({ id: 'm-1', status: 'active' })
  mocks.cancelMigrate.mockReset().mockResolvedValue(true)
  mocks.listLinks.mockReset().mockResolvedValue([])
  mocks.startRestore.mockReset().mockResolvedValue(true)
  mocks.getRecoveryAdvice.mockReset().mockResolvedValue([])
  for (const fn of [mocks.onProgress, mocks.onVssDegraded, mocks.onScanProgress, mocks.onScanInvalidated, mocks.onScanPatched]) {
    fn.mockReset().mockResolvedValue(vi.fn())
  }
  mocks.ask.mockReset().mockResolvedValue(false)
})

describe('HomeView 首页与清单', () => {
  it('空闲页显示 C 盘容量、主按钮与授权说明', async () => {
    const wrapper = mount(HomeView)
    await flushPromises()
    expect(wrapper.text()).toContain('C 盘已用 380.0 GB / 共 512.0 GB，只剩 132.0 GB')
    expect(wrapper.get('[data-testid="home-start"]').text()).toContain('一键给 C 盘腾空间')
    expect(wrapper.get('[data-testid="home-uac-hint"]').text()).toContain('如果 Windows 弹出授权提示')
  })

  it('读不到盘信息时不白屏并显示占位文案', async () => {
    mocks.listDrives.mockRejectedValue(new Error('Win32 错误: 仅支持 Windows'))
    const wrapper = mount(HomeView)
    await flushPromises()
    expect(wrapper.text()).toContain('暂时读不到 C 盘信息')
    expect(wrapper.find('[data-testid="home-start"]').exists()).toBe(true)
  })

  it('点开始扫描后显示可搬清单、目标盘与搬家按钮', async () => {
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()

    expect(mocks.scanDrive).toHaveBeenCalledWith('auto')
    const text = wrapper.text()
    expect(text).toContain('发现 2 个可以搬走的目录，共 40.0 GB')
    expect(text).toContain('微信文件')
    expect(text).toContain('32.0 GB')
    expect(text).toContain('搬走后聊天记录照常能看')
    expect((wrapper.get('[data-testid="home-target"]').element as HTMLSelectElement).value).toBe('D')
    expect(wrapper.get('[data-testid="home-migrate"]').text()).toContain('一键搬家，腾出 40.0 GB')
  })

  it('取消勾选后搬家按钮显示新的总大小', async () => {
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    await wrapper.findAll('[data-testid="home-item"] input[type="checkbox"]')[0]!.setValue(false)
    expect(wrapper.get('[data-testid="home-migrate"]').text()).toContain('腾出 8.0 GB')
  })

  it('扫描中显示人话文案、已用时与停止按钮，确认后回到空闲页', async () => {
    let resolveScan: (v: ScanDriveResult) => void = () => {}
    mocks.scanDrive.mockReturnValueOnce(new Promise((resolve) => { resolveScan = resolve }))
    mocks.ask.mockResolvedValueOnce(true)
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('正在看看 C 盘里哪些东西可以搬走')
    expect(wrapper.text()).toContain('已用时')
    await wrapper.get('[data-testid="home-scan-cancel"]').trigger('click')
    await flushPromises()
    expect(mocks.ask).toHaveBeenCalled()
    resolveScan({ kind: 'complete', snapshot })
    await flushPromises()
    expect(wrapper.find('[data-testid="home-idle"]').exists()).toBe(true)
  })

  it('没有可搬目录时显示空状态与高级模式入口', async () => {
    mocks.listRecommended.mockResolvedValue([])
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('没有找到可以一键搬走的目录')
    expect(wrapper.find('[data-testid="home-migrate"]').exists()).toBe(false)
    await wrapper.get('[data-testid="home-go-advanced"]').trigger('click')
    expect(advancedMode.value).toBe(true)
    expect(mocks.push).toHaveBeenCalledWith('/scan')
  })

  it('没有合格目标盘时提示并禁用一键搬家', async () => {
    mocks.listDrives.mockResolvedValue([drive('C', 132 * GB, { totalBytes: 512 * GB })])
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('没有找到可以搬去的其他盘')
    expect(wrapper.get('[data-testid="home-migrate"]').attributes('disabled')).toBeDefined()
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/views/HomeView.test.ts`
预期：失败，找不到 `./HomeView.vue`。

- [ ] **步骤 3：实现**

新建 `src/composables/advancedMode.ts`：

```ts
import { ref } from 'vue'

/** 高级模式开关：内存态，每次启动或刷新都回到简化模式。 */
export const advancedMode = ref(false)
```

新建 `src/views/HomeView.vue`：`<script setup lang="ts">` 使用 `useHomeStore`、`useScanStore`（仅 scanning 阶段取 `progress`/`scanStartedAt`/`loading` 与计时）、`useRouter`、`formatSize`、`SizeCell`、`humanizeError` 不需要（store 已处理）、lucide 图标（`LoaderCircle` 等）；按上方接口块实现 `idle/scanning/review/空列表` 四个分支与样式（复用全局 `.page`、`.button`、`.notice`、`.button-large` 等类）。计时器在 `loading` 结束时清理，`onUnmounted` 也要清理（写法参考 `ScanView.vue:189-213`）。进度条宽度 = 已用百分比（`total>0 ? Math.round((total-free)/total*100) : 0`）。

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/views/HomeView.test.ts`
预期：全部 PASS。

- [ ] **步骤 5：提交**

```bash
git add src/composables/advancedMode.ts src/views/HomeView.vue src/views/HomeView.test.ts
git commit -m "feat(home): 一键腾空间首页（空闲、扫描、清单与空状态）"
```

---

### Task 8: HomeView（搬家进度、完成、恢复原状）

**文件：**
- 修改：`src/views/HomeView.vue`
- 修改：`src/views/HomeView.test.ts`

**接口（产出）：**
- migrating 容器 `home-migrating`：标题 `正在搬家：第 {store.currentIndex}/{store.runTotal} 个 · {当前 running 项 name}`；4 步人话进度（标签固定：`检查能不能搬`、`复制文件`、`检查复制结果`、`完成`；按 `store.progress?.stage` 映射：`snapshot` → 第 1 步；`copying` → 第 2 步；`verifying`/`renaming_source`/`syncing` → 第 3 步；`creating_junction`/`recording`/`cleaning` → 第 4 步；无进度→ 第 1 步）；百分比 `{store.progress?.percent ?? 0}%`；`transfer` 存在时 `已处理 {formatSize(completedBytes)} / {formatSize(totalBytes)}`；`home-cancel` 按钮 `停止搬家`，点击 `ask('确定停止吗？已经复制一半的文件会自动清理，不会损坏原来的数据。', { title: '停止搬家', okLabel: '停止', cancelLabel: '继续搬', kind: 'warning' })`，确认后 `store.cancelMigrate()`；`:disabled="store.cancelling"`。
- done 容器 `home-done`：标题 `✅ 已腾出 {formatSize(store.freedBytes)}，C 盘现在剩 {formatSize(store.cFreeBytes ?? 0)}`；成功项 `{name} {SizeCell} {note}`；失败项 `没搬成：{name}（{reason}）`；取消项 `已停止，剩余 {cancelledCount} 个没有搬`（仅当有 cancelled）；`store.needsRecovery` 时 `有目录需要修复，请到高级模式查看` + 按钮 `去查看`（`advancedMode.value = true; router.push('/links')`）；`store.vssDegraded` 时 `有文件正在使用，已自动用普通方式完成，不影响结果。`；`store.undoFailures` 逐条 `恢复失败：{f}`；按钮 `home-done` 文案 `完成`（`store.reset()`）；`home-undo` 文案 `{store.undoing ? '正在恢复原状…' : '搬错了？恢复原状'}`（仅当存在 ok 项；点击 `ask('确定把刚搬走的目录搬回原来的位置吗？', { title: '恢复原状', okLabel: '恢复', cancelLabel: '取消' })` 确认后 `store.undo()`）。

- [ ] **步骤 1：编写失败的测试**

在 `src/views/HomeView.test.ts` 追加：

```ts
describe('HomeView 搬家、完成与恢复原状', () => {
  async function toReview() {
    const wrapper = mount(HomeView)
    await flushPromises()
    await wrapper.get('[data-testid="home-start"]').trigger('click')
    await flushPromises()
    return wrapper
  }

  it('搬家进行中显示第几个、四步进度与停止按钮', async () => {
    let resolveMigrate: (v: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveMigrate = resolve }))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    const text = wrapper.text()
    expect(text).toContain('正在搬家：第 1/2 个 · 微信文件')
    expect(text).toContain('检查能不能搬')
    expect(text).toContain('复制文件')
    expect(text).toContain('检查复制结果')
    expect(wrapper.find('[data-testid="home-cancel"]').exists()).toBe(true)

    resolveMigrate({ id: 'm-1', status: 'active' })
    await flushPromises()
    await flushPromises()
    expect(wrapper.find('[data-testid="home-done"]').exists()).toBe(true)
  })

  it('显示进度事件里的百分比与已处理大小', async () => {
    let progressHandler: ((event: { taskId: string; stage: string; percent: number; message: string; transfer?: { phase: string; completedBytes: number; totalBytes: number; completedFiles: number; totalFiles: number } }) => void) | null = null
    mocks.onProgress.mockImplementation(async (cb: typeof progressHandler) => { progressHandler = cb; return vi.fn() })
    let resolveMigrate: (v: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveMigrate = resolve }))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    const calls = mocks.startMigrate.mock.calls
    const migrationId = calls[calls.length - 1]![0] as string
    progressHandler!({
      taskId: `task-${migrationId}`, stage: 'copying', percent: 40, message: '复制中',
      transfer: { phase: 'copying', completedBytes: 10 * GB, totalBytes: 32 * GB, completedFiles: 10, totalFiles: 32 },
    })
    await flushPromises()
    expect(wrapper.text()).toContain('40%')
    expect(wrapper.text()).toContain('10.0 GB / 32.0 GB')

    resolveMigrate({ id: 'm-1', status: 'active' })
    await flushPromises()
  })

  it('完成后显示已腾出、C 盘剩余、成功项与恢复按钮', async () => {
    mocks.ask.mockResolvedValueOnce(true)
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('已腾出 40.0 GB')
    expect(wrapper.text()).toContain('C 盘现在剩 132.0 GB')
    await wrapper.get('[data-testid="home-undo"]').trigger('click')
    await flushPromises()
    expect(mocks.ask).toHaveBeenCalledWith('确定把刚搬走的目录搬回原来的位置吗？', expect.objectContaining({ title: '恢复原状' }))
    expect(mocks.startRestore).toHaveBeenCalledTimes(2)
  })

  it('完成页列出没搬成的目录与人话原因', async () => {
    mocks.precheckMigrate.mockImplementation(async (path: string) => path.includes('WeChat')
      ? { ok: false, warnings: [], blockers: ['目标盘空间不足：需要约 34.5 GB（含余量），目标盘只剩 12.1 GB'], sourceSizeBytes: 32 * GB, targetFreeBytes: 12 * GB, vssAvailable: true }
      : { ok: true, warnings: [], blockers: [], sourceSizeBytes: 8 * GB, targetFreeBytes: 200 * GB, vssAvailable: true })
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('没搬成：微信文件')
    expect(wrapper.text()).toContain('目标盘空间不够了，换一个盘或清理空间后再试')
  })

  it('点完成回到空闲页', async () => {
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()
    await wrapper.get('[data-testid="home-done"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="home-idle"]').exists()).toBe(true)
  })

  it('搬家途中卸载再挂载首页仍显示搬家进度', async () => {
    let resolveMigrate: (v: { id: string; status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValueOnce(new Promise((resolve) => { resolveMigrate = resolve }))
    const wrapper = await toReview()
    await wrapper.get('[data-testid="home-migrate"]').trigger('click')
    await flushPromises()
    wrapper.unmount()

    const remounted = mount(HomeView)
    await flushPromises()
    expect(remounted.text()).toContain('正在搬家：第 1/2 个')

    resolveMigrate({ id: 'm-1', status: 'active' })
    await flushPromises()
    await flushPromises()
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/views/HomeView.test.ts`
预期：新增用例失败（未渲染 migrating/done 分支）。

- [ ] **步骤 3：实现**

在 `HomeView.vue` 增加 `migrating` 与 `done` 分支与对应计算（`currentName`、步骤映射、`cancelledCount`、`failedItems`、`okItems`），以及 `confirmCancel`、`confirmUndo`、`goLinks` 函数。注意 `onMounted` 只调 `store.loadDrives()`，不要重置 phase（保证卸载再挂载仍显示进度）。

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/views/HomeView.test.ts`
预期：全部 PASS。

- [ ] **步骤 5：提交**

```bash
git add src/views/HomeView.vue src/views/HomeView.test.ts
git commit -m "feat(home): 首页搬家进度、完成页与恢复原状"
```

---

### Task 9: 路由、侧边栏高级模式与关闭确认

**文件：**
- 修改：`src/router/index.ts`
- 新建：`src/router/index.test.ts`
- 修改：`src/App.vue`
- 修改：`src/App.test.ts`

**接口（产出）：**
- 路由：`/` 重定向到 `/home`；新增 `{ path: '/home', name: 'home', component: () => import('../views/HomeView.vue') }`。
- `App.vue`：
  - `useRoute()`/`useRouter()`；`const homeStore = useHomeStore()`。
  - 侧边栏 `<nav class="nav-list">` 顶部始终有 `<RouterLink to="/home"><Sparkles :size="17" /> <span>一键腾空间</span></RouterLink>`；`<template v-if="advancedMode">` 内保留原两组导航（工作区：扫描分析/迁移/软链接管理；记录：操作历史/设置）。
  - 侧边栏底部新增 `<button class="advanced-toggle" data-testid="toggle-advanced" @click="toggleAdvanced">{{ advancedMode ? '退出高级模式' : '高级模式' }}</button>`，保留原“本地运行 · 数据不上传”。
  - `toggleAdvanced()`：翻转 `advancedMode`；若变为 `false` 且 `route.name !== 'home'` → `router.push('/home')`。
  - 关闭确认：`confirmClose(scanStore.loading, migrateStore.running || homeStore.migrating)`。

- [ ] **步骤 1：编写失败的测试**

新建 `src/router/index.test.ts`：

```ts
// @vitest-environment jsdom
import { describe, expect, it } from 'vitest'
import { router } from './index'

describe('router', () => {
  it('根路径重定向到一键腾空间首页', async () => {
    await router.push('/')
    await router.isReady()
    expect(router.currentRoute.value.name).toBe('home')
    expect(router.currentRoute.value.path).toBe('/home')
  })
})
```

修改 `src/App.test.ts`：
- `mocks` 增加 `push: vi.fn(), routeName: 'home'`。
- 把 `vi.mock('vue-router', ...)` 改为：

```ts
vi.mock('vue-router', async () => {
  const { h } = await import('vue')
  return {
    RouterView: { name: 'RouterView', render: () => null },
    RouterLink: {
      name: 'RouterLink',
      props: ['to'],
      setup(_props: unknown, { slots }: { slots: { default?: () => unknown } }) {
        return () => h('a', slots.default?.())
      },
    },
    useRoute: () => ({ name: mocks.routeName }),
    useRouter: () => ({ push: mocks.push }),
  }
})
```

- `vi.mock('./ipc/invoke', ...)` 与 `vi.mock('./ipc/events', ...)` 保持现状即可（App 不触发 home 的 IPC）；`beforeEach` 里增加 `mocks.push.mockReset()`、`mocks.routeName = 'home'`，并 `const { advancedMode } = await import('./composables/advancedMode'); advancedMode.value = false`。
- 追加用例：

```ts
describe('App 简化模式导航', () => {
  it('默认只显示一键腾空间，不显示高级导航', async () => {
    const wrapper = await mountApp()
    expect(wrapper.text()).toContain('一键腾空间')
    expect(wrapper.text()).not.toContain('扫描分析')
    expect(wrapper.text()).toContain('高级模式')
  })

  it('点击高级模式后显示原五项导航', async () => {
    const wrapper = await mountApp()
    await wrapper.get('[data-testid="toggle-advanced"]').trigger('click')
    expect(wrapper.text()).toContain('扫描分析')
    expect(wrapper.text()).toContain('软链接管理')
    expect(wrapper.text()).toContain('操作历史')
    expect(wrapper.text()).toContain('退出高级模式')
  })

  it('在高级页面退出高级模式时跳回首页', async () => {
    mocks.routeName = 'scan'
    const wrapper = await mountApp()
    await wrapper.get('[data-testid="toggle-advanced"]').trigger('click')
    await wrapper.get('[data-testid="toggle-advanced"]').trigger('click')
    expect(mocks.push).toHaveBeenCalledWith('/home')
  })

  it('首页搬家进行中提示将中断迁移', async () => {
    const { useHomeStore } = await import('./stores/home')
    useHomeStore().phase = 'migrating'
    await mountApp()
    mocks.ask.mockResolvedValueOnce(false)
    await closeHandler!(closeEvent())
    expect(mocks.ask).toHaveBeenCalledWith(
      '正在迁移中，关闭窗口将中断迁移。确定要关闭吗？',
      expect.objectContaining({ kind: 'warning' }),
    )
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/router/index.test.ts src/App.test.ts`
预期：失败（无 `/home` 路由、无开关按钮）。

- [ ] **步骤 3：实现**

按上方接口修改 `src/router/index.ts` 与 `src/App.vue`（`<script setup>` 导入 `useRoute`、`useRouter`、`advancedMode`、`useHomeStore`）。

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/router/index.test.ts src/App.test.ts`
预期：全部 PASS。

- [ ] **步骤 5：全量验证**

运行：`pnpm test`
运行：`pnpm build`
运行：`cargo test --manifest-path src-tauri/Cargo.toml`
预期：全部 PASS，无类型错误。

- [ ] **步骤 6：提交**

```bash
git add src/router/index.ts src/router/index.test.ts src/App.vue src/App.test.ts
git commit -m "feat(nav): 默认进入一键腾空间首页，五页收进高级模式开关"
```
