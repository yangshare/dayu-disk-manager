# 扫描结果快速进入目录 实现计划

> **面向 AI 代理的工作者：** 必需子技能：使用 superpowers:subagent-driven-development（推荐）或 superpowers:executing-plans 逐任务实现此计划。步骤使用复选框（`- [ ]`）语法来跟踪进度。

**目标：** 在扫描结果树每行与推荐迁移列表提供“打开目录”入口，一键用 Windows 资源管理器打开对应目录。

**架构：** 前端 `ScanView.vue` 通过新增 IPC `open_directory(path)` 调用 Rust 命令；Rust 命令校验路径后经 `win32::open_directory` 用 `ShellExecuteW("explore")` 打开目录。打开失败只在扫描页显示内联错误，不触碰扫描状态。

**技术栈：** Rust + Tauri 2 + `windows` crate 0.62 + Vue 3 + Pinia + Vitest

---

## 文件结构

- 修改：`src-tauri/src/win32.rs` — 新增路径校验、ShellExecute 返回值分类、`open_directory` 打开目录及单测。
- 修改：`src-tauri/src/commands.rs` — 新增 `open_directory` Tauri 命令及参数校验单测。
- 修改：`src-tauri/src/lib.rs` — 在 `generate_handler!` 注册命令。
- 修改：`src/ipc/invoke.ts` — 前端 IPC 封装 `openDirectory`。
- 修改：`src/views/ScanView.vue` — 行内图标按钮、推荐列表按钮、错误提示与样式。
- 修改：`src/views/ScanView.test.ts` — 前端交互与错误处理单测。

---

### 任务 1：Win32 打开目录能力

**文件：**
- 修改：`src-tauri/src/win32.rs`
- 测试：`src-tauri/src/win32.rs` 的 `#[cfg(test)] mod tests`

- [ ] **步骤 1：编写失败的测试**

在 `src-tauri/src/win32.rs` 的 `mod tests` 末尾（`request_elevation_manual_gate` 之前）加入：

```rust
    /// open_directory 返回值分类：>32 成功，否则失败并保留 code。
    #[test]
    fn classify_open_directory_result_boundaries() {
        assert_eq!(classify_open_directory_result(33), Ok(()));
        assert_eq!(classify_open_directory_result(42), Ok(()));
        assert_eq!(classify_open_directory_result(32), Err(32));
        assert_eq!(classify_open_directory_result(2), Err(2));
        assert_eq!(classify_open_directory_result(0), Err(0));
    }

    /// 已存在目录通过校验。
    #[test]
    fn validate_open_directory_path_accepts_existing_dir() {
        let dir = TempDir::new().unwrap();
        assert!(validate_open_directory_path(dir.path()).is_ok());
    }

    /// 空路径、相对路径、NUL、文件、不存在路径均被拒绝。
    #[test]
    fn validate_open_directory_path_rejects_invalid_paths() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(validate_open_directory_path(Path::new("")).is_err());
        assert!(validate_open_directory_path(Path::new("relative\\dir")).is_err());
        assert!(validate_open_directory_path(Path::new("C:\\bad\0dir")).is_err());
        assert!(validate_open_directory_path(&file).is_err());
        assert!(validate_open_directory_path(&dir.path().join("missing")).is_err());
    }
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml classify_open_directory_result_boundaries`

预期：编译失败，报 `cannot find function classify_open_directory_result`。

运行：`cargo test --manifest-path src-tauri/Cargo.toml validate_open_directory_path`

预期：编译失败，报 `cannot find function validate_open_directory_path`。

- [ ] **步骤 3：编写最少实现代码**

在 `src-tauri/src/win32.rs` 的 `request_elevation` 之后、非 windows stub 段之前加入：

```rust
/// 校验待打开目录路径：非空、无 NUL、绝对路径、存在且是目录。
pub fn validate_open_directory_path(path: &Path) -> AppResult<()> {
    let text = path.to_string_lossy();
    if text.trim().is_empty() {
        return Err(AppError::Win32("目录路径为空".into()));
    }
    if text.contains('\0') {
        return Err(AppError::Win32("目录路径包含非法字符".into()));
    }
    if !path.is_absolute() {
        return Err(AppError::Win32("目录路径不是绝对路径".into()));
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(AppError::Win32("路径不是目录".into())),
        Err(e) => Err(AppError::Win32(format!("目录不存在或无法访问: {e}"))),
    }
}

/// `ShellExecuteW` 返回值分类：>32 表示成功，否则保留原始 code。
pub fn classify_open_directory_result(hinst: isize) -> Result<(), u32> {
    if hinst > 32 {
        Ok(())
    } else {
        Err(hinst as u32)
    }
}

/// 用 Windows 资源管理器打开指定目录。
#[cfg(windows)]
pub fn open_directory(path: &Path) -> AppResult<()> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    validate_open_directory_path(path)?;
    let verb = to_wide("explore");
    let wide_path = to_wide(&path_to_str(path));
    let hinst = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(wide_path.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    classify_open_directory_result(hinst.0 as isize)
        .map_err(|code| AppError::Win32(format!("打开目录失败（ShellExecuteW 返回 {code}）")))
}

/// 非 Windows 平台 stub。
#[cfg(not(windows))]
pub fn open_directory(_path: &Path) -> AppResult<()> {
    Err(AppError::Win32("仅支持 Windows".into()))
}
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml classify_open_directory_result_boundaries`

