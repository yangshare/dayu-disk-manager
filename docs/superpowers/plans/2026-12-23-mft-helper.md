# 隐藏提权 Helper 替代“MFT 扫描重启窗口” 实现计划

> **面向 AI 代理的工作者：** 必需子技能：使用 superpowers:subagent-driven-development（推荐）或 superpowers:executing-plans 逐任务实现此计划。步骤使用复选框（`- [ ]`）语法来跟踪进度。

**目标：** 非管理员点“开始扫描”需要 MFT 时，不关闭/重载主窗口，由隐藏提权 helper 进程完成只读 MFT 扫描；首次弹一次 UAC 后本次运行内复用，拒绝 UAC 则自动本地降级 Filesystem，主进程退出时 helper 自动退出不残留。

**架构：** 同 exe 双模式入口（`--mft-helper` 直接走 `helper::run_from_args()`，不初始化 Tauri/store/journal/history）。主进程绑定 `127.0.0.1:0` 并用 `ShellExecuteExW("runas")` 拉起 helper，一次性 UUID token 握手后关闭 listener。协议为 `u32 LE 长度 + JSON` 帧，helper 主循环 200ms 超时轮询读字节到缓冲区按帧长拆包 + 独立扫描 worker 线程 + 三重孤儿退出兜底（父进程句柄监控、TCP EOF、空闲 45s 心跳超时）。主进程侧 `HelperConnection`（写锁串行化 + 按 `request_id` 路由 + 15s 空闲心跳）由 `HelperManager` 维护 `NotStarted / Ready / Declined / FailedCooldown` 状态，通过可注入 `HelperLauncher` 与 `is_elevated_fn` 做可测分流。扫描结果 `TreeStore` 反序列化回主进程后放入 `state.current_scan`，后续展开/推荐/局部补丁全在主进程本地执行。前端删除 `needs_elevation` 触发的重启与销毁窗口逻辑，仅防御性降级为 `filesystem`。

**技术栈：** Rust 2021 + Tauri 2 + `windows` crate 0.62 + serde / serde_json + Vue 3 + Pinia + Vitest。

---

## 规格核对时发现并已修正的五个技术细节（实现者必读）

1. **`SHELLEXECUTEINFOW` / `SHELLEXECUTEINFOW_0` / `Default` 的 feature 门是 `Win32_System_Registry`（字段 `hkeyClass` 类型为 `HKEY`），不只是 `Win32_UI_Shell`。** 已在本地 `windows-0.62.2` 源码核实（`src/Windows/Win32/UI/Shell/mod.rs:54304`）。因此 `Cargo.toml` 除规格要求的 `Win32_System_Console` 外，**还必须加 `"Win32_System_Registry"`**。同时 `SW_HIDE` 的类型是 `SHOW_WINDOW_CMD(pub i32)`，赋给 `SHELLEXECUTEINFOW.nShow: i32` 时必须写 `SW_HIDE.0`。
2. **`ScanFailurePayload` 不能用 `#[serde(tag = "kind")]` 包 `FastScanUnavailable(FastScanFailure)`。** 内层 `FastScanFailure` 本身也是 `#[serde(tag = "kind")]`（如 `{"kind":"io","code":null}`），外层 newtype variant 序列化成内部标签时会产生两个同名 `kind` 键，serde 反序列化必失败。**本计划改为结构体变体：`FastScanUnavailable { reason: FastScanFailure }`，序列化结果为 `{"kind":"fast_scan_unavailable","reason":{...}}`，无字段冲突。**
3. **`windows-0.62.2` 中 `ShellExecuteExW` 失败返回的 `windows_core::Error::code()` 是 `HRESULT`（`0x80070000 | code`），不是裸 Win32 码。** `ShellExecuteExW` 内部调 `BOOL::ok()` 经 `Error::from_win32()` 转为 `HRESULT::from_win32(GetLastError().0)`。判定 UAC 取消必须同时用 `win32_code_from_hresult(e.code().0) == 1223` 或 `GetLastError().0 == 1223` 判定，**不要**写 `e.code().0 == 1223`。
4. **`run_helper_loop` 处理半包跨 200ms 读超时不能直接用 `read_exact`。** `read_exact` 读到一半超时返回 `TimedOut` 时已消费的字节会丢失，导致后续帧边界错位。**主循环必须用“读原始字节追加进 `input_buf: Vec<u8>` + 按前 4 字节长度检查 `input_buf.len() >= 4 + len` 后 drain 整帧”的缓冲拆包方式**，半包字节留在缓冲区里等下一批到达。测试任务 3 有专门的“半包停顿 500ms 再补齐”用例覆盖。
5. **worker 线程 `cancel_and_join` 超时后绝不能做无超时 `handle.join()`。** 若 scanner 卡死忽略 cancel，`join()` 会把 helper 主循环卡死，导致 TCP EOF 后 helper 也不退出。`cancel_and_join_running` 只在 `finished_rx.recv_timeout(grace).is_ok()` 时才 `join()`，超时直接 drop `JoinHandle`（分离线程），让 helper 立即返回退出码并由进程退出销毁残留线程。

---

## 文件结构

- 修改：`src-tauri/Cargo.toml` — `windows` features 增加 `Win32_System_Console` 与 `Win32_System_Registry`。
- 修改：`src-tauri/src/main.rs` — `main()` 开头检查 `--mft-helper`，命中则 `FreeConsole`（非 windows 为空操作）并调用 `dayu_disk_manager_lib::helper::run_from_args()`，按返回码退出，绝不调用 `lib::run()`。
- 修改：`src-tauri/src/lib.rs` — `pub mod helper;`；`AppState` 构造增加 `helper_manager`（生产 `HelperManager::production()`）。
- 修改：`src-tauri/src/app_state.rs` — `AppState` 新增 `pub helper_manager: Arc<crate::helper::HelperManager>`。
- 修改：`src-tauri/src/scanner.rs` — `TreeStore` 增加 `Serialize, Deserialize` derive；追加 `TreeStore` 含中文/多状态序列化往返测试（`children_page`、`roots`、`reveal_pages`、`recommended`、`apply_migration_patch` 一致性）。
- 新建：`src-tauri/src/helper.rs` — 协议类型与帧编解码、`HelperScanner` trait、`RealHelperScanner`、`run_helper_loop`/`run_helper_loop_with_token`、参数解析与 Win32 入口 `run_from_args`（`FreeConsole`、父进程句柄监控线程）、主进程侧 `complete_host_handshake`、`HelperConnection`、`HelperLauncher`/`Win32HelperLauncher`、`HelperManager` 及全部单测。
- 修改：`src-tauri/src/commands.rs` — `scan_drive_impl` 的 `spawn_blocking` 闭包内调 `run_scan_dispatch`（本地/提权本地、Ready helper 复用、UAC 拉起/降级、helper 错误/断线本地 Filesystem 兜底），最终仍走统一的 `current_scan` 发布与 `ScanDriveResult` 映射；`temp_app_state` 补 `helper_manager`（默认 `is_elevated = true` 保证现有测试不弹 UAC）；新增 helper 分流集成单测。`cancel_scan` 不改。`restart_elevated` 不改。
- 修改：`src/stores/scan.ts` — 删除 `needs_elevation` 的确认弹窗 / `restartElevated` / `appWindow?.destroy()`，移除未使用的 `getCurrentWindow` 与 `appWindow`，保留 `mode = 'filesystem'; continue` 的静默降级。
- 修改：`src/stores/scan.test.ts` — 把原 3 个依赖 `restartElevated` 的用例替换为“`needs_elevation` 不弹窗不重启、静默调 `filesystem` 完成”的测试，并断言 `confirm` 与 `restartElevated` 未被调用。

**保持不变（规格第 5、6 节边界）：**
- `src/App.vue` 的 `takeStartupScanIntent` 逻辑不动；`src/App.test.ts` 不动。
- `src/ipc/invoke.ts` 的 `restartElevated`、`takeStartupScanIntent` 保留。
- `src/views/MigrateView.vue` 的“以管理员重启”按钮与 `restart_elevated` 后端命令、`win32::request_elevation`、`--elevated-scan` 意图全部保留。
- `ScanDriveResult::NeedsElevation` 枚举、`src/ipc/types.ts` 类型、`scan-contract.json` 契约及 `src-tauri/tests/scan_contract_dump.rs` 全部保留不动。
- `src/stores/scan.ts` 的 `scheduleAutoRescan` 保持调用 `scan('mft')`（后端在无存活 helper 时 `mode == Mft` 静默走本地 Filesystem、有存活 helper 时走 MFT）。

**通用命令约定（Windows PowerShell）：**
- Rust 测试统一从仓库根目录执行：`cargo test --manifest-path src-tauri/Cargo.toml ...`
- 提交规则：仅暂存当前任务涉及的文件（**禁止 `git add -A`**）；每个任务完成后立即 commit 并 `git push origin dev`（遵循用户“改完即提交推送”习惯）。提交信息末尾不加额外署名以外的内容（如需署名按环境默认规则）。

---

### 任务 1：`TreeStore` serde 支持 + `windows` features + 序列化往返测试

**文件：**
- 修改：`src-tauri/Cargo.toml:40-55`
- 修改：`src-tauri/src/scanner.rs:1-5`、`src-tauri/src/scanner.rs:1221-1235`
- 测试：`src-tauri/src/scanner.rs` 中包含 `fn migration(id: &str, source: &str, status: MigrationStatus)` 与 `migration_fixture_store` 的那个 `mod tests`（约第 4100 行起的模块，若嵌套在 `mod tree_store_tests` 内就放同一模块末尾）

- [ ] **步骤 1：编写失败的序列化往返测试**

在 `src-tauri/src/scanner.rs` 里 `fn migration(id: &str, source: &str, status: MigrationStatus) -> Migration`（约 4136 行）所在的测试模块末尾 `}` 之前加入以下测试（完全自包含构造 `Migration` 与 `RootFileSummary`，不依赖同模块私有 helper）：

```rust
    #[test]
    fn tree_store_serde_roundtrip_preserves_queries_and_patch() {
        use std::collections::HashMap;
        let mk = |path: &str,
                  name: &str,
                  depth: u32,
                  size: u64,
                  status: Option<ScanItemStatus>,
                  access: AccessState,
                  preset: Option<&str>| TreeNode {
            path: path.to_string(),
            display_name: name.to_string(),
            size_bytes: size,
            linked_target_size_bytes: None,
            file_count: 4,
            dir_count: 2,
            depth,
            is_reparse: false,
            reparse_tag: None,
            is_junction: false,
            access_state: access,
            matched_preset: preset.map(|s| s.to_string()),
            category: preset.map(|_| PresetCategory::DevCache),
            auto_migrate: preset.is_some(),
            scan_status: status,
            migration_id: None,
            child_count: 1,
            filtered_child_count: 1,
        };
        let mut nodes: HashMap<String, TreeNode> = HashMap::new();
        nodes.insert(
            r"c:\中文目录".to_string(),
            mk(r"C:\中文目录", "中文目录", 1, 2000, None, AccessState::Accessible, None),
        );
        let mut child_a = mk(
            r"C:\中文目录\子项目A",
            "子项目A",
            2,
            1200,
            Some(ScanItemStatus::ContainsLink),
            AccessState::Accessible,
            Some("p1"),
        );
        child_a.is_reparse = true;
        child_a.reparse_tag = Some(crate::mft::IO_REPARSE_TAG_MOUNT_POINT);
        child_a.is_junction = true;
        nodes.insert(r"c:\中文目录\子项目a".to_string(), child_a);
        nodes.insert(
            r"c:\中文目录\缓存".to_string(),
            mk(
                r"C:\中文目录\缓存",
                "缓存",
                2,
                800,
                Some(ScanItemStatus::MigrationPending),
                AccessState::Inaccessible,
                Some("p1"),
            ),
        );
        let mut children = HashMap::new();
        children.insert(r"c:\".to_string(), vec![r"c:\中文目录".to_string()]);
        children.insert(
            r"c:\中文目录".to_string(),
            vec![r"c:\中文目录\子项目a".to_string(), r"c:\中文目录\缓存".to_string()],
        );
        let mut parent = HashMap::new();
        parent.insert(r"c:\中文目录".to_string(), r"c:\".to_string());
        parent.insert(r"c:\中文目录\子项目a".to_string(), r"c:\中文目录".to_string());
        parent.insert(r"c:\中文目录\缓存".to_string(), r"c:\中文目录".to_string());

        let summary = RootFileSummary {
            direct_file_size_bytes: 100,
            direct_file_count: 2,
            system_metadata_size_bytes: Some(64),
            total_known_size_bytes: 2100,
            incomplete: false,
        };
        let original = TreeStore::from_parts(
            "serde-中文-scan".to_string(),
            ScanSource::Mft,
            summary,
            nodes,
            children,
            parent,
            vec![r"c:\中文目录".to_string()],
            1,
            vec![r"c:\中文目录\子项目a".to_string()],
        );

        let json = serde_json::to_string(&original).expect("TreeStore 序列化失败");
        assert!(json.contains("中文目录"), "JSON 应直接包含 UTF-8 中文");
        let mut decoded: TreeStore = serde_json::from_str(&json).expect("TreeStore 反序列化失败");

        assert_eq!(decoded.scan_id(), original.scan_id());
        assert_eq!(decoded.source(), original.source());
        assert_eq!(decoded.filtered_root_count(), original.filtered_root_count());
        assert_eq!(decoded.root_file_summary(), original.root_file_summary());
        assert_eq!(
            serde_json::to_value(decoded.roots()).unwrap(),
            serde_json::to_value(original.roots()).unwrap()
        );
        assert_eq!(
            serde_json::to_value(decoded.children_page(r"C:\中文目录", 0, 10)).unwrap(),
            serde_json::to_value(original.children_page(r"C:\中文目录", 0, 10)).unwrap()
        );
        assert_eq!(
            serde_json::to_value(decoded.reveal_pages(r"C:\中文目录\缓存", 10).unwrap()).unwrap(),
            serde_json::to_value(original.reveal_pages(r"C:\中文目录\缓存", 10).unwrap()).unwrap()
        );
        assert_eq!(
            serde_json::to_value(decoded.recommended()).unwrap(),
            serde_json::to_value(original.recommended()).unwrap()
        );

        let mig = Migration {
            id: "m-rt".into(),
            schema_version: 1,
            source: r"C:\中文目录\子项目A".into(),
            target: r"D:\Migrated\a".into(),
            old_path: String::new(),
            preset: None,
            created_at: "2026-12-23T00:00:00Z".into(),
            status: MigrationStatus::Active,
            source_volume_serial: "C".into(),
            target_volume_serial: "D".into(),
            recycle_bin_ref: String::new(),
            pending_cleanup: None,
        };
        let patch_before = {
            let mut copy = original.clone();
            copy.apply_migration_patch(&mig, true)
        };
        let patch_after = decoded.apply_migration_patch(&mig, true);
        assert!(patch_before.is_some() && patch_after.is_some());
        assert_eq!(
            serde_json::to_value(patch_after.as_ref().map(|p| &p.updated_nodes)).unwrap(),
            serde_json::to_value(patch_before.as_ref().map(|p| &p.updated_nodes)).unwrap()
        );
        assert_eq!(
            serde_json::to_value(decoded.roots()).unwrap(),
            serde_json::to_value(original.roots()).unwrap()
        );
        assert_eq!(
            serde_json::to_value(decoded.children_page(r"C:\中文目录", 0, 10)).unwrap(),
            serde_json::to_value(original.children_page(r"C:\中文目录", 0, 10)).unwrap()
        );
    }
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml tree_store_serde_roundtrip_preserves_queries_and_patch`
预期：编译失败，报错 `TreeStore: Serialize is not implemented` / `TreeStore: Deserialize is not implemented`。

- [ ] **步骤 3：编写最少实现代码**

1. `src-tauri/src/scanner.rs` 顶部 use 区加：

```rust
use serde::{Deserialize, Serialize};
```

2. `src-tauri/src/scanner.rs:1224`：

```rust
#[derive(Debug, Clone)]
pub struct TreeStore {
```

改为：

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeStore {
```

`TreeNode`、`RootFileSummary`、`ChildPage`、`RevealLevel`、`ScanDiagnostics`、`ScanProgressEvent`、`FastScanFailure` 在 `src-tauri/src/models.rs` 中均已 derive `Serialize, Deserialize`（已核实），无需改 `models.rs`。`TreeStore` 字段保持默认 snake_case（helper 与主进程私有协议，不加 `rename_all`）。

3. `src-tauri/Cargo.toml` 的 `windows` features 末尾追加 `Win32_System_Console` 与 `Win32_System_Registry`：

```toml
    "Win32_System_Com",
    "Win32_System_Console",
    "Win32_System_Registry",
] }
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml tree_store_serde_roundtrip_preserves_queries_and_patch`
预期：PASS（`1 passed`）。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/src/scanner.rs
git commit -m "feat(scanner): TreeStore 支持 serde 传输并补齐 helper 所需 Win32 features"
git push origin dev
```

---

### 任务 2：helper 协议类型、帧编解码与测试辅助模块

**文件：**
- 创建：`src-tauri/src/helper.rs`
- 修改：`src-tauri/src/lib.rs:1-15`

- [ ] **步骤 1：声明模块、写协议与帧编解码实现及单元测试**

在 `src-tauri/src/lib.rs` 中 `pub mod history;` 下一行加：

```rust
pub mod helper;
```

创建 `src-tauri/src/helper.rs`，完整写入以下内容：

```rust
//! 隐藏提权 MFT helper：协议编解码、helper 端循环、主进程 HelperManager。
//!
//! 本模块核心协议与状态机不依赖 Tauri 类型，可在普通权限下单测。

use crate::models::{
    Config, FastScanFailure, Migration, ScanDiagnostics, ScanProgressEvent,
};
use crate::scanner::{ScanDriveError, TreeStore};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 单帧最大字节数：64 MiB。
pub const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024;

/// 主进程 -> helper 指令（封闭白名单）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostToHelper {
    Welcome,
    Scan {
        request_id: u64,
        cfg: Config,
        migrations: Vec<Migration>,
        excluded_paths: Vec<String>,
    },
    Cancel {
        request_id: u64,
    },
    Ping,
    Shutdown,
}

/// helper -> 主进程消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HelperToHost {
    Hello { token: String },
    Ready,
    Progress {
        request_id: u64,
        event: ScanProgressEvent,
    },
    ScanResult {
        request_id: u64,
        outcome: HelperScanOutcome,
    },
    Pong,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HelperScanOutcome {
    Complete {
        store: TreeStore,
        diagnostics: ScanDiagnostics,
    },
    Failed { error: ScanFailurePayload },
}

/// 注意：FastScanUnavailable 用结构体变体 `{ reason }`，避免与内层
/// FastScanFailure 的 `#[serde(tag = "kind")]` 产生重复 `kind` 字段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScanFailurePayload {
    Cancelled,
    FastScanUnavailable { reason: FastScanFailure },
    Other(String),
}

