# 迁移 VSS 快照由隐藏 Helper 建、主进程原地迁移 实现计划

> **面向 AI 代理的工作者：** 必需子技能：使用 superpowers:subagent-driven-development（推荐）或 superpowers:executing-plans 逐任务实现此计划。步骤使用复选框（`- [ ]`）语法来跟踪进度。

**目标：** 非管理员运行时，迁移页勾选 VSS 点“确认迁移”不关闭/不重启/不重扫主窗口：由隐藏提权 helper 创建 VSS 快照，普通权限主进程从快照路径读源并原地完成迁移；UAC 取消时同一次迁移自动降级普通模式并提示；拆除旧“以管理员重启”整条链路。

**架构：** helper 协议新增 `CreateSnapshot`/`ReleaseSnapshot` 与 `SnapshotReady`/`SnapshotFailed`/`SnapshotReleased`，helper 端每条快照在专用线程 `vss-snapshot-{id}` 上创建并同线程 drop（保持 COM MTA 线程亲和），主循环 200ms 轮询不阻塞，10 分钟自动回收 + 断连/退出统一回收。主进程 `HelperConnection` 新增 `create_snapshot_remote`/`release_snapshot_remote`；新模块 `vss_lease.rs` 统一封装本地提权与远端 helper 两条快照路径及降级决策；`commands.rs` 的 `start_migrate`/`start_restore` 在 `spawn_blocking` 内用 `VssLease` 作用域包裹 `migrator::migrate_with_snapshot(..., snapshot_device: Option<&str>)`。前端监听 `dayu://vss-degraded` 关闭 VSS 勾选并显示提示。

**技术栈：** Rust 2021 + Tauri 2 + `windows` crate 0.62 + serde / serde_json + Vue 3 + Pinia + Vitest。

---

## 规格核对时发现并已修正的技术细节（实现者必读）

1. **`create_snapshot_remote` 必须同时返回 `session_id`。** 规格 4.5 只写了返回 `Result<String, HelperVssError>`，但 `HelperVssLease` 释放快照必须用 `session_id` 发 `ReleaseSnapshot`。本计划改为返回 `RemoteSnapshot { session_id: u64, device_path: String }`（`helper.rs` 新增该结构体）。规格测试中“成功返回路径”对应断言 `remote.device_path`。
2. **`VssLease::Local` 持有 `Box<dyn LocalSnapshot>` 而非直接 `SnapshotGuard`。** 规格测试策略 6.4 要求 `acquire_vss_lease` 单测注入 mock 本地快照、不碰真实 COM，而 `SnapshotGuard` 无法在无 COM 环境下构造。生产实现 `RealLocalSnapshot(SnapshotGuard)` 包装，仍由 `acquire_vss_lease` 在调用线程创建、在同一闭包线程 drop，COM 线程亲和性不变。
3. **`SnapshotResource` trait 不要求 `Send`。** `SnapshotGuard` 内含裸指针 `*mut c_void`（`!Send`），且快照资源只在专用线程 `vss-snapshot-{id}` 内创建并同线程 drop，绝不跨线程移动。若强加 `Send` 只能靠 `unsafe impl`，反而违背线程亲和约束。`VssSnapshotProvider: Send + Sync` 保持不变。
4. **`HelperConnection::handle_transport_dead` 同时清空 `pending_snapshots`。** 否则等待 `SnapshotReady`/`SnapshotReleased` 的 `recv_timeout` 不会立即感知连接死亡。`release_snapshot_remote` 在 `is_closed()` 时直接返回。
5. **`App.vue` 删除 `takeStartupScanIntent` 后不再引用 `ipc`。** `App.test.ts` 改为 mock `ipc.scanDrive` 并新增“挂载后不调用扫描 IPC”测试（规格 4.8 已要求）。
6. **`VssLease::device_path()` 对 Helper 返回创建时保存的 `device_path`**（存于 `HelperVssLease`，不每次经网络查询 helper）。
7. **错误文案约定：** helper 回 `SnapshotFailed { message }` 时 `acquire_vss_lease` 返回 `AppError::Vss(format!("创建卷影快照失败：{message}"))`；非取消的 launch `Failed` 返回规格原文 `AppError::Vss("管理员快照服务启动失败，请重试或取消勾选 VSS")`。UAC 取消（`ManualLaunchOutcome::Declined`）且本地未取消 → `Ok(None)` + `on_vss_degraded()`。

---

## 文件结构

- 修改：`src-tauri/src/models.rs` — 新增 `VssDegradedEvent` 及序列化测试。
- 修改：`src-tauri/src/safety.rs` — `precheck` 的 `vss_available` 改为 Windows 恒 `true`。
- 修改：`src-tauri/src/vss.rs` — `map_hresult` 的 `0x80070005` 文案去掉“以管理员身份重启”。
- 修改：`src-tauri/src/migrator.rs` — `migrate_with_snapshot`/`restore_with_snapshot` 改收 `snapshot_device: Option<&str>`。
- 修改：`src-tauri/src/helper.rs` — 协议新变体、卷根校验、`VssSnapshotProvider`/`SnapshotResource`/`RealVssProvider`、`run_helper_loop_inner` 与专用快照线程生命周期、`HelperConnection` 远端快照方法、`HelperVssError`/`RemoteSnapshot`、测试辅助 `MockVssProvider` 与全部单测。
- 创建：`src-tauri/src/vss_lease.rs` — `VssLease`/`HelperVssLease`/`LocalSnapshot`/`acquire_vss_lease` 及分流单测。
- 修改：`src-tauri/src/lib.rs` — 声明 `pub mod vss_lease;`；移除 `is_elevated_scan_start`、`startup_scan_intent`、两条旧命令注册与相关测试。
- 修改：`src-tauri/src/commands.rs` — `start_migrate`/`start_restore` 接入 `acquire_vss_lease`；删除 `ensure_vss_privilege`/`build_vss_snapshot`/`restart_elevated*`/`take_startup_scan_intent*` 及相关测试。
- 修改：`src-tauri/src/app_state.rs` — 删除 `startup_scan_intent` 字段。
- 修改：`src-tauri/src/win32.rs` — 删除 `ElevationOutcome`、`classify_shell_result`、`request_elevation` 及其测试。
- 修改：`src-tauri/tests/mft_helper_process.rs` — 真实 helper 二进制 VSS 创建/释放/强杀回收集成测试。
- 修改：`src/ipc/types.ts`、`src/ipc/events.ts`、`src/ipc/invoke.ts` — 新增 `VssDegradedEvent`/`onVssDegraded`；删除 `restartElevated`/`takeStartupScanIntent`。
- 修改：`src/stores/migrate.ts`、`src/stores/migrate.test.ts` — `vssNotice`/`lastDegradedInRun`、降级事件监听与测试。
- 修改：`src/views/MigrateView.vue` — 删除重启按钮；展示降级横幅与授权说明。
- 创建：`src/views/MigrateView.test.ts` — 视图挂载测试。
- 修改：`src/App.vue`、`src/App.test.ts`、`src/stores/scan.test.ts`、`src/views/ScanView.test.ts` — 清理旧重启链路与 mock。

**通用命令约定（Windows PowerShell）：**
- 工作目录为仓库根 `E:\开源项目\PC工具\dayu-disk-manager`，分支 `dev`。
- Rust 测试统一从仓库根执行：`cargo test --manifest-path src-tauri/Cargo.toml <过滤名>`。
- 前端单测定向执行：`pnpm exec vitest run <文件>`；全量 `pnpm test`；类型与构建 `pnpm build`。
- 提交规则：仅暂存当前任务涉及的文件（**禁止 `git add -A`**）；每个任务完成后立即 commit 并 `git push origin dev`；commit 信息末尾带 `Co-Authored-By: Claude Code <noreply@anthropic.com>`。

---

### 任务 1：降级事件模型、预检 VSS 可用性、VSS 错误文案

**文件：**
- 修改：`src-tauri/src/models.rs`（`ScanPatchedEvent` 定义之后，约 360 行）
- 修改：`src-tauri/src/safety.rs:236-250`
- 修改：`src-tauri/src/vss.rs:203-214`
- 测试：`src-tauri/src/models.rs` 的 `mod tests`、`src-tauri/src/safety.rs` 的 `mod tests`

- [ ] **步骤 1：编写失败的测试**

在 `src-tauri/src/models.rs` 的 `mod tests` 末尾（`fast_scan_failure_each_variant` 测试之后、模块闭合 `}` 之前）加入：

```rust
    #[test]
    fn vss_degraded_event_serializes_camel_case() {
        let v = serde_json::to_value(VssDegradedEvent {
            reason: "未获得快照管理员授权".into(),
        })
        .unwrap();
        assert_eq!(v, serde_json::json!({ "reason": "未获得快照管理员授权" }));
    }
```

在 `src-tauri/src/safety.rs` 的 `mod tests` 中 `passes_when_space_and_ntfs_ok` 之后加入：

```rust
    #[test]
    fn precheck_reports_vss_available_by_platform() {
        let probe = Mock {
            free: 10_000_000_000,
            ntfs: true,
            serial: "DDDD".into(),
            locked: None,
            running: vec![],
        };
        let report = precheck(
            Path::new("C:/Users/x/Data"),
            &cfg_repo("D:/Migrated"),
            &[],
            1_000_000_000,
            &probe,
        );
        #[cfg(windows)]
        assert!(report.vss_available, "Windows 上 VSS 始终可由 helper 创建");
        #[cfg(not(windows))]
        assert!(!report.vss_available);
    }
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_degraded_event_serializes_camel_case`

预期：编译失败，报错 `cannot find struct VssDegradedEvent`（以及 safety 新测试若被编译也会因断言失败）。

- [ ] **步骤 3：编写实现**

`src-tauri/src/models.rs` 在 `ScanPatchedEvent` 结构体定义之后加入：

```rust
// ===== VSS degraded event (后端 emit -> 前端) =====

/// UAC 被取消或本次运行已拒绝管理员授权时，主进程自动改用普通模式迁移。
/// 前端监听 `dayu://vss-degraded` 后关闭 VSS 勾选并展示提示横幅。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VssDegradedEvent {
    pub reason: String,
}
```

同时把 `PrecheckReport.vss_available` 的注释更新为（仅改注释）：

```rust
    /// 当前环境是否支持 VSS 卷影快照。Windows 上恒为 true（快照可由隐藏
    /// helper 创建）；非 Windows 预览为 false，前端禁用 VSS 选项。
    pub vss_available: bool,
```

`src-tauri/src/safety.rs` 中 `precheck` 末尾（约 236-242 行）替换为：

```rust
    let ok = blockers.is_empty();
    // VSS 快照可由隐藏提权 helper 创建（主进程无需管理员权限），Windows 上始终可用。
    #[cfg(windows)]
    let vss_available = true;
    #[cfg(not(windows))]
    let vss_available = false;
    PrecheckReport {
        ok,
        warnings,
        blockers,
        source_size_bytes: src_size,
        target_free_bytes: free,
        vss_available,
    }
```

`src-tauri/src/vss.rs` 的 `map_hresult` 中 `0x8007_0005` 分支替换为：

```rust
        if code == 0x8007_0005 {
            return AppError::Conflict(format!(
                "VSS 操作「{op}」被拒绝访问：需要管理员权限授权"
            ));
        }
```

（保留 `AppError::Conflict` 变体不变，只改文案，去掉“请以管理员身份重新启动本程序”。）

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_degraded_event_serializes_camel_case`

运行：`cargo test --manifest-path src-tauri/Cargo.toml precheck_reports_vss_available_by_platform`

运行：`cargo test --manifest-path src-tauri/Cargo.toml safety::`

预期：全部 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/models.rs src-tauri/src/safety.rs src-tauri/src/vss.rs
git commit -m "feat(vss): 预检恒报告 VSS 可用并新增降级事件模型" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 2：`migrator` 改为接收快照设备路径

**文件：**
- 修改：`src-tauri/src/migrator.rs:11`、`:181-199`、`:601-623`
- 修改：`src-tauri/src/commands.rs:654-665`、`:795-810`（临时适配调用点，任务 6 再整体替换）

- [ ] **步骤 1：修改 `migrator.rs`**

第 11 行 `use crate::vss::{shadow_path, SnapshotGuard};` 改为：

```rust
use crate::vss::shadow_path;
```

`migrate_with_snapshot` 的签名、文档与函数开头（原 181-199 行）替换为：

```rust
/// 带 VSS 快照的迁移。`snapshot_device` 非空时读源走卷影副本，且跳过增量同步。
///
/// 快照本身由调用方（`vss_lease::acquire_vss_lease` 返回的 `VssLease`）持有并保证
/// 在整个迁移期间存活；本函数只用设备路径构造 `SrcResolver`，不负责快照释放。
pub fn migrate_with_snapshot(
    ops: &dyn FileOps,
    store: &Store,
    journal: &Journal,
    history: &History,
    plan: &MigratePlan,
    on_progress: &dyn Fn(ProgressEvent),
    cancel: &AtomicBool,
    snapshot_device: Option<&str>,
) -> Result<(Migration, OperationOutcome), (AppError, OperationOutcome)> {
    // 读源解析器：VSS 模式下读源走快照设备路径；非 VSS 走原始路径。
    let resolver = SrcResolver::new(&plan.src, snapshot_device);
    let now = || chrono::Utc::now().to_rfc3339();
```

`restore_with_snapshot` 的签名、文档与函数开头（原 601-623 行）替换为：