预期：PASS（1 passed）。

运行：`cargo test --manifest-path src-tauri/Cargo.toml validate_open_directory_path`

预期：PASS（2 passed）。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/win32.rs
git commit -m "feat(win32): 新增校验与 ShellExecute 打开目录能力"
```

---

### 任务 2：Tauri 命令注册

**文件：**
- 修改：`src-tauri/src/commands.rs`
- 修改：`src-tauri/src/lib.rs`
- 测试：`src-tauri/src/commands.rs` 的 `mod tests`

- [ ] **步骤 1：编写失败的测试**

在 `src-tauri/src/commands.rs` 的 `mod tests` 内加入（放在模块顶部已有 use 之后任意位置）：

```rust
    #[test]
    fn open_directory_rejects_empty_path() {
        assert!(open_directory(String::new()).is_err());
    }

    #[test]
    fn open_directory_rejects_relative_path() {
        assert!(open_directory("relative\\dir".into()).is_err());
    }
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml open_directory_rejects`

预期：编译失败，报 `cannot find function open_directory`。

- [ ] **步骤 3：编写最少实现代码**

在 `src-tauri/src/commands.rs` 的 `take_startup_scan_intent_impl` 之后加入：

```rust
#[tauri::command]
pub fn open_directory(path: String) -> AppResult<()> {
    crate::win32::open_directory(Path::new(&path))
}
```

在 `src-tauri/src/lib.rs` 的 `generate_handler!` 列表中，`commands::reveal_node,` 之后加入：

```rust
            commands::open_directory,
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml open_directory_rejects`

预期：PASS（2 passed）。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/commands.rs src-tauri/src/lib.rs
git commit -m "feat(commands): 新增 open_directory 命令"
```

---

### 任务 3：前端入口与提示

**文件：**
- 修改：`src/ipc/invoke.ts`
- 修改：`src/views/ScanView.vue`
- 测试：`src/views/ScanView.test.ts`

- [ ] **步骤 1：编写失败的测试**

在 `src/views/ScanView.test.ts` 顶部 `mocks` 对象加入：

```ts
  openDirectory: vi.fn(),
```

`vi.mock('../ipc/invoke', ...)` 的 `ipc` 对象加入：

```ts
    openDirectory: mocks.openDirectory,
```

`beforeEach` 中 `mocks.revealNode.mockReset()...` 之后加入：

```ts
  mocks.openDirectory.mockReset().mockResolvedValue(undefined)
```

在文件末尾 `describe('ScanView 缩进树表', ...)` 内（最后一个 `it` 之后）加入：

```ts
  it('行内打开目录按钮调用 ipc.openDirectory 并传节点 path', async () => {
    const root = node('C:\\Users', { childCount: 0 })
    mocks.scanDrive.mockResolvedValueOnce(complete('s1', 'mft', [root]))
    mocks.listRecommended.mockResolvedValueOnce([])
    const wrapper = mount(ScanView)

    await startScan(wrapper)
    const btn = wrapper.get(`[data-testid="open-${eid('C:\\Users')}"]`)
    expect(btn.attributes('title')).toBe('在资源管理器中打开')
    expect(btn.attributes('aria-label')).toBe('打开目录')
    await btn.trigger('click')
    await flushPromises()

    expect(mocks.openDirectory).toHaveBeenCalledWith('C:\\Users')
  })

  it('推荐迁移列表打开目录按钮调用 ipc.openDirectory', async () => {
    const rec = node('C:\\Users\\me\\AppData', { depth: 2, matchedPreset: 'p1', autoMigrate: true })
    mocks.scanDrive.mockResolvedValueOnce(complete('s1', 'mft', [node('C:\\Users', { childCount: 1 })]))
    mocks.listRecommended.mockResolvedValueOnce([rec])
    const wrapper = mount(ScanView)

    await startScan(wrapper)
    await wrapper.get(`[data-testid="open-rec-${eid(rec.path)}"]`).trigger('click')
    await flushPromises()

    expect(mocks.openDirectory).toHaveBeenCalledWith(rec.path)
  })

  it('打开目录失败时显示错误提示并保留扫描结果', async () => {
    const root = node('C:\\Users', {})
    mocks.openDirectory.mockRejectedValueOnce('访问被拒绝')
    mocks.scanDrive.mockResolvedValueOnce(complete('s1', 'mft', [root]))
    mocks.listRecommended.mockResolvedValueOnce([])
    const wrapper = mount(ScanView)

    await startScan(wrapper)
    await wrapper.get(`[data-testid="open-${eid('C:\\Users')}"]`).trigger('click')
    await flushPromises()

    const notice = wrapper.get('[data-testid="open-error"]')
    expect(notice.text()).toContain('无法打开目录')
    expect(notice.text()).toContain('访问被拒绝')
    expect(wrapper.find('tr.tree-row').exists()).toBe(true)
  })

  it('不可访问节点仍提供打开目录入口', async () => {
    const inacc = node('C:\\locked', { accessState: 'inaccessible' })
    mocks.scanDrive.mockResolvedValueOnce(complete('s1', 'mft', [inacc]))
    mocks.listRecommended.mockResolvedValueOnce([])
    const wrapper = mount(ScanView)

    await startScan(wrapper)
    expect(wrapper.find(`[data-testid="open-${eid('C:\\locked')}"]`).exists()).toBe(true)
  })
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm test -- src/views/ScanView.test.ts`