impl From<ScanDriveError> for ScanFailurePayload {
    fn from(err: ScanDriveError) -> Self {
        match err {
            ScanDriveError::Cancelled => ScanFailurePayload::Cancelled,
            ScanDriveError::FastScanFailure(f) => {
                ScanFailurePayload::FastScanUnavailable { reason: f }
            }
            ScanDriveError::NeedsElevation => {
                ScanFailurePayload::Other("需要提权".to_string())
            }
        }
    }
}

/// 帧编码：u32 小端长度 + UTF-8 JSON。
pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(value).map_err(|e| format!("序列化帧失败: {e}"))?;
    if body.len() > MAX_FRAME_BYTES as usize {
        return Err(format!("帧长度 {} 超过上限 {}", body.len(), MAX_FRAME_BYTES));
    }
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    Ok(buf)
}

/// 写入一帧并 flush。
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, value: &T) -> Result<(), String> {
    let bytes = encode_frame(value)?;
    w.write_all(&bytes).map_err(|e| format!("写帧失败: {e}"))?;
    w.flush().map_err(|e| format!("flush 帧失败: {e}"))
}

/// 从流中读取一帧并反序列化。
///
/// - 干净 EOF（长度头第一字节都没读到）返回 `Err("EOF")`；
/// - 半包 EOF、长度超限、JSON 损坏返回其它错误描述。
pub fn read_frame<R, T>(r: &mut R) -> Result<T, String>
where
    R: Read,
    T: for<'de> Deserialize<'de>,
{
    let mut header = [0u8; 4];
    match read_exact_or_eof(r, &mut header) {
        Ok(false) => return Err("EOF".to_string()),
        Ok(true) => {}
        Err(e) => return Err(format!("读帧头失败: {e}")),
    }
    let len = u32::from_le_bytes(header);
    if len > MAX_FRAME_BYTES {
        return Err(format!("帧长度 {len} 超过上限 {MAX_FRAME_BYTES}"));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body)
        .map_err(|e| format!("读帧体失败: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("反序列化帧失败: {e}"))
}

/// 读满 buf：Ok(true)=读满；Ok(false)=首字节即 EOF；读了一部分后 EOF 返回 Err(UnexpectedEof)。
fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "帧中途 EOF"));
            }
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod test_support {
    use super::*;
    use crate::models::{
        AccessState, PresetCategory, RootFileSummary, ScanMode, ScanSource, TreeNode,
    };
    use crate::scanner::{ScanEngine, ScanOutcome};
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;

    pub fn test_config() -> Config {
        serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "repository": "",
            "scan": { "minSizeMb": 10, "excludePaths": [] },
            "presets": []
        }))
        .expect("test config 反序列化失败")
    }

    pub fn test_diagnostics() -> ScanDiagnostics {
        ScanDiagnostics {
            scanned_records: 10,
            scanned_dirs: 2,
            scanned_files: 8,
            skipped_records: 0,
            orphan_entries: 0,
            hard_link_entries: 0,
            unresolved_extensions: 0,
        }
    }

    pub fn test_node(path: &str, name: &str, depth: u32, size: u64) -> TreeNode {
        TreeNode {
            path: path.to_string(),
            display_name: name.to_string(),
            size_bytes: size,
            linked_target_size_bytes: None,
            file_count: 2,
            dir_count: 1,
            depth,
            is_reparse: false,
            reparse_tag: None,
            is_junction: false,
            access_state: AccessState::Accessible,
            matched_preset: Some("p1".to_string()),
            category: Some(PresetCategory::DevCache),
            auto_migrate: false,
            scan_status: None,
            migration_id: None,
            child_count: 1,
            filtered_child_count: 1,
        }
    }

    pub fn test_store(scan_id: &str, source: ScanSource) -> TreeStore {
        let mut nodes = HashMap::new();
        nodes.insert(r"c:\目录甲".to_string(), test_node(r"C:\目录甲", "目录甲", 1, 1024));
        nodes.insert(
            r"c:\目录甲\子目录".to_string(),
            test_node(r"C:\目录甲\子目录", "子目录", 2, 512),
        );
        let mut children = HashMap::new();
        children.insert(r"c:\".to_string(), vec![r"c:\目录甲".to_string()]);
        children.insert(r"c:\目录甲".to_string(), vec![r"c:\目录甲\子目录".to_string()]);
        let mut parent = HashMap::new();
        parent.insert(r"c:\目录甲".to_string(), r"c:\".to_string());
        parent.insert(r"c:\目录甲\子目录".to_string(), r"c:\目录甲".to_string());
        TreeStore::from_parts(
            scan_id.to_string(),
            source,
            RootFileSummary {
                direct_file_size_bytes: 10,
                direct_file_count: 1,
                system_metadata_size_bytes: None,
                total_known_size_bytes: 1546,
                incomplete: source != ScanSource::Mft,
            },
            nodes,
            children,
            parent,
            vec![r"c:\目录甲".to_string()],
            1,
            vec![r"c:\目录甲".to_string()],
        )
    }

    pub fn arc_store(scan_id: &str, source: ScanSource) -> Arc<TreeStore> {
        Arc::new(test_store(scan_id, source))
    }

    pub fn outcome(store: Arc<TreeStore>) -> Result<ScanOutcome, ScanDriveError> {
        Ok(ScanOutcome {
            store,
            diagnostics: test_diagnostics(),
        })
    }

    pub struct RecordingEngine {
        pub modes: Mutex<Vec<ScanMode>>,
        pub results: Mutex<VecDeque<Result<ScanOutcome, ScanDriveError>>>,
    }

    impl RecordingEngine {
        pub fn new(results: Vec<Result<ScanOutcome, ScanDriveError>>) -> Self {
            Self {
                modes: Mutex::new(Vec::new()),
                results: Mutex::new(results.into()),
            }
        }
    }

    impl ScanEngine for RecordingEngine {
        fn run(
            &self,
            mode: ScanMode,
            _root_drive: char,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            _cancel: Arc<AtomicBool>,
            _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<ScanOutcome, ScanDriveError> {
            self.modes.lock().unwrap().push(mode);
            self.results
                .lock()
                .unwrap()
                .pop_front()
                .expect("RecordingEngine 结果队列耗尽")
        }
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    #[test]
    fn frame_roundtrip_and_zero_length_body() {
        let bytes = encode_frame(&HostToHelper::Ping).unwrap();
        let expected = br#"{"kind":"ping"}"#;
        assert_eq!(&bytes[..4], &(expected.len() as u32).to_le_bytes());
        assert_eq!(&bytes[4..], expected);
        let mut slice = &bytes[..];
        let decoded: HostToHelper = read_frame(&mut slice).unwrap();
        assert!(matches!(decoded, HostToHelper::Ping));
        assert!(slice.is_empty());

        // 空载荷（长度为 0 的 body）反序列化失败但不越界
        let zero = 0u32.to_le_bytes();
        let mut zs = &zero[..];
        let err = read_frame::<_, serde_json::Value>(&mut zs).unwrap_err();
        assert!(err.contains("反序列化帧失败"), "0 字节 body 应反序列化报错: {err}");
    }

    struct ChunkedReader {
        data: Vec<u8>,
        pos: usize,
        max_chunk: usize,
    }

    impl Read for ChunkedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let n = (self.data.len() - self.pos).min(self.max_chunk).min(buf.len());
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    #[test]
    fn frame_handles_fragmented_and_coalesced_reads() {
        let f1 = encode_frame(&HostToHelper::Ping).unwrap();
        let f2 = encode_frame(&HostToHelper::Shutdown).unwrap();

        for chunk in [1usize, 2, 3, 7] {
            let mut r = ChunkedReader { data: f1.clone(), pos: 0, max_chunk: chunk };
            let a: HostToHelper = read_frame(&mut r).unwrap();
            assert!(matches!(a, HostToHelper::Ping), "chunk={chunk}");
        }

        let mut joined = f1.clone();
        joined.extend_from_slice(&f2);
        let mut cursor = io::Cursor::new(joined);
        let a: HostToHelper = read_frame(&mut cursor).unwrap();
        let b: HostToHelper = read_frame(&mut cursor).unwrap();
        assert!(matches!(a, HostToHelper::Ping));
        assert!(matches!(b, HostToHelper::Shutdown));
        assert_eq!(cursor.position() as usize, cursor.get_ref().len());

        let mut empty = io::Cursor::new(Vec::new());
        let eof: Result<HostToHelper, String> = read_frame(&mut empty);
        assert_eq!(eof.unwrap_err(), "EOF");

        let mut half = io::Cursor::new(vec![1u8, 0u8]);
        assert!(read_frame::<_, HostToHelper>(&mut half).is_err());
    }

    #[test]
    fn frame_rejects_oversized_header() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(MAX_FRAME_BYTES + 1).to_le_bytes());
        let mut cursor = io::Cursor::new(bytes);
        let err = read_frame::<_, HostToHelper>(&mut cursor).unwrap_err();
        assert!(err.contains("超过上限"), "错误信息应说明超过上限: {err}");
    }

    #[test]
    fn protocol_enums_serialize_with_expected_tags() {
        let outcome = HelperScanOutcome::Failed {
            error: ScanFailurePayload::FastScanUnavailable {
                reason: FastScanFailure::UnsupportedFilesystem { actual: "FAT32".into() },
            },
        };
        let frame = encode_frame(&HelperToHost::ScanResult { request_id: 7, outcome }).unwrap();
        let mut c = io::Cursor::new(frame);
        let back: HelperToHost = read_frame(&mut c).unwrap();
        match back {
            HelperToHost::ScanResult { request_id, outcome } => {
                assert_eq!(request_id, 7);
                match outcome {
                    HelperScanOutcome::Failed {
                        error: ScanFailurePayload::FastScanUnavailable { reason },
                    } => assert!(matches!(
                        reason,
                        FastScanFailure::UnsupportedFilesystem { .. }
                    )),
                    _ => panic!("unexpected outcome"),
                }
            }
            _ => panic!("unexpected msg"),
        }

        let scan = HostToHelper::Scan {
            request_id: 1,
            cfg: crate::helper::test_support::test_config(),
            migrations: vec![],
            excluded_paths: vec![r"C:\Windows".into()],
        };
        let v = serde_json::to_value(&scan).unwrap();
        assert_eq!(v["kind"], "scan");
        assert_eq!(v["request_id"], 1);
    }
}
```

注意：Rust 允许先用后编译时同文件定义项顺序无关，但 TDD 语义上本步 `read_frame` 已写好，测试应直接通过——为了遵循 TDD“先看失败”的节奏，可以先只写协议类型与 `test_support` 和 `frame_tests`，把 `encode_frame`/`write_frame`/`read_frame` 函数体临时写 `todo!()` 跑一次确认 4 个测试全 FAIL（panic `not yet implemented`），再填入上面的实现确认全 PASS。`test_support` 因暂时未被 `frame_tests` 之外的代码用，模块上已加 `#[allow(dead_code)]`。

- [ ] **步骤 2：运行测试验证**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::frame_tests`
预期：若先写 `todo!()` 桩则 4 个测试 FAIL；填入实现后 4 个测试全部 PASS。

- [ ] **步骤 3：Commit**

```powershell
git add src-tauri/src/helper.rs src-tauri/src/lib.rs
git commit -m "feat(helper): 新增 MFT helper 通信协议类型与长度前缀 JSON 帧编解码"
git push origin dev
```

---

### 任务 3：`HelperScanner` trait、`run_helper_loop` 与 helper 端循环单测

**文件：**
- 修改：`src-tauri/src/helper.rs`（在 `read_exact_or_eof` 之后、`test_support` 之前插入生产代码；在文件末尾追加 `loop_tests`）

- [ ] **步骤 1：编写失败的 `run_helper_loop` 测试**

在 `src-tauri/src/helper.rs` 末尾追加：

```rust
#[cfg(test)]
mod loop_tests {
    use super::*;
    use crate::helper::test_support::*;
    use crate::models::CurrentPhase;
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;

    struct MockHelperScanner {
        behavior: Arc<
            dyn Fn(
                    Arc<AtomicBool>,
                    Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
                ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError>
                + Send
                + Sync,
        >,
    }

    impl HelperScanner for MockHelperScanner {
        fn run_mft(
            &self,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            cancel: Arc<AtomicBool>,
            on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
            (self.behavior)(cancel, on_progress)
        }
    }

    fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        client.set_nodelay(true).unwrap();
        server.set_nodelay(true).unwrap();
        (client, server)
    }

    fn progress_evt(n: u64) -> ScanProgressEvent {
        ScanProgressEvent {
            scanned_records: n,
            scanned_dirs: 0,
            scanned_files: n / 2,
            estimated_record_slots: 100,
            current_phase: CurrentPhase::ReadingMft,
        }
    }

    fn client_handshake(client: &mut TcpStream, expected_token: &str) {
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let hello: HelperToHost = read_frame(client).unwrap();
        match hello {
            HelperToHost::Hello { token } => assert_eq!(token, expected_token),
            other => panic!("期望 Hello，实际 {other:?}"),
        }
        write_frame(client, &HostToHelper::Welcome).unwrap();
        let ready: HelperToHost = read_frame(client).unwrap();
        assert!(matches!(ready, HelperToHost::Ready));
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }

    #[test]
    fn loop_scans_and_streams_progress_then_result() {
        let (mut client, server) = tcp_pair();
        let scanner = Arc::new(MockHelperScanner {
            behavior: Arc::new(|_cancel, on_progress| {
                on_progress(progress_evt(10));
                on_progress(progress_evt(50));
                Ok((test_store("mft-1", ScanSource::Mft), test_diagnostics()))
            }),
        });
        let handle = thread::spawn(move || {
            run_helper_loop_with_token(
                server,
                "tok-123".to_string(),
                scanner,
                0,
                Duration::from_secs(5),
                Duration::from_secs(3),
            )
        });

        client_handshake(&mut client, "tok-123");
        write_frame(&mut client, &HostToHelper::Ping).unwrap();
        write_frame(
            &mut client,
            &HostToHelper::Scan {
                request_id: 42,
                cfg: test_config(),
                migrations: vec![],
                excluded_paths: vec![],
            },
        )
        .unwrap();

        let mut saw_pong = false;
        let mut progresses = Vec::new();
        let mut got_result = false;
        for _ in 0..10 {
            let msg: HelperToHost = read_frame(&mut client).unwrap();
            match msg {
                HelperToHost::Pong => saw_pong = true,
                HelperToHost::Progress { request_id, event } => {
                    assert_eq!(request_id, 42);
                    progresses.push(event.scanned_records);
                }
                HelperToHost::ScanResult { request_id, outcome } => {
                    assert_eq!(request_id, 42);
                    match outcome {
                        HelperScanOutcome::Complete { store, .. } => {
                            assert_eq!(store.scan_id(), "mft-1");
                            assert_eq!(store.roots()[0].path, r"C:\目录甲");
                        }
                        _ => panic!("期望 Complete"),
                    }
                    got_result = true;
                    break;
                }
                other => panic!("意外消息: {other:?}"),
            }
        }
        assert!(got_result);
        assert_eq!(progresses, vec![10, 50]);
        assert!(saw_pong, "Ping 应收到 Pong");

        write_frame(&mut client, &HostToHelper::Shutdown).unwrap();
        let exit = handle.join().unwrap();
        assert_eq!(exit, HelperLoopExit::Shutdown);
    }

    #[test]
    fn loop_cancel_signals_scanner_and_returns_cancelled_outcome() {
        let (mut client, server) = tcp_pair();
        let cancel_observed = Arc::new(AtomicBool::new(false));
        let co = cancel_observed.clone();
        let scanner = Arc::new(MockHelperScanner {
            behavior: Arc::new(move |cancel: Arc<AtomicBool>, _cb| {
                let start = std::time::Instant::now();
                while !cancel.load(Ordering::Relaxed) {
                    if start.elapsed() > Duration::from_secs(5) {
                        return Err(ScanDriveError::FastScanFailure(FastScanFailure::Io {
                            code: None,
                        }));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                co.store(true, Ordering::Relaxed);
                Err(ScanDriveError::Cancelled)
            }),
        });
        let handle = thread::spawn(move || {
            run_helper_loop_with_token(
                server,
                "t".to_string(),
                scanner,
                0,
                Duration::from_secs(5),
                Duration::from_secs(3),
            )
        });
        client_handshake(&mut client, "t");
        write_frame(
            &mut client,
            &HostToHelper::Scan {
                request_id: 9,
                cfg: test_config(),
                migrations: vec![],
                excluded_paths: vec![],
            },
        )
        .unwrap();
        thread::sleep(Duration::from_millis(100));
        write_frame(&mut client, &HostToHelper::Cancel { request_id: 9 }).unwrap();

        loop {
            let msg: HelperToHost = read_frame(&mut client).unwrap();
            if let HelperToHost::ScanResult { request_id, outcome } = msg {
                assert_eq!(request_id, 9);
                assert!(matches!(
                    outcome,
                    HelperScanOutcome::Failed {
                        error: ScanFailurePayload::Cancelled
                    }
                ));
                break;
            }
        }
        assert!(cancel_observed.load(Ordering::Relaxed));
        drop(client);
        let exit = handle.join().unwrap();
        assert_eq!(exit, HelperLoopExit::Eof);
    }

    #[test]
    fn loop_eof_cancels_running_scan_and_exits() {
        let (mut client, server) = tcp_pair();
        let cancel_seen = Arc::new(AtomicBool::new(false));
        let cs = cancel_seen.clone();
        let scanner = Arc::new(MockHelperScanner {
            behavior: Arc::new(move |cancel: Arc<AtomicBool>, _| {
                let start = std::time::Instant::now();
                while !cancel.load(Ordering::Relaxed)
                    && start.elapsed() < Duration::from_secs(5)
                {
                    thread::sleep(Duration::from_millis(20));
                }
                if cancel.load(Ordering::Relaxed) {
                    cs.store(true, Ordering::Relaxed);
                }
                Err(ScanDriveError::Cancelled)
            }),
        });
        let handle = thread::spawn(move || {
            run_helper_loop_with_token(
                server,
                "t".to_string(),
                scanner,
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
            )
        });
        client_handshake(&mut client, "t");
        write_frame(
            &mut client,
            &HostToHelper::Scan {
                request_id: 1,
                cfg: test_config(),
                migrations: vec![],
                excluded_paths: vec![],
            },
        )
        .unwrap();
        thread::sleep(Duration::from_millis(100));
        drop(client);
        let exit = handle.join().unwrap();
        assert_eq!(exit, HelperLoopExit::Eof);
        for _ in 0..50 {
            if cancel_seen.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            cancel_seen.load(Ordering::Relaxed),
            "TCP EOF 必须置当前扫描 cancel 标志"
        );
    }

    #[test]
    fn loop_idle_timeout_exits_when_no_scan_running() {
        let (mut client, server) = tcp_pair();
        let scanner = Arc::new(MockHelperScanner {
            behavior: Arc::new(|_, _| {
                Ok((test_store("s", ScanSource::Mft), test_diagnostics()))
            }),
        });
        let start = std::time::Instant::now();
        let handle = thread::spawn(move || {
            run_helper_loop_with_token(
                server,
                "t".to_string(),
                scanner,
                0,
                Duration::from_millis(350),
                Duration::from_secs(3),
            )
        });
        client_handshake(&mut client, "t");
        let exit = handle.join().unwrap();
        assert_eq!(exit, HelperLoopExit::IdleTimeout);
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn loop_rejects_non_welcome_first_message() {
        let (mut client, server) = tcp_pair();
        let scanner = Arc::new(MockHelperScanner {
            behavior: Arc::new(|_, _| {
                Ok((test_store("s", ScanSource::Mft), test_diagnostics()))
            }),
        });
        let handle = thread::spawn(move || {
            run_helper_loop_with_token(
                server,
                "t".to_string(),
                scanner,
                0,
                Duration::from_secs(5),
                Duration::from_secs(3),
            )
        });
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let hello: HelperToHost = read_frame(&mut client).unwrap();
        assert!(matches!(hello, HelperToHost::Hello { .. }));
        write_frame(
            &mut client,
            &HostToHelper::Scan {
                request_id: 1,
                cfg: test_config(),
                migrations: vec![],
                excluded_paths: vec![],
            },
        )
        .unwrap();
        let exit = handle.join().unwrap();
        assert_eq!(exit, HelperLoopExit::HandshakeFailed);
    }

    #[test]
    fn loop_survives_partial_frame_split_across_read_timeouts() {
        let (mut client, server) = tcp_pair();
        let scanner = Arc::new(MockHelperScanner {
            behavior: Arc::new(|_, _| {
                Ok((test_store("slow-ok", ScanSource::Mft), test_diagnostics()))
            }),
        });
        let handle = thread::spawn(move || {
            run_helper_loop_with_token(
                server,
                "t".to_string(),
                scanner,
                0,
                Duration::from_secs(10),
                Duration::from_secs(3),
            )
        });
        client_handshake(&mut client, "t");

        let full = encode_frame(&HostToHelper::Scan {
            request_id: 77,
            cfg: test_config(),
            migrations: vec![],
            excluded_paths: vec![],
        })
        .unwrap();
        client.write_all(&full[..7]).unwrap();
        thread::sleep(Duration::from_millis(500));
        client.write_all(&full[7..]).unwrap();

        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut got = false;
        for _ in 0..5 {
            let msg: HelperToHost = read_frame(&mut client).unwrap();
            if let HelperToHost::ScanResult { request_id, outcome } = msg {
                assert_eq!(request_id, 77);
                assert!(matches!(outcome, HelperScanOutcome::Complete { .. }));
                got = true;
                break;
            }
        }
        assert!(got);
        write_frame(&mut client, &HostToHelper::Shutdown).unwrap();
        assert_eq!(handle.join().unwrap(), HelperLoopExit::Shutdown);
    }

    #[test]
    fn real_helper_scanner_returns_cancelled_when_cancel_set_on_success() {
        let engine = Arc::new(RecordingEngine::new(vec![outcome(arc_store(
            "x",
            ScanSource::Mft,
        ))]));
        let scanner = RealHelperScanner::with_engine(engine.clone());
        let cancel = Arc::new(AtomicBool::new(true));
        let res = scanner.run_mft(test_config(), vec![], vec![], cancel, Arc::new(|_| {}));
        assert!(matches!(res, Err(ScanDriveError::Cancelled)));
        assert_eq!(&*engine.modes.lock().unwrap(), &vec![ScanMode::Mft]);
    }
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::loop_tests`
预期：编译失败，报 `cannot find trait HelperScanner` / `cannot find function run_helper_loop_with_token` / `cannot find type HelperLoopExit` / `cannot find type RealHelperScanner`。

- [ ] **步骤 3：实现 `HelperScanner`、`RealHelperScanner` 与 `run_helper_loop`**

在 `src-tauri/src/helper.rs` 的 `read_exact_or_eof` 函数之后、`#[cfg(test)] pub(crate) mod test_support` 之前插入（若顶部已有 `use std::sync::Arc` / `AtomicBool` / `Ordering`，下面只补缺少的 `use`）：

```rust
use crate::models::ScanMode;
use crate::scanner::{RealScanEngine, ScanEngine};
use std::net::TcpStream;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

const LOOP_POLL_TIMEOUT: Duration = Duration::from_millis(200);

/// helper 扫描执行边界：生产用 `RealHelperScanner`，测试注入 mock。
pub trait HelperScanner: Send + Sync {
    fn run_mft(
        &self,
        cfg: Config,
        migrations: Vec<Migration>,
        excluded_paths: Vec<String>,
        cancel: Arc<AtomicBool>,
        on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
    ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError>;
}

/// 生产 helper 扫描器：固定 C 盘 MFT 只读扫描，不做迁移、不写业务文件。
pub struct RealHelperScanner {
    engine: Arc<dyn ScanEngine>,
}

impl RealHelperScanner {
    pub fn new() -> Self {
        Self {
            engine: Arc::new(RealScanEngine),
        }
    }

    pub fn with_engine(engine: Arc<dyn ScanEngine>) -> Self {
        Self { engine }
    }
}

impl HelperScanner for RealHelperScanner {
    fn run_mft(
        &self,
        cfg: Config,
        migrations: Vec<Migration>,
        excluded_paths: Vec<String>,
        cancel: Arc<AtomicBool>,
        on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
    ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
        let result = self.engine.run(
            ScanMode::Mft,
            'C',
            cfg,
            migrations,
            excluded_paths,
            cancel.clone(),
            on_progress,
        );
        if cancel.load(Ordering::Relaxed) {
            return Err(ScanDriveError::Cancelled);
        }
        result.map(|outcome| {
            let store = Arc::try_unwrap(outcome.store).unwrap_or_else(|arc| (*arc).clone());
            (store, outcome.diagnostics)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperLoopExit {
    Shutdown,
    Eof,
    IoError,
    IdleTimeout,
    HandshakeFailed,
}

struct RunningScan {
    request_id: u64,
    cancel: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    finished_rx: std::sync::mpsc::Receiver<()>,
}

fn lock_writer(writer: &Arc<Mutex<TcpStream>>) -> std::sync::MutexGuard<'_, TcpStream> {
    writer.lock().unwrap_or_else(|e| e.into_inner())
}

fn send_to_host(writer: &Arc<Mutex<TcpStream>>, msg: &HelperToHost) -> Result<(), String> {
    let mut guard = lock_writer(writer);
    write_frame(&mut *guard, msg)
}

/// 取消当前任务：仅在宽限期内真正结束才 join；超时直接分离，绝不卡死主循环。
fn cancel_and_join_running(task: &mut Option<RunningScan>, grace: Duration) {
    if let Some(mut running) = task.take() {
        running.cancel.store(true, Ordering::Relaxed);
        if running.finished_rx.recv_timeout(grace).is_ok() {
            if let Some(h) = running.handle.take() {
                let _ = h.join();
            }
        } else {
            log::warn!(
                "[mft-helper] 扫描任务未在 {:?} 内响应取消，直接分离线程退出",
                grace
            );
        }
    }
}

/// 从缓冲字节流弹出一帧完整 HostToHelper；不够一帧返回 Ok(None)。
fn drain_one_host_frame(input_buf: &mut Vec<u8>) -> Result<Option<HostToHelper>, String> {
    if input_buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_le_bytes([input_buf[0], input_buf[1], input_buf[2], input_buf[3]]);
    if len > MAX_FRAME_BYTES {
        return Err(format!("帧长度 {len} 超过上限 {MAX_FRAME_BYTES}"));
    }
    let total = 4 + len as usize;
    if input_buf.len() < total {
        return Ok(None);
    }
    let body: Vec<u8> = input_buf.drain(..total).skip(4).collect();
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| format!("反序列化帧失败: {e}"))
}

/// 生产 helper 循环入口（握手超时 15s、空闲超时 45s）。
/// token 非空时先向主进程发送 Hello(token) 并等待 Welcome。
pub fn run_helper_loop(
    stream: TcpStream,
    scanner: Arc<dyn HelperScanner>,
    parent_pid: u32,
) -> HelperLoopExit {
    run_helper_loop_with_token(
        stream,
        String::new(),
        scanner,
        parent_pid,
        Duration::from_secs(45),
        Duration::from_secs(15),
    )
}

pub fn run_helper_loop_with_token(
    stream: TcpStream,
    token: String,
    scanner: Arc<dyn HelperScanner>,
    _parent_pid: u32,
    idle_timeout: Duration,
    handshake_timeout: Duration,
) -> HelperLoopExit {
    let mut reader = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            log::warn!("[mft-helper] try_clone socket 失败: {e}");
            return HelperLoopExit::IoError;
        }
    };
    if reader.set_read_timeout(Some(LOOP_POLL_TIMEOUT)).is_err() {
        return HelperLoopExit::IoError;
    }
    let writer = Arc::new(Mutex::new(stream));

    // 若 token 非空先发 Hello；若 token 为空（纯测试辅助 run_helper_loop 三参调用），仍需与
    // client_handshake 约定一致——统一总是发送 Hello { token }（即使空字符串也发，主进程只接受非空匹配 token）。
    if send_to_host(&writer, &HelperToHost::Hello { token: token.clone() }).is_err() {
        return HelperLoopExit::IoError;
    }

    let mut input_buf: Vec<u8> = Vec::new();
    let mut temp_buf = [0u8; 16384];
    let handshake_start = Instant::now();

    // 握手：第一条业务消息必须是 Welcome。
    loop {
        match drain_one_host_frame(&mut input_buf) {
            Ok(Some(msg)) => {
                if matches!(msg, HostToHelper::Welcome) {
                    break;
                }
                log::warn!("[mft-helper] 握手第一条消息不是 Welcome");
                return HelperLoopExit::HandshakeFailed;
            }
            Ok(None) => {}
            Err(e) => {
                log::warn!("[mft-helper] 握手帧解析失败: {e}");
                return HelperLoopExit::HandshakeFailed;
            }
        }
        if handshake_start.elapsed() > handshake_timeout {
            return HelperLoopExit::HandshakeFailed;
        }
        match reader.read(&mut temp_buf) {
            Ok(0) => return HelperLoopExit::Eof,
            Ok(n) => input_buf.extend_from_slice(&temp_buf[..n]),
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut
                    || e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                log::warn!("[mft-helper] 握手读取失败: {e}");
                return HelperLoopExit::IoError;
            }
        }
    }

    if send_to_host(&writer, &HelperToHost::Ready).is_err() {
        return HelperLoopExit::IoError;
    }

    let mut last_host_msg_at = Instant::now();
    let mut current_task: Option<RunningScan> = None;

    loop {
        // 1. 回收已完成的 worker
        if let Some(task) = current_task.as_mut() {
            let done = match task.finished_rx.try_recv() {
                Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected) => true,
                Err(std::sync::mpsc::TryRecvError::Empty) => false,
            };
            if done {
                if let Some(h) = task.handle.take() {
                    let _ = h.join();
                }
                current_task = None;
            }
        }

        // 2. 空闲心跳超时（无在跑任务且超过 idle_timeout 未收到任何主进程帧）
        if current_task.is_none() && last_host_msg_at.elapsed() > idle_timeout {
            log::info!("[mft-helper] 空闲超过 {:?}，自动退出", idle_timeout);
            cancel_and_join_running(&mut current_task, Duration::from_millis(500));
            return HelperLoopExit::IdleTimeout;
        }

        // 3. 处理已缓冲的完整帧（一次 read 可能粘了多帧）
        loop {
            match drain_one_host_frame(&mut input_buf) {
                Ok(Some(msg)) => {
                    last_host_msg_at = Instant::now();
                    match handle_host_message(msg, &scanner, &writer, &mut current_task) {
                        LoopControl::Continue => {}
                        LoopControl::Break(exit) => {
                            cancel_and_join_running(&mut current_task, Duration::from_millis(500));
                            return exit;
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    log::warn!("[mft-helper] 帧解析错误: {e}");
                    cancel_and_join_running(&mut current_task, Duration::from_millis(500));
                    return HelperLoopExit::IoError;
                }
            }
        }

        // 4. 200ms 超时读一次 socket，原始字节追加到 input_buf（半包跨超时不丢字节）
        match reader.read(&mut temp_buf) {
            Ok(0) => {
                cancel_and_join_running(&mut current_task, Duration::from_millis(500));
                return HelperLoopExit::Eof;
            }
            Ok(n) => {
                input_buf.extend_from_slice(&temp_buf[..n]);
            }
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut
                    || e.kind() == io::ErrorKind::Interrupted =>
            {}
            Err(e) => {
                log::info!("[mft-helper] 连接异常断开: {e}");
                cancel_and_join_running(&mut current_task, Duration::from_millis(500));
                return HelperLoopExit::IoError;
            }
        }
    }
}

enum LoopControl {
    Continue,
    Break(HelperLoopExit),
}

fn handle_host_message(
    msg: HostToHelper,
    scanner: &Arc<dyn HelperScanner>,
    writer: &Arc<Mutex<TcpStream>>,
    current_task: &mut Option<RunningScan>,
) -> LoopControl {
    match msg {
        HostToHelper::Ping => {
            let _ = send_to_host(writer, &HelperToHost::Pong);
            LoopControl::Continue
        }
        HostToHelper::Shutdown => LoopControl::Break(HelperLoopExit::Shutdown),
        HostToHelper::Cancel { request_id } => {
            if let Some(task) = current_task.as_ref() {
                if task.request_id == request_id {
                    task.cancel.store(true, Ordering::Relaxed);
                }
            }
            LoopControl::Continue
        }
        HostToHelper::Scan {
            request_id,
            cfg,
            migrations,
            excluded_paths,
        } => {
            if let Some(running) = current_task.as_ref() {
                running.cancel.store(true, Ordering::Relaxed);
            }
            if let Some(mut old) = current_task.take() {
                let finished = old
                    .finished_rx
                    .recv_timeout(Duration::from_secs(2))
                    .is_ok();
                if finished {
                    if let Some(h) = old.handle.take() {
                        let _ = h.join();
                    }
                }
                if !finished {
                    let _ = send_to_host(
                        writer,
                        &HelperToHost::ScanResult {
                            request_id,
                            outcome: HelperScanOutcome::Failed {
                                error: ScanFailurePayload::Other(
                                    "上一个扫描任务未在 2 秒内结束".to_string(),
                                ),
                            },
                        },
                    );
                    return LoopControl::Continue;
                }
            }

            let cancel = Arc::new(AtomicBool::new(false));
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let scanner = Arc::clone(scanner);
            let writer_for_worker = Arc::clone(writer);
            let cancel_for_worker = cancel.clone();

            let spawn_res = thread::Builder::new()
                .name("mft-helper-scan".into())
                .spawn(move || {
                    let progress_writer = writer_for_worker.clone();
                    let on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync> =
                        Arc::new(move |event| {
                            let _ = send_to_host(
                                &progress_writer,
                                &HelperToHost::Progress { request_id, event },
                            );
                        });
                    let result = scanner.run_mft(
                        cfg,
                        migrations,
                        excluded_paths,
                        cancel_for_worker,
                        on_progress,
                    );
                    let outcome = match result {
                        Ok((store, diagnostics)) => HelperScanOutcome::Complete {
                            store,
                            diagnostics,
                        },
                        Err(err) => HelperScanOutcome::Failed {
                            error: ScanFailurePayload::from(err),
                        },
                    };
                    let _ = send_to_host(
                        &writer_for_worker,
                        &HelperToHost::ScanResult { request_id, outcome },
                    );
                    let _ = done_tx.send(());
                });

            match spawn_res {
                Ok(handle) => {
                    *current_task = Some(RunningScan {
                        request_id,
                        cancel,
                        handle: Some(handle),
                        finished_rx: done_rx,
                    });
                    LoopControl::Continue
                }
                Err(e) => {
                    let _ = send_to_host(
                        writer,
                        &HelperToHost::ScanResult {
                            request_id,
                            outcome: HelperScanOutcome::Failed {
                                error: ScanFailurePayload::Other(format!("启动扫描线程失败: {e}")),
                            },
                        },
                    );
                    LoopControl::Continue
                }
            }
        }
    }
}
```

注意上面 `run_helper_loop` 三参数版本传了空字符串 token，但 `run_helper_loop_with_token` 里现在**无条件发送 `Hello { token }`**——当 `run_helper_loop` 三参版被外部调用时也会发 `Hello { token: "" }`。规格 `run_helper_loop(stream, scanner, parent_pid)` 的签名本来就没有 token，生产 `run_from_args` 调用 `run_helper_loop_with_token(stream, parsed.token, ...)` 传入真实 token；三参版 `run_helper_loop` 保留用于满足规格函数签名（内部转调 `run_helper_loop_with_token` 并传空 token，测试不走三参版、都走带 token 的版本）。这样规格签名与测试都满足，行为一致无歧义。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::`
预期：`frame_tests`（4 个）与 `loop_tests`（7 个）全部 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/helper.rs
git commit -m "feat(helper): 实现只读 HelperScanner、扫描 worker 循环与取消/心跳/EOF 退出"
git push origin dev
```

---

### 任务 4：helper 进程入口 `run_from_args`、父进程监控与 `main.rs` 分流

**文件：**
- 修改：`src-tauri/src/helper.rs`
- 修改：`src-tauri/src/main.rs`

- [ ] **步骤 1：编写参数解析测试**

在 `src-tauri/src/helper.rs` 末尾追加：

```rust
#[cfg(test)]
mod args_tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_helper_args_complete() {
        let args = strings(&[
            "dayu.exe", "--mft-helper", "--port", "51234",
            "--token", "abc-def-123", "--parent-pid", "9876",
        ]);
        let parsed = parse_helper_args(&args).unwrap();
        assert_eq!(parsed.port, 51234);
        assert_eq!(parsed.token, "abc-def-123");
        assert_eq!(parsed.parent_pid, 9876);
    }

    #[test]
    fn parse_helper_args_rejects_missing_or_invalid() {
        assert!(parse_helper_args(&strings(&["dayu.exe", "--mft-helper"])).is_err());

        let a1 = strings(&["dayu.exe", "--mft-helper", "--port", "1", "--parent-pid", "2"]);
        assert!(parse_helper_args(&a1).is_err(), "缺 token 应失败");

        for bad_port in ["0", "abc", "70000", "-1"] {
            let a = strings(&[
                "dayu.exe", "--mft-helper", "--port", bad_port,
                "--token", "tok", "--parent-pid", "1234",
            ]);
            assert!(parse_helper_args(&a).is_err(), "port={bad_port} 应被拒绝");
        }

        let a2 = strings(&[
            "dayu.exe", "--mft-helper", "--port", "1234",
            "--token", "", "--parent-pid", "1234",
        ]);
        assert!(parse_helper_args(&a2).is_err(), "空 token 应失败");

        let a3 = strings(&[
            "dayu.exe", "--port", "1234", "--token", "tok", "--parent-pid", "1234",
        ]);
        assert!(parse_helper_args(&a3).is_err(), "缺 --mft-helper 应失败");

        let a4 = strings(&[
            "dayu.exe", "--mft-helper", "--port", "1234",
            "--token", "tok", "--parent-pid", "0",
        ]);
        assert!(parse_helper_args(&a4).is_err(), "parent-pid=0 应失败");

        assert!(is_mft_helper_start(&strings(&["dayu.exe", "--mft-helper"])));
        assert!(!is_mft_helper_start(&strings(&["dayu.exe", "--elevated-scan"])));
    }
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::args_tests`
预期：编译失败，报 `cannot find function parse_helper_args` / `is_mft_helper_start`。

- [ ] **步骤 3：实现参数解析、`FreeConsole`、父进程监控与 `run_from_args`；改 `main.rs`**

在 `src-tauri/src/helper.rs` 中（放在 `handle_host_message` 函数之后）追加：

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperArgs {
    pub port: u16,
    pub token: String,
    pub parent_pid: u32,
}

/// 解析命令行参数。必须包含 `--mft-helper`、`--port`（1..=65535）、非空 ASCII `--token`、`--parent-pid`（>0）。
pub fn parse_helper_args(args: &[String]) -> Result<HelperArgs, String> {
    if !args.iter().any(|a| a == "--mft-helper") {
        return Err("缺少 --mft-helper 标记".to_string());
    }
    let mut port: Option<u16> = None;
    let mut token: Option<String> = None;
    let mut parent_pid: Option<u32> = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--mft-helper" => i += 1,
            "--port" => {
                let v = args.get(i + 1).ok_or("--port 缺少值")?;
                let p: u16 = v.parse().map_err(|_| format!("--port 非法: {v}"))?;
                if p == 0 {
                    return Err("--port 不能为 0".to_string());
                }
                port = Some(p);
                i += 2;
            }
            "--token" => {
                let v = args.get(i + 1).ok_or("--token 缺少值")?;
                if v.is_empty() || !v.is_ascii() {
                    return Err("--token 不能为空且必须为 ASCII".to_string());
                }
                token = Some(v.clone());
                i += 2;
            }
            "--parent-pid" => {
                let v = args.get(i + 1).ok_or("--parent-pid 缺少值")?;
                let pid: u32 = v.parse().map_err(|_| format!("--parent-pid 非法: {v}"))?;
                if pid == 0 {
                    return Err("--parent-pid 不能为 0".to_string());
                }
                parent_pid = Some(pid);
                i += 2;
            }
            other => return Err(format!("未知 helper 参数: {other}")),
        }
    }

    Ok(HelperArgs {
        port: port.ok_or("缺少 --port")?,
        token: token.ok_or("缺少 --token")?,
        parent_pid: parent_pid.ok_or("缺少 --parent-pid")?,
    })
}

pub fn is_mft_helper_start(args: &[impl AsRef<str>]) -> bool {
    args.iter().any(|a| a.as_ref() == "--mft-helper")
}

pub fn detach_console() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::System::Console::FreeConsole();
    }
}

/// 父进程句柄监控线程：主进程正常退出/崩溃/被强杀时句柄 signaled，立即退出 helper 进程。
/// `OpenProcess` 失败时不致命，继续依赖 TCP EOF 与空闲心跳超时两层兜底。
#[cfg(windows)]
pub fn spawn_parent_watchdog(parent_pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, INFINITE,
    };

    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) };
    let handle = match handle {
        Ok(h) if !h.is_invalid() => h,
        Ok(h) => {
            log::warn!("[mft-helper] OpenProcess 返回无效句柄，跳过句柄监控");
            let _ = unsafe { CloseHandle(h) };
            return;
        }
        Err(e) => {
            log::warn!("[mft-helper] OpenProcess(parent={parent_pid}) 失败: {e}，跳过句柄监控");
            return;
        }
    };
    let raw = handle.0 as usize;
    thread::spawn(move || unsafe {
        let h = windows::Win32::Foundation::HANDLE(raw as *mut core::ffi::c_void);
        let _ = WaitForSingleObject(h, INFINITE);
        let _ = CloseHandle(h);
        std::process::exit(0);
    });
}