```rust
/// 带 VSS 快照的还原。`snapshot_device` 非空时读 target 走卷影副本。
pub fn restore_with_snapshot(
    ops: &dyn FileOps,
    store: &Store,
    journal: &Journal,
    history: &History,
    mig: &Migration,
    on_progress: &dyn Fn(ProgressEvent),
    cancel: &AtomicBool,
    snapshot_device: Option<&str>,
) -> Result<OperationOutcome, (AppError, OperationOutcome)> {
    use crate::error::AppError;
    let now = || chrono::Utc::now().to_rfc3339();
    let task_id = format!("restore-{}", mig.id);
    let emit = |s: &str, p: u8, m: &str| {
        on_progress(ProgressEvent::new(&task_id, s, p, m));
    };
    let src: std::path::PathBuf = mig.source.clone().into();
    let target: std::path::PathBuf = mig.target.clone().into();
    let restore_tmp = src.with_extension(format!("dayu-restore-{}", mig.id));
    // 读 target 解析器：VSS 走快照设备路径，非 VSS 走原路径。
    let resolver = SrcResolver::new(&target, snapshot_device);
```

两处函数体中原来的 `let device = snapshot.as_ref().map(|g| g.device_path());` 均已随上面的替换删除。`migrate()` 与 `restore()` 包装函数仍传 `None`，无需改动。

- [ ] **步骤 2：临时适配 `commands.rs` 两个调用点**

`start_migrate` 的 `spawn_blocking` 闭包中（约 654-665 行）改为：

```rust
        let snapshot =
            build_vss_snapshot(plan.enable_vss, &plan.src, &plan.task_id, &on_progress)?;
        let snapshot_device = snapshot.as_ref().map(|g| g.device_path());
        migrator::migrate_with_snapshot(
            &RealFileOps,
            &store,
            &journal,
            &history,
            &plan,
            &on_progress,
            &task_cancel,
            snapshot_device,
        )
```

`start_restore` 的 `spawn_blocking` 闭包中（约 795-810 行）改为：

```rust
        let snapshot = build_vss_snapshot(
            enable_vss,
            std::path::Path::new(&mig.target),
            &format!("restore-{}", mig.id),
            &on_progress,
        )?;
        let snapshot_device = snapshot.as_ref().map(|g| g.device_path());
        migrator::restore_with_snapshot(
            &RealFileOps,
            &store,
            &journal,
            &history,
            &mig,
            &on_progress,
            &task_cancel,
            snapshot_device,
        )
```

（`snapshot` 局部变量仍活到闭包结束，保证迁移期间快照有效；任务 6 会整体替换为 `VssLease`。）

- [ ] **步骤 3：运行现有测试验证无回归**

运行：`cargo test --manifest-path src-tauri/Cargo.toml migrator::`

预期：全部 PASS（`SrcResolver`、`migrate_c_prime_*` 等现有测试不改动）。

- [ ] **步骤 4：Commit**