预期：新增用例 FAIL，`open-...` 元素不存在，且 `mocks.openDirectory` 未被调用。

- [ ] **步骤 3：编写最少实现代码**

`src/ipc/invoke.ts` 的 `ipc` 对象中 `revealNode` 之后加入：

```ts
  openDirectory: (path: string) => invoke<void>('open_directory', { path }),
```

`src/views/ScanView.vue` script 顶部：

1. 将 `import { computed, nextTick } from 'vue'` 改为：

```ts
import { computed, nextTick, ref } from 'vue'
```

2. 在 `import SizeCell from '../components/SizeCell.vue'` 之后加入：

```ts
import { ipc } from '../ipc/invoke'
```

3. 在 `@lucide/vue` 的导入列表中加入 `FolderOpen`（放在 `Link2` 之后）：

```ts
  Link2, FolderOpen, Sparkles, AlertTriangle, Info, LoaderCircle,
```

4. 在 `const router = useRouter()` 之后加入：

```ts
const openError = ref<string | null>(null)

async function openDirectory(path: string) {
  openError.value = null
  try {
    await ipc.openDirectory(path)
  } catch (openDirError) {
    const message = openDirError instanceof Error ? openDirError.message : String(openDirError)
    openError.value = `无法打开目录：${message}`
  }
}
```

`src/views/ScanView.vue` template 中：

1. 在 `<div v-if="store.error" class="notice notice-error">{{ store.error }}</div>` 之后加入：

```html
    <div v-if="openError" class="notice notice-error" data-testid="open-error">{{ openError }}</div>
```

2. 推荐迁移列表的“定位”按钮替换为：

```html
            <div class="recommended-actions">
              <button class="button button-quiet" :data-testid="`open-rec-${encodeId(rec.path)}`" @click="openDirectory(rec.path)">
                <FolderOpen :size="14" /> 打开目录
              </button>
              <button class="button button-quiet" :data-testid="`reveal-${encodeId(rec.path)}`" @click="revealNode(rec.path)">
                定位 <ArrowRight :size="14" />
              </button>
            </div>
```

3. 树表操作列 `<td>` 内容替换为：

```html
                  <td>
                    <div class="row-actions">
                      <button
                        class="button button-quiet open-dir-button"
                        :data-testid="`open-${encodeId(row.node.path)}`"
                        title="在资源管理器中打开"
                        aria-label="打开目录"
                        @click="openDirectory(row.node.path)"
                      >
                        <FolderOpen :size="14" />
                      </button>
                      <button
                        v-if="showMigrateAction(row.node)"
                        class="button button-quiet"
                        :data-testid="`migrate-${encodeId(row.node.path)}`"
                        @click="migrate(row.node)"
                      >
                        {{ row.node.autoMigrate ? '一键迁移' : '自定义迁移' }}
                        <ArrowRight :size="14" />
                      </button>
                      <button
                        v-else-if="row.node.scanStatus && managedStatuses.has(row.node.scanStatus)"
                        class="button button-secondary"
                        @click="viewLinks"
                      >
                        <Link2 :size="14" /> 查看链接
                      </button>
                      <span v-else class="muted">—</span>
                    </div>
                  </td>
```

4. 在 `<style scoped>` 内 `.recommended-meta` 规则之后加入：

```css
.recommended-actions { display: flex; align-items: center; gap: 8px; }
.row-actions { display: flex; align-items: center; justify-content: flex-end; gap: 6px; white-space: nowrap; }
.open-dir-button { padding: 0 9px; }
```

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm test -- src/views/ScanView.test.ts`

预期：全部 PASS。

运行：`pnpm build`

预期：类型检查与构建 PASS（exit code 0）。

- [ ] **步骤 5：Commit**

```powershell
git add src/ipc/invoke.ts src/views/ScanView.vue src/views/ScanView.test.ts
git commit -m "feat(scan): 扫描结果支持一键打开目录"
```

---

### 任务 4：全量验证

**文件：** 无（仅验证）

- [ ] **步骤 1：运行 Rust 全量测试**

运行：`cargo test --manifest-path src-tauri/Cargo.toml`

预期：全部 PASS（无失败）。

- [ ] **步骤 2：运行前端全量测试**

运行：`pnpm test`

预期：全部 PASS。

- [ ] **步骤 3：提交并推送**

运行：

```powershell
git status --short
git push origin dev
```

预期：工作区干净，推送成功。