#[cfg(not(windows))]
pub fn spawn_parent_watchdog(_parent_pid: u32) {}

/// helper 进程入口：连接主进程回环端口 -> 启动父进程监控 -> 进入 helper 循环。
/// 不初始化 Tauri、不创建窗口、不读写 store/journal/history。
pub fn run_from_args() -> i32 {
    detach_console();
    let args: Vec<String> = std::env::args().collect();
    let parsed = match parse_helper_args(&args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[mft-helper] 参数错误: {e}");
            return 2;
        }
    };

    let addr = format!("127.0.0.1:{}", parsed.port);
    let stream = match TcpStream::connect(&addr) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[mft-helper] 连接主进程 {addr} 失败: {e}");
            return 3;
        }
    };
    let _ = stream.set_nodelay(true);

    spawn_parent_watchdog(parsed.parent_pid);

    let scanner: Arc<dyn HelperScanner> = Arc::new(RealHelperScanner::new());
    let exit = run_helper_loop_with_token(
        stream,
        parsed.token,
        scanner,
        parsed.parent_pid,
        Duration::from_secs(45),
        Duration::from_secs(15),
    );
    match exit {
        HelperLoopExit::Shutdown | HelperLoopExit::Eof | HelperLoopExit::IdleTimeout => 0,
        HelperLoopExit::IoError | HelperLoopExit::HandshakeFailed => 1,
    }
}
```

把 `src-tauri/src/main.rs` 完整替换为：

```rust
// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if dayu_disk_manager_lib::helper::is_mft_helper_start(&args) {
        // helper 模式：绝不初始化 Tauri、不创建窗口、不加载 window-state、不碰用户状态文件。
        dayu_disk_manager_lib::helper::detach_console();
        std::process::exit(dayu_disk_manager_lib::helper::run_from_args());
    }
    dayu_disk_manager_lib::run()
}
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::args_tests` 与 `cargo check --manifest-path src-tauri/Cargo.toml --bins`
预期：测试 PASS，`main.rs` 编译无 error（`PROCESS_SYNCHRONIZE`、`INFINITE` 已在前面核实位于 `windows::Win32::System::Threading`）。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/helper.rs src-tauri/src/main.rs
git commit -m "feat(helper): 增加 --mft-helper 入口、参数解析与父进程退出监控"
git push origin dev
```