```powershell
git add src-tauri/src/migrator.rs src-tauri/src/commands.rs
git commit -m "refactor(migrator): migrate/restore 改收快照设备路径参数" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 3：Helper 协议扩展与 VSS 快照会话生命周期

**文件：**
- 修改：`src-tauri/src/helper.rs`（协议枚举约 18-50 行；测试辅助 `test_support` 约 1409-1542 行；`frame_tests`；新增 `vss_tests` 模块）

- [ ] **步骤 1：编写失败的协议与校验测试**

在 `src-tauri/src/helper.rs` 的 `mod frame_tests` 末尾（`scan_failure_other_serializes_and_roundtrips` 之后）加入：

```rust
    #[test]
    fn vss_protocol_variants_serialize_with_expected_tags_and_roundtrip() {
        let create = HostToHelper::CreateSnapshot {
            session_id: 3,
            volume_root: r"C:\".into(),
        };
        assert_eq!(serde_json::to_value(&create).unwrap()["kind"], "create_snapshot");
        let release = HostToHelper::ReleaseSnapshot { session_id: 3 };
        assert_eq!(serde_json::to_value(&release).unwrap()["kind"], "release_snapshot");

        let ready = HelperToHost::SnapshotReady {
            session_id: 3,
            device_path: r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1".into(),
        };
        assert_eq!(serde_json::to_value(&ready).unwrap()["kind"], "snapshot_ready");
        let failed = HelperToHost::SnapshotFailed {
            session_id: 3,
            message: "boom".into(),
        };
        assert_eq!(serde_json::to_value(&failed).unwrap()["kind"], "snapshot_failed");
        let released = HelperToHost::SnapshotReleased { session_id: 3 };
        assert_eq!(serde_json::to_value(&released).unwrap()["kind"], "snapshot_released");

        let mut cursor = io::Cursor::new(encode_frame(&create).unwrap());
        assert!(matches!(
            read_frame::<_, HostToHelper>(&mut cursor).unwrap(),
            HostToHelper::CreateSnapshot { session_id: 3, .. }
        ));
        let mut cursor = io::Cursor::new(encode_frame(&ready).unwrap());
        assert!(matches!(
            read_frame::<_, HelperToHost>(&mut cursor).unwrap(),
            HelperToHost::SnapshotReady { session_id: 3, .. }
        ));
        let mut cursor = io::Cursor::new(encode_frame(&failed).unwrap());
        assert!(matches!(
            read_frame::<_, HelperToHost>(&mut cursor).unwrap(),
            HelperToHost::SnapshotFailed { session_id: 3, .. }
        ));
        let mut cursor = io::Cursor::new(encode_frame(&released).unwrap());
        assert!(matches!(
            read_frame::<_, HelperToHost>(&mut cursor).unwrap(),
            HelperToHost::SnapshotReleased { session_id: 3 }
        ));
    }

    #[test]
    fn local_volume_root_validation_accepts_only_drive_roots() {
        assert!(is_valid_local_volume_root(r"C:\"));
        assert!(is_valid_local_volume_root("d:\\"));
        assert!(is_valid_local_volume_root("C:/"));
        assert_eq!(normalize_local_volume_root("d:\\").as_deref(), Some(r"D:\"));
        assert_eq!(normalize_local_volume_root("c:/").as_deref(), Some(r"C:\"));
        for bad in ["C:", r"C:\Users", r"\\server\share\", r"\\?\C:\", "", "1:\\", "CC:\\"] {
            assert!(!is_valid_local_volume_root(bad), "应拒绝: {bad:?}");
            assert!(normalize_local_volume_root(bad).is_none(), "应拒绝: {bad:?}");
        }
    }
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml local_volume_root_validation_accepts_only_drive_roots`

预期：编译失败，报错 `cannot find function is_valid_local_volume_root`。

- [ ] **步骤 3：实现协议变体、卷根校验与临时匹配分支**

在 `HostToHelper` 枚举的 `Shutdown,` 之后追加：

```rust
    CreateSnapshot {
        session_id: u64,
        volume_root: String,
    },
    ReleaseSnapshot {
        session_id: u64,
    },
```

在 `HelperToHost` 枚举的 `Pong,` 之后追加：

```rust
    SnapshotReady {
        session_id: u64,
        device_path: String,
    },
    SnapshotFailed {
        session_id: u64,
        message: String,
    },
    SnapshotReleased {
        session_id: u64,
    },
```

在 `HelperScanner` trait 定义之前（约 154 行）插入：

```rust
/// 同一 helper 连接最多同时持有的活跃快照数。
const MAX_VSS_SESSIONS: usize = 4;

/// 单次快照创建后自动回收上限（防主进程忘记释放）。
const DEFAULT_SNAPSHOT_MAX_HOLD: Duration = Duration::from_secs(600);

/// 严格校验并规范化本地盘根：仅接受 `X:\` / `X:/`，返回 `X:\`（大写盘符）。
/// 拒绝 UNC、子目录、相对路径、`\\?\` 前缀等一切非盘根路径。
pub fn normalize_local_volume_root(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    if bytes.len() != 3 {
        return None;
    }
    if !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes[2] != b'\\' && bytes[2] != b'/')
    {
        return None;
    }
    Some(format!("{}:\\", (bytes[0] as char).to_ascii_uppercase()))
}

/// `volume_root` 是否为严格格式的本地盘根（如 `C:\`、`d:/`）。
pub fn is_valid_local_volume_root(input: &str) -> bool {
    normalize_local_volume_root(input).is_some()
}
```

此时枚举新增了变体，必须补齐所有穷尽匹配（本步骤先放临时分支，步骤 5 会整体替换）：

- `HelperConnection::dispatch_message` 的 `match msg` 末尾（`Pong | Hello | Ready => {}` 之后）加入：

```rust
            HelperToHost::SnapshotReady { .. }
            | HelperToHost::SnapshotFailed { .. }
            | HelperToHost::SnapshotReleased { .. } => {}
```

- `handle_host_message` 的 `match msg` 末尾（`Scan { .. } => { ... }` 分支之后）加入：

```rust
        HostToHelper::CreateSnapshot { .. } | HostToHelper::ReleaseSnapshot { .. } => {
            LoopControl::Continue
        }
```

- [ ] **步骤 4：运行协议测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml frame_tests::`

预期：`frame_tests` 全部 PASS。

- [ ] **步骤 5：编写失败的 VSS 会话测试与测试辅助**

在 `src-tauri/src/helper.rs` 的 `pub(crate) mod test_support` 内、`RecordingEngine` 的 `impl ScanEngine` 闭合 `}` 之后、模块闭合 `}` 之前，加入：

```rust
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 可记录线程、延迟与释放次数的 mock VSS provider（helper 端会话测试用）。
    pub struct MockVssProvider {
        pub device_path: String,
        pub fail_message: Option<String>,
        pub create_delay: Duration,
        pub drop_delay: Duration,
        pub create_calls: AtomicUsize,
        pub drops: Arc<AtomicUsize>,
        pub create_threads: Mutex<Vec<std::thread::ThreadId>>,
        pub drop_threads: Arc<Mutex<Vec<std::thread::ThreadId>>>,
        pub create_roots: Mutex<Vec<String>>,
    }

    impl MockVssProvider {
        pub fn ok(device_path: &str) -> Self {
            Self {
                device_path: device_path.to_string(),
                fail_message: None,
                create_delay: Duration::ZERO,
                drop_delay: Duration::ZERO,
                create_calls: AtomicUsize::new(0),
                drops: Arc::new(AtomicUsize::new(0)),
                create_threads: Mutex::new(Vec::new()),
                drop_threads: Arc::new(Mutex::new(Vec::new())),
                create_roots: Mutex::new(Vec::new()),
            }
        }

        pub fn failing(message: &str) -> Self {
            Self {
                fail_message: Some(message.to_string()),
                ..Self::ok("")
            }
        }

        pub fn drop_count(&self) -> usize {
            self.drops.load(Ordering::SeqCst)
        }
    }

    pub struct MockVssResource {
        device_path: String,
        drop_delay: Duration,
        drops: Arc<AtomicUsize>,
        drop_threads: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    }

    impl SnapshotResource for MockVssResource {
        fn device_path(&self) -> &str {
            &self.device_path
        }
    }

    impl Drop for MockVssResource {
        fn drop(&mut self) {
            if !self.drop_delay.is_zero() {
                std::thread::sleep(self.drop_delay);
            }
            self.drop_threads
                .lock()
                .unwrap()
                .push(std::thread::current().id());
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl VssSnapshotProvider for MockVssProvider {
        fn create(&self, volume_root: &str) -> Result<Box<dyn SnapshotResource>, String> {
            self.create_calls.fetch_add(1, Ordering::SeqCst);
            self.create_roots.lock().unwrap().push(volume_root.to_string());
            self.create_threads
                .lock()
                .unwrap()
                .push(std::thread::current().id());
            if !self.create_delay.is_zero() {
                std::thread::sleep(self.create_delay);
            }
            if let Some(message) = &self.fail_message {
                return Err(message.clone());
            }
            Ok(Box::new(MockVssResource {
                device_path: self.device_path.clone(),
                drop_delay: self.drop_delay,
                drops: self.drops.clone(),
                drop_threads: self.drop_threads.clone(),
            }))
        }
    }
```

在 `src-tauri/src/helper.rs` 文件末尾（`manager_tests` 模块闭合 `}` 之后）追加 `vss_tests` 模块：

```rust
#[cfg(test)]
mod vss_tests {
    use super::*;
    use crate::helper::test_support::MockVssProvider;
    use std::net::TcpListener;
    use std::thread::ThreadId;

    const DEVICE: &str = r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy9";

    struct PanicScanner;

    impl HelperScanner for PanicScanner {
        fn run_mft(
            &self,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            _cancel: Arc<AtomicBool>,
            _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
            panic!("VSS 测试不应调用扫描器");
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

    struct VssHelperHarness {
        client: TcpStream,
        loop_thread_id: ThreadId,
        handle: thread::JoinHandle<HelperLoopExit>,
    }

    fn spawn_vss_helper(
        provider: Arc<dyn VssSnapshotProvider>,
        max_hold: Duration,
        idle_timeout: Duration,
    ) -> VssHelperHarness {
        let (mut client, server) = tcp_pair();
        let (tid_tx, tid_rx) = mpsc::channel::<ThreadId>();
        let handle = thread::spawn(move || {
            let _ = tid_tx.send(thread::current().id());
            run_helper_loop_inner(
                server,
                "vss-tok".to_string(),
                Arc::new(PanicScanner),
                0,
                idle_timeout,
                Duration::from_secs(3),
                provider,
                max_hold,
            )
        });
        let loop_thread_id = tid_rx.recv().unwrap();
        client_handshake(&mut client, "vss-tok");
        VssHelperHarness {
            client,
            loop_thread_id,
            handle,
        }
    }

    fn read_msg(client: &mut TcpStream, timeout: Duration) -> HelperToHost {
        client.set_read_timeout(Some(timeout)).unwrap();
        read_frame(client).expect("读取 helper 消息失败")
    }

    fn create_session(h: &mut VssHelperHarness, session_id: u64, root: &str) -> HelperToHost {
        write_frame(
            &mut h.client,
            &HostToHelper::CreateSnapshot {
                session_id,
                volume_root: root.to_string(),
            },
        )
        .unwrap();
        read_msg(&mut h.client, Duration::from_secs(3))
    }

    fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if cond() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(cond(), "等待条件超时 ({timeout:?})");
    }

    #[test]
    fn vss_snapshot_roundtrip_runs_on_dedicated_thread() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        match create_session(&mut h, 1, r"C:\") {
            HelperToHost::SnapshotReady { session_id, device_path } => {
                assert_eq!(session_id, 1);
                assert_eq!(device_path, DEVICE);
            }
            other => panic!("期望 SnapshotReady，实际 {other:?}"),
        }
        write_frame(&mut h.client, &HostToHelper::ReleaseSnapshot { session_id: 1 }).unwrap();
        match read_msg(&mut h.client, Duration::from_secs(3)) {
            HelperToHost::SnapshotReleased { session_id } => assert_eq!(session_id, 1),
            other => panic!("期望 SnapshotReleased，实际 {other:?}"),
        }
        wait_until(Duration::from_secs(2), || provider.drop_count() == 1);
        let create_tid = provider.create_threads.lock().unwrap()[0];
        let drop_tid = provider.drop_threads.lock().unwrap()[0];
        assert_eq!(create_tid, drop_tid, "创建与释放必须在同一专用线程");
        assert_ne!(create_tid, h.loop_thread_id, "不得占用 helper 主循环线程");
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        assert_eq!(h.handle.join().unwrap(), HelperLoopExit::Shutdown);
    }

    #[test]
    fn volume_root_is_normalized_before_provider_call() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        assert!(matches!(create_session(&mut h, 1, "d:/"), HelperToHost::SnapshotReady { .. }));
        assert_eq!(
            provider.create_roots.lock().unwrap().as_slice(),
            &[r"D:\".to_string()]
        );
        write_frame(&mut h.client, &HostToHelper::ReleaseSnapshot { session_id: 1 }).unwrap();
        let _ = read_msg(&mut h.client, Duration::from_secs(3));
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn duplicate_session_id_rejected_without_breaking_existing_snapshot() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        assert!(matches!(create_session(&mut h, 5, r"C:\"), HelperToHost::SnapshotReady { .. }));
        match create_session(&mut h, 5, r"C:\") {
            HelperToHost::SnapshotFailed { session_id, message } => {
                assert_eq!(session_id, 5);
                assert!(message.contains("冲突"), "message={message}");
            }
            other => panic!("期望 SnapshotFailed，实际 {other:?}"),
        }
        assert_eq!(provider.create_calls.load(Ordering::SeqCst), 1);
        write_frame(&mut h.client, &HostToHelper::ReleaseSnapshot { session_id: 5 }).unwrap();
        assert!(matches!(
            read_msg(&mut h.client, Duration::from_secs(3)),
            HelperToHost::SnapshotReleased { session_id: 5 }
        ));
        wait_until(Duration::from_secs(2), || provider.drop_count() == 1);
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn concurrent_sessions_limited_to_four() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        for sid in 1..=4u64 {
            match create_session(&mut h, sid, r"C:\") {
                HelperToHost::SnapshotReady { session_id, .. } => assert_eq!(session_id, sid),
                other => panic!("session {sid} 期望 SnapshotReady，实际 {other:?}"),
            }
        }
        match create_session(&mut h, 5, r"C:\") {
            HelperToHost::SnapshotFailed { session_id, message } => {
                assert_eq!(session_id, 5);
                assert!(message.contains("上限"), "message={message}");
            }
            other => panic!("期望 SnapshotFailed，实际 {other:?}"),
        }
        for sid in 1..=4u64 {
            write_frame(&mut h.client, &HostToHelper::ReleaseSnapshot { session_id: sid }).unwrap();
        }
        let mut released = Vec::new();
        for _ in 0..4 {
            match read_msg(&mut h.client, Duration::from_secs(3)) {
                HelperToHost::SnapshotReleased { session_id } => released.push(session_id),
                other => panic!("期望 SnapshotReleased，实际 {other:?}"),
            }
        }
        released.sort();
        assert_eq!(released, vec![1, 2, 3, 4]);
        wait_until(Duration::from_secs(2), || provider.drop_count() == 4);
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn invalid_volume_root_rejected_without_calling_provider() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        match create_session(&mut h, 1, r"C:\Users") {
            HelperToHost::SnapshotFailed { session_id, message } => {
                assert_eq!(session_id, 1);
                assert!(message.contains("非法"), "message={message}");
            }
            other => panic!("期望 SnapshotFailed，实际 {other:?}"),
        }
        assert_eq!(provider.create_calls.load(Ordering::SeqCst), 0);
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn provider_failure_returns_snapshot_failed() {
        let provider = Arc::new(MockVssProvider::failing("VSS 服务不可用"));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        match create_session(&mut h, 1, r"C:\") {
            HelperToHost::SnapshotFailed { session_id, message } => {
                assert_eq!(session_id, 1);
                assert_eq!(message, "VSS 服务不可用");
            }
            other => panic!("期望 SnapshotFailed，实际 {other:?}"),
        }
        assert_eq!(provider.drop_count(), 0);
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn release_does_not_block_ping() {
        let provider = Arc::new(MockVssProvider {
            drop_delay: Duration::from_millis(400),
            ..MockVssProvider::ok(DEVICE)
        });
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        assert!(matches!(create_session(&mut h, 1, r"C:\"), HelperToHost::SnapshotReady { .. }));
        write_frame(&mut h.client, &HostToHelper::ReleaseSnapshot { session_id: 1 }).unwrap();
        write_frame(&mut h.client, &HostToHelper::Ping).unwrap();
        let start = Instant::now();
        let mut saw_pong = false;
        while start.elapsed() < Duration::from_secs(1) {
            match read_msg(&mut h.client, Duration::from_millis(500)) {
                HelperToHost::Pong => {
                    saw_pong = true;
                    break;
                }
                HelperToHost::SnapshotReleased { .. } => {}
                other => panic!("意外消息 {other:?}"),
            }
        }
        assert!(saw_pong, "释放快照期间主循环必须照常回 Pong");
        assert!(start.elapsed() < Duration::from_secs(1), "Pong 不应等待慢速 drop");
        wait_until(Duration::from_secs(3), || provider.drop_count() == 1);
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn client_disconnect_releases_snapshots() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        assert!(matches!(create_session(&mut h, 1, r"C:\"), HelperToHost::SnapshotReady { .. }));
        drop(h.client);
        let exit = h.handle.join().unwrap();
        assert_eq!(exit, HelperLoopExit::Eof);
        assert_eq!(provider.drop_count(), 1, "TCP 断开后必须回收未释放快照");
    }

    #[test]
    fn max_hold_timeout_auto_releases_snapshot() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_millis(300), Duration::from_secs(30));
        assert!(matches!(create_session(&mut h, 1, r"C:\"), HelperToHost::SnapshotReady { .. }));
        match read_msg(&mut h.client, Duration::from_secs(3)) {
            HelperToHost::SnapshotReleased { session_id } => assert_eq!(session_id, 1),
            other => panic!("期望 SnapshotReleased，实际 {other:?}"),
        }
        wait_until(Duration::from_secs(2), || provider.drop_count() == 1);
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn unknown_release_is_idempotent_and_ping_still_works() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_secs(30));
        write_frame(&mut h.client, &HostToHelper::ReleaseSnapshot { session_id: 999 }).unwrap();
        write_frame(&mut h.client, &HostToHelper::Ping).unwrap();
        assert!(matches!(
            read_msg(&mut h.client, Duration::from_secs(3)),
            HelperToHost::Pong
        ));
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }

    #[test]
    fn idle_timeout_waits_while_snapshot_is_active() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_secs(10), Duration::from_millis(300));
        assert!(matches!(create_session(&mut h, 1, r"C:\"), HelperToHost::SnapshotReady { .. }));
        thread::sleep(Duration::from_millis(700));
        write_frame(&mut h.client, &HostToHelper::Ping).unwrap();
        assert!(
            matches!(read_msg(&mut h.client, Duration::from_secs(3)), HelperToHost::Pong),
            "持有活跃快照期间不应因空闲超时退出"
        );
        write_frame(&mut h.client, &HostToHelper::ReleaseSnapshot { session_id: 1 }).unwrap();
        assert!(matches!(
            read_msg(&mut h.client, Duration::from_secs(3)),
            HelperToHost::SnapshotReleased { session_id: 1 }
        ));
        let exit = h.handle.join().unwrap();
        assert_eq!(exit, HelperLoopExit::IdleTimeout);
    }
}
```

- [ ] **步骤 6：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_tests::`

预期：编译失败，报错 `cannot find function run_helper_loop_inner` / `cannot find trait VssSnapshotProvider` / `cannot find trait SnapshotResource`。

- [ ] **步骤 7：实现 helper 端 VSS 会话生命周期**

**7a. 在 `RealHelperScanner` 的 `impl HelperScanner` 闭合 `}` 之后（约 210 行）插入：**

```rust
/// helper 端快照资源：在创建它的专用线程上 drop 时释放。
pub trait SnapshotResource {
    fn device_path(&self) -> &str;
}

/// helper 端快照创建后端：生产用真实 VSS，单测注入 mock。
pub trait VssSnapshotProvider: Send + Sync {
    fn create(&self, volume_root: &str) -> Result<Box<dyn SnapshotResource>, String>;
}

struct RealSnapshotResource(crate::vss::SnapshotGuard);

impl SnapshotResource for RealSnapshotResource {
    fn device_path(&self) -> &str {
        self.0.device_path()
    }
}

/// 生产实现：把 `vss::create_snapshot` 返回的 `SnapshotGuard` 包成快照资源。
pub struct RealVssProvider;

impl VssSnapshotProvider for RealVssProvider {
    fn create(&self, volume_root: &str) -> Result<Box<dyn SnapshotResource>, String> {
        match crate::vss::create_snapshot(volume_root) {
            Ok(guard) => Ok(Box::new(RealSnapshotResource(guard))),
            Err(err) => Err(err.to_string()),
        }
    }
}
```

**7b. 在 `RunningScan` 结构体之后（约 227 行）插入会话类型：**

```rust
enum VssCmd {
    Release,
}

struct HelperVssEntry {
    cmd_tx: mpsc::Sender<VssCmd>,
    finished_rx: mpsc::Receiver<()>,
    handle: Option<thread::JoinHandle<()>>,
}

struct HostMessageContext<'a> {
    scanner: &'a Arc<dyn HelperScanner>,
    writer: &'a Arc<Mutex<TcpStream>>,
    vss_provider: &'a Arc<dyn VssSnapshotProvider>,
    snapshot_max_hold: Duration,
}
```

**7c. 在 `cancel_and_join_running` 之后（约 253 行）插入回收函数：**

```rust
/// 回收已完成的快照线程句柄，从会话表移除（释放 session_id 供复用）。
fn reap_finished_snapshots(snapshot_sessions: &mut HashMap<u64, HelperVssEntry>) {
    let finished: Vec<u64> = snapshot_sessions
        .iter_mut()
        .filter_map(|(session_id, entry)| match entry.finished_rx.try_recv() {
            Ok(()) | Err(mpsc::TryRecvError::Disconnected) => Some(*session_id),
            Err(mpsc::TryRecvError::Empty) => None,
        })
        .collect();
    for session_id in finished {
        if let Some(mut entry) = snapshot_sessions.remove(&session_id) {
            if let Some(handle) = entry.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

/// 退出前释放全部存活快照：通知各专用线程 Release，每个条目最多等剩余 2 秒。
/// 未在时限内结束的放弃 join 直接 detach，进程随即退出，由 VSS 服务兜底清理。
fn release_all_snapshots(snapshot_sessions: &mut HashMap<u64, HelperVssEntry>) {
    let deadline = Instant::now() + Duration::from_secs(2);
    for entry in snapshot_sessions.values() {
        let _ = entry.cmd_tx.send(VssCmd::Release);
    }
    for (session_id, mut entry) in snapshot_sessions.drain() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match entry.finished_rx.recv_timeout(remaining) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(handle) = entry.handle.take() {
                    let _ = handle.join();
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                log::warn!(
                    "[mft-helper] 快照会话 {session_id} 未在 2 秒内释放完成，放弃等待随进程退出"
                );
            }
        }
    }
}
```

**7d. 将 `run_helper_loop_with_token`（原 289-417 行整个函数）替换为以下两个函数：**

```rust
/// 保持原有签名不变：现有 loop/connection/manager/commands 测试无需改动。
pub fn run_helper_loop_with_token(
    stream: TcpStream,
    token: String,
    scanner: Arc<dyn HelperScanner>,
    parent_pid: u32,
    idle_timeout: Duration,
    handshake_timeout: Duration,
) -> HelperLoopExit {
    run_helper_loop_inner(
        stream,
        token,
        scanner,
        parent_pid,
        idle_timeout,
        handshake_timeout,
        Arc::new(RealVssProvider),
        DEFAULT_SNAPSHOT_MAX_HOLD,
    )
}

/// 可注入 VSS provider 与快照保持时限的 helper 主循环。
pub fn run_helper_loop_inner(
    stream: TcpStream,
    token: String,
    scanner: Arc<dyn HelperScanner>,
    _parent_pid: u32,
    idle_timeout: Duration,
    handshake_timeout: Duration,
    vss_provider: Arc<dyn VssSnapshotProvider>,
    snapshot_max_hold: Duration,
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

    if send_to_host(&writer, &HelperToHost::Hello { token: token.clone() }).is_err() {
        return HelperLoopExit::IoError;
    }

    let mut input_buf: Vec<u8> = Vec::new();
    let mut temp_buf = [0u8; 16384];
    let handshake_start = Instant::now();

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
    let mut snapshot_sessions: HashMap<u64, HelperVssEntry> = HashMap::new();

    loop {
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

        reap_finished_snapshots(&mut snapshot_sessions);

        if current_task.is_none()
            && snapshot_sessions.is_empty()
            && last_host_msg_at.elapsed() > idle_timeout
        {
            log::info!("[mft-helper] 空闲超过 {:?}，自动退出", idle_timeout);
            cancel_and_join_running(&mut current_task, Duration::from_millis(500));
            release_all_snapshots(&mut snapshot_sessions);
            return HelperLoopExit::IdleTimeout;
        }

        loop {
            match drain_one_host_frame(&mut input_buf) {
                Ok(Some(msg)) => {
                    last_host_msg_at = Instant::now();
                    let ctx = HostMessageContext {
                        scanner: &scanner,
                        writer: &writer,
                        vss_provider: &vss_provider,
                        snapshot_max_hold,
                    };
                    match handle_host_message(msg, &ctx, &mut current_task, &mut snapshot_sessions) {
                        LoopControl::Continue => {}
                        LoopControl::Break(exit) => {
                            cancel_and_join_running(&mut current_task, Duration::from_millis(500));
                            release_all_snapshots(&mut snapshot_sessions);
                            return exit;
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    log::warn!("[mft-helper] 帧解析错误: {e}");
                    cancel_and_join_running(&mut current_task, Duration::from_millis(500));
                    release_all_snapshots(&mut snapshot_sessions);
                    return HelperLoopExit::IoError;
                }
            }
        }

        match reader.read(&mut temp_buf) {
            Ok(0) => {
                cancel_and_join_running(&mut current_task, Duration::from_millis(500));
                release_all_snapshots(&mut snapshot_sessions);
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
                release_all_snapshots(&mut snapshot_sessions);
                return HelperLoopExit::IoError;
            }
        }
    }
}
```

**7e. 将 `handle_host_message` 整个函数（原 424-547 行）替换为：**

```rust
fn handle_host_message(
    msg: HostToHelper,
    ctx: &HostMessageContext<'_>,
    current_task: &mut Option<RunningScan>,
    snapshot_sessions: &mut HashMap<u64, HelperVssEntry>,
) -> LoopControl {
    let scanner = ctx.scanner;
    let writer = ctx.writer;
    match msg {
        HostToHelper::Ping => {
            let _ = send_to_host(writer, &HelperToHost::Pong);
            LoopControl::Continue
        }
        HostToHelper::Shutdown => LoopControl::Break(HelperLoopExit::Shutdown),
        HostToHelper::Welcome => LoopControl::Continue,
        HostToHelper::Cancel { request_id } => {
            if let Some(task) = current_task.as_ref() {
                if task.request_id == request_id {
                    task.cancel.store(true, Ordering::Relaxed);
                }
            }
            LoopControl::Continue
        }
        HostToHelper::CreateSnapshot {
            session_id,
            volume_root,
        } => {
            handle_create_snapshot(session_id, volume_root, ctx, snapshot_sessions);
            LoopControl::Continue
        }
        HostToHelper::ReleaseSnapshot { session_id } => {
            if let Some(entry) = snapshot_sessions.get(&session_id) {
                let _ = entry.cmd_tx.send(VssCmd::Release);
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
                                error: ScanFailurePayload::Other {
                                    message: "上一个扫描任务未在 2 秒内结束".to_string(),
                                },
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
                                error: ScanFailurePayload::Other {
                                    message: format!("启动扫描线程失败: {e}"),
                                },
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

**7f. 在 `handle_host_message` 之后（约 547 行）新增 `handle_create_snapshot`：**

```rust
fn handle_create_snapshot(
    session_id: u64,
    volume_root: String,
    ctx: &HostMessageContext<'_>,
    snapshot_sessions: &mut HashMap<u64, HelperVssEntry>,
) {
    let writer = ctx.writer;
    if snapshot_sessions.contains_key(&session_id) {
        let _ = send_to_host(
            writer,
            &HelperToHost::SnapshotFailed {
                session_id,
                message: "快照会话 ID 冲突".to_string(),
            },
        );
        return;
    }
    if snapshot_sessions.len() >= MAX_VSS_SESSIONS {
        let _ = send_to_host(
            writer,
            &HelperToHost::SnapshotFailed {
                session_id,
                message: "并发快照会话已达上限".to_string(),
            },
        );
        return;
    }
    let Some(normalized_root) = normalize_local_volume_root(&volume_root) else {
        let _ = send_to_host(
            writer,
            &HelperToHost::SnapshotFailed {
                session_id,
                message: "非法卷根路径".to_string(),
            },
        );
        return;
    };

    let (cmd_tx, cmd_rx) = mpsc::channel::<VssCmd>();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let writer_for_worker = Arc::clone(writer);
    let provider = Arc::clone(ctx.vss_provider);
    let max_hold = ctx.snapshot_max_hold;

    let spawn_res = thread::Builder::new()
        .name(format!("vss-snapshot-{session_id}"))
        .spawn(move || {
            let resource = match provider.create(&normalized_root) {
                Ok(resource) => resource,
                Err(message) => {
                    let _ = send_to_host(
                        &writer_for_worker,
                        &HelperToHost::SnapshotFailed { session_id, message },
                    );
                    let _ = done_tx.send(());
                    return;
                }
            };
            let device_path = resource.device_path().to_string();
            if send_to_host(
                &writer_for_worker,
                &HelperToHost::SnapshotReady {
                    session_id,
                    device_path,
                },
            )
            .is_err()
            {
                drop(resource);
                let _ = done_tx.send(());
                return;
            }
            match cmd_rx.recv_timeout(max_hold) {
                Ok(VssCmd::Release) | Err(RecvTimeoutError::Disconnected) => {}
                Err(RecvTimeoutError::Timeout) => {
                    log::info!("[mft-helper] 快照会话 {session_id} 超过保持时限，自动释放");
                }
            }
            drop(resource);
            let _ = send_to_host(
                &writer_for_worker,
                &HelperToHost::SnapshotReleased { session_id },
            );
            let _ = done_tx.send(());
        });

    match spawn_res {
        Ok(handle) => {
            snapshot_sessions.insert(
                session_id,
                HelperVssEntry {
                    cmd_tx,
                    finished_rx: done_rx,
                    handle: Some(handle),
                },
            );
        }
        Err(e) => {
            let _ = send_to_host(
                writer,
                &HelperToHost::SnapshotFailed {
                    session_id,
                    message: format!("启动快照线程失败: {e}"),
                },
            );
        }
    }
}
```

**7g. `run_from_args` 改为直接调用 `run_helper_loop_inner`（原 677-684 行）：**

```rust
    let scanner: Arc<dyn HelperScanner> = Arc::new(RealHelperScanner::new());
    let exit = run_helper_loop_inner(
        stream,
        parsed.token,
        scanner,
        parsed.parent_pid,
        Duration::from_secs(45),
        Duration::from_secs(15),
        Arc::new(RealVssProvider),
        DEFAULT_SNAPSHOT_MAX_HOLD,
    );
```

- [ ] **步骤 8：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml helper::`

预期：`frame_tests`、`loop_tests`、`args_tests`、`connection_tests`、`manager_tests`、`vss_tests` 全部 PASS（现有 helper 测试因 `run_helper_loop_with_token` 签名不变而无需改动）。

- [ ] **步骤 9：Commit**

```powershell
git add src-tauri/src/helper.rs
git commit -m "feat(helper): 协议支持快照会话，helper 专用线程建/释放 VSS 快照并兜底回收" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 4：主进程 `HelperConnection` 远端快照方法

**文件：**
- 修改：`src-tauri/src/helper.rs`（`HelperCallError` 附近约 700 行；`HelperConnection` 字段与构造约 793-885 行；`dispatch_message` 约 911-932 行；`handle_transport_dead` 约 934-946 行；新增方法约 1047 行之后；新增 `vss_connection_tests` 模块）

- [ ] **步骤 1：编写失败的测试**

在 `src-tauri/src/helper.rs` 文件末尾（`vss_tests` 模块之后）追加：

```rust
#[cfg(test)]
mod vss_connection_tests {
    use super::*;
    use crate::helper::test_support::MockVssProvider;
    use std::net::TcpListener;

    const DEVICE: &str = r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy11";

    struct UnusedScanner;

    impl HelperScanner for UnusedScanner {
        fn run_mft(
            &self,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            _cancel: Arc<AtomicBool>,
            _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
            panic!("远端快照测试不应调用扫描器");
        }
    }

    fn connect_vss_pair(
        provider: Arc<dyn VssSnapshotProvider>,
        max_hold: Duration,
    ) -> (Arc<HelperConnection>, thread::JoinHandle<HelperLoopExit>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_handle = thread::spawn(move || {
            let client_side = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_inner(
                client_side,
                "vss-conn-tok".to_string(),
                Arc::new(UnusedScanner),
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
                provider,
                max_hold,
            )
        });
        let (mut host_stream, _) = listener.accept().unwrap();
        drop(listener);
        host_stream.set_nodelay(true).unwrap();
        complete_host_handshake(&mut host_stream, "vss-conn-tok", Duration::from_secs(3)).unwrap();
        let conn = HelperConnection::from_authenticated_stream_with_grace(
            host_stream,
            None,
            Duration::from_secs(5),
        );
        (conn, server_handle)
    }

    #[test]
    fn remote_snapshot_create_and_release_roundtrip() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let (conn, server) = connect_vss_pair(provider.clone(), Duration::from_secs(10));
        let cancel = Arc::new(AtomicBool::new(false));
        let remote = conn
            .create_snapshot_remote(r"C:\", &cancel, Duration::from_secs(5))
            .unwrap();
        assert_eq!(remote.session_id, 1);
        assert_eq!(remote.device_path, DEVICE);
        conn.release_snapshot_remote(remote.session_id, Duration::from_secs(3));
        assert_eq!(provider.drop_count(), 1);

        let start = Instant::now();
        conn.release_snapshot_remote(remote.session_id, Duration::from_millis(100));
        assert!(start.elapsed() < Duration::from_secs(1), "重复释放应幂等且不阻塞");

        conn.shutdown();
        let _ = server.join().unwrap();
    }

    #[test]
    fn remote_snapshot_failed_maps_to_error() {
        let provider = Arc::new(MockVssProvider::failing("VSS 服务不可用"));
        let (conn, server) = connect_vss_pair(provider, Duration::from_secs(10));
        let err = conn
            .create_snapshot_remote(r"C:\", &Arc::new(AtomicBool::new(false)), Duration::from_secs(5))
            .unwrap_err();
        assert_eq!(err, HelperVssError::Failed("VSS 服务不可用".to_string()));
        conn.shutdown();
        let _ = server.join().unwrap();
    }

    #[test]
    fn remote_snapshot_cancel_sends_release_and_returns_cancelled() {
        let provider = Arc::new(MockVssProvider {
            create_delay: Duration::from_millis(400),
            ..MockVssProvider::ok(DEVICE)
        });
        let (conn, server) = connect_vss_pair(provider.clone(), Duration::from_secs(10));
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let conn2 = conn.clone();
        let handle = thread::spawn(move || {
            conn2.create_snapshot_remote(r"C:\", &c2, Duration::from_secs(5))
        });
        thread::sleep(Duration::from_millis(100));
        cancel.store(true, Ordering::Relaxed);
        let res = handle.join().unwrap();
        assert_eq!(res, Err(HelperVssError::Cancelled));
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && provider.drop_count() == 0 {
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(provider.drop_count(), 1, "取消后 helper 必须收到 ReleaseSnapshot 并释放快照");
        conn.shutdown();
        let _ = server.join().unwrap();
    }
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_connection_tests::`

预期：编译失败，报错 `no method named create_snapshot_remote` / `cannot find type HelperVssError`。

- [ ] **步骤 3：实现 `HelperVssError`、`RemoteSnapshot` 与 `HelperConnection` 扩展**

在 `HelperCallError` 的 `impl Display` 之后（约 715 行）插入：

```rust
/// 主进程向 helper 请求 VSS 快照的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperVssError {
    Cancelled,
    Disconnected,
    Failed(String),
}

/// 远端 helper 已创建的快照：释放需要同一连接的 `session_id`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSnapshot {
    pub session_id: u64,
    pub device_path: String,
}
```

`HelperConnection` 结构体（约 793-803 行）在 `pending` 之后加入两个字段：

```rust
pub struct HelperConnection {
    writer: Mutex<TcpStream>,
    next_request_id: AtomicU64,
    pending: Mutex<HashMap<u64, mpsc::Sender<HelperToHost>>>,
    next_vss_session_id: AtomicU64,
    pending_snapshots: Mutex<HashMap<u64, mpsc::Sender<HelperToHost>>>,
    in_flight: AtomicUsize,
    closed: AtomicBool,
    cancel_grace: Duration,
    heartbeat_stop_tx: Mutex<Option<mpsc::Sender<()>>>,
    #[allow(dead_code)]
    process_handle: Mutex<Option<ChildProcessHandle>>,
}
```

`from_authenticated_stream_with_grace` 的 `Arc::new(Self { ... })` 中 `pending` 之后加入：

```rust
            next_vss_session_id: AtomicU64::new(1),
            pending_snapshots: Mutex::new(HashMap::new()),
```

`dispatch_message` 中把任务 3 的临时忽略分支替换为：

```rust
            HelperToHost::SnapshotReady {
                session_id,
                device_path,
            } => {
                let tx = self
                    .pending_snapshots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&session_id)
                    .cloned();
                if let Some(tx) = tx {
                    let _ = tx.send(HelperToHost::SnapshotReady {
                        session_id,
                        device_path,
                    });
                }
            }
            HelperToHost::SnapshotFailed {
                session_id,
                message,
            } => {
                let tx = self
                    .pending_snapshots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&session_id)
                    .cloned();
                if let Some(tx) = tx {
                    let _ = tx.send(HelperToHost::SnapshotFailed {
                        session_id,
                        message,
                    });
                }
            }
            HelperToHost::SnapshotReleased { session_id } => {
                let tx = self
                    .pending_snapshots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&session_id)
                    .cloned();
                if let Some(tx) = tx {
                    let _ = tx.send(HelperToHost::SnapshotReleased { session_id });
                }
            }
```

`handle_transport_dead` 中 `self.pending...clear();` 之后加入：

```rust
        self.pending_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
```

在 `finish_cancel` 之后、`impl HelperConnection` 闭合 `}` 之前（约 1047 行）插入：

```rust
    fn remove_pending_snapshot(&self, session_id: u64) {
        self.pending_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&session_id);
    }

    /// 请求 helper 创建卷根快照。成功返回 `session_id` 与设备路径；
    /// 返回前一定已从 `pending_snapshots` 移除本次注册的 sender。
    pub fn create_snapshot_remote(
        &self,
        volume_root: &str,
        cancel: &Arc<AtomicBool>,
        timeout: Duration,
    ) -> Result<RemoteSnapshot, HelperVssError> {
        if self.is_closed() {
            return Err(HelperVssError::Disconnected);
        }
        let session_id = self.next_vss_session_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel::<HelperToHost>();
        self.pending_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id, tx);
        if self
            .send_host_msg(&HostToHelper::CreateSnapshot {
                session_id,
                volume_root: volume_root.to_string(),
            })
            .is_err()
        {
            self.remove_pending_snapshot(session_id);
            self.handle_transport_dead();
            return Err(HelperVssError::Disconnected);
        }

        let deadline = Instant::now() + timeout;
        loop {
            if cancel.load(Ordering::Relaxed) {
                self.remove_pending_snapshot(session_id);
                self.release_snapshot_remote(session_id, Duration::from_secs(1));
                return Err(HelperVssError::Cancelled);
            }
            if self.is_closed() {
                self.remove_pending_snapshot(session_id);
                return Err(HelperVssError::Disconnected);
            }
            let now = Instant::now();
            if now >= deadline {
                self.remove_pending_snapshot(session_id);
                self.release_snapshot_remote(session_id, Duration::from_secs(1));
                self.disconnect();
                return Err(HelperVssError::Disconnected);
            }
            let wait = (deadline - now).min(Duration::from_millis(200));
            match rx.recv_timeout(wait) {
                Ok(HelperToHost::SnapshotReady { device_path, .. }) => {
                    self.remove_pending_snapshot(session_id);
                    return Ok(RemoteSnapshot {
                        session_id,
                        device_path,
                    });
                }
                Ok(HelperToHost::SnapshotFailed { message, .. }) => {
                    self.remove_pending_snapshot(session_id);
                    return Err(HelperVssError::Failed(message));
                }
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.remove_pending_snapshot(session_id);
                    self.handle_transport_dead();
                    return Err(HelperVssError::Disconnected);
                }
            }
        }
    }

    /// 请求 helper 释放快照并最多等 `grace` 收 `SnapshotReleased`。
    /// 先注册 sender 再发请求，保证极快到达的确认不会漏收；幂等，重复调用安全。
    pub fn release_snapshot_remote(&self, session_id: u64, grace: Duration) {
        if self.is_closed() {
            return;
        }
        let (tx, rx) = mpsc::channel::<HelperToHost>();
        self.pending_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id, tx);
        if self
            .send_host_msg(&HostToHelper::ReleaseSnapshot { session_id })
            .is_err()
        {
            self.remove_pending_snapshot(session_id);
            self.handle_transport_dead();
            return;
        }
        let deadline = Instant::now() + grace;
        let mut confirmed = false;
        while Instant::now() < deadline {
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(100));
            match rx.recv_timeout(wait) {
                Ok(HelperToHost::SnapshotReleased { .. }) => {
                    confirmed = true;
                    break;
                }
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if !confirmed {
            log::debug!("[dayu] 等待 helper 确认释放快照超时（session_id={session_id}）");
        }
        self.remove_pending_snapshot(session_id);
    }
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_connection_tests::`

运行：`cargo test --manifest-path src-tauri/Cargo.toml connection_tests::`

预期：全部 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/helper.rs
git commit -m "feat(helper): 主进程 HelperConnection 支持远端创建/释放快照" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 5：`vss_lease.rs` 快照租约与获取/降级分流

**文件：**
- 创建：`src-tauri/src/vss_lease.rs`
- 修改：`src-tauri/src/lib.rs:1-17`（声明 `pub mod vss_lease;`）

- [ ] **步骤 1：声明模块并先写失败的测试**

`src-tauri/src/lib.rs` 在 `pub mod vss;` 之后加一行：

```rust
pub mod vss_lease;
```

创建 `src-tauri/src/vss_lease.rs`，先写入以下测试模块（此时文件只有测试，编译会失败）：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::test_support::MockVssProvider;
    use crate::helper::{
        complete_host_handshake, run_helper_loop_inner, HelperConnection, HelperLaunchError,
        HelperLauncher, HelperLoopExit, HelperManager, HelperScanner, HelperSessionKind,
        ManualLaunchOutcome, VssSnapshotProvider,
    };
    use crate::models::{Config, Migration, ScanDiagnostics, ScanProgressEvent};
    use crate::scanner::{ScanDriveError, TreeStore};
    use std::collections::VecDeque;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;
    use std::thread;

    enum Reply {
        Ready(Arc<HelperConnection>),
        Cancelled,
        Failed(String),
    }

    struct StubLauncher {
        calls: AtomicUsize,
        replies: Mutex<VecDeque<Reply>>,
        on_launch: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    }

    impl StubLauncher {
        fn new(replies: Vec<Reply>) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                replies: Mutex::new(replies.into()),
                on_launch: Mutex::new(None),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn set_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
            *self.on_launch.lock().unwrap() = Some(hook);
        }
    }

    impl HelperLauncher for StubLauncher {
        fn launch(&self) -> Result<Arc<HelperConnection>, HelperLaunchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(hook) = self.on_launch.lock().unwrap().clone() {
                hook();
            }
            match self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("StubLauncher 回复耗尽")
            {
                Reply::Ready(conn) => Ok(conn),
                Reply::Cancelled => Err(HelperLaunchError::Cancelled),
                Reply::Failed(m) => Err(HelperLaunchError::Failed(m)),
            }
        }
    }

    struct UnusedScanner;

    impl HelperScanner for UnusedScanner {
        fn run_mft(
            &self,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            _cancel: Arc<AtomicBool>,
            _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
            panic!("VSS 租约测试不应调用扫描器");
        }
    }

    fn live_conn(
        provider: Arc<dyn VssSnapshotProvider>,
    ) -> (Arc<HelperConnection>, thread::JoinHandle<HelperLoopExit>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_inner(
                s,
                "lease-tok".to_string(),
                Arc::new(UnusedScanner),
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
                provider,
                Duration::from_secs(10),
            )
        });
        let (mut host, _) = listener.accept().unwrap();
        drop(listener);
        complete_host_handshake(&mut host, "lease-tok", Duration::from_secs(3)).unwrap();
        let conn = HelperConnection::from_authenticated_stream(host, None);
        (conn, server)
    }

    struct MockLocalSnapshot {
        device: String,
    }

    impl LocalSnapshot for MockLocalSnapshot {
        fn device_path(&self) -> &str {
            &self.device
        }
    }

    fn mock_local_create(_vol: &str) -> AppResult<Box<dyn LocalSnapshot>> {
        Ok(Box::new(MockLocalSnapshot {
            device: r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy77".to_string(),
        }))
    }

    fn mock_volume_root(_p: &Path) -> AppResult<String> {
        Ok(r"C:\".to_string())
    }

    fn run_acquire(
        mgr: &Arc<HelperManager>,
        enable_vss: bool,
        cancel: &Arc<AtomicBool>,
        degraded: &Arc<AtomicUsize>,
        progress: &Arc<Mutex<Vec<ProgressEvent>>>,
    ) -> AppResult<Option<VssLease>> {
        let degraded_cb = degraded.clone();
        let progress_cb = progress.clone();
        acquire_vss_lease_inner(
            mgr,
            enable_vss,
            Path::new(r"C:\Users\x\cache"),
            "task-m1",
            cancel,
            &|e| progress_cb.lock().unwrap().push(e),
            &|| {
                degraded_cb.fetch_add(1, Ordering::SeqCst);
            },
            &mock_local_create,
            &mock_volume_root,
        )
    }

    #[test]
    fn disabled_vss_returns_none_without_degrade() {
        let launcher = StubLauncher::new(vec![]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let cancel = Arc::new(AtomicBool::new(false));
        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let lease = run_acquire(&mgr, false, &cancel, &degraded, &progress).unwrap();
        assert!(lease.is_none());
        assert_eq!(degraded.load(Ordering::SeqCst), 0);
        assert_eq!(launcher.calls(), 0);
    }

    #[test]
    fn elevated_uses_injected_local_snapshot() {
        let launcher = StubLauncher::new(vec![]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| true)));
        let cancel = Arc::new(AtomicBool::new(false));
        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let lease = run_acquire(&mgr, true, &cancel, &degraded, &progress)
            .unwrap()
            .expect("应返回本地租约");
        assert_eq!(
            lease.device_path(),
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy77"
        );
        assert_eq!(degraded.load(Ordering::SeqCst), 0);
        assert_eq!(launcher.calls(), 0);
        assert_eq!(progress.lock().unwrap().len(), 1);
    }

    #[test]
    fn ready_helper_is_reused_without_launching() {
        let provider = Arc::new(MockVssProvider::ok(
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy5",
        ));
        let (conn, server) = live_conn(provider.clone());
        let launcher = StubLauncher::new(vec![Reply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(matches!(
            mgr.launch_for_manual_scan(&cancel),
            ManualLaunchOutcome::Ready(_)
        ));
        assert_eq!(launcher.calls(), 1);

        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let lease = run_acquire(&mgr, true, &cancel, &degraded, &progress)
            .unwrap()
            .expect("应返回 helper 租约");
        assert_eq!(
            lease.device_path(),
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy5"
        );
        assert_eq!(launcher.calls(), 1, "复用存活 helper 不应再次拉起");
        assert_eq!(degraded.load(Ordering::SeqCst), 0);
        drop(lease);
        assert_eq!(provider.drop_count(), 1, "租约 drop 应释放远端快照");
        conn.shutdown();
        let _ = server.join().unwrap();
    }

    #[test]
    fn first_launch_creates_snapshot_without_degrade() {
        let provider = Arc::new(MockVssProvider::ok(
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy6",
        ));
        let (conn, server) = live_conn(provider.clone());
        let launcher = StubLauncher::new(vec![Reply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let cancel = Arc::new(AtomicBool::new(false));
        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let lease = run_acquire(&mgr, true, &cancel, &degraded, &progress)
            .unwrap()
            .expect("应返回 helper 租约");
        assert_eq!(
            lease.device_path(),
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy6"
        );
        assert_eq!(launcher.calls(), 1);
        assert_eq!(degraded.load(Ordering::SeqCst), 0);
        drop(lease);
        conn.shutdown();
        let _ = server.join().unwrap();
    }

    #[test]
    fn uac_decline_degrades_and_remembers_declined() {
        let launcher = StubLauncher::new(vec![Reply::Cancelled]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let cancel = Arc::new(AtomicBool::new(false));
        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let lease = run_acquire(&mgr, true, &cancel, &degraded, &progress).unwrap();
        assert!(lease.is_none());
        assert_eq!(degraded.load(Ordering::SeqCst), 1);
        assert_eq!(launcher.calls(), 1);
        assert_eq!(mgr.state_kind(), HelperSessionKind::Declined);

        let lease2 = run_acquire(&mgr, true, &cancel, &degraded, &progress).unwrap();
        assert!(lease2.is_none());
        assert_eq!(degraded.load(Ordering::SeqCst), 2);
        assert_eq!(launcher.calls(), 1, "Declined 后不得再次弹 UAC");
    }

    #[test]
    fn local_cancel_during_uac_returns_cancelled_without_degrade() {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_hook = cancel.clone();
        let launcher = StubLauncher::new(vec![Reply::Cancelled]);
        launcher.set_hook(Arc::new(move || {
            cancel_hook.store(true, Ordering::SeqCst);
        }));
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let err = match run_acquire(&mgr, true, &cancel, &degraded, &progress) {
            Err(e) => e,
            Ok(_) => panic!("本地取消应返回错误"),
        };
        assert!(matches!(err, AppError::Cancelled));
        assert_eq!(degraded.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn snapshot_failed_returns_vss_error_without_degrade() {
        let provider = Arc::new(MockVssProvider::failing("VSS 服务不可用"));
        let (conn, server) = live_conn(provider);
        let launcher = StubLauncher::new(vec![Reply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        let cancel = Arc::new(AtomicBool::new(false));
        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let err = match run_acquire(&mgr, true, &cancel, &degraded, &progress) {
            Err(e) => e,
            Ok(_) => panic!("SnapshotFailed 应返回错误"),
        };
        match err {
            AppError::Vss(msg) => assert!(msg.contains("VSS 服务不可用"), "msg={msg}"),
            other => panic!("期望 AppError::Vss，实际 {other:?}"),
        }
        assert_eq!(degraded.load(Ordering::SeqCst), 0);
        conn.shutdown();
        let _ = server.join().unwrap();
    }
}
```

- [ ] **步骤 2：运行测试验证失败**

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_lease::`

预期：编译失败，报错 `cannot find function acquire_vss_lease_inner` / `cannot find type VssLease` / `cannot find trait LocalSnapshot`。

- [ ] **步骤 3：编写完整实现**

在 `src-tauri/src/vss_lease.rs` 的测试模块**之前**写入以下实现（最终文件 = 本实现 + 步骤 1 的测试模块）：

```rust
//! VSS 快照租约：统一封装本地提权/隐藏 helper 两条快照获取路径与降级决策。
//!
//! `acquire_vss_lease` 在 `spawn_blocking` 内同步调用；返回的 [`VssLease`] 必须
//! 与迁移调用处于同一闭包作用域：声明早于 `migrate_with_snapshot`，drop 晚于它返回，
//! 保证 `device_path()` 在整个迁移期间有效、快照在迁移结束（成功/失败/取消）后释放。

use crate::error::{AppError, AppResult};
use crate::helper::{
    HelperConnection, HelperManager, HelperVssError, ManualLaunchOutcome, RemoteSnapshot,
};
use crate::models::ProgressEvent;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const HELPER_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(60);
const HELPER_RELEASE_GRACE: Duration = Duration::from_secs(5);
const SNAPSHOT_PROGRESS_STAGE: &str = "snapshot";

/// 本地快照资源抽象：生产实现包装 `vss::SnapshotGuard`，单测注入 mock。
pub trait LocalSnapshot {
    fn device_path(&self) -> &str;
}

struct RealLocalSnapshot(crate::vss::SnapshotGuard);

impl LocalSnapshot for RealLocalSnapshot {
    fn device_path(&self) -> &str {
        self.0.device_path()
    }
}

/// 一份已创建、尚未释放的 VSS 快照租约。
pub enum VssLease {
    Local(Box<dyn LocalSnapshot>),
    Helper(HelperVssLease),
}

impl VssLease {
    pub fn device_path(&self) -> &str {
        match self {
            VssLease::Local(snapshot) => snapshot.device_path(),
            VssLease::Helper(lease) => &lease.device_path,
        }
    }
}

/// 远端 helper 快照租约：drop 时向 helper 发 `ReleaseSnapshot` 并等确认。
pub struct HelperVssLease {
    conn: Arc<HelperConnection>,
    session_id: u64,
    device_path: String,
    released: AtomicBool,
}

impl HelperVssLease {
    fn new(conn: Arc<HelperConnection>, remote: RemoteSnapshot) -> Self {
        Self {
            conn,
            session_id: remote.session_id,
            device_path: remote.device_path,
            released: AtomicBool::new(false),
        }
    }
}

impl Drop for HelperVssLease {
    fn drop(&mut self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            self.conn
                .release_snapshot_remote(self.session_id, HELPER_RELEASE_GRACE);
        }
    }
}

/// 获取 VSS 快照租约（生产入口）。
///
/// - `enable_vss == false`：直接 `Ok(None)`，不建快照、不提示降级。
/// - 主进程已提权：本地创建快照（COM 线程亲和，调用线程内创建并持有）。
/// - 未提权：复用存活 helper；无 helper 时拉起（可能弹一次 UAC）。
///   UAC 被取消/已 Declined → `Ok(None)` 并调用 `on_vss_degraded()`；
///   本地取消 → `Err(AppError::Cancelled)`；VSS 自身或 helper 非取消性故障 → `Err(AppError::Vss)`。
#[allow(clippy::too_many_arguments)]
pub fn acquire_vss_lease(
    helper_mgr: &Arc<HelperManager>,
    enable_vss: bool,
    target_path: &Path,
    task_id: &str,
    cancel: &Arc<AtomicBool>,
    on_progress: &dyn Fn(ProgressEvent),
    on_vss_degraded: &dyn Fn(),
) -> AppResult<Option<VssLease>> {
    acquire_vss_lease_inner(
        helper_mgr,
        enable_vss,
        target_path,
        task_id,
        cancel,
        on_progress,
        on_vss_degraded,
        &|volume_root: &str| {
            let guard = crate::vss::create_snapshot(volume_root)?;
            Ok(Box::new(RealLocalSnapshot(guard)) as Box<dyn LocalSnapshot>)
        },
        &|path: &Path| crate::win32::volume_root(path),
    )
}

#[allow(clippy::too_many_arguments)]
fn acquire_vss_lease_inner(
    helper_mgr: &Arc<HelperManager>,
    enable_vss: bool,
    target_path: &Path,
    task_id: &str,
    cancel: &Arc<AtomicBool>,
    on_progress: &dyn Fn(ProgressEvent),
    on_vss_degraded: &dyn Fn(),
    local_create: &dyn Fn(&str) -> AppResult<Box<dyn LocalSnapshot>>,
    volume_root_fn: &dyn Fn(&Path) -> AppResult<String>,
) -> AppResult<Option<VssLease>> {
    if !enable_vss {
        return Ok(None);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::Cancelled);
    }

    if helper_mgr.is_elevated() {
        on_progress(ProgressEvent::new(
            task_id,
            SNAPSHOT_PROGRESS_STAGE,
            0,
            "创建卷影快照（绕过被占用文件）",
        ));
        let vol_root = volume_root_fn(target_path)?;
        let snapshot = local_create(&vol_root)?;
        return Ok(Some(VssLease::Local(snapshot)));
    }

    on_progress(ProgressEvent::new(
        task_id,
        SNAPSHOT_PROGRESS_STAGE,
        0,
        "正在准备管理员卷影快照…",
    ));
    let vol_root = volume_root_fn(target_path)?;

    if let Some(conn) = helper_mgr.get_ready_connection() {
        match conn.create_snapshot_remote(&vol_root, cancel, HELPER_SNAPSHOT_TIMEOUT) {
            Ok(remote) => return Ok(Some(VssLease::Helper(HelperVssLease::new(conn, remote)))),
            Err(HelperVssError::Failed(message)) => {
                return Err(vss_failure_or_cancelled(message, cancel));
            }
            Err(HelperVssError::Cancelled) => return Err(AppError::Cancelled),
            Err(HelperVssError::Disconnected) => {
                log::warn!("[dayu] 复用 helper 创建快照时连接断开，尝试重新拉起");
                helper_mgr.invalidate_connection(&conn, false);
            }
        }
    }

    match helper_mgr.launch_for_manual_scan(cancel) {
        ManualLaunchOutcome::Ready(conn) => {
            match conn.create_snapshot_remote(&vol_root, cancel, HELPER_SNAPSHOT_TIMEOUT) {
                Ok(remote) => Ok(Some(VssLease::Helper(HelperVssLease::new(conn, remote)))),
                Err(HelperVssError::Failed(message)) => {
                    Err(vss_failure_or_cancelled(message, cancel))
                }
                Err(HelperVssError::Cancelled) => Err(AppError::Cancelled),
                Err(HelperVssError::Disconnected) => {
                    log::warn!("[dayu] helper 创建快照时连接断开，本次降级为普通模式迁移");
                    helper_mgr.invalidate_connection(&conn, true);
                    on_vss_degraded();
                    Ok(None)
                }
            }
        }
        ManualLaunchOutcome::Declined => {
            if cancel.load(Ordering::Relaxed) {
                Err(AppError::Cancelled)
            } else {
                on_vss_degraded();
                Ok(None)
            }
        }
        ManualLaunchOutcome::Failed => {
            log::warn!("[dayu] 管理员快照 helper 启动失败");
            Err(AppError::Vss(
                "管理员快照服务启动失败，请重试或取消勾选 VSS".into(),
            ))
        }
        ManualLaunchOutcome::CancelledByLocal => Err(AppError::Cancelled),
    }
}

fn vss_failure_or_cancelled(message: String, cancel: &AtomicBool) -> AppError {
    if cancel.load(Ordering::Relaxed) {
        AppError::Cancelled
    } else {
        log::warn!("[dayu] helper 创建卷影快照失败: {message}");
        AppError::Vss(format!("创建卷影快照失败：{message}"))
    }
}
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_lease::`

预期：7 个测试全部 PASS（`disabled_vss_returns_none_without_degrade`、`elevated_uses_injected_local_snapshot`、`ready_helper_is_reused_without_launching`、`first_launch_creates_snapshot_without_degrade`、`uac_decline_degrades_and_remembers_declined`、`local_cancel_during_uac_returns_cancelled_without_degrade`、`snapshot_failed_returns_vss_error_without_degrade`）。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/vss_lease.rs src-tauri/src/lib.rs
git commit -m "feat(vss): 新增 VssLease 模块统一本地/helper 快照获取与降级分流" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 6：`commands.rs` 接入 `acquire_vss_lease`

**文件：**
- 修改：`src-tauri/src/commands.rs:1-15`、`:135-181`、`:582-700`、`:745-838`

- [ ] **步骤 1：删除旧辅助函数与导入**

删除 `use crate::vss::SnapshotGuard;`（第 8 行）。

在 `use tauri_plugin_window_state::{AppHandleExt, StateFlags};`（第 14 行）之后加常量：

```rust
/// VSS 降级提示文案：UAC 被取消或本次运行已拒绝授权时随 `dayu://vss-degraded` 发送。
const VSS_DEGRADED_REASON: &str =
    "未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）";
```

删除 `ensure_vss_privilege`（原 135-144 行，含注释）与 `build_vss_snapshot`（原 153-181 行，含注释）两个函数。

- [ ] **步骤 2：改写 `start_migrate`**

删除函数开头的 `ensure_vss_privilege(enable_vss)?;`（原第 592 行，含上一行注释“在加锁之前预检…”）。

将 `let app2 = app.clone();` 到 `spawn_blocking(...).await` 前的准备与闭包（原 643-666 行）替换为：

```rust
    let app2 = app.clone();
    let task_cancel = cancel.clone();
    let store = state.store.clone();
    let journal = state.journal.clone();
    let history = state.history.clone();
    let helper_mgr_for_vss = state.helper_manager.clone();
    let task_result = tauri::async_runtime::spawn_blocking(move || {
        let app_for_progress = app2.clone();
        let on_progress = move |e: ProgressEvent| {
            let _ = app_for_progress.emit("dayu://progress", e);
        };
        let app_for_degrade = app2;
        let on_degrade = move || {
            let _ = app_for_degrade.emit(
                "dayu://vss-degraded",
                VssDegradedEvent {
                    reason: VSS_DEGRADED_REASON.to_string(),
                },
            );
        };
        // lease 绑定在内层块作用域内：块结束时先释放快照（远端 ReleaseSnapshot 最多等 5s），
        // 再执行外层的 patch_current_scan / emit dayu://scan-patched。
        let migration_res = {
            let lease = match crate::vss_lease::acquire_vss_lease(
                &helper_mgr_for_vss,
                plan.enable_vss,
                &plan.src,
                &plan.task_id,
                &task_cancel,
                &on_progress,
                &on_degrade,
            ) {
                Ok(l) => l,
                Err(e) => return Err((e, OperationOutcome::unchanged("vss_failed"))),
            };
            let snapshot_device = lease.as_ref().map(|l| l.device_path());
            migrator::migrate_with_snapshot(
                &RealFileOps,
                &store,
                &journal,
                &history,
                &plan,
                &on_progress,
                &task_cancel,
                snapshot_device,
            )
        };
        migration_res
    })
```

- [ ] **步骤 3：改写 `start_restore`**

删除函数开头的 `ensure_vss_privilege(enable_vss)?;`（原第 752 行）。

将 `let task_cancel = cancel.clone();` 到 `spawn_blocking(...).await` 前的准备与闭包（原 788-811 行）替换为：

```rust
    let task_cancel = cancel.clone();
    let store = state.store.clone();
    let journal = state.journal.clone();
    let history = state.history.clone();
    let helper_mgr_for_vss = state.helper_manager.clone();
    let task_result = tauri::async_runtime::spawn_blocking(move || {
        let on_progress = progress_emitter(app2.clone());
        let app_for_degrade = app2;
        let on_degrade = move || {
            let _ = app_for_degrade.emit(
                "dayu://vss-degraded",
                VssDegradedEvent {
                    reason: VSS_DEGRADED_REASON.to_string(),
                },
            );
        };
        let restore_task_id = format!("restore-{}", mig.id);
        // lease 绑定在内层块作用域内：块结束时先释放快照，再执行外层的 invalidate_scan_tree。
        let restore_res = {
            let lease = match crate::vss_lease::acquire_vss_lease(
                &helper_mgr_for_vss,
                enable_vss,
                std::path::Path::new(&mig.target),
                &restore_task_id,
                &task_cancel,
                &on_progress,
                &on_degrade,
            ) {
                Ok(l) => l,
                Err(e) => return Err((e, OperationOutcome::unchanged("vss_failed"))),
            };
            let snapshot_device = lease.as_ref().map(|l| l.device_path());
            migrator::restore_with_snapshot(
                &RealFileOps,
                &store,
                &journal,
                &history,
                &mig,
                &on_progress,
                &task_cancel,
                snapshot_device,
            )
        };
        restore_res
    })
```

- [ ] **步骤 4：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml commands::`

运行：`cargo test --manifest-path src-tauri/Cargo.toml vss_lease::`

预期：全部 PASS，且无 `ensure_vss_privilege`/`build_vss_snapshot` 未使用警告。

- [ ] **步骤 5：Commit**

```powershell
git add src-tauri/src/commands.rs
git commit -m "feat(migrate): 迁移/还原通过 VssLease 复用 helper 快照并支持 UAC 取消降级" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 7：拆除后端旧“重启整个软件”链路

**文件：**
- 修改：`src-tauri/src/commands.rs`（导入 9/14 行；`restart_elevated*`/`take_startup_scan_intent*` 约 923-963 行；测试 1498-1560 行；`AppState` 字面量约 1078、2256 行）
- 修改：`src-tauri/src/lib.rs`（29-32、54-55、65、71-72、122-123、132-157 行）
- 修改：`src-tauri/src/app_state.rs:34-35`
- 修改：`src-tauri/src/win32.rs`（298-320、1024-1081、1180-1186、1908-1934、1966-1980 行）

- [ ] **步骤 1：`commands.rs` 删除旧命令与测试**

1. 删除第 9 行 `use crate::win32::{ElevationOutcome, VolumeError};` 与第 14 行 `use tauri_plugin_window_state::{AppHandleExt, StateFlags};`。
2. 删除从 `#[tauri::command]\npub async fn restart_elevated` 到 `fn take_startup_scan_intent_impl` 结束（原 923-963 行）的全部代码（含 `restart_elevated_impl`、`take_startup_scan_intent`）。
3. 删除测试 `temp_app_state_with_intent`、`take_startup_scan_intent_one_shot_true`、`take_startup_scan_intent_false_on_normal_start`、`take_startup_scan_intent_false_when_none`、`restart_elevated_returns_true_on_launched`、`restart_elevated_returns_err_on_cancelled`、`restart_elevated_returns_err_on_failed`、`restart_elevated_never_exits_process`（原 1498-1560 行）。
4. 在 `temp_app_state`（原 1070-1083 行）与 `state_with`（原 2248-2258 行）的 `AppState { ... }` 字面量中删除 `startup_scan_intent: Arc::new(Mutex::new(Some(false))),` 一行。

- [ ] **步骤 2：`lib.rs` 删除启动意图与旧命令注册**

1. 删除 `is_elevated_scan_start` 函数（原 29-32 行，含文档注释）。
2. 删除 `run()` 中：
   ```rust
   let is_elevated_scan = is_elevated_scan_start(&std::env::args().collect::<Vec<_>>());
   let startup_scan_intent = Arc::new(Mutex::new(Some(is_elevated_scan)));
   ```
   以及 `AppState { ... }` 中的 `startup_scan_intent,` 一行。
3. `tauri_plugin_window_state` 插件上方注释改为：
   ```rust
   // 持久化窗口尺寸/最大化状态，下次启动时恢复。
   ```
4. `generate_handler!` 中删除 `commands::restart_elevated,` 与 `commands::take_startup_scan_intent,` 两行。
5. 删除 `mod tests` 中的 `parse_elevated_scan_flag_present`、`parse_elevated_scan_flag_absent`、`parse_elevated_scan_flag_mixed` 三个测试（保留 `reports_pending_recovery_once_with_pending_count`）。

- [ ] **步骤 3：`app_state.rs` 删除字段**

删除 `AppState` 中的字段及注释（原 34-35 行）：

```rust
    /// 启动时的一次性提权扫描意图：None=未取过、Some(true)=提权启动应自动扫描、Some(false)=非提权或已取过
    pub startup_scan_intent: Arc<Mutex<Option<bool>>>,
```

- [ ] **步骤 4：`win32.rs` 删除旧提权封装**

1. 删除 `ElevationOutcome` 枚举及其 `Display` 实现（原 298-320 行，含文档注释）。
2. 删除 `// ===== UAC 提权封装 =====` 小节中的 `classify_shell_result` 与 `request_elevation`（原 1024-1081 行）。`open_directory` 及其 `ShellExecuteW` 用法保留不动。
3. 删除非 Windows 平台的 `request_elevation` stub（原 1180-1186 行）。
4. 删除测试 `classify_shell_result_success`、`classify_shell_result_cancelled`、`classify_shell_result_failed`（原 1908-1934 行）与 `request_elevation_manual_gate`（原 1966-1980 行，含文档注释）。

- [ ] **步骤 5：运行测试验证通过**

运行：`cargo test --manifest-path src-tauri/Cargo.toml`

预期：全量 Rust 单测 PASS，无未使用导入/死代码警告（若出现 `unused import`，按编译提示删除对应 `use` 项）。

- [ ] **步骤 6：Commit**

```powershell
git add src-tauri/src/commands.rs src-tauri/src/lib.rs src-tauri/src/app_state.rs src-tauri/src/win32.rs
git commit -m "refactor: 拆除重启窗口提权链路，迁移快照改由 helper 承担" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 8：前端 IPC 类型、事件与迁移 store

**文件：**
- 修改：`src/ipc/types.ts`、`src/ipc/events.ts`、`src/stores/migrate.ts`
- 测试：`src/stores/migrate.test.ts`

- [ ] **步骤 1：编写失败的 store 测试**

将 `src/stores/migrate.test.ts` 整体替换为：

```ts
// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { useMigrateStore } from './migrate'

const mocks = vi.hoisted(() => ({
  precheckMigrate: vi.fn(),
  startMigrate: vi.fn(),
  cancelMigrate: vi.fn(),
  onProgress: vi.fn(),
  onVssDegraded: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    precheckMigrate: mocks.precheckMigrate,
    startMigrate: mocks.startMigrate,
    cancelMigrate: mocks.cancelMigrate,
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress,
  onVssDegraded: mocks.onVssDegraded,
}))

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  mocks.precheckMigrate.mockResolvedValue({
    ok: true,
    warnings: [],
    blockers: [],
    sourceSizeBytes: 1024,
    targetFreeBytes: 2048,
    vssAvailable: false,
  })
  mocks.startMigrate.mockResolvedValue({ status: 'active' })
  mocks.onProgress.mockResolvedValue(vi.fn())
  mocks.onVssDegraded.mockResolvedValue(vi.fn())
})

describe('migrate store', () => {
  it('clears the previous migration result and progress when prechecking a new source', async () => {
    const store = useMigrateStore()
    store.progress = {
      taskId: 'task-previous',
      stage: 'cleaning',
      percent: 100,
      message: '迁移完成',
    }
    store.result = { ok: true, message: '迁移完成' }

    await store.precheck('D:\\new-source')

    expect(mocks.precheckMigrate).toHaveBeenCalledWith('D:\\new-source')
    expect(store.progress).toBeNull()
    expect(store.result).toBeNull()
    expect(store.report?.ok).toBe(true)
  })

  it('收到 vss-degraded 事件时关闭 VSS、保留预检上下文并在结果中标注未使用快照', async () => {
    mocks.precheckMigrate.mockResolvedValue({
      ok: true,
      warnings: [],
      blockers: [],
      sourceSizeBytes: 1024,
      targetFreeBytes: 2048,
      vssAvailable: true,
    })
    let degradedHandler: ((event: { reason: string }) => void) | null = null
    mocks.onVssDegraded.mockImplementation(async (handler: (event: { reason: string }) => void) => {
      degradedHandler = handler
      return vi.fn()
    })
    let resolveMigrate: (value: { status: string }) => void = () => {}
    mocks.startMigrate.mockReturnValue(new Promise((resolve) => { resolveMigrate = resolve }))

    const store = useMigrateStore()
    await store.precheck('C:\\src')
    expect(store.enableVss).toBe(true)
    expect(store.report?.ok).toBe(true)

    const pending = store.run('m-1', 'C:\\src', null)
    await flushPromises()
    expect(degradedHandler).not.toBeNull()
    degradedHandler!({ reason: '未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）' })
    await flushPromises()

    expect(store.enableVss).toBe(false)
    expect(store.vssNotice).toContain('未获得快照管理员授权')
    expect(store.report?.ok).toBe(true)

    resolveMigrate({ status: 'active' })
    await pending
    expect(store.result?.ok).toBe(true)
    expect(store.result?.message).toContain('未使用 VSS 快照')
  })

  it('无降级事件时保留 VSS 且结果不附带降级说明', async () => {
    mocks.precheckMigrate.mockResolvedValue({
      ok: true,
      warnings: [],
      blockers: [],
      sourceSizeBytes: 1024,
      targetFreeBytes: 2048,
      vssAvailable: true,
    })
    mocks.startMigrate.mockResolvedValue({ status: 'old_pending_delete' })
    const store = useMigrateStore()
    await store.precheck('C:\\src')
    await store.run('m-2', 'C:\\src', null)

    expect(mocks.startMigrate).toHaveBeenCalledWith('m-2', 'C:\\src', null, true)
    expect(store.enableVss).toBe(true)
    expect(store.result?.message).toContain('旧目录未移入回收站')
    expect(store.result?.message).not.toContain('未使用 VSS 快照')
  })

  it('cleanup 同时取消进度与降级事件监听', async () => {
    const progressUnlisten = vi.fn()
    const vssUnlisten = vi.fn()
    mocks.onProgress.mockResolvedValue(progressUnlisten)
    mocks.onVssDegraded.mockResolvedValue(vssUnlisten)
    const store = useMigrateStore()
    await store.run('m-3', 'C:\\src', null)
    store.cleanup()
    expect(progressUnlisten).toHaveBeenCalledTimes(1)
    expect(vssUnlisten).toHaveBeenCalledTimes(1)
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/stores/migrate.test.ts`

预期：FAIL，报错 `Cannot read properties of undefined (reading 'mockResolvedValue')` / `store.vssNotice` 为 `undefined`（events 模块没有 `onVssDegraded`，store 无 `vssNotice`）。

- [ ] **步骤 3：实现类型、事件与 store**

`src/ipc/types.ts` 在 `ProgressEvent` 接口之后加入：

```ts
export interface VssDegradedEvent {
  reason: string
}
```

`src/ipc/events.ts` 顶部类型导入加入 `VssDegradedEvent`：

```ts
import type {
  ProgressEvent, ScanInvalidatedEvent, ScanPatchedEvent, ScanProgressEvent, VssDegradedEvent,
} from './types'
```

文件末尾追加：

```ts
export async function onVssDegraded(
  cb: (event: VssDegradedEvent) => void,
): Promise<UnlistenFn> {
  return listen<VssDegradedEvent>('dayu://vss-degraded', (event) => cb(event.payload))
}
```

`src/stores/migrate.ts` 整体替换为：

```ts
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { ipc } from '../ipc/invoke'
import { onProgress, onVssDegraded } from '../ipc/events'
import type { PrecheckReport, ProgressEvent } from '../ipc/types'
import { logger } from '../ipc/log'

export const useMigrateStore = defineStore('migrate', () => {
  const report = ref<PrecheckReport | null>(null)
  const prechecking = ref(false)
  const error = ref<string | null>(null)
  const running = ref(false)
  const cancelling = ref(false)
  const progress = ref<ProgressEvent | null>(null)
  const result = ref<{ ok: boolean; message: string } | null>(null)
  // VSS 开关：Windows 上 precheck.vssAvailable 恒为 true（快照由隐藏 helper 创建），
  // 默认勾选；非 Windows 预览为 false 时锁定为 false。
  const enableVss = ref(false)
  // 本次迁移是否因 UAC 被取消/已拒绝授权而降级为普通模式，用于结果文案拼接。
  const vssNotice = ref<string | null>(null)
  const lastDegradedInRun = ref(false)
  let unlisten: (() => void) | null = null
  let unlistenVss: (() => void) | null = null
  let activeTaskId: string | null = null

  async function precheck(src: string) {
    prechecking.value = true
    error.value = null
    report.value = null
    // A new source directory starts a distinct migration flow.
    progress.value = null
    result.value = null
    vssNotice.value = null
    lastDegradedInRun.value = false
    try {
      report.value = await ipc.precheckMigrate(src)
      enableVss.value = report.value.vssAvailable
    }
    catch (e) {
      logger.error(`迁移预检失败: ${String(e)}`)
      error.value = String(e)
    }
    finally { prechecking.value = false }
  }

  async function initListener(taskId: string) {
    unlisten?.()
    unlistenVss?.()
    unlisten = null
    unlistenVss = null
    activeTaskId = taskId
    unlisten = await onProgress((event) => {
      if (event.taskId === activeTaskId) progress.value = event
    })
    unlistenVss = await onVssDegraded((event) => {
      // 迟到事件不污染下一次预检/迁移界面
      if (!running.value) return
      lastDegradedInRun.value = true
      enableVss.value = false
      vssNotice.value = event.reason
    })
  }

  async function run(migrationId: string, src: string, presetId: string | null) {
    if (running.value) return
    running.value = true
    cancelling.value = false
    progress.value = null
    result.value = null
    vssNotice.value = null
    lastDegradedInRun.value = false
    try {
      await initListener(`task-${migrationId}`)
      const migration = await ipc.startMigrate(migrationId, src, presetId, enableVss.value)
      const suffix = lastDegradedInRun.value ? '（本次未使用 VSS 快照）' : ''
      result.value = migration.status === 'old_pending_delete'
        ? { ok: true, message: `迁移完成；旧目录未移入回收站，已保留等待清理。${suffix}` }
        : { ok: true, message: `迁移完成${suffix}` }
    } catch (e) {
      logger.error(`迁移失败: ${String(e)}`)
      result.value = { ok: false, message: String(e) }
    } finally {
      running.value = false
      cancelling.value = false
    }
  }

  async function cancel() {
    if (!running.value || cancelling.value) return
    cancelling.value = true
    try { await ipc.cancelMigrate() }
    catch (e) {
      logger.warn(`取消迁移失败: ${String(e)}`)
      result.value = { ok: false, message: String(e) }
      cancelling.value = false
    }
  }

  function cleanup() {
    activeTaskId = null
    unlisten?.()
    unlisten = null
    unlistenVss?.()
    unlistenVss = null
  }
  return { report, prechecking, error, running, cancelling, progress, result, enableVss, vssNotice, precheck, run, cancel, cleanup }
})
```

- [ ] **步骤 4：运行测试验证通过**

运行：`pnpm exec vitest run src/stores/migrate.test.ts`

预期：4 个测试全部 PASS。

- [ ] **步骤 5：Commit**

```powershell
git add src/ipc/types.ts src/ipc/events.ts src/stores/migrate.ts src/stores/migrate.test.ts
git commit -m "feat(ui): 迁移 store 监听 VSS 降级事件并展示提示" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 9：前端视图改造与旧重启链路测试清理

**文件：**
- 修改：`src/views/MigrateView.vue`
- 创建：`src/views/MigrateView.test.ts`
- 修改：`src/App.vue`、`src/ipc/invoke.ts`
- 修改：`src/App.test.ts`、`src/stores/scan.test.ts`、`src/views/ScanView.test.ts`

- [ ] **步骤 1：编写失败的视图测试**

创建 `src/views/MigrateView.test.ts`：

```ts
// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'

const mocks = vi.hoisted(() => ({
  precheckMigrate: vi.fn(),
  startMigrate: vi.fn(),
  cancelMigrate: vi.fn(),
  onProgress: vi.fn(),
  onVssDegraded: vi.fn(),
  push: vi.fn(),
}))

vi.mock('../ipc/invoke', () => ({
  ipc: {
    precheckMigrate: mocks.precheckMigrate,
    startMigrate: mocks.startMigrate,
    cancelMigrate: mocks.cancelMigrate,
  },
}))
vi.mock('../ipc/events', () => ({
  onProgress: mocks.onProgress,
  onVssDegraded: mocks.onVssDegraded,
}))
vi.mock('vue-router', () => ({
  useRoute: () => ({ query: { src: 'C:\\src' } }),
  useRouter: () => ({ push: mocks.push }),
}))

import MigrateView from './MigrateView.vue'
import { useMigrateStore } from '../stores/migrate'

beforeEach(() => {
  setActivePinia(createPinia())
  vi.clearAllMocks()
  mocks.precheckMigrate.mockResolvedValue({
    ok: true,
    warnings: [],
    blockers: [],
    sourceSizeBytes: 1024,
    targetFreeBytes: 2048,
    vssAvailable: true,
  })
  mocks.onProgress.mockResolvedValue(vi.fn())
  mocks.onVssDegraded.mockResolvedValue(vi.fn())
})

describe('MigrateView', () => {
  it('不再渲染以管理员重启按钮，启用 VSS 时提示授权不会重启软件', async () => {
    const wrapper = mount(MigrateView)
    await flushPromises()

    expect(wrapper.text()).not.toContain('以管理员重启')
    expect(wrapper.find('.vss-unavailable').exists()).toBe(false)
    expect(wrapper.text()).toContain('首次启用快照可能弹出一次系统管理员授权')
    expect(wrapper.text()).toContain('不会重启软件')
  })

  it('存在 vssNotice 时渲染降级提示横幅', async () => {
    const wrapper = mount(MigrateView)
    await flushPromises()

    const store = useMigrateStore()
    store.vssNotice = '未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）'
    await flushPromises()

    const banner = wrapper.find('.notice-warn')
    expect(banner.exists()).toBe(true)
    expect(banner.text()).toContain('未获得快照管理员授权')
  })
})
```

在 `src/App.test.ts` 中：
1. `mocks` 中把 `takeStartupScanIntent: vi.fn(),` 改为 `scanDrive: vi.fn(),`。
2. `vi.mock('./ipc/invoke', ...)` 改为：
   ```ts
   vi.mock('./ipc/invoke', () => ({
     ipc: { scanDrive: mocks.scanDrive },
   }))
   ```
3. `beforeEach` 中把 `mocks.takeStartupScanIntent.mockReset().mockResolvedValue(false)` 改为 `mocks.scanDrive.mockReset()`。
4. 在 `describe('App 关闭窗口确认', ...)` 之后新增：

```ts
describe('App 启动行为', () => {
  it('挂载后不自动发起扫描 IPC', async () => {
    await mountApp()
    expect(mocks.scanDrive).not.toHaveBeenCalled()
  })
})
```

- [ ] **步骤 2：运行测试验证失败**

运行：`pnpm exec vitest run src/views/MigrateView.test.ts src/App.test.ts`

预期：FAIL，`MigrateView` 仍渲染“以管理员重启”按钮且无 `.notice-warn`；`App` 挂载时仍调用 `takeStartupScanIntent`（mock 的 ipc 无该函数会抛错并写入 `scanStore.error`）。

- [ ] **步骤 3：改造 `MigrateView.vue`**

`<script setup>` 中删除 `import { ipc } from '../ipc/invoke'`，删除：

```ts
const elevating = ref(false)
async function restartElevated() {
  elevating.value = true
  try { await ipc.restartElevated() }
  catch (e) { store.error = String(e) }
  finally { elevating.value = false }
}
```

同时把 `import { onMounted, onUnmounted, ref } from 'vue'` 改为 `import { onMounted, onUnmounted } from 'vue'`。

模板中 `v-if="store.error"` 行下方加一行：

```html
      <div v-if="store.vssNotice" class="notice notice-warn">{{ store.vssNotice }}</div>
```

将 `.vss-option` 内原 68-81 行替换为：

```html
        <div class="vss-option">
          <label class="vss-check" :class="{ disabled: !store.report.vssAvailable }">
            <input type="checkbox" v-model="store.enableVss" :disabled="!store.report.vssAvailable" />
            <span>启用 VSS 卷影快照（绕过被占用文件）</span>
          </label>
          <p v-if="!store.report.vssAvailable" class="vss-hint">当前环境不支持 VSS 快照</p>
          <template v-else-if="store.enableVss">
            <p class="vss-warn">⚠ 迁移期间请勿修改源目录：快照创建后、改名前的改动不会进入迁移结果。</p>
            <p class="vss-hint">首次启用快照可能弹出一次系统管理员授权；授权仅在后台完成，不会重启软件。</p>
          </template>
        </div>
```

样式：删除 `.vss-unavailable { ... }` 一行，新增：

```css
.vss-hint { margin: 6px 0 0; color: var(--text-tertiary); font-size: 11px; line-height: 1.5; }
.notice-warn { color: #a96800; background: #fff3d8; border: 1px solid #f0d9a8; }
```

- [ ] **步骤 4：改造 `App.vue` 与 `ipc/invoke.ts`**

`src/App.vue`：删除 `import { ipc } from './ipc/invoke'`；`onMounted` 中删除整个 `try { if (await ipc.takeStartupScanIntent()) ... } catch ...` 块，保留 `await scanStore.initialize()` 与 `checkForUpdates(true).catch(() => {})`。

`src/ipc/invoke.ts`：删除以下两行：

```ts
  restartElevated: () => invoke<boolean>('restart_elevated'),
  takeStartupScanIntent: () => invoke<boolean>('take_startup_scan_intent'),
```

- [ ] **步骤 5：清理旧 mock**

`src/stores/scan.test.ts`：
1. `mocks` 中删除 `restartElevated: vi.fn(),` 与 `takeStartupScanIntent: vi.fn(),`。
2. `beforeEach` 中删除 `mocks.restartElevated.mockReset().mockResolvedValue(true)`。
3. 测试 `收到 needs_elevation 时不弹窗不重启…` 中删除 `expect(mocks.restartElevated).not.toHaveBeenCalled()`。
4. 测试 `连续返回 needs_elevation 时也只按 filesystem 降级…` 中删除 `expect(mocks.restartElevated).not.toHaveBeenCalled()`。

`src/views/ScanView.test.ts`：
1. `mocks` 中删除 `restartElevated: vi.fn(),` 与 `takeStartupScanIntent: vi.fn(),`。
2. `vi.mock('../ipc/invoke', ...)` 的 `ipc` 对象中删除 `restartElevated: mocks.restartElevated,` 与 `takeStartupScanIntent: mocks.takeStartupScanIntent,`。
3. `beforeEach` 中删除 `mocks.restartElevated.mockReset().mockResolvedValue(true)` 与 `mocks.takeStartupScanIntent.mockReset().mockResolvedValue(false)`。

- [ ] **步骤 6：运行测试与构建验证通过**

运行：`pnpm exec vitest run src/views/MigrateView.test.ts src/App.test.ts src/stores/scan.test.ts src/views/ScanView.test.ts`

运行：`pnpm test`

运行：`pnpm build`

预期：全部 PASS，`vue-tsc --noEmit && vite build` 成功。

- [ ] **步骤 7：Commit**

```powershell
git add src/views/MigrateView.vue src/views/MigrateView.test.ts src/App.vue src/ipc/invoke.ts src/App.test.ts src/stores/scan.test.ts src/views/ScanView.test.ts
git commit -m "feat(ui): 迁移页移除管理员重启入口，展示 VSS 降级提示并清理旧链路" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```

---

### 任务 10：真实 helper 二进制 VSS 集成测试与全量回归

**文件：**
- 修改：`src-tauri/tests/mft_helper_process.rs`（顶部导入与文件末尾新增测试）

- [ ] **步骤 1：添加集成测试**

`src-tauri/tests/mft_helper_process.rs` 顶部导入改为：

```rust
use dayu_disk_manager_lib::helper::{
    complete_host_handshake, read_frame, write_frame, HelperScanOutcome, HelperToHost, HostToHelper,
};
use dayu_disk_manager_lib::models::ScanSource;
use dayu_disk_manager_lib::vss::shadow_path;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
```

文件末尾追加：

```rust
fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(cond(), "等待条件超时 ({timeout:?})");
}

#[test]
fn real_helper_creates_and_releases_vss_snapshot() {
    // 手动门控（用户确认）：真实快照占用卷影配额（Volsnap 可能驱逐既有持久还原点），
    // 且强杀回收段实测需等 Windows VSS 约 6 分钟清理 "Auto recovered" 快照。
    if std::env::var("DAYU_MANUAL_VSS_TEST").ok().as_deref() != Some("1") {
        eprintln!("[skip] 设置 DAYU_MANUAL_VSS_TEST=1 并以管理员运行以启用真实 VSS 集成测试");
        return;
    }
    if !dayu_disk_manager_lib::win32::is_elevated_current() {
        eprintln!("[skip] 非管理员环境跳过真实 VSS helper 集成测试");
        return;
    }
    let cwd = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let token = uuid::Uuid::new_v4().to_string();
    let pid = std::process::id();

    let mut child = spawn_helper(port, &token, pid, cwd.path());
    let mut stream = accept_with_timeout(&listener, Duration::from_secs(10));
    drop(listener);
    complete_host_handshake(&mut stream, &token, Duration::from_secs(5)).unwrap();

    // 1) 创建快照：主测试进程（普通权限）可直接读取快照中的系统目录。
    write_frame(
        &mut stream,
        &HostToHelper::CreateSnapshot {
            session_id: 7,
            volume_root: r"C:\".to_string(),
        },
    )
    .unwrap();
    let device = match read_host_msg(&mut stream, Duration::from_secs(60)) {
        HelperToHost::SnapshotReady {
            session_id: 7,
            device_path,
        } => device_path,
        other => panic!("期望 SnapshotReady，实际 {other:?}"),
    };
    assert!(
        device.contains("HarddiskVolumeShadowCopy"),
        "设备路径异常: {device}"
    );
    let mapped = shadow_path(&device, Path::new(r"C:\Windows"));
    let entries = std::fs::read_dir(&mapped).expect("应能通过快照读取 C:\\Windows");
    assert!(entries.count() > 0, "快照中的 C:\\Windows 不应为空");

    // 显式释放：收到 SnapshotReleased 后快照路径不可再访问。
    write_frame(
        &mut stream,
        &HostToHelper::ReleaseSnapshot { session_id: 7 },
    )
    .unwrap();
    match read_host_msg(&mut stream, Duration::from_secs(30)) {
        HelperToHost::SnapshotReleased { session_id: 7 } => {}
        other => panic!("期望 SnapshotReleased，实际 {other:?}"),
    }
    wait_until(Duration::from_secs(10), || !mapped.exists());

    // 2) 强杀 helper 进程：Windows VSS 服务自动回收非持久快照。
    write_frame(
        &mut stream,
        &HostToHelper::CreateSnapshot {
            session_id: 8,
            volume_root: r"C:\".to_string(),
        },
    )
    .unwrap();
    let device2 = match read_host_msg(&mut stream, Duration::from_secs(60)) {
        HelperToHost::SnapshotReady {
            session_id: 8,
            device_path,
        } => device_path,
        other => panic!("期望 SnapshotReady，实际 {other:?}"),
    };
    let mapped2 = shadow_path(&device2, Path::new(r"C:\Windows"));
    assert!(mapped2.exists(), "第二个快照应可访问");
    child.kill().expect("强杀 helper 进程失败");
    let _ = child.wait();
    // 实测 Windows 11 VSS：强杀后快照先进入 "Auto recovered"，约 5~6 分钟后由 VSS 服务异步回收。
    wait_until(Duration::from_secs(480), || !mapped2.exists());
}
```

- [ ] **步骤 2：运行集成测试**

运行（默认门控路径，快速验证跳过逻辑）：`cargo test --manifest-path src-tauri/Cargo.toml --test mft_helper_process real_helper_creates_and_releases_vss_snapshot -- --nocapture`
预期：打印 `[skip]` 后直接 PASS。

可选完整真实 VSS 路径（需用户手动授权、管理员环境，耗时约 6 分钟且占用卷影配额）：`$env:DAYU_MANUAL_VSS_TEST=1; cargo test --manifest-path src-tauri/Cargo.toml --test mft_helper_process real_helper_creates_and_releases_vss_snapshot -- --nocapture`

- [ ] **步骤 3：全量回归**

依次运行：

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --release --manifest-path src-tauri/Cargo.toml
pnpm test
pnpm build
```

预期：四条命令全部成功退出；Rust 无警告失败项，Vitest 全部 PASS，`vue-tsc` 与 `vite build` 成功。

- [ ] **步骤 4：Commit**

```powershell
git add src-tauri/tests/mft_helper_process.rs
git commit -m "test(helper): 真实二进制 VSS 快照创建/读取/释放/强杀回收集成测试" -m "Co-Authored-By: Claude Code <noreply@anthropic.com>"
git push origin dev
```