---

### 任务 5：主进程侧 `HelperConnection`（握手、请求路由、取消超时、空闲心跳）

**文件：**
- 修改：`src-tauri/src/helper.rs`

- [ ] **步骤 1：编写失败的 `HelperConnection` 测试**

在 `src-tauri/src/helper.rs` 末尾追加：

```rust
#[cfg(test)]
mod connection_tests {
    use super::*;
    use crate::helper::test_support::*;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    struct MockEchoScanner;

    impl HelperScanner for MockEchoScanner {
        fn run_mft(
            &self,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            cancel: Arc<AtomicBool>,
            on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
            on_progress(ScanProgressEvent {
                scanned_records: 5,
                scanned_dirs: 0,
                scanned_files: 0,
                estimated_record_slots: 10,
                current_phase: crate::models::CurrentPhase::ReadingMft,
            });
            if cancel.load(Ordering::Relaxed) {
                return Err(ScanDriveError::Cancelled);
            }
            Ok((test_store("helper-mft", ScanSource::Mft), test_diagnostics()))
        }
    }

    struct MockSlowScanner {
        ignore_cancel: bool,
        spin_ms: u64,
    }

    impl HelperScanner for MockSlowScanner {
        fn run_mft(
            &self,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            cancel: Arc<AtomicBool>,
            _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(self.spin_ms) {
                if !self.ignore_cancel && cancel.load(Ordering::Relaxed) {
                    return Err(ScanDriveError::Cancelled);
                }
                thread::sleep(Duration::from_millis(15));
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(ScanDriveError::Cancelled);
            }
            Ok((test_store("slow-done", ScanSource::Mft), test_diagnostics()))
        }
    }

    fn connect_pair(
        token: &str,
        scanner: Arc<dyn HelperScanner>,
        grace: Duration,
    ) -> (Arc<HelperConnection>, thread::JoinHandle<HelperLoopExit>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected_token = token.to_string();
        let send_token = token.to_string();

        let server_handle = thread::spawn(move || {
            let client_side = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_with_token(
                client_side,
                send_token,
                scanner,
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
            )
        });

        let (mut host_stream, _) = listener.accept().unwrap();
        drop(listener);
        host_stream.set_nodelay(true).unwrap();
        complete_host_handshake(&mut host_stream, &expected_token, Duration::from_secs(3)).unwrap();
        let conn = HelperConnection::from_authenticated_stream_with_grace(host_stream, None, grace);
        (conn, server_handle)
    }

    #[test]
    fn host_handshake_rejects_wrong_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let h = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            write_frame(&mut s, &HelperToHost::Hello { token: "evil".into() }).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut buf = [0u8; 16];
            match s.read(&mut buf) {
                Ok(0) | Err(_) => true,
                Ok(_) => false,
            }
        });
        let (mut accepted, _) = listener.accept().unwrap();
        let err = complete_host_handshake(&mut accepted, "good-token", Duration::from_secs(2)).unwrap_err();
        assert!(err.contains("token"), "错误信息应提示 token: {err}");
        drop(accepted);
        assert!(h.join().unwrap(), "token 不匹配时主进程必须关闭连接");
    }

    #[test]
    fn connection_runs_scan_receives_progress_and_tree_twice() {
        let (conn, server) = connect_pair("tok-ok", Arc::new(MockEchoScanner), Duration::from_secs(5));
        for _ in 0..2 {
            let progressed = Arc::new(AtomicUsize::new(0));
            let pg = progressed.clone();
            let res = conn
                .run_scan(
                    test_config(),
                    vec![],
                    vec![],
                    Arc::new(AtomicBool::new(false)),
                    Arc::new(move |_| {
                        pg.fetch_add(1, Ordering::Relaxed);
                    }),
                )
                .unwrap();
            match res {
                HelperScanOutcome::Complete { store, diagnostics } => {
                    assert_eq!(store.scan_id(), "helper-mft");
                    assert_eq!(diagnostics.scanned_records, 10);
                }
                other => panic!("期望 Complete，实际 {other:?}"),
            }
            assert_eq!(progressed.load(Ordering::Relaxed), 1);
        }

        conn.shutdown();
        let exit = server.join().unwrap();
        assert!(exit == HelperLoopExit::Shutdown || exit == HelperLoopExit::Eof);
    }

    #[test]
    fn connection_cancel_forwards_cancel_frame_and_returns_cancelled() {
        let slow = Arc::new(MockSlowScanner { ignore_cancel: false, spin_ms: 5_000 });
        let (conn, server) = connect_pair("t", slow, Duration::from_secs(5));
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let conn2 = Arc::clone(&conn);
        let res = thread::spawn(move || {
            conn2.run_scan(test_config(), vec![], vec![], c2, Arc::new(|_| {}))
        });
        thread::sleep(Duration::from_millis(80));
        cancel.store(true, Ordering::Relaxed);
        let out = res.join().unwrap();
        assert!(matches!(out, Err(HelperCallError::CancelledByUser)), "实际: {out:?}");
        assert!(!conn.is_closed(), "helper 正常响应取消时不应断开连接，可继续复用");
        conn.shutdown();
        let _ = server.join().unwrap();
    }

    #[test]
    fn connection_cancel_disconnects_when_helper_ignores_cancel() {
        let stubborn = Arc::new(MockSlowScanner { ignore_cancel: true, spin_ms: 30_000 });
        let (conn, server) = connect_pair("t", stubborn, Duration::from_millis(300));
        let cancel = Arc::new(AtomicBool::new(true));
        let start = Instant::now();
        let out = conn.run_scan(test_config(), vec![], vec![], cancel, Arc::new(|_| {}));
        assert!(matches!(out, Err(HelperCallError::CancelledByUser)));
        assert!(start.elapsed() < Duration::from_secs(3), "应在短超时后断开而不是死等");
        assert!(conn.is_closed());
        drop(conn);
        let exit = server.join().unwrap();
        assert!(matches!(exit, HelperLoopExit::Eof | HelperLoopExit::IoError));
    }

    #[test]
    fn connection_disconnect_notifies_in_flight_scan_immediately() {
        let slow = Arc::new(MockSlowScanner { ignore_cancel: true, spin_ms: 3_000 });
        let (conn, server) = connect_pair("t", slow, Duration::from_secs(5));
        let c2 = Arc::clone(&conn);
        let h = thread::spawn(move || {
            c2.run_scan(test_config(), vec![], vec![], Arc::new(AtomicBool::new(false)), Arc::new(|_| {}))
        });
        thread::sleep(Duration::from_millis(50));
        conn.disconnect();
        let res = h.join().unwrap();
        assert!(matches!(res, Err(HelperCallError::Disconnected)), "实际: {res:?}");
        drop(conn);
        let _ = server.join().unwrap();
    }
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::connection_tests`
预期：编译失败，报 `cannot find function complete_host_handshake` / `cannot find type HelperConnection` / `cannot find type HelperCallError`。

- [ ] **步骤 3：实现 `complete_host_handshake`、`ChildProcessHandle`、`HelperCallError` 与 `HelperConnection`**

在 `src-tauri/src/helper.rs` 中 `run_from_args` 之后追加（注意 `TcpListener` 若顶部已 `use std::net::TcpStream`，这里补 `TcpListener` 与 `Shutdown` 即可，避免重复 import）：

```rust
use std::collections::HashMap;
use std::net::{Shutdown, TcpListener};
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Weak;

const DEFAULT_CANCEL_GRACE: Duration = Duration::from_secs(5);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperCallError {
    CancelledByUser,
    Disconnected,
    WriteFailed(String),
}

impl std::fmt::Display for HelperCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HelperCallError::CancelledByUser => write!(f, "扫描已取消"),
            HelperCallError::Disconnected => write!(f, "helper 连接已断开"),
            HelperCallError::WriteFailed(e) => write!(f, "helper 写入失败: {e}"),
        }
    }
}

/// 主进程侧握手：读 Hello(token) -> 校验相等 -> 写 Welcome -> 读 Ready。
pub fn complete_host_handshake(
    stream: &mut TcpStream,
    expected_token: &str,
    timeout: Duration,
) -> Result<(), String> {
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| format!("设置握手读超时失败: {e}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| format!("设置握手写超时失败: {e}"))?;

    let hello: HelperToHost = read_frame(stream).map_err(|e| format!("读取 Hello 失败: {e}"))?;
    match hello {
        HelperToHost::Hello { token } if token == expected_token && !token.is_empty() => {}
        HelperToHost::Hello { .. } => {
            let _ = stream.shutdown(Shutdown::Both);
            return Err("helper token 校验不匹配".to_string());
        }
        other => {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(format!("握手第一条消息不是 Hello: {other:?}"));
        }
    }

    write_frame(stream, &HostToHelper::Welcome)?;
    let ready: HelperToHost = read_frame(stream).map_err(|e| format!("读取 Ready 失败: {e}"))?;
    if !matches!(ready, HelperToHost::Ready) {
        return Err(format!("握手期望 Ready，实际收到 {ready:?}"));
    }
    stream
        .set_read_timeout(None)
        .map_err(|e| format!("恢复阻塞读失败: {e}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| format!("设置写超时失败: {e}"))?;
    Ok(())
}

/// 持有 helper 子进程句柄并在 drop 时关闭（不主动杀子进程，孤儿清理由 helper 自监控保证）。
/// 存 usize 而非 HANDLE，保证跨线程 Send + Sync。
pub struct ChildProcessHandle {
    raw: Option<usize>,
}

impl ChildProcessHandle {
    pub fn none() -> Self {
        Self { raw: None }
    }

    #[cfg(windows)]
    pub fn from_raw(raw: usize) -> Self {
        Self { raw: if raw == 0 { None } else { Some(raw) } }
    }

    #[cfg(not(windows))]
    pub fn from_raw(_raw: usize) -> Self {
        Self::none()
    }
}

impl Drop for ChildProcessHandle {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(raw) = self.raw.take() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(
                    windows::Win32::Foundation::HANDLE(raw as *mut core::ffi::c_void),
                );
            }
        }
    }
}

pub struct HelperConnection {
    writer: Mutex<TcpStream>,
    next_request_id: AtomicU64,
    pending: Mutex<HashMap<u64, mpsc::Sender<HelperToHost>>>,
    in_flight: AtomicUsize,
    closed: AtomicBool,
    cancel_grace: Duration,
    heartbeat_stop_tx: Mutex<Option<mpsc::Sender<()>>>,
    #[allow(dead_code)]
    process_handle: Mutex<Option<ChildProcessHandle>>,
}

impl HelperConnection {
    pub fn from_authenticated_stream(
        stream: TcpStream,
        process_handle: Option<ChildProcessHandle>,
    ) -> Arc<Self> {
        Self::from_authenticated_stream_with_grace(stream, process_handle, DEFAULT_CANCEL_GRACE)
    }

    pub fn from_authenticated_stream_with_grace(
        stream: TcpStream,
        process_handle: Option<ChildProcessHandle>,
        cancel_grace: Duration,
    ) -> Arc<Self> {
        let _ = stream.set_nodelay(true);
        let reader = stream.try_clone();
        let conn = Arc::new(Self {
            writer: Mutex::new(stream),
            next_request_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            in_flight: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            cancel_grace,
            heartbeat_stop_tx: Mutex::new(None),
            process_handle: Mutex::new(process_handle),
        });

        if let Ok(mut r) = reader {
            r.set_read_timeout(None).ok();
            let weak: Weak<HelperConnection> = Arc::downgrade(&conn);
            thread::Builder::new()
                .name("mft-helper-reader".into())
                .spawn(move || loop {
                    match read_frame::<_, HelperToHost>(&mut r) {
                        Ok(msg) => {
                            let Some(c) = weak.upgrade() else {
                                break;
                            };
                            if c.closed.load(Ordering::Relaxed) {
                                break;
                            }
                            c.dispatch_message(msg);
                        }
                        Err(e) => {
                            if let Some(c) = weak.upgrade() {
                                c.handle_transport_dead();
                            }
                            log::info!("[dayu] helper 读连接断开: {e}");
                            break;
                        }
                    }
                })
                .ok();
        } else {
            conn.closed.store(true, Ordering::Relaxed);
        }

        // 空闲心跳：每 15s 且无在途扫描请求时发 Ping；Manager 释放最后 Arc 后 stop_tx drop
        // 触发 Disconnected 使线程立即退出，不残留后台线程。
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        *conn.heartbeat_stop_tx.lock().unwrap() = Some(stop_tx);
        let weak_hb: Weak<HelperConnection> = Arc::downgrade(&conn);
        thread::Builder::new()
            .name("mft-helper-heartbeat".into())
            .spawn(move || loop {
                match stop_rx.recv_timeout(HEARTBEAT_INTERVAL) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {
                        let Some(c) = weak_hb.upgrade() else {
                            break;
                        };
                        if c.closed.load(Ordering::Relaxed) {
                            break;
                        }
                        if c.in_flight.load(Ordering::Relaxed) == 0 {
                            let _ = c.send_host_msg(&HostToHelper::Ping);
                        }
                    }
                }
            })
            .ok();

        conn
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    fn send_host_msg(&self, msg: &HostToHelper) -> Result<(), String> {
        if self.closed.load(Ordering::Relaxed) {
            return Err("helper 连接已关闭".to_string());
        }
        let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_frame(&mut *guard, msg)
    }

    fn take_pending(&self, request_id: u64) -> Option<mpsc::Sender<HelperToHost>> {
        let removed = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request_id);
        if removed.is_some() {
            self.in_flight.fetch_sub(1, Ordering::Relaxed);
        }
        removed
    }

    fn dispatch_message(&self, msg: HelperToHost) {
        match msg {
            HelperToHost::Progress { request_id, event } => {
                let tx = {
                    self.pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&request_id)
                        .cloned()
                };
                if let Some(tx) = tx {
                    let _ = tx.send(HelperToHost::Progress { request_id, event });
                }
            }
            HelperToHost::ScanResult { request_id, outcome } => {
                if let Some(tx) = self.take_pending(request_id) {
                    let _ = tx.send(HelperToHost::ScanResult { request_id, outcome });
                }
            }
            HelperToHost::Pong | HelperToHost::Hello { .. } | HelperToHost::Ready => {}
        }
    }

    fn handle_transport_dead(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.in_flight.store(0, AtomicOrderingSafe::ZERO_ORDER());
        let _ = self
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown(Shutdown::Both);
    }

    pub fn disconnect(&self) {
        self.handle_transport_dead();
    }

    pub fn shutdown(&self) {
        let _ = self.send_host_msg(&HostToHelper::Shutdown);
        self.disconnect();
    }

    pub fn run_scan(
        &self,
        cfg: Config,
        migrations: Vec<Migration>,
        excluded_paths: Vec<String>,
        cancel: Arc<AtomicBool>,
        on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
    ) -> Result<HelperScanOutcome, HelperCallError> {
        if self.is_closed() {
            return Err(HelperCallError::Disconnected);
        }
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel::<HelperToHost>();
        {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(request_id, tx);
        }
        self.in_flight.fetch_add(1, Ordering::Relaxed);

        if let Err(e) = self.send_host_msg(&HostToHelper::Scan {
            request_id,
            cfg,
            migrations,
            excluded_paths,
        }) {
            self.take_pending(request_id);
            self.handle_transport_dead();
            return Err(HelperCallError::WriteFailed(e));
        }

        loop {
            if cancel.load(Ordering::Relaxed) {
                return self.finish_cancel(request_id, &rx);
            }
            if self.is_closed() {
                self.take_pending(request_id);
                return Err(HelperCallError::Disconnected);
            }

            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(HelperToHost::Progress { event, .. }) => on_progress(event),
                Ok(HelperToHost::ScanResult { outcome, .. }) => {
                    self.take_pending(request_id);
                    return Ok(outcome);
                }
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.take_pending(request_id);
                    self.handle_transport_dead();
                    return Err(HelperCallError::Disconnected);
                }
            }
        }
    }

    fn finish_cancel(
        &self,
        request_id: u64,
        rx: &mpsc::Receiver<HelperToHost>,
    ) -> Result<HelperScanOutcome, HelperCallError> {
        let deadline = Instant::now() + self.cancel_grace;
        if self
            .send_host_msg(&HostToHelper::Cancel { request_id })
            .is_err()
        {
            self.take_pending(request_id);
            self.disconnect();
            return Err(HelperCallError::CancelledByUser);
        }

        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait = remaining.min(Duration::from_millis(100));
            match rx.recv_timeout(wait) {
                Ok(HelperToHost::ScanResult { .. }) => {
                    self.take_pending(request_id);
                    return Err(HelperCallError::CancelledByUser);
                }
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }

        // 超时未响应取消：断开 TCP 触发 helper EOF 自杀，清理会话。
        self.take_pending(request_id);
        self.disconnect();
        Err(HelperCallError::CancelledByUser)
    }
}

impl Drop for HelperConnection {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(tx) = self
            .heartbeat_stop_tx
            .get_mut()
            .ok()
            .and_then(|opt| opt.take())
        {
            let _ = tx.send(());
        }
        let _ = self.writer.get_mut().map(|s| s.shutdown(Shutdown::Both));
        let _ = self.process_handle.get_mut().map(|h| h.take());
    }
}
```

**修正上面代码块里的一处笔误（直接写入修正后的版本）：** `handle_transport_dead` 里的 `self.in_flight.store(0, AtomicOrderingSafe::ZERO_ORDER());` 应写为 `self.in_flight.store(0, Ordering::Relaxed);`（全文统一使用已 import 的 `Ordering`）。同时 `Drop` 中 `self.writer.get_mut().map(...)` 若编译器报 `unused Result`，前面有 `let _ =` 已接住，正确。

还有一个心跳线程细节需要确认：心跳线程捕获的是 `Weak<HelperConnection>`（`weak_hb`），`stop_tx` 存在 `conn.heartbeat_stop_tx` 里，因此当外部所有 `Arc<HelperConnection>` 释放后，`Drop` 发送 `()` 并让 `stop_rx` 收到 `Ok(())` 或后续 `Disconnected`，线程立即退出，不会泄漏。同时 reader 线程也持有 `weak`，若连接断开/对端 EOF 立即 break；若连接半开且外部 `Arc` 已全释放，`HelperConnection::drop` 调用 `shutdown(Shutdown::Both)` 会让 reader 线程的 `read` 立即返回 0，reader 线程随即退出。两个后台线程生命周期都严格收束。

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::`
预期：`frame_tests`、`loop_tests`、`args_tests`、`connection_tests` 全部 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/helper.rs
git commit -m "feat(helper): 实现主进程 HelperConnection 握手、进度路由、取消超时与空闲心跳"
git push origin dev
```

---

### 任务 6：`HelperLauncher`、`Win32HelperLauncher` 与 `HelperManager`

**文件：**
- 修改：`src-tauri/src/helper.rs`
- 修改：`src-tauri/src/app_state.rs`
- 修改：`src-tauri/src/lib.rs:56-65`
- 修改：`src-tauri/src/commands.rs:872-881`（仅 `temp_app_state` 补字段）

- [ ] **步骤 1：编写失败的 `HelperManager` 状态机测试**

在 `src-tauri/src/helper.rs` 末尾追加：

```rust
#[cfg(test)]
mod manager_tests {
    use super::*;
    use crate::helper::test_support::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    enum MockLaunchReply {
        Ready(Arc<HelperConnection>),
        Cancelled,
        Failed(String),
    }

    struct MockLauncher {
        calls: AtomicUsize,
        replies: Mutex<VecDeque<MockLaunchReply>>,
        on_launch: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    }

    impl MockLauncher {
        fn new(replies: Vec<MockLaunchReply>) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                replies: Mutex::new(replies.into()),
                on_launch: Mutex::new(None),
            })
        }

        fn set_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
            *self.on_launch.lock().unwrap() = Some(hook);
        }

        fn call_count(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl HelperLauncher for MockLauncher {
        fn launch(&self) -> Result<Arc<HelperConnection>, HelperLaunchError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if let Some(hook) = self.on_launch.lock().unwrap().clone() {
                hook();
            }
            match self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("MockLauncher 回复耗尽")
            {
                MockLaunchReply::Ready(c) => Ok(c),
                MockLaunchReply::Cancelled => Err(HelperLaunchError::Cancelled),
                MockLaunchReply::Failed(m) => Err(HelperLaunchError::Failed(m)),
            }
        }
    }

    fn live_connection() -> (Arc<HelperConnection>, thread::JoinHandle<HelperLoopExit>) {
        struct FastScanner;
        impl HelperScanner for FastScanner {
            fn run_mft(
                &self,
                _cfg: Config,
                _migrations: Vec<Migration>,
                _excluded_paths: Vec<String>,
                _cancel: Arc<AtomicBool>,
                _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
            ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
                Ok((test_store("mgr-mft", ScanSource::Mft), test_diagnostics()))
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_with_token(
                s,
                "mgr-tok".into(),
                Arc::new(FastScanner),
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
            )
        });
        let (mut host, _) = listener.accept().unwrap();
        drop(listener);
        complete_host_handshake(&mut host, "mgr-tok", Duration::from_secs(3)).unwrap();
        let conn = HelperConnection::from_authenticated_stream(host, None);
        (conn, srv)
    }

    #[test]
    fn hresult_to_win32_code_decodes_win32_errors() {
        assert_eq!(win32_code_from_hresult(0x80070005_u32 as i32), 5);
        assert_eq!(win32_code_from_hresult(0x800704C7_u32 as i32), 1223);
        assert_eq!(win32_code_from_hresult(1223), 1223);
    }

    #[test]
    fn manager_reuses_live_helper_without_relaunch() {
        let (conn, srv) = live_connection();
        let launcher = MockLauncher::new(vec![MockLaunchReply::Ready(conn.clone())]);
        let mgr = HelperManager::with_launcher(launcher.clone(), Arc::new(|| false));
        assert_eq!(mgr.state_kind(), HelperSessionKind::NotStarted);

        let cancel = Arc::new(AtomicBool::new(false));
        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Ready(_)
        ));
        assert_eq!(mgr.state_kind(), HelperSessionKind::Ready);

        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Ready(_)
        ));
        assert_eq!(launcher.call_count(), 1, "存活 helper 必须复用，不重复弹 UAC");

        conn.shutdown();
        srv.join().unwrap();
    }

    #[test]
    fn manager_uac_cancel_sets_declined_and_never_prompts_again() {
        let launcher = MockLauncher::new(vec![MockLaunchReply::Cancelled]);
        let mgr = HelperManager::with_launcher(launcher.clone(), Arc::new(|| false));
        let cancel = Arc::new(AtomicBool::new(false));

        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Declined
        ));
        assert_eq!(mgr.state_kind(), HelperSessionKind::Declined);

        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Declined
        ));
        assert_eq!(launcher.call_count(), 1);
    }

    #[test]
    fn manager_failed_launch_sets_cooldown_and_next_auto_retries() {
        let (conn, srv) = live_connection();
        let launcher = MockLauncher::new(vec![
            MockLaunchReply::Failed("启动超时".into()),
            MockLaunchReply::Ready(conn.clone()),
        ]);
        let mgr = HelperManager::with_launcher(launcher.clone(), Arc::new(|| false));
        let cancel = Arc::new(AtomicBool::new(false));

        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Failed
        ));
        assert_eq!(mgr.state_kind(), HelperSessionKind::FailedCooldown);

        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Ready(_)
        ));
        assert_eq!(launcher.call_count(), 2);
        assert_eq!(mgr.state_kind(), HelperSessionKind::Ready);

        mgr.invalidate_connection(&conn, true);
        assert_eq!(mgr.state_kind(), HelperSessionKind::FailedCooldown);
        conn.shutdown();
        srv.join().unwrap();
    }

    #[test]
    fn manager_cancel_during_uac_shutdowns_helper_and_returns_cancelled() {
        let (conn, srv) = live_connection();
        let cancel = Arc::new(AtomicBool::new(false));
        let c_for_hook = cancel.clone();
        let launcher = MockLauncher::new(vec![MockLaunchReply::Ready(conn.clone())]);
        launcher.set_hook(Arc::new(move || {
            c_for_hook.store(true, Ordering::Relaxed);
        }));
        let mgr = HelperManager::with_launcher(launcher, Arc::new(|| false));

        let out = mgr.launch_for_manual_scan(&cancel);
        assert!(matches!(out, ManualLaunchOutcome::CancelledByLocal));
        let exit = srv.join().unwrap();
        assert!(matches!(exit, HelperLoopExit::Shutdown | HelperLoopExit::Eof));
    }

    #[test]
    fn manager_cancel_during_uac_decline_returns_local_cancel() {
        let cancel = Arc::new(AtomicBool::new(false));
        let c_for_hook = cancel.clone();
        let launcher = MockLauncher::new(vec![MockLaunchReply::Cancelled]);
        launcher.set_hook(Arc::new(move || {
            c_for_hook.store(true, Ordering::Relaxed);
        }));
        let mgr = HelperManager::with_launcher(launcher.clone(), Arc::new(|| false));

        let out = mgr.launch_for_manual_scan(&cancel);
        assert!(matches!(out, ManualLaunchOutcome::CancelledByLocal));
        assert_eq!(launcher.call_count(), 1);
    }

    #[test]
    fn manager_elevated_predicate_is_injectable() {
        let launcher = MockLauncher::new(vec![]);
        let mgr_elev = HelperManager::with_launcher(launcher.clone(), Arc::new(|| true));
        assert!(mgr_elev.is_elevated());
        let mgr_norm = HelperManager::with_launcher(launcher, Arc::new(|| false));
        assert!(!mgr_norm.is_elevated());
    }

    #[test]
    fn manager_dead_ready_connection_is_cleaned_and_relaunched() {
        let (conn1, srv1) = live_connection();
        let (conn2, srv2) = live_connection();
        let launcher = MockLauncher::new(vec![
            MockLaunchReply::Ready(conn1.clone()),
            MockLaunchReply::Ready(conn2.clone()),
        ]);
        let mgr = HelperManager::with_launcher(launcher.clone(), Arc::new(|| false));
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Ready(_)
        ));

        conn1.disconnect();
        assert!(mgr.get_ready_connection().is_none());

        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Ready(r) if Arc::ptr_eq(&r, &conn2)
        ));
        assert_eq!(launcher.call_count(), 2);
        conn2.shutdown();
        srv1.join().unwrap();
        srv2.join().unwrap();
    }
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::manager_tests`
预期：编译失败，报 `cannot find type HelperLauncher` / `HelperManager` / `win32_code_from_hresult` / `ManualLaunchOutcome` / `HelperSessionKind`。

- [ ] **步骤 3：实现 `HelperLauncher`、`Win32HelperLauncher`、`HelperManager` 并接入 `AppState`**

在 `src-tauri/src/helper.rs` 中（放在 `impl Drop for HelperConnection` 之后、`#[cfg(test)] mod ...` 之前）追加：

```rust
// ===== 主进程：Helper 启动器与生命周期管理 =====

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperLaunchError {
    Cancelled,
    Failed(String),
}

pub trait HelperLauncher: Send + Sync {
    /// 拉起提权 helper 并完成握手。必须在阻塞线程（spawn_blocking）中调用。
    fn launch(&self) -> Result<Arc<HelperConnection>, HelperLaunchError>;
}

/// 将 HRESULT（如 0x800704C7）还原为 Win32 错误码（如 1223 ERROR_CANCELLED）。
pub fn win32_code_from_hresult(hr: i32) -> u32 {
    let v = hr as u32;
    if (v & 0xFFFF_0000) == 0x8007_0000 {
        v & 0xFFFF
    } else {
        v
    }
}

pub struct Win32HelperLauncher;

#[cfg(windows)]
impl Win32HelperLauncher {
    fn process_exited(hprocess: windows::Win32::Foundation::HANDLE) -> bool {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(hprocess, 0) == WAIT_OBJECT_0 }
    }

    fn spawn_shell_execute(
        port: u16,
        token: &str,
    ) -> Result<windows::Win32::Foundation::HANDLE, HelperLaunchError> {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_CANCELLED};
        use windows::Win32::UI::Shell::{
            ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_NOCLOSEPROCESS,
        };
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

        let exe = std::env::current_exe().map_err(|e| {
            HelperLaunchError::Failed(format!("解析 current_exe 失败: {e}"))
        })?;
        let params = format!(
            "--mft-helper --port {port} --token {token} --parent-pid {}",
            std::process::id()
        );
        let verb_wide: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
        let exe_wide: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let params_wide: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();

        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS;
            info.lpVerb = PCWSTR(verb_wide.as_ptr());
            info.lpFile = PCWSTR(exe_wide.as_ptr());
            info.lpParameters = PCWSTR(params_wide.as_ptr());
            info.nShow = SW_HIDE.0;

            match ShellExecuteExW(&mut info) {
                Ok(()) => {
                    if info.hProcess.is_invalid() {
                        return Err(HelperLaunchError::Failed(
                            "ShellExecuteExW 未返回有效 hProcess".into(),
                        ));
                    }
                    Ok(info.hProcess)
                }
                Err(e) => {
                    let code_from_hr = win32_code_from_hresult(e.code().0);
                    let last_err = GetLastError().0;
                    if code_from_hr == ERROR_CANCELLED.0 || last_err == ERROR_CANCELLED.0 {
                        Err(HelperLaunchError::Cancelled)
                    } else {
                        Err(HelperLaunchError::Failed(format!(
                            "ShellExecuteExW 失败 code={code_from_hr} (last_err={last_err}): {e}"
                        )))
                    }
                }
            }
        }
    }
}

impl HelperLauncher for Win32HelperLauncher {
    fn launch(&self) -> Result<Arc<HelperConnection>, HelperLaunchError> {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::CloseHandle;

            let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| {
                HelperLaunchError::Failed(format!("绑定回环监听端口失败: {e}"))
            })?;
            listener.set_nonblocking(true).map_err(|e| {
                HelperLaunchError::Failed(format!("设置监听非阻塞失败: {e}"))
            })?;
            let port = listener
                .local_addr()
                .map_err(|e| HelperLaunchError::Failed(format!("读取本地端口失败: {e}")))?
                .port();
            let token = uuid::Uuid::new_v4().to_string();

            let hprocess = Self::spawn_shell_execute(port, &token)?;
            let raw_hp = hprocess.0 as usize;
            let deadline = Instant::now() + Duration::from_secs(15);

            loop {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        if !peer.ip().is_loopback() {
                            let _ = unsafe { CloseHandle(hprocess) };
                            return Err(HelperLaunchError::Failed(format!(
                                "非回环连接被拒绝: {peer}"
                            )));
                        }
                        // 收到连接后立即关闭 listener，不再接受任何新连接。
                        drop(listener);
                        let mut s = stream;
                        let _ = s.set_nodelay(true);
                        if let Err(msg) =
                            complete_host_handshake(&mut s, &token, Duration::from_secs(15))
                        {
                            let _ = unsafe { CloseHandle(hprocess) };
                            return Err(HelperLaunchError::Failed(msg));
                        }
                        return Ok(HelperConnection::from_authenticated_stream(
                            s,
                            Some(ChildProcessHandle::from_raw(raw_hp)),
                        ));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if Self::process_exited(hprocess) {
                            let _ = unsafe { CloseHandle(hprocess) };
                            return Err(HelperLaunchError::Failed(
                                "helper 进程启动后已退出（可能权限不足或崩溃）".into(),
                            ));
                        }
                        if Instant::now() >= deadline {
                            let _ = unsafe { CloseHandle(hprocess) };
                            return Err(HelperLaunchError::Failed(
                                "等待 helper 连接超时（15 秒）".into(),
                            ));
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(e) => {
                        let _ = unsafe { CloseHandle(hprocess) };
                        return Err(HelperLaunchError::Failed(format!("accept 失败: {e}")));
                    }
                }
            }
        }

        #[cfg(not(windows))]
        {
            Err(HelperLaunchError::Failed("仅支持 Windows".into()))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperSessionKind {
    NotStarted,
    Ready,
    Declined,
    FailedCooldown,
}

struct HelperSessionSlot {
    kind: HelperSessionKind,
    connection: Option<Arc<HelperConnection>>,
}

#[derive(Debug)]
pub enum ManualLaunchOutcome {
    Ready(Arc<HelperConnection>),
    Declined,
    Failed,
    CancelledByLocal,
}

pub struct HelperManager {
    session: Mutex<HelperSessionSlot>,
    launcher: Arc<dyn HelperLauncher>,
    is_elevated_fn: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl HelperManager {
    pub fn production() -> Self {
        Self::with_launcher(
            Arc::new(Win32HelperLauncher),
            Arc::new(crate::win32::is_elevated_current),
        )
    }

    pub fn with_launcher(
        launcher: Arc<dyn HelperLauncher>,
        is_elevated_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self {
            session: Mutex::new(HelperSessionSlot {
                kind: HelperSessionKind::NotStarted,
                connection: None,
            }),
            launcher,
            is_elevated_fn,
        }
    }

    pub fn is_elevated(&self) -> bool {
        (self.is_elevated_fn)()
    }

    pub fn state_kind(&self) -> HelperSessionKind {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .kind
    }

    pub fn get_ready_connection(&self) -> Option<Arc<HelperConnection>> {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if guard.kind != HelperSessionKind::Ready {
            return None;
        }
        match guard.connection.as_ref() {
            Some(conn) if !conn.is_closed() => Some(Arc::clone(conn)),
            _ => {
                guard.connection = None;
                guard.kind = HelperSessionKind::NotStarted;
                None
            }
        }
    }

    pub fn invalidate_connection(&self, conn: &Arc<HelperConnection>, cooldown: bool) {
        {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cur) = guard.connection.as_ref() {
                if !Arc::ptr_eq(cur, conn) {
                    return;
                }
            }
            guard.connection = None;
            if guard.kind != HelperSessionKind::Declined {
                guard.kind = if cooldown {
                    HelperSessionKind::FailedCooldown
                } else {
                    HelperSessionKind::NotStarted
                };
            }
        }
        conn.disconnect();
    }

    pub fn mark_declined(&self) {
        let old = {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            guard.kind = HelperSessionKind::Declined;
            guard.connection.take()
        };
        if let Some(conn) = old {
            conn.shutdown();
        }
    }

    /// 手动扫描（mode == Auto）获取 helper 会话：复用 Ready -> 未启动/冷却则拉起 -> 处理取消/拒绝。
    /// 全程不跨 `.await` 持有锁；`launcher.launch()` 在锁外调用。
    pub fn launch_for_manual_scan(&self, cancel: &Arc<AtomicBool>) -> ManualLaunchOutcome {
        if cancel.load(Ordering::Relaxed) {
            return ManualLaunchOutcome::CancelledByLocal;
        }
        if let Some(conn) = self.get_ready_connection() {
            return ManualLaunchOutcome::Ready(conn);
        }
        if self.state_kind() == HelperSessionKind::Declined {
            return ManualLaunchOutcome::Declined;
        }
        if cancel.load(Ordering::Relaxed) {
            return ManualLaunchOutcome::CancelledByLocal;
        }

        match self.launcher.launch() {
            Ok(conn) => {
                if cancel.load(Ordering::Relaxed) {
                    conn.shutdown();
                    return ManualLaunchOutcome::CancelledByLocal;
                }
                let stored = {
                    let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.kind == HelperSessionKind::Declined {
                        false
                    } else {
                        guard.kind = HelperSessionKind::Ready;
                        let old = guard.connection.replace(conn.clone());
                        (old, true)
                    }
                };
                match stored {
                    (old, true) => {
                        if let Some(prev) = old {
                            if !Arc::ptr_eq(&prev, &conn) {
                                prev.shutdown();
                            }
                        }
                        ManualLaunchOutcome::Ready(conn)
                    }
                    _ => {
                        conn.shutdown();
                        ManualLaunchOutcome::Declined
                    }
                }
            }
            Err(HelperLaunchError::Cancelled) => {
                if cancel.load(Ordering::Relaxed) {
                    return ManualLaunchOutcome::CancelledByLocal;
                }
                self.mark_declined();
                ManualLaunchOutcome::Declined
            }
            Err(HelperLaunchError::Failed(msg)) => {
                log::warn!("[dayu] MFT helper 启动失败: {msg}");
                {
                    let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.kind != HelperSessionKind::Declined {
                        guard.kind = HelperSessionKind::FailedCooldown;
                    }
                }
                if cancel.load(Ordering::Relaxed) {
                    ManualLaunchOutcome::CancelledByLocal
                } else {
                    ManualLaunchOutcome::Failed
                }
            }
        }
    }
}
```

上面 `Ok(conn)` 分支里 `let stored = { ... if ... { false } else { ...; (old, true) } };` 两个分支返回类型不一致（`bool` vs `(Option<...>, bool)`），**必须统一为同一类型**！请直接写这段干净正确的版本（用这个替换上面 `let stored = ...` 整块 `match stored { ... }`）：

```rust
                let old_conn_opt: Option<Option<Arc<HelperConnection>>> = {
                    let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.kind == HelperSessionKind::Declined {
                        None
                    } else {
                        guard.kind = HelperSessionKind::Ready;
                        Some(guard.connection.replace(conn.clone()))
                    }
                };
                match old_conn_opt {
                    Some(old) => {
                        if let Some(prev) = old {
                            if !Arc::ptr_eq(&prev, &conn) {
                                prev.shutdown();
                            }
                        }
                        ManualLaunchOutcome::Ready(conn)
                    }
                    None => {
                        conn.shutdown();
                        ManualLaunchOutcome::Declined
                    }
                }
```

再改三个文件接入 `AppState`：

1. `src-tauri/src/app_state.rs`：在 `pub startup_scan_intent: ...` 后加：

```rust
    /// MFT 隐藏提权 helper 会话管理（未提权主进程专用）
    pub helper_manager: Arc<crate::helper::HelperManager>,
```

2. `src-tauri/src/lib.rs`：在 `AppState { ... }` 字面量的 `startup_scan_intent,` 后加：

```rust
        helper_manager: Arc::new(crate::helper::HelperManager::production()),
```

3. `src-tauri/src/commands.rs`：在 `temp_app_state`（第 872 行 `AppState { ... }`）的 `startup_scan_intent: Arc::new(Mutex::new(Some(false))),` 后加（默认 `is_elevated = true` 使现有 5 个 `scan_drive_impl` 测试继续走本地引擎，绝不弹真实 UAC）：

```rust
            helper_manager: Arc::new(crate::helper::HelperManager::with_launcher(
                Arc::new(crate::helper::Win32HelperLauncher),
                Arc::new(|| true),
            )),
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::` 与 `cargo test --manifest-path src-tauri/Cargo.toml --lib commands::`
预期：`helper::` 全部 PASS（含 `manager_tests` 8 个），`commands::` 现有测试全部 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/helper.rs src-tauri/src/app_state.rs src-tauri/src/lib.rs src-tauri/src/commands.rs
git commit -m "feat(helper): 实现 HelperLauncher、ShellExecuteExW 提权拉起与 HelperManager 状态机"
git push origin dev
```

---

### 任务 7：`scan_drive_impl` 分流、本地降级兜底与集成单测

**文件：**
- 修改：`src-tauri/src/commands.rs:195-285` 与文件末尾新增 `#[cfg(test)] mod helper_dispatch_tests`

设计要点（严格对齐规格 4.2、4.3）：
- IPC 签名 `scan_drive(mode, app, state) -> AppResult<ScanDriveResult>` 不变；`cancel_scan` 不动（仍只是同步置 `scan_cancel_token` 的 `AtomicBool`）。
- 保持 `scan_cancel_token` 槽位锁进入/释放逻辑原样，把 `spawn_blocking` 里的 `engine.run(...)` 换成 `run_scan_dispatch(...)`，返回类型统一为 `Result<ScanOutcome, ScanDriveError>`，后面的释放槽位锁与 `match task_result` 发布 `current_scan` + 构造 `ScanSnapshot` 的收尾代码 100% 原样复用（包括 `Ok(Err(ScanDriveError::NeedsElevation))` 防御分支保留返回 `ScanDriveResult::NeedsElevation`，前端会静默降级）。
- `run_scan_dispatch`（同步函数，运行在 `spawn_blocking` 线程内）决策顺序：
  1. `mode == ScanMode::Filesystem` 或 `helper_mgr.is_elevated()` → `engine.run(mode, 'C', cfg, migrations, excluded_paths, cancel, emit_progress)`。
  2. `cancel.load()` → `Err(ScanDriveError::Cancelled)`。
  3. 存活 helper 复用（`helper_mgr.get_ready_connection()` 为 `Some`）→ `try_helper_scan_sync`：
     - `Complete` → 返回 `Ok(outcome)`（若 `cancel` 为 true 返回 `Cancelled`）；
     - `Cancelled` → 返回 `Err(ScanDriveError::Cancelled)`；
     - `FastScanUnavailable(reason)` → 返回 `Err(ScanDriveError::FastScanFailure(reason))`（前端弹原有 FastScanUnavailable 询问框）；
     - `Failed`（含 `Other` 或掉线；内部已 `invalidate_connection`）→ 若 `cancel` 为 true 返回 `Cancelled`，否则本地 `engine.run(ScanMode::Filesystem, ...)` 兜底。
  4. 无存活 helper：
     - `mode == ScanMode::Mft` → **不弹 UAC**，直接本地 `engine.run(ScanMode::Filesystem, ...)`。
     - `mode == ScanMode::Auto` → `helper_mgr.launch_for_manual_scan(&cancel)`：
       - `Ready(conn)` → 同 3 的 `try_helper_scan_sync` 处理；
       - `Declined`（UAC 取消或此前已 Declined）/ `Failed`（非取消启动失败/超时）→ 若 `cancel` 为 true 返回 `Cancelled`，否则本地 `engine.run(ScanMode::Filesystem, ...)`；
       - `CancelledByLocal` → `Err(ScanDriveError::Cancelled)`。

- [ ] **步骤 1：编写失败的 `scan_drive_impl` helper 分流集成测试**

在 `src-tauri/src/commands.rs` 文件末尾追加：

```rust
#[cfg(test)]
mod helper_dispatch_tests {
    use super::*;
    use crate::helper::{
        run_helper_loop_with_token, HelperConnection, HelperLaunchError, HelperLauncher,
        HelperManager, HelperLoopExit, HelperScanner, HelperSessionKind,
    };
    use crate::models::{AccessState, RootFileSummary, ScanDiagnostics, TreeNode};
    use crate::scanner::{ScanEngine, ScanOutcome};
    use std::collections::{HashMap, VecDeque};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Mutex, RwLock};
    use std::thread;
    use std::time::Duration;

    fn make_tree_store(scan_id: &str, source: ScanSource) -> Arc<TreeStore> {
        let mut nodes = HashMap::new();
        nodes.insert(
            r"c:\a".to_string(),
            TreeNode {
                path: r"C:\A".into(),
                display_name: "A".into(),
                size_bytes: 100,
                linked_target_size_bytes: None,
                file_count: 1,
                dir_count: 1,
                depth: 1,
                is_reparse: false,
                reparse_tag: None,
                is_junction: false,
                access_state: AccessState::Accessible,
                matched_preset: None,
                category: None,
                auto_migrate: false,
                scan_status: None,
                migration_id: None,
                child_count: 0,
                filtered_child_count: 0,
            },
        );
        let mut children = HashMap::new();
        children.insert(r"c:\".to_string(), vec![r"c:\a".to_string()]);
        let mut parent = HashMap::new();
        parent.insert(r"c:\a".to_string(), r"c:\".to_string());
        Arc::new(TreeStore::from_parts(
            scan_id.into(),
            source,
            RootFileSummary {
                direct_file_size_bytes: 10,
                direct_file_count: 1,
                system_metadata_size_bytes: None,
                total_known_size_bytes: 110,
                incomplete: source != ScanSource::Mft,
            },
            nodes,
            children,
            parent,
            vec![r"c:\a".to_string()],
            1,
            vec![],
        ))
    }

    fn diag() -> ScanDiagnostics {
        ScanDiagnostics {
            scanned_records: 10,
            scanned_dirs: 1,
            scanned_files: 1,
            skipped_records: 0,
            orphan_entries: 0,
            hard_link_entries: 0,
            unresolved_extensions: 0,
        }
    }

    struct ScriptedEngine {
        calls: Mutex<Vec<ScanMode>>,
        results: Mutex<VecDeque<Result<ScanOutcome, ScanDriveError>>>,
        on_run: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    }

    impl ScriptedEngine {
        fn new(results: Vec<Result<ScanOutcome, ScanDriveError>>) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                results: Mutex::new(results.into()),
                on_run: Mutex::new(None),
            })
        }

        fn modes(&self) -> Vec<ScanMode> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ScanEngine for ScriptedEngine {
        fn run(
            &self,
            mode: ScanMode,
            _root_drive: char,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            _cancel: Arc<AtomicBool>,
            _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<ScanOutcome, ScanDriveError> {
            self.calls.lock().unwrap().push(mode);
            if let Some(hook) = self.on_run.lock().unwrap().clone() {
                hook();
            }
            self.results
                .lock()
                .unwrap()
                .pop_front()
                .expect("ScriptedEngine 结果队列耗尽")
        }
    }

    enum LaunchReply {
        Ready(Arc<HelperConnection>),
        Cancelled,
        Failed(String),
    }

    struct StubLauncher {
        calls: std::sync::atomic::AtomicUsize,
        replies: Mutex<VecDeque<LaunchReply>>,
        on_launch: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    }

    impl StubLauncher {
        fn new(replies: Vec<LaunchReply>) -> Arc<Self> {
            Arc::new(Self {
                calls: std::sync::atomic::AtomicUsize::new(0),
                replies: Mutex::new(replies.into()),
                on_launch: Mutex::new(None),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl HelperLauncher for StubLauncher {
        fn launch(&self) -> Result<Arc<HelperConnection>, HelperLaunchError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if let Some(hook) = self.on_launch.lock().unwrap().clone() {
                hook();
            }
            match self.replies.lock().unwrap().pop_front().expect("StubLauncher 回复耗尽") {
                LaunchReply::Ready(c) => Ok(c),
                LaunchReply::Cancelled => Err(HelperLaunchError::Cancelled),
                LaunchReply::Failed(m) => Err(HelperLaunchError::Failed(m)),
            }
        }
    }

    /// 起一个真实 TCP helper（跑生产 run_helper_loop_with_token），scanner 行为可注入。
    fn spawn_fake_helper(
        scanner: Arc<dyn HelperScanner>,
        idle_timeout: Duration,
    ) -> (Arc<HelperConnection>, thread::JoinHandle<HelperLoopExit>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_with_token(
                s,
                "disp-tok".to_string(),
                scanner,
                0,
                idle_timeout,
                Duration::from_secs(3),
            )
        });
        let (mut host, _) = listener.accept().unwrap();
        drop(listener);
        crate::helper::complete_host_handshake(&mut host, "disp-tok", Duration::from_secs(3)).unwrap();
        let conn = crate::helper::HelperConnection::from_authenticated_stream(host, None);
        (conn, srv)
    }

    struct FixedMftScanner {
        fail_with_other: bool,
        fast_fail: bool,
        ignore_cancel: bool,
    }

    impl HelperScanner for FixedMftScanner {
        fn run_mft(
            &self,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            cancel: Arc<AtomicBool>,
            on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
            on_progress(ScanProgressEvent {
                scanned_records: 3,
                scanned_dirs: 0,
                scanned_files: 0,
                estimated_record_slots: 10,
                current_phase: crate::models::CurrentPhase::ReadingMft,
            });
            if self.ignore_cancel {
                thread::sleep(Duration::from_secs(30));
            } else if cancel.load(Ordering::Relaxed) {
                return Err(ScanDriveError::Cancelled);
            }
            if self.fast_fail {
                return Err(ScanDriveError::FastScanFailure(
                    FastScanFailure::UnsupportedFilesystem { actual: "ReFS".into() },
                ));
            }
            if self.fail_with_other {
                return Err(ScanDriveError::NeedsElevation); // 映射为 Other("需要提权")
            }
            Ok(((*make_tree_store("helper-tree", ScanSource::Mft)).clone(), diag()))
        }
    }

    fn state_with(
        engine: Arc<dyn ScanEngine>,
        helper_manager: Arc<HelperManager>,
    ) -> AppState {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path()).unwrap();
        let journal = crate::journal::Journal::new(dir.path().join("journal.jsonl")).unwrap();
        let history = crate::history::History::new(dir.path().join("history.jsonl")).unwrap();
        AppState {
            store,
            journal,
            history,
            cancel_token: Arc::new(Mutex::new(None)),
            scan_cancel_token: Arc::new(Mutex::new(None)),
            current_scan: Arc::new(RwLock::new(None)),
            scan_engine: engine,
            startup_scan_intent: Arc::new(Mutex::new(Some(false))),
            helper_manager,
        }
    }

    fn noop_progress() -> Arc<dyn Fn(ScanProgressEvent) + Send + Sync> {
        Arc::new(|_| {})
    }

    fn ok_local(scan_id: &str) -> Result<ScanOutcome, ScanDriveError> {
        Ok(ScanOutcome {
            store: make_tree_store(scan_id, ScanSource::Filesystem),
            diagnostics: diag(),
        })
    }

    #[test]
    fn elevated_host_runs_local_mft_without_launching_helper() {
        let engine = ScriptedEngine::new(vec![Ok(ScanOutcome {
            store: make_tree_store("local-mft", ScanSource::Mft),
            diagnostics: diag(),
        })]);
        let launcher = StubLauncher::new(vec![]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| true)));
        let state = state_with(engine.clone(), mgr);

        let res = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        assert!(matches!(res, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Mft && snapshot.scan_id == "local-mft"));
        assert_eq!(launcher.calls(), 0);
        assert_eq!(engine.modes(), vec![ScanMode::Auto]);
    }

    #[test]
    fn first_auto_launches_once_and_reuses_helper_with_expandable_tree() {
        let (conn, srv) = spawn_fake_helper(
            Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: false, ignore_cancel: false }),
            Duration::from_secs(30),
        );
        let engine = ScriptedEngine::new(vec![]); // 不应调用本地引擎
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let state = state_with(engine.clone(), mgr.clone());

        let r1 = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        let (sid, src) = match r1 {
            ScanDriveResult::Complete { snapshot } => (snapshot.scan_id, snapshot.source),
            _ => panic!("期望 Complete"),
        };
        assert_eq!(src, ScanSource::Mft);
        assert_eq!(sid, "helper-tree");

        // 验证 current_scan 能直接用于本地 expand_node / reveal_node
        let page = expand_node_impl(&state, &sid, r"c:\", 0, 50).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].path, r"C:\A");
        assert!(state.scan_cancel_token.lock().unwrap().is_none());

        // 第二次 Auto 复用同一 helper，launcher 只调用 1 次
        let r2 = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        assert!(matches!(r2, ScanDriveResult::Complete { .. }));
        assert_eq!(launcher.calls(), 1);
        assert!(engine.modes().is_empty(), "MFT helper 成功时不应跑本地引擎");

        mgr.invalidate_connection(&conn, false);
        let _ = srv.join().unwrap();
    }

    #[test]
    fn uac_declined_falls_back_to_filesystem_immediately_and_stops_prompting() {
        let engine = ScriptedEngine::new(vec![ok_local("fs-1"), ok_local("fs-2"), ok_local("fs-3")]);
        let launcher = StubLauncher::new(vec![LaunchReply::Cancelled]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let state = state_with(engine.clone(), mgr.clone());

        // 第一次 Auto：UAC 取消 -> 同一次调用直接本地 Filesystem 完成
        let r1 = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        assert!(matches!(r1, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Filesystem));
        assert_eq!(mgr.state_kind(), HelperSessionKind::Declined);

        // 第二次 Auto、以及 Mft：都不再调用 launcher，直接本地 Filesystem
        let _ = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        let _ = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Mft, &state, noop_progress())).unwrap();
        assert_eq!(launcher.calls(), 1);
        assert_eq!(engine.modes(), vec![ScanMode::Filesystem, ScanMode::Filesystem, ScanMode::Filesystem]);
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
    }

    #[test]
    fn mft_mode_without_live_helper_never_prompts_uac() {
        let engine = ScriptedEngine::new(vec![ok_local("fs-auto")]);
        let launcher = StubLauncher::new(vec![]); // 一旦被调用立即 panic（回复耗尽）
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let state = state_with(engine.clone(), mgr);

        let r = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Mft, &state, noop_progress())).unwrap();
        assert!(matches!(r, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Filesystem));
        assert_eq!(launcher.calls(), 0);
    }

    #[test]
    fn failed_launch_and_other_error_fallback_to_filesystem_and_cooldown_retries_on_auto() {
        // 场景 A：非取消启动失败 -> FailedCooldown + 本地 Filesystem，下次 Auto 再试 launcher。
        let engine_a = ScriptedEngine::new(vec![ok_local("fs-fail"), ok_local("fs-after")]);
        let launcher_a = StubLauncher::new(vec![LaunchReply::Failed("timeout".into()), LaunchReply::Cancelled]);
        let mgr_a = Arc::new(HelperManager::with_launcher(launcher_a.clone(), Arc::new(|| false)));
        let state_a = state_with(engine_a, mgr_a.clone());

        let r1 = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state_a, noop_progress())).unwrap();
        assert!(matches!(r1, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Filesystem));
        assert_eq!(mgr_a.state_kind(), HelperSessionKind::FailedCooldown);

        let _ = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state_a, noop_progress())).unwrap();
        assert_eq!(launcher_a.calls(), 2, "FailedCooldown 后手动 Auto 应重试一次 launcher");
        assert_eq!(mgr_a.state_kind(), HelperSessionKind::Declined);

        // 场景 B：helper 扫描中途返回 Other -> 本次本地 Filesystem 兜底 + FailedCooldown。
        let (conn_b, srv_b) = spawn_fake_helper(
            Arc::new(FixedMftScanner { fail_with_other: true, fast_fail: false, ignore_cancel: false }),
            Duration::from_secs(30),
        );
        let engine_b = ScriptedEngine::new(vec![ok_local("fs-other")]);
        let launcher_b = StubLauncher::new(vec![LaunchReply::Ready(conn_b.clone())]);
        let mgr_b = Arc::new(HelperManager::with_launcher(launcher_b.clone(), Arc::new(|| false)));
        let state_b = state_with(engine_b, mgr_b.clone());

        let rb = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state_b, noop_progress())).unwrap();
        assert!(matches!(rb, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Filesystem));
        assert_eq!(mgr_b.state_kind(), HelperSessionKind::FailedCooldown);
        assert!(conn_b.is_closed(), "Failed 分支应清理掉当前 helper 连接");
        let _ = srv_b.join().unwrap();
    }

    #[test]
    fn helper_mid_scan_disconnect_falls_back_to_filesystem() {
        struct CrashScanner;
        impl HelperScanner for CrashScanner {
            fn run_mft(&self, _: Config, _: Vec<Migration>, _: Vec<String>, _: Arc<AtomicBool>, _: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
                // 模拟 helper 崩溃：直接退出进程不能测（会杀死测试进程），改为睡眠 3 秒后被 cancel 或不返回；
                // 这里用“直接让对端 socket 关闭”的测试见下（通过提前关闭 host 端连接模拟断线）。
                thread::sleep(Duration::from_millis(200));
                Err(ScanDriveError::NeedsElevation)
            }
        }
        let _ = CrashScanner;
        // 真正的“连接断开”测试：启动后立刻 disconnect 客户端连接，使 helper 扫描过程中 TCP 断开。
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_with_token(
                s,
                "disp-tok".into(),
                Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: false, ignore_cancel: false }),
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
            )
        });
        let (mut host, _) = listener.accept().unwrap();
        drop(listener);
        crate::helper::complete_host_handshake(&mut host, "disp-tok", Duration::from_secs(3)).unwrap();
        // 用 read_timeout=50ms 的半帧破坏流或直接 shutdown socket：直接关闭读端让 reader 线程报错
        let conn = crate::helper::HelperConnection::from_authenticated_stream(host, None);
        conn.disconnect(); // 客户端立即关闭，模拟 helper 进程瞬间消失/连接已死
        assert!(conn.is_closed());

        let engine = ScriptedEngine::new(vec![ok_local("fs-dead")]);
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        let state = state_with(engine, mgr.clone());

        let res = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        assert!(matches!(res, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Filesystem));
        let _ = srv.join().unwrap();
    }

    #[test]
    fn helper_fast_scan_unavailable_is_passed_to_frontend() {
        let (conn, srv) = spawn_fake_helper(
            Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: true, ignore_cancel: false }),
            Duration::from_secs(30),
        );
        let engine = ScriptedEngine::new(vec![]);
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        let state = state_with(engine.clone(), mgr.clone());

        let res = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        assert!(matches!(res, ScanDriveResult::FastScanUnavailable { reason: FastScanFailure::UnsupportedFilesystem { .. } }));
        assert!(engine.modes().is_empty(), "FastScanUnavailable 由前端确认后再发 filesystem，后端不自动跑");
        assert!(state.scan_cancel_token.lock().unwrap().is_none());

        mgr.invalidate_connection(&conn, false);
        let _ = srv.join().unwrap();
    }

    #[test]
    fn cancel_scan_during_helper_scan_returns_cancelled_and_keeps_healthy_helper() {
        struct CancellableSlowScanner;
        impl HelperScanner for CancellableSlowScanner {
            fn run_mft(&self, _: Config, _: Vec<Migration>, _: Vec<String>, cancel: Arc<AtomicBool>, _: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
                let start = std::time::Instant::now();
                while !cancel.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(5) {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(ScanDriveError::Cancelled)
            }
        }
        let (conn, srv) = spawn_fake_helper(Arc::new(CancellableSlowScanner), Duration::from_secs(30));
        let engine = ScriptedEngine::new(vec![]);
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        let state = state_with(engine, mgr.clone());
        let state_ref = &state as *const AppState as usize;

        let handle = thread::spawn(move || {
            let s = unsafe { &*(state_ref as *const AppState) };
            tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, s, noop_progress()))
        });
        thread::sleep(Duration::from_millis(150));
        // 走与 cancel_scan 完全相同的槽位 token 置位逻辑
        assert!(state.scan_cancel_token.lock().unwrap().as_ref().is_some());
        if let Some(tok) = state.scan_cancel_token.lock().unwrap().as_ref() {
            tok.store(true, Ordering::Relaxed);
        }

        let res = handle.join().unwrap();
        assert!(matches!(res, Err(AppError::Cancelled)), "实际: {res:?}");
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
        assert!(!conn.is_closed(), "正常响应 Cancel 的 helper 应保持连接可复用");
        assert_eq!(mgr.state_kind(), HelperSessionKind::Ready);

        mgr.invalidate_connection(&conn, false);
        let _ = srv.join().unwrap();
    }

    #[test]
    fn cancel_before_uac_and_cancel_during_uac_return_cancelled() {
        // 场景 1：拉起前已取消（本地引擎在首次调用时置 cancel 的场景不适用，这里测 launch hook 里置 cancel）
        let engine = ScriptedEngine::new(vec![]);
        let launcher = StubLauncher::new(vec![LaunchReply::Cancelled, LaunchReply::Cancelled]);
        let l1 = launcher.clone();
        let hook_flag = Arc::new(AtomicBool::new(true));
        *launcher.on_launch.lock().unwrap() = Some(Arc::new(move || {
            // 第一次 hook 把 cancel 提前置 true 不好从外部拿 token，改通过 Token 自捕获：
        }));
        let _ = hook_flag;
        let _ = l1;

        // 直接测“UAC 等待期间 cancel 被置 true”：在 launcher hook 里拿到 scan_cancel_token 槽位里的 token 并置 true！
        let slot: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
        let slot_for_hook = slot.clone();
        let launcher2 = StubLauncher::new(vec![LaunchReply::Ready(spawn_dummy_unused()), LaunchReply::Cancelled]);
        *launcher2.on_launch.lock().unwrap() = Some(Arc::new(move || {
            if let Some(tok) = slot_for_hook.lock().unwrap().as_ref() {
                tok.store(true, Ordering::Relaxed);
            }
        }));
        // 由于 on_launch 只跑一次也够用：构造 state 并把 state.scan_cancel_token 换成同一个 Arc
        let mut st = state_with(ScriptedEngine::new(vec![]), Arc::new(HelperManager::with_launcher(launcher2, Arc::new(|| false))));
        st.scan_cancel_token = slot.clone();
        let res = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &st, noop_progress()));
        assert!(matches!(res, Err(AppError::Cancelled)), "UAC 期间取消应返回 Cancelled，实际: {res:?}");
        assert!(st.scan_cancel_token.lock().unwrap().is_none());
        let _ = st.helper_manager;
    }

    fn spawn_dummy_unused() -> Arc<HelperConnection> {
        unreachable!("若 launcher hook 已把 cancel 置 true，login 前已置 cancel 或 launch 后检查发现 cancel 会调 conn.shutdown——这里需要真实 conn")
    }
}
```

**停一下——上面最后这个测试里 `spawn_dummy_unused()` 写了 `unreachable!()` 是不能工作的**：因为 `StubLauncher` 的 `LaunchReply::Ready` 在调用 `on_launch` hook **之后**才 pop 回复，hook 里把 cancel 置 true 后，`launch_for_manual_scan` 走 `Ok(conn)` 分支检查到 `cancel == true` 就会调 `conn.shutdown()` 并返回 `CancelledByLocal`——**它确实需要一个真实的 `conn`**（真实调了 `conn.shutdown()`，如果是不存在的占位就会 panic）！

所以把最后一个测试（`cancel_before_uac_and_cancel_during_uac_return_cancelled`）替换成下面这个**完全真实可用**的版本，并删掉 `spawn_dummy_unused` 和上面 `CrashScanner` 死代码测试块里没用的 `CrashScanner` 结构体定义（`helper_mid_scan_disconnect_falls_back_to_filesystem` 只保留 `listener` 开始的干净逻辑）：

替换后的 `cancel_before_uac_and_cancel_during_uac_return_cancelled` 干净版：

```rust
    #[test]
    fn cancel_during_uac_window_returns_cancelled_and_shuts_down_launched_helper() {
        // 用真实已握手 conn 作为 launcher 返回值
        let (conn, srv) = spawn_fake_helper(
            Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: false, ignore_cancel: false }),
            Duration::from_secs(30),
        );
        let slot: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
        let slot_for_hook = slot.clone();
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        *launcher.on_launch.lock().unwrap() = Some(Arc::new(move || {
            // 模拟用户在 UAC 弹窗期间点击“停止扫描”
            if let Some(tok) = slot_for_hook.lock().unwrap().as_ref() {
                tok.store(true, Ordering::Relaxed);
            }
        }));
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        let mut state = state_with(ScriptedEngine::new(vec![]), mgr);
        state.scan_cancel_token = slot;

        let res = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress()));
        assert!(matches!(res, Err(AppError::Cancelled)), "UAC 期间取消应返回 Cancelled，实际: {res:?}");
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
        assert!(conn.is_closed(), "UAC 期间已取消时，刚拉起的 helper 必须被立即 shutdown");
        assert!(srv.join().is_ok(), "helper 收到 Shutdown 后应及时退出");
    }

    #[test]
    fn uac_declined_during_cancel_window_returns_cancelled_not_filesystem() {
        // 用户在 UAC 点了否，但此前本地已点取消：优先返回 AppError::Cancelled，不降级扫描。
        let slot: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
        let slot_for_hook = slot.clone();
        let launcher = StubLauncher::new(vec![LaunchReply::Cancelled]);
        *launcher.on_launch.lock().unwrap() = Some(Arc::new(move || {
            if let Some(tok) = slot_for_hook.lock().unwrap().as_ref() {
                tok.store(true, Ordering::Relaxed);
            }
        }));
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        let mut state = state_with(ScriptedEngine::new(vec![]), mgr);
        state.scan_cancel_token = slot;

        let res = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress()));
        assert!(matches!(res, Err(AppError::Cancelled)), "实际: {res:?}");
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
    }
```

同时确认 `cancel_scan_during_helper_scan_returns_cancelled_and_keeps_healthy_helper` 里的 `*const AppState as usize` 跨线程指针写法：虽然逻辑上 `AppState` 内全是 `Arc`/`Store`（`Store` 是 `PathBuf` 包装，`Journal`/`History` 也是路径包装，`is Send + Sync`），**编译器要求跨线程引用 `AppState` 必须是 `Send + Sync`**，用裸指针转 `usize` 绕过编译器检查属于 unsafe 且没必要！改成直接用 `Arc<AppState>` 包一层（`scan_drive_impl` 参数是 `&AppState`，`Arc<AppState>` 在子线程中 `&state_arc` 自动 deref 成 `&AppState` 完全安全！）：

把该测试改为：

```rust
    #[test]
    fn cancel_scan_during_helper_scan_returns_cancelled_and_keeps_healthy_helper() {
        struct CancellableSlowScanner;
        impl HelperScanner for CancellableSlowScanner {
            fn run_mft(&self, _: Config, _: Vec<Migration>, _: Vec<String>, cancel: Arc<AtomicBool>, _: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
                let start = std::time::Instant::now();
                while !cancel.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(5) {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(ScanDriveError::Cancelled)
            }
        }
        let (conn, srv) = spawn_fake_helper(Arc::new(CancellableSlowScanner), Duration::from_secs(30));
        let engine = ScriptedEngine::new(vec![]);
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        let state = Arc::new(state_with(engine, mgr.clone()));
        let state2 = state.clone();

        let handle = thread::spawn(move || {
            tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state2, noop_progress()))
        });
        for _ in 0..50 {
            if state.scan_cancel_token.lock().unwrap().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        // 与 cancel_scan 完全相同的置位操作
        assert!(state.scan_cancel_token.lock().unwrap().as_ref().is_some());
        if let Some(tok) = state.scan_cancel_token.lock().unwrap().as_ref() {
            tok.store(true, Ordering::Relaxed);
        }

        let res = handle.join().unwrap();
        assert!(matches!(res, Err(AppError::Cancelled)), "实际: {res:?}");
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
        assert!(!conn.is_closed(), "正常响应 Cancel 的 helper 应保持连接可复用");
        assert_eq!(mgr.state_kind(), HelperSessionKind::Ready);

        mgr.invalidate_connection(&conn, false);
        let _ = srv.join().unwrap();
    }
```

并且把 `helper_mid_scan_disconnect_falls_back_to_filesystem` 开头那段无用的 `struct CrashScanner ... let _ = CrashScanner;` 删掉，直接从 `let listener = TcpListener::bind("127.0.0.1:0").unwrap();` 开始。

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper_dispatch_tests`
预期：编译失败（因为 `use crate::helper::{... HelperSessionKind}` 在还没接入分流时仍存在但测试行为失败）——更精确地说，上面的 import 都已存在，编译会通过，但 helper 分流相关断言会失败（例如 `first_auto_launches_once...` 会报 `ScriptedEngine 结果队列耗尽` 或断言 panic，因为旧代码仍直接跑本地引擎）。这正是 TDD 期待的 FAIL！

- [ ] **步骤 3：实现 `run_scan_dispatch`、`try_helper_scan_sync` 并接入 `scan_drive_impl`**

在 `src-tauri/src/commands.rs` 中，把 `scan_drive_impl` 里 `let engine = ...` 到 `task_result` 定义的那段（第 213-230 行）改为：

```rust
    let engine = state.scan_engine.clone();
    let helper_mgr = state.helper_manager.clone();
    let task_cancel = cancel.clone();

    let task_result = tauri::async_runtime::spawn_blocking(move || {
        run_scan_dispatch(
            mode,
            engine,
            helper_mgr,
            cfg,
            migrations,
            excluded_paths,
            task_cancel,
            emit_progress,
        )
    })
    .await
    .map_err(|e| {
        log::error!("扫描 spawn_blocking 失败: {e}");
        AppError::Store(format!("扫描任务失败: {e}"))
    });
```

然后在 `scan_drive_impl` 之后、`cancel_scan` 之前插入 `run_scan_dispatch` 与 `try_helper_scan_sync`：

```rust
enum HelperScanAttempt {
    Complete(Box<scanner::ScanOutcome>),
    Cancelled,
    FastScanUnavailable(FastScanFailure),
    Failed,
}

#[allow(clippy::too_many_arguments)]
fn try_helper_scan_sync(
    mgr: &crate::helper::HelperManager,
    conn: &Arc<crate::helper::HelperConnection>,
    cfg: Config,
    migrations: Vec<Migration>,
    excluded_paths: Vec<String>,
    cancel: Arc<AtomicBool>,
    emit_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
) -> HelperScanAttempt {
    use crate::helper::{HelperCallError, HelperScanOutcome, ScanFailurePayload};

    let res = conn.run_scan(cfg, migrations, excluded_paths, cancel.clone(), emit_progress);
    match res {
        Ok(HelperScanOutcome::Complete { store, diagnostics }) => {
            if cancel.load(Ordering::Relaxed) {
                return HelperScanAttempt::Cancelled;
            }
            HelperScanAttempt::Complete(Box::new(scanner::ScanOutcome {
                store: Arc::new(store),
                diagnostics,
            }))
        }
        Ok(HelperScanOutcome::Failed { error }) => {
            if cancel.load(Ordering::Relaxed) {
                return HelperScanAttempt::Cancelled;
            }
            match error {
                ScanFailurePayload::Cancelled => HelperScanAttempt::Cancelled,
                ScanFailurePayload::FastScanUnavailable { reason } => {
                    HelperScanAttempt::FastScanUnavailable(reason)
                }
                ScanFailurePayload::Other(msg) => {
                    log::warn!("[dayu] helper 扫描失败，本次降级文件系统扫描: {msg}");
                    mgr.invalidate_connection(conn, true);
                    HelperScanAttempt::Failed
                }
            }
        }
        Err(HelperCallError::CancelledByUser) => HelperScanAttempt::Cancelled,
        Err(HelperCallError::Disconnected | HelperCallError::WriteFailed(_)) => {
            if cancel.load(Ordering::Relaxed) {
                mgr.invalidate_connection(conn, false);
                return HelperScanAttempt::Cancelled;
            }
            log::warn!("[dayu] helper 扫描中途连接断开，本次降级文件系统扫描");
            mgr.invalidate_connection(conn, true);
            HelperScanAttempt::Failed
        }
    }
}

/// 扫描分流（运行在 spawn_blocking 线程内，不持有任何 std Mutex 跨 await）：
/// 1. Filesystem 或主进程已提权 -> 本地 engine.run；
/// 2. 已有存活 Ready helper -> 下发 helper 扫描（失败本地 Filesystem 兜底）；
/// 3. mode == Mft（后台自动重扫）无存活 helper -> 不弹 UAC，本地 Filesystem；
/// 4. mode == Auto（用户手动点击）无存活 helper -> 拉 helper（可能弹 1 次 UAC），取消/失败均本地降级。
#[allow(clippy::too_many_arguments)]
fn run_scan_dispatch(
    mode: ScanMode,
    engine: Arc<dyn scanner::ScanEngine>,
    helper_mgr: Arc<crate::helper::HelperManager>,
    cfg: Config,
    migrations: Vec<Migration>,
    excluded_paths: Vec<String>,
    cancel: Arc<AtomicBool>,
    emit_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
) -> Result<scanner::ScanOutcome, ScanDriveError> {
    use crate::helper::ManualLaunchOutcome;

    if mode == ScanMode::Filesystem || helper_mgr.is_elevated() {
        return engine.run(mode, 'C', cfg, migrations, excluded_paths, cancel, emit_progress);
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(ScanDriveError::Cancelled);
    }

    if let Some(conn) = helper_mgr.get_ready_connection() {
        return match try_helper_scan_sync(
            &helper_mgr,
            &conn,
            cfg.clone(),
            migrations.clone(),
            excluded_paths.clone(),
            cancel.clone(),
            emit_progress.clone(),
        ) {
            HelperScanAttempt::Complete(outcome) => Ok(*outcome),
            HelperScanAttempt::Cancelled => Err(ScanDriveError::Cancelled),
            HelperScanAttempt::FastScanUnavailable(reason) => {
                Err(ScanDriveError::FastScanFailure(reason))
            }
            HelperScanAttempt::Failed => {
                if cancel.load(Ordering::Relaxed) {
                    Err(ScanDriveError::Cancelled)
                } else {
                    engine.run(
                        ScanMode::Filesystem,
                        'C',
                        cfg,
                        migrations,
                        excluded_paths,
                        cancel,
                        emit_progress,
                    )
                }
            }
        };
    }

    if mode == ScanMode::Mft {
        log::info!("扫描: 无存活 helper 的后台 MFT 请求，静默使用本地文件系统扫描");
        return engine.run(
            ScanMode::Filesystem,
            'C',
            cfg,
            migrations,
            excluded_paths,
            cancel,
            emit_progress,
        );
    }

    match helper_mgr.launch_for_manual_scan(&cancel) {
        ManualLaunchOutcome::Ready(conn) => {
            match try_helper_scan_sync(
                &helper_mgr,
                &conn,
                cfg.clone(),
                migrations.clone(),
                excluded_paths.clone(),
                cancel.clone(),
                emit_progress.clone(),
            ) {
                HelperScanAttempt::Complete(outcome) => Ok(*outcome),
                HelperScanAttempt::Cancelled => Err(ScanDriveError::Cancelled),
                HelperScanAttempt::FastScanUnavailable(reason) => {
                    Err(ScanDriveError::FastScanFailure(reason))
                }
                HelperScanAttempt::Failed => {
                    if cancel.load(Ordering::Relaxed) {
                        Err(ScanDriveError::Cancelled)
                    } else {
                        engine.run(
                            ScanMode::Filesystem,
                            'C',
                            cfg,
                            migrations,
                            excluded_paths,
                            cancel,
                            emit_progress,
                        )
                    }
                }
            }
        }
        ManualLaunchOutcome::Declined | ManualLaunchOutcome::Failed => {
            if cancel.load(Ordering::Relaxed) {
                Err(ScanDriveError::Cancelled)
            } else {
                engine.run(
                    ScanMode::Filesystem,
                    'C',
                    cfg,
                    migrations,
                    excluded_paths,
                    cancel,
                    emit_progress,
                )
            }
        }
        ManualLaunchOutcome::CancelledByLocal => Err(ScanDriveError::Cancelled),
    }
}
```

检查一个边界：`manager_dead_ready_connection_is_cleaned_and_relaunched` 等测试里如果 `state.current_scan` 旧快照存在，helper 失败转 `Failed` 后本地跑 `Filesystem` 成功会更新 `current_scan` 为新 store；而 `FastScanUnavailable` 和 `Cancelled` 走原有 `map` 分支，不会覆盖 `current_scan`（符合原测试 `fast_scan_failure_preserves_old_snapshot` / `cancelled_preserves_old_snapshot` 语义）。

- [ ] **步骤 4：运行全部后端测试确认通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml`
预期：所有 lib 单测（含既有 `commands::tests`、全部 `helper::` 测试、`helper_dispatch_tests` 12 个测试）与集成测试（`scan_contract_dump`、`smoke` 等）全部 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/commands.rs
git commit -m "feat(scan): scan_drive 分流至隐藏提权 helper 并在取消/拒绝/失败时无缝降级"
git push origin dev
```

---

### 任务 8：前端 `scan.ts` 移除重启窗口逻辑并更新 Vitest 测试

**文件：**
- 修改：`src/stores/scan.ts:1-17`、`src/stores/scan.ts:235-253`
- 修改：`src/stores/scan.test.ts:142-174`

- [ ] **步骤 1：先写失败的前端测试**

在 `src/stores/scan.test.ts` 中，把第 142-174 行原来的这 3 个测试：

- `'接受提权后调用 restartElevated，成功时不继续 filesystem'`
- `'拒绝提权直接进入 filesystem'`
- `'UAC 取消或启动失败时仍提供 filesystem 选择'`

整段替换为以下 2 个测试：

```typescript
  it('收到 needs_elevation 时不弹窗不重启，静默降级 filesystem 完成扫描', async () => {
    mocks.scanDrive.mockReset()
      .mockResolvedValueOnce({ kind: 'needs_elevation' })
      .mockResolvedValueOnce(complete('fs', 'filesystem'))
    const store = useScanStore()

    await store.scan('auto')

    expect(mocks.scanDrive).toHaveBeenCalledTimes(2)
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(1, 'auto')
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(mocks.restartElevated).not.toHaveBeenCalled()
    expect(globalThis.confirm).not.toHaveBeenCalled()
    expect(store.source).toBe('filesystem')
    expect(store.scanId).toBe('fs')
    expect(store.loading).toBe(false)
    expect(store.error).toBe(null)
  })

  it('连续返回 needs_elevation 时也只按 filesystem 降级而不进入重启循环', async () => {
    // 第二次 filesystem 再返回 needs_elevation（防御未来改动漏网）也不弹窗不重启，按 while 继续 filesystem
    mocks.scanDrive.mockReset()
      .mockResolvedValueOnce({ kind: 'needs_elevation' })
      .mockResolvedValueOnce({ kind: 'needs_elevation' })
      .mockResolvedValueOnce(complete('fs-retry', 'filesystem'))
    const store = useScanStore()

    await store.scan('auto')

    expect(mocks.restartElevated).not.toHaveBeenCalled()
    expect(globalThis.confirm).not.toHaveBeenCalled()
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(2, 'filesystem')
    expect(mocks.scanDrive).toHaveBeenNthCalledWith(3, 'filesystem')
    expect(store.source).toBe('filesystem')
    expect(store.scanId).toBe('fs-retry')
  })
```

- [ ] **步骤 2：运行测试确认失败**

运行：`pnpm test -- src/stores/scan.test.ts`（vitest 兼容 `pnpm test src/stores/scan.test.ts`，若 `--` 导致过滤失效就用 `pnpm exec vitest run src/stores/scan.test.ts`）。
预期：第一个新测试 FAIL（现有代码调用 `confirm` 和 `restartElevated`，导致 `restartElevated` 被调用 1 次、`scanDrive` 只调 1 次而断言期望 2 次）。

- [ ] **步骤 3：修改 `src/stores/scan.ts` 实现静默降级**

1. 删除第 4 行：

```typescript
import { getCurrentWindow } from '@tauri-apps/api/window'
```

（检查 `isTauri`：第 3 行 `import { isTauri } from '@tauri-apps/api/core'` 删除 `appWindow` 常量后是否还有别处使用？查看 `src/stores/scan.ts` 全文：`isTauri` 只在第 16 行 `const appWindow = isTauri() ? getCurrentWindow() : null` 用过，其它地方没有用。因此第 3 行 `import { isTauri } from '@tauri-apps/api/core'` **也一并删除**，否则 `noUnusedLocals: true` 会让 `pnpm build` 报 `isTauri` 未使用！）

2. 删除第 16 行：

```typescript
const appWindow = isTauri() ? getCurrentWindow() : null
```

3. 把 `scan()` 里的 `if (result.kind === 'needs_elevation') { ... }` 整段（第 235-253 行）替换为：

```typescript
        if (result.kind === 'needs_elevation') {
          // 防御性兜底：后端正常已通过隐藏 helper 或本地降级处理，不再重启/销毁窗口。
          mode = 'filesystem'
          continue
        }
```

`userConfirm` 保留给下方 `FastScanUnavailable` 使用，不删。`failureDescription` 不动。`scheduleAutoRescan` 保持 `void scan('mft')` 不动。`src/App.vue`、`src/ipc/invoke.ts`、`src/views/MigrateView.vue` 全部不动。

- [ ] **步骤 4：运行测试与构建验证通过**

PowerShell 依次运行：

1. `pnpm test`（全量 vitest，含 `src/stores/scan.test.ts`、`src/App.test.ts`、`src/views/ScanView.test.ts` 等）
   预期：全部 PASS。`ScanView.test.ts` 与 `App.test.ts` 里多余的 mock 字段保留不会报错（Vitest mock 对象允许多余属性）。
2. `pnpm build`（`vue-tsc --noEmit && vite build`）
   预期：`vue-tsc` 无 TS 错误，`vite build` 成功。
3. `cargo test --manifest-path src-tauri/Cargo.toml`
   预期：全部 PASS（含 `scan_contract_dump` 契约测试）。

- [ ] **步骤 5：Commit**

```powershell
git add src/stores/scan.ts src/stores/scan.test.ts
git commit -m "feat(scan): 前端不再因 MFT 提权重启销毁窗口，统一防御性本地降级"
git push origin dev
```

---

## 规格覆盖度自检

对照 `docs/superpowers/specs/2026-12-23-mft-helper-design.md` 逐节核对：

- 第 1 节目标：主窗口不关闭/不重建/不重载（任务 8 删除 `destroy` 与 `restartElevated`）；首次 1 次 UAC 后续复用（任务 6 `HelperManager` 复用 Ready 连接 + 任务 7 分流）；UAC 取消无缝降级 Filesystem 且本次运行不再弹 UAC（`Declined` 仅内存态，任务 6/7 测试覆盖 `Declined` 后 `Auto`/`Mft` 均不再调 launcher）；重启软件恢复首次询问（`AppState` 每次进程启动新建 `HelperManager::production()`，默认 `NotStarted`）；主进程退出 helper 必退不残留（任务 4 父进程句柄监控 `OpenProcess(SYNCHRONIZE)` + `WaitForSingleObject(INFINITE)` → `process::exit(0)`，叠加任务 3 的 TCP EOF 取消退出、45s 空闲超时退出，及任务 5 主进程 15s 空闲 Ping 保活防误超时）；迁移页 VSS “以管理员重启”保持不变（文件结构明确列出不动 `MigrateView.vue` / `restart_elevated` / `request_elevation` / `App.vue`）。
- 第 2.1 节：同 exe `--mft-helper` 入口不调 `lib::run()`、不初始化 Tauri/窗口/window-state/store/journal/history；dev 构建 `FreeConsole()`（`Win32_System_Console` feature 已加）；`helper.rs` 在 `lib.rs` `pub mod helper;`；`HelperScanner` trait 签名与规格一致（`cfg: Config, migrations: Vec<Migration>, excluded_paths: Vec<String>, cancel: Arc<AtomicBool>, on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>` -> `Result<(TreeStore, ScanDiagnostics), ScanDriveError>`）；`RealHelperScanner` 调 `RealScanEngine.run(ScanMode::Mft, 'C', ...)` 并 `Arc::try_unwrap(store).unwrap_or_else(|arc| (*arc).clone())`；helper 只读扫描不迁移、日志走 `log` 宏到 stdout，主进程日志走 `log` 宏进现有 dayu 日志插件（`tauri_plugin_log` 已全局注册）。
  - 注：关于规格“`run_helper_loop(stream, scanner, parent_pid)` 可注入 mock scanner 测试”——本计划提供了完全同签名的 `pub fn run_helper_loop(stream, scanner, parent_pid) -> HelperLoopExit`（内部转调带 token/超时参数的 `run_helper_loop_with_token`）。生产 `run_from_args` 与测试均使用带 token 的版本以确保 `Hello { token }` 携带真实 token。
- 第 2.2 节：`TreeStore` 加 `Serialize, Deserialize`（保留 `Clone`），其余关联类型已核实均已有 derive，不加多余 serde 属性；`current_scan` 发布 `Arc<TreeStore>`，`expand_node`/`reveal_node`/`list_recommended`/`apply_migration_patch` 全在主进程本地（任务 7 测试直接验证 `expand_node_impl` 对 helper 返回的树可用）。
- 第 3.1 节：`TcpListener::bind("127.0.0.1:0")`、UUID v4 token、`ShellExecuteExW`（`runas`、参数 `--mft-helper --port <port> --token <token> --parent-pid <pid>`、`SW_HIDE`、`SEE_MASK_NOCLOSEPROCESS`）、`ERROR_CANCELLED(1223)` 精确识别（含 `HRESULT` 转换修正）、`spawn_blocking` 内 15s 总超时 + 50ms 轮询子进程退出、握手校验 `Hello.token` 完全相等后回 `Welcome`、收到 `Ready` 视为可用、立即 `drop(listener)`、`hProcess` 存会话 Drop 时 `CloseHandle`（不依赖 `hProcess` 杀子进程）。全部落在任务 5 与任务 6。
- 第 3.2 节：u32 LE + JSON 帧、4+body 读满、`MAX_FRAME_BYTES = 64 MiB` 超限报错；枚举 tag `kind` snake_case、`HelperScanOutcome` tag `status` snake_case、`ScanFailurePayload` tag `kind` snake_case（修正 `FastScanUnavailable { reason }` 避免双 `kind`）；`request_id` 单调递增（`AtomicU64` 从 1 递增）；helper 一次只跑一个扫描 worker、主循环继续读 `Cancel`/`Ping`/`Shutdown`；收到新 `Scan` 旧任务未结束先取消并等待（2s 宽限后拒绝并发回 `Other` 双保险）；helper 200ms 读超时轮询、收到 `Ping` 立即回 `Pong`。
- 第 3.3 节：三层孤儿兜底全部实现（父进程监控 `OpenProcess` 失败容错；TCP EOF/错误置取消退出；45s 空闲超时仅在无在跑任务且 `last_host_msg_at` 超 45s 未刷新时触发；主进程 15s 心跳仅在无在途请求时发 `Ping`）。
- 第 4.1-4.4 节：`HelperManager` 状态四态与 `Mutex` 短临界区、不跨 `.await` 持锁（全部扫描阻塞逻辑在 `spawn_blocking` 内同步执行，零跨 `.await` 锁）；`scan_drive_impl` 分流顺序 1-4 全部对齐（含 `Declined` 下显式 `Mft` 也本地降级 `Filesystem`、UAC 期间 `cancel` 已 true 时直接 `Cancelled` 且把拉起的 helper `Shutdown`、`cancel_scan` 5s 未响应断开连接触发 helper 自杀、清理状态为 `NotStarted`）。**自检发现一处细节**：规格 4.2 写“若 5 秒内 helper 未返回 `Cancelled` 结果，断开 TCP 连接…清理会话状态为 `NotStarted`”，而 `try_helper_scan_sync` 中 `Err(HelperCallError::CancelledByUser)` 分支目前直接返回 `Cancelled` 没有调 `invalidate_connection`。修正方式：在任务 7 的 `Err(HelperCallError::CancelledByUser)` 分支加一行：
  ```rust
  Err(HelperCallError::CancelledByUser) => {
      if conn.is_closed() {
          mgr.invalidate_connection(conn, false);
      }
      HelperScanAttempt::Cancelled
  }
  ```
  这样只有“取消超时被断开连接（`conn.is_closed() == true`）”才清理会话状态为 `NotStarted`，正常响应取消的 helper（`is_closed() == false`）继续保持 `Ready` 可复用——既满足规格超时断连清理状态，又满足规格复用语义与测试断言。（实现者在执行任务 7 步骤 3 时请直接把这 6 行写进 `try_helper_scan_sync`，替代单行分支。）
  - `AppState.helper_manager` 字段、`temp_app_state` 补齐、`HelperLauncher` 可注入全部落实。

## 类型一致性自检

- `HelperCallError` 变体：`CancelledByUser`、`Disconnected`、`WriteFailed(String)`——在 `HelperConnection` 定义、测试断言、`try_helper_scan_sync` 匹配三处完全一致。
- `ManualLaunchOutcome` 变体：`Ready(Arc<HelperConnection>)`、`Declined`、`Failed`、`CancelledByLocal`——在 `HelperManager::launch_for_manual_scan` 与 `run_scan_dispatch` 一致。
- `HelperSessionKind` 变体：`NotStarted`、`Ready`、`Declined`、`FailedCooldown`——`state_kind()` 返回该类型，测试断言一致。
- `HelperLoopExit` 变体：`Shutdown`、`Eof`、`IoError`、`IdleTimeout`、`HandshakeFailed`——`run_helper_loop_with_token` 返回、各测试断言一致。
- `ScanFailurePayload::FastScanUnavailable { reason: FastScanFailure }`——构造（`From<ScanDriveError>`）与解构（`try_helper_scan_sync` 的 `ScanFailurePayload::FastScanUnavailable { reason }`）一致。
- 测试辅助 `test_support` 中的 `test_config`、`test_diagnostics`、`test_store`、`arc_store`、`outcome`、`RecordingEngine` 在 `loop_tests`/`connection_tests`/`manager_tests` 通过 `use crate::helper::test_support::*;` 导入，签名与定义处一致。

## 执行交接

计划已保存。可选执行方式：

1. 子代理驱动（推荐）——每个任务调度一个新的子代理，任务间进行审查，快速迭代
2. 内联执行——在当前会话中使用 executing-plans 执行任务，批量执行并设有检查点
