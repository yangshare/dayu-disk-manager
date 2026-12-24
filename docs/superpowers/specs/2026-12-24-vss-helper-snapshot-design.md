# 迁移 VSS 快照由隐藏 Helper 建、主进程原地迁移设计规格

日期：2026-12-24
分支：dev
前置规格：`docs/superpowers/specs/2026-12-23-mft-helper-design.md`（隐藏提权 MFT helper 已上线并验证）

## 1. 背景与问题

### 1.1 用户现场（2026-12-24 复现，进程与日志实证）

用户在非管理员启动的软件里完成 MFT 扫描、选定目录进入迁移页 `/migrate?src=...`，点击 VSS 区域的【以管理员重启】按钮后出现“整个软件重新加载、重新扫描 C 盘”的糟糕体验。

现场证据（`C:\Users\Administrator\AppData\Local\dayu-disk-manager\logs\dayu.log` 与 `Win32_Process`）：

- 12:06:23 启动的普通实例 `dayu-disk-manager.exe`（PID 30320）**仍然存在未退出**（`restart_elevated` 只拉起新进程，旧窗口未销毁），桌面同时存在两个软件实例。
- 13:33:57 点击按钮后拉起新进程 `dayu-disk-manager.exe --elevated-scan`（PID 26460）：
  - 新窗口从 `/` 挂载并 redirect 到 `/scan`，原迁移页 `src`、`presetId`、预检报告全部丢失；
  - `src/App.vue:45` 的 `if (await ipc.takeStartupScanIntent()) await scanStore.scan('mft')` 自动触发全盘 MFT 扫描；
  - 日志显示该机器 MFT 枚举仅需 0.4s，但标注阶段（`annotate_graph_with_progress` 中 `junction_exists` 探测 + 迁移目标 `dir_size`）耗时 **208～362 秒（3.5～6 分钟）**，导致新窗口长时间卡在扫描页。

### 1.2 关键事实（已在本机用探针实测验证）

1. **迁移本身不需要管理员权限**：`migrator::migrate_with_snapshot` 中，读源经 `SrcResolver.read()`，写源（`rename`、`create_junction`、`to_recycle_bin`）恒用原始路径。普通用户对用户目录做这些操作无需管理员权限。唯一要求管理员权限的是**创建 VSS 快照**（`CoCreateInstance` / `CreateVssBackupComponentsInternal`）。
2. **VSS 快照可以由提权进程创建、普通权限进程读取**（本机已实测）：用 `OpenProcessToken` + `CreateRestrictedToken`（Administrators 置 Deny-Only）+ `SetTokenInformation(TokenIntegrityLevel, Medium)` 构造标准 UAC 非提升 token 启动子进程，子进程成功读取了提权进程创建的 `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopyN\...` 下的测试文件（`CHILD_READ_OK`）。VSS 限制的是创建/删除快照需管理员，读取快照内容无需管理员。
3. **快照路径兼容现有复制链路**：`shadow_path` 生成 `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopyN\<rel>`；`win32::to_long_path` 对 `\\?\` 开头路径原样返回；`file_ops.rs` 用 `std::fs::read_dir` 遍历、无 `canonicalize`，不会改写设备路径。该路径在现有 VSS 迁移代码中已在用。
4. **迁移成功后不重扫 C 盘**：现有 `start_migrate` 成功后走 `migrate_scan_update` → `patch_current_scan` 局部补丁更新 `state.current_scan` 并 emit `dayu://scan-patched`，前端 `scan.ts` 的 `handlePatched` 原地更新树。只有局部补丁未命中时才退回整树失效。

## 2. 目标与非目标

### 目标

- 非管理员运行软件时，在迁移页勾选 VSS 点“确认迁移”，**主窗口绝不关闭、不新建界面、不重启、不重新加载路由、不丢失 `src`/预检/扫描树上下文**。
- VSS 快照由提权后台 helper 创建，主进程（普通权限）直接从快照路径复制迁移；若扫描阶段已拉起存活 helper 则**零 UAC 弹窗**直接复用；否则仅在需要时弹一次 UAC。
- UAC 点“取消/否”（或本次运行已 `Declined`）时：**同一次迁移内自动改用非 VSS 普通模式原地迁移**，并在当前迁移页给出明确提示、取消勾选 VSS（本次运行内后续迁移不再弹 UAC）。普通模式若因文件占用失败，错误留在当前页展示。
- 迁移结束（成功、失败、取消）后快照必被释放；主进程崩溃/被强杀、helper 断连、超时等异常情况下快照也不会永久泄漏。
- 拆除会“重启整个软件窗口”的旧提权链路（`restart_elevated`、`--elevated-scan`、`take_startup_scan_intent`），避免任何入口误触发重启重扫。
- 迁移成功后保持现有局部补丁（`patch_current_scan`）更新扫描树，不主动重扫 C 盘。

### 非目标（YAGNI）

- 不把文件复制、目录改名、建 junction、写 `migrations.json` / `journal` / `history` 搬进提权 helper——这些仍在普通权限主进程完成，helper 权限与职责严格最小化。
- 不优化 MFT `annotate_graph_with_progress` 标注阶段本身的耗时（单独问题，本次不改动扫描标注算法）。
- 不改动 `cancel_migrate` / `cancel_scan` 的同步立即返回语义。

## 3. 总体架构与数据流

```
用户点击“确认迁移”（勾选 VSS）
        │  ipc.startMigrate(migrationId, src, presetId, enableVss=true)   【IPC 签名不变】
        ▼
commands::start_migrate（当前迁移页对应命令，全局 cancel_token 槽位锁互斥）
        │  spawn_blocking 闭包内（全程不跨 await 持 std Mutex）：
        ▼
acquire_vss_lease(...)
  ├─ state.helper_manager.is_elevated() == true
  │     → 本地 vss::create_snapshot(&vol_root) → VssLease::Local(SnapshotGuard)
  │
  └─ 主进程未提权
        ├─ 已 Declined → 直接返回 FallbackNoVss（不调 launcher，不弹 UAC）
        ├─ 有存活 Ready helper → 直接发 CreateSnapshot
        └─ 无存活 helper → mgr.launch_for_manual_scan(&cancel)（可能弹 1 次 UAC）
                              ├─ Ready(conn) → 发 CreateSnapshot
                              ├─ Declined / Failed → 返回 FallbackNoVss
                              └─ CancelledByLocal → 返回 AppError::Cancelled

acquire_vss_lease 返回：
  ├─ Ready(VssLease)          → snapshot_device = lease.device_path()
  └─ FallbackNoVss            → snapshot_device = None，并触发 on_vss_degraded() 回调
                                （commands 层 emit dayu://vss-degraded 事件）

migrator::migrate_with_snapshot(..., snapshot_device: Option<&str>)   【签名改为 Option<&str>】
  → 读源走 SrcResolver(snapshot_device)，写源/建链/记录全在主进程本地执行
  → 迁移函数返回后，VssLease 才 drop（本地 Drop SnapshotGuard / 远端发 ReleaseSnapshot 并等确认）

前端 migrateStore 收到 dayu://vss-degraded：
  → enableVss = false、vssNotice = "未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）"
  → 迁移页顶部展示提示横幅；若最终迁移成功，result.message 附带“（未使用 VSS 快照）”
  → precheck / report / 路由 / scanStore 树全部保留不动
```

## 4. 组件设计

### 4.1 VSS 路径与预检调整（`safety.rs`、`commands.rs`、`vss.rs`）

- `safety.rs` 的 `precheck`：
  - `vss_available` 改为 `#[cfg(windows)] true`（`#[cfg(not(windows))] false`），不再绑定 `is_elevated_current()`。非 Windows 与现有行为一致为 `false`。
  - `src-tauri/src/models.rs` 的 `PrecheckReport.vss_available` 字段名与类型不变，前端 TS 类型不变。
- 删除 `commands.rs` 的 `ensure_vss_privilege` 函数及其在 `start_migrate`、`start_restore` 中的调用（连同相关单测）。
- 删除 `commands.rs` 原 `build_vss_snapshot` 中的“本地建快照”耦合，改为新的 `acquire_vss_lease`（见 4.4）。`start_migrate` 与 `start_restore` 共用 `acquire_vss_lease`（`start_restore` 传 `&mig.target` 所在卷根）。
- `vss.rs` 的 `map_hresult` 中 `0x80070005` 文案改为 `"VSS 操作「{op}」被拒绝访问：需要管理员权限授权"`（去掉“请以管理员身份重新启动本程序”的引导）。
- `commands.rs` 的 `volume_root` 解析逻辑（`crate::win32::volume_root(path)`）继续用于计算 `volume_root`（如 `C:\`）。

### 4.2 `migrator.rs` 参数调整

- `migrate_with_snapshot` 与 `restore_with_snapshot` 的最后一个参数由 `snapshot: Option<SnapshotGuard>` 改为 `snapshot_device: Option<&str>`：
  - `migrate_with_snapshot` 中：`let resolver = SrcResolver::new(&plan.src, snapshot_device);`
  - `restore_with_snapshot` 中：`let resolver = SrcResolver::new(&target, snapshot_device);`
  - `migrator.rs` 顶部不再 `use crate::vss::SnapshotGuard`（保留 `shadow_path` 供 `SrcResolver` 使用）。
  - `migrate()` 与 `restore()` 包装函数传 `None`，签名不变。所有现有 `migrator` 单测无需改动（它们本就传 `None` 或使用 `SrcResolver`）。
- 快照生命期由调用方保证：`acquire_vss_lease` 返回的 `VssLease` 绑定在 `spawn_blocking` 闭包的局部变量上，声明早于 `migrate_with_snapshot` 调用、drop 晚于它返回，因此 `device_path` 在整个迁移期间始终有效、快照始终存在。

### 4.3 Helper 协议扩展（`src-tauri/src/helper.rs`）

所有新枚举变体在 `#[serde(tag = "kind", rename_all = "snake_case")]` 下**全部使用单元或结构体变体**（不使用 newtype 变体）：

```rust
pub enum HostToHelper {
    // ...原有 Welcome / Scan / Cancel / Ping / Shutdown 不变
    CreateSnapshot { session_id: u64, volume_root: String },
    ReleaseSnapshot { session_id: u64 },
}

pub enum HelperToHost {
    // ...原有 Hello / Ready / Progress / ScanResult / Pong 不变
    SnapshotReady { session_id: u64, device_path: String },
    SnapshotFailed { session_id: u64, message: String },
    SnapshotReleased { session_id: u64 },
}
```

**安全约束**：

- `volume_root` 严格校验（`is_valid_local_volume_root(&str) -> bool`）：长度恰为 3 字节，第 1 字符为 ASCII 字母，后两位为 `:\` 或 `:/`（统一转成 `<大写盘符>:\`）。拒绝一切非盘根路径（UNC、子目录、相对路径、`\\?\` 等）。不满足直接回 `SnapshotFailed`。
- 每个 `session_id` 只属于当前这一条已认证 helper 连接；`ReleaseSnapshot` 只能释放本连接内已登记的 `session_id`（未登记的 `session_id` 幂等忽略，不报错）。
- 同一连接最多同时持有 `MAX_VSS_SESSIONS = 4` 个活跃快照；超出时回 `SnapshotFailed { message: "并发快照会话已达上限" }`。
- 若收到与现有活跃会话相同 `session_id` 的 `CreateSnapshot`：拒绝并回 `SnapshotFailed`（`session_id` 冲突），不破坏已有快照。

### 4.4 Helper 端快照会话生命周期（线程亲和与兜底回收）

新增可注入 trait，便于单测不碰真实 COM/VSS 服务：

```rust
pub trait VssSnapshotProvider: Send + Sync {
    fn create(&self, volume_root: &str) -> Result<Box<dyn SnapshotResource>, String>;
}

pub trait SnapshotResource: Send {
    fn device_path(&self) -> &str;
    // 不提供显式 close；由持有者在所属专用线程上 drop(Box<dyn SnapshotResource>) 完成释放。
}
```

生产实现 `RealVssProvider` 把 `vss::create_snapshot` 返回的 `SnapshotGuard` 包成 `SnapshotResource`（Windows 下 `vss` 已使用手写 COM vtable + `CoInitializeEx(MTA)`）。

**helper 端 `VssSession`（每条快照一个专用工作线程 `vss-snapshot-{session_id}`）**：

1. 拆出内部核心函数 `pub fn run_helper_loop_inner(stream: TcpStream, token: String, scanner: Arc<dyn HelperScanner>, parent_pid: u32, idle_timeout: Duration, handshake_timeout: Duration, vss_provider: Arc<dyn VssSnapshotProvider>, snapshot_max_hold: Duration) -> HelperLoopExit`。现有 `pub fn run_helper_loop_with_token(stream, token, scanner, parent_pid, idle_timeout, handshake_timeout)` **签名保持不变**（内部转调 `run_helper_loop_inner` 并传 `Arc::new(RealVssProvider)` 与 `Duration::from_secs(600)`），因此现有 `loop_tests` / `connection_tests` / `manager_tests` / `commands::helper_dispatch_tests` 调用点无需改动。生产 `run_from_args` 与新增 VSS 测试直接调用 `run_helper_loop_inner`（测试传 mock `vss_provider` 与短的 `snapshot_max_hold`）。
2. 收到 `CreateSnapshot` 时，helper 主循环 spawn 一个专用线程（命名为 `vss-snapshot-<session_id>`），主循环立即继续 200ms 轮询 socket（**绝不阻塞主循环等 VSS COM 调用**）。
3. 专用线程内部：
   - 调 `vss_provider.create(&volume_root)`；
   - 失败：通过 `send_to_host` 写 `SnapshotFailed { session_id, message }`，向 `done_tx` 发送完成信号，线程退出；
   - 成功：拿到 `resource`（`SnapshotGuard` 在栈上持有，所在单元就是本线程 MTA），通过 `send_to_host` 写 `SnapshotReady { session_id, device_path }`；
   - 阻塞等待 `cmd_rx.recv_timeout(snapshot_max_hold)`（生产 `snapshot_max_hold = 10 分钟`；收到 `KeepAlive` 续期消息时重置 `deadline = Instant::now() + snapshot_max_hold` 继续等待）：
     - 收到 `VssCmd::Release` 或 channel `Disconnected`（如 helper 主循环 drop 了 sender）：直接 `drop(resource)`（**在本专用线程内**执行 `SnapshotGuard::drop` → `BackupComplete` + `DeleteSnapshots` + `Release` + `CoUninitialize`），写 `SnapshotReleased { session_id }`（尽力而为，忽略写失败），向 `done_tx` 发完成信号，线程退出；
     - `recv_timeout` 超时：同样 `drop(resource)` + 写 `SnapshotReleased { session_id }` + 通知 `done_tx` 退出（防主进程忘记释放的兜底）。
4. helper 主循环维护 `snapshot_sessions: HashMap<u64, HelperVssEntry>`（存 `cmd_tx: Sender<VssCmd>`、`finished_rx: Receiver<()>`、`handle: Option<JoinHandle<()>>`）：
   - 每 200ms 循环开头检查 `finished_rx`：已完成的取出并 `handle.join()` 回收线程句柄、从 map 移除。
   - 收到 `ReleaseSnapshot { session_id }`：从 map 查出条目，往 `cmd_tx` 发 `VssCmd::Release`（不阻塞等 COM 删除，线程释放后会写 `SnapshotReleased`）。条目保留到下一轮 `finished_rx` 回收（防 `session_id` 被立即重用时旧线程未退出）；若同 `session_id` 未回收前再次收到 `CreateSnapshot`，按上面冲突规则回 `SnapshotFailed`。
   - 心跳续期（防长迁移中途误杀快照）：主进程心跳线程每 15s 只要连接未关闭即发送 `Ping`（不再因 `in_flight > 0` 抑制，避免长扫描与长迁移并发时快照失去续期）；helper 主循环收到 `HostToHelper::Ping` 回 `Pong` 的同时向所有活跃 `snapshot_sessions` 的 `cmd_tx` 发 `VssCmd::KeepAlive`。因此 10 分钟 `max_hold` 只对**主进程真正失联/假死**生效；长迁移（>10 分钟）期间心跳持续续期，快照不会被中途删除。
- 退出分支（`Shutdown`、TCP EOF、读写错误、`IdleTimeout`、握手后任意 return）统一先调 `release_all_snapshots(&mut snapshot_sessions)`：向所有存活 `cmd_tx` 发 `Release`，对每个条目最多等 `2s` 收 `finished_rx` 后 `join`（未在 2s 内结束的放弃 join 直接 detach，进程随即退出，由 Windows VSS 服务对非持久快照的进程退出自动清理兜底）。
   - **空闲超时判断修正为**：`current_task.is_none() && snapshot_sessions.is_empty() && last_host_msg_at.elapsed() > idle_timeout`（有未释放快照时不触发空闲自杀，双保险）。

### 4.5 主进程侧 `HelperConnection` 快照请求方法

`HelperConnection` 新增字段：

- `next_vss_session_id: AtomicU64`（从 1 开始独立自增，与扫描 `request_id` 命名空间隔离）；
- `pending_snapshots: Mutex<HashMap<u64, mpsc::Sender<HelperToHost>>>`（路由 `SnapshotReady`、`SnapshotFailed`、`SnapshotReleased`）。

方法：

- `pub fn create_snapshot_remote(&self, volume_root: &str, cancel: &Arc<AtomicBool>, timeout: Duration) -> Result<String, HelperVssError>`：
  - 若 `self.is_closed()` 返回 `Err(HelperVssError::Disconnected)`；
  - `session_id = next_vss_session_id.fetch_add(1)`，注册 sender 到 `pending_snapshots`；
  - 写 `HostToHelper::CreateSnapshot { session_id, volume_root }`（写失败清理并返回 `Disconnected`）；
  - 循环 `rx.recv_timeout(Duration::from_millis(200))`（上限 `timeout`，生产 60s）：
    - 每次醒来先查 `cancel.load()`：若为 true → 写 `ReleaseSnapshot { session_id }` 回收（尽力等最多 1s）、从 `pending_snapshots` 移除，返回 `Err(HelperVssError::Cancelled)`；
    - 收到 `SnapshotReady { device_path, .. }` → 移除 `pending_snapshots`，返回 `Ok(device_path)`；
    - 收到 `SnapshotFailed { message, .. }` → 移除 `pending_snapshots`，返回 `Err(HelperVssError::Failed(message))`；
    - channel 断开 / `is_closed()` / 总超时 → 尝试发 `ReleaseSnapshot` 后返回 `Err(HelperVssError::Disconnected)`（超时也算连接不可用，`disconnect()` 清理）。
  - `dispatch_message` 增加路由分支：
    - `SnapshotReady { session_id, .. }` / `SnapshotFailed { session_id, .. }` → 从 `pending_snapshots` 取出（仅 clone，不移除）对应 `session_id` 的 sender 并 `send`（由 `create_snapshot_remote` 收到后统一移除）；
    - `SnapshotReleased { session_id }` → 从 `pending_snapshots` 查出对应 sender 并 `send`（由 `release_snapshot_remote` 在等完后移除）。
  - 时序约束：`create_snapshot_remote` 在收到 `SnapshotReady` / `SnapshotFailed` 后、从函数返回前，必须先从 `pending_snapshots.remove(&session_id)`。之后 `release_snapshot_remote` 再次注册新 sender 才不会覆盖未清理的旧 sender。

- `pub fn release_snapshot_remote(&self, session_id: u64, grace: Duration)`：
  - 若 `!self.is_closed()`，**先**在 `pending_snapshots` 插入 `session_id -> tx`（覆盖防御性清除旧项），**再**写 `HostToHelper::ReleaseSnapshot { session_id }`（保证 `SnapshotReleased` 即使再快到达也不会在注册前漏掉）；
  - 最多等 `grace` 收 `SnapshotReleased`，超时忽略（仅 `log::debug`），最后清理 `pending_snapshots` 与 `active_snapshots` 中的该项。幂等，重复调用安全。
- **活跃快照租约与延迟断开保护（防并发扫描断开共享连接误杀迁移快照）**：
  - `HelperConnection` 维护 `active_snapshots: Mutex<HashSet<u64>>`（`SnapshotReady` 成功返回前插入，`release_snapshot_remote` 结束时移除）与 `pending_disconnect: AtomicBool`。
  - `disconnect()`（含扫描失败/取消超时触发的 `invalidate_connection`）在 `active_snapshots` 非空时**不立即关闭 TCP**（helper 读到 EOF 会 `release_all_snapshots` 删掉迁移正在用的快照），只置 `pending_disconnect = true`；`release_snapshot_remote` 移除最后一个租约后检查 `close_if_deferred()` 真正关闭 TCP。`shutdown()` 在存在活跃快照时不发送 `Shutdown` 帧，直接走上述 `disconnect()` 延迟关闭逻辑。

`HelperCallError` 旁新增：

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperVssError {
    Cancelled,
    Disconnected,
    Failed(String),
}
```

### 4.6 `VssLease` 与 `acquire_vss_lease`（`src-tauri/src/vss_lease.rs` 新模块）

独立小模块 `vss_lease.rs`（约 250 行，专注快照获取/释放与降级决策，避免继续膨胀 `helper.rs` 和 `commands.rs`；在 `lib.rs` 声明 `pub mod vss_lease;`）：

```rust
pub enum VssLease {
    Local(crate::vss::SnapshotGuard),
    Helper(HelperVssLease),
}

pub struct HelperVssLease {
    conn: Arc<HelperConnection>,
    session_id: u64,
    released: AtomicBool,
}

impl Drop for HelperVssLease {
    fn drop(&mut self) {
        if !self.released.load(Ordering::Relaxed) {
            self.conn.release_snapshot_remote(self.session_id, Duration::from_secs(5));
            self.released.store(true, Ordering::Relaxed);
        }
    }
}

impl VssLease {
    pub fn device_path(&self) -> &str { ... } // Local 取 SnapshotGuard.device_path()，Helper 取存的 device_path String
}
```

注意：`HelperVssLease` 里把 `device_path: String` 也存一份（`device_path(&self) -> &str` 直接返回引用，不必每次经网络问 helper）。

`acquire_vss_lease` 签名（同步函数，在 `spawn_blocking` 内调用；参数全部借用闭包局部变量，不转移所有权）：

```rust
pub fn acquire_vss_lease(
    helper_mgr: &Arc<crate::helper::HelperManager>,
    enable_vss: bool,
    target_path: &std::path::Path,
    task_id: &str,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
    on_progress: &dyn Fn(crate::models::ProgressEvent),
    on_vss_degraded: &dyn Fn(),
) -> crate::error::AppResult<Option<VssLease>>
```

`acquire_vss_lease` 逻辑：

1. 若 `!enable_vss` → 返回 `Ok(None)`（不建快照也不降级提示）。
2. 校验本地 `cancel` 未置位（已 true 直接 `Err(AppError::Cancelled)`）。
3. 若 `helper_mgr.is_elevated()` 为 true → 本地建快照（emit `on_progress(ProgressEvent::new(task_id, "snapshot", 0, "创建卷影快照（绕过被占用文件）"))`，调 `crate::win32::volume_root(target_path)` 与 `crate::vss::create_snapshot(&vol_root)`，错误包成 `AppError` 返回），包成 `Some(VssLease::Local(g))` 返回。
4. 主进程未提权：
   - 发 `on_progress(ProgressEvent::new(task_id, "snapshot", 0, "正在准备管理员卷影快照…"))`。
   - 获取远端快照 `try_acquire_helper_snapshot`：
     - 若 `mgr.get_ready_connection()` 为 `Some(conn)`：直接 `conn.create_snapshot_remote(&vol_root, &cancel, Duration::from_secs(60))`（复用已有 helper，不弹 UAC）。若返回 `Disconnected` 则先 `mgr.invalidate_connection(conn, false)` 并继续走下面的手动拉起流程一次；若返回 `Failed(msg)`（非权限/非断连的快照创建失败，如 VSS 服务不可用）→ **记警告，不静默降级为普通模式，返回 `Err(AppError::Vss(msg))`**（与规格 1.2 一致：VSS 服务自身故障由用户决定是否关 VSS；若 `cancel` 为 true 优先返回 `Cancelled`）。若返回 `Cancelled` → `Err(AppError::Cancelled)`。
     - 无存活 Ready helper（`NotStarted` / `FailedCooldown` / `Declined`）：
       - 若状态已是 `Declined`：直接返回 `Ok(None)`（降级）并调 `on_vss_degraded()`，不调 launcher。
       - 调 `mgr.launch_for_manual_scan(&cancel)`：
         - `Ready(conn)` → 同上发 `create_snapshot_remote`（结果处理规则相同：成功用快照；`Failed` 返回 Vss 错误；`Cancelled` 返回 `AppError::Cancelled`；`Disconnected` 则记 `FailedCooldown` 并触发降级 `Ok(None)` + `on_vss_degraded()`）。
         - `Declined`（用户取消 UAC）→ 若 `cancel.load()` 为 true 返回 `Err(AppError::Cancelled)`；否则返回降级 `Ok(None)` + `on_vss_degraded()`。
         - `Failed(_)`（helper 拉起超时等基础设施失败，非 UAC 主动取消）→ 记警告并返回 `Err(AppError::Vss("管理员快照服务启动失败，请重试或取消勾选 VSS".into()))`，不静默降级（避免用户以为用了快照绕过锁、实际在跑无锁复制）。**注意区分**：规格第 1 节与用户确认的是“UAC 点取消/否 → 自动非 VSS 迁移”；非取消的启动失败（超时、helper 崩溃）报错留在当前页更符合透明原则，用户取消勾选 VSS 即可重试。
         - `CancelledByLocal` → `Err(AppError::Cancelled)`（不发 `on_vss_degraded`，不进入迁移）。

> 自检一致性说明（与第 1 节用户确认严格对齐）：
> - **用户取消 UAC（`ERROR_CANCELLED`）或已 `Declined`** → **自动降级非 VSS 原地迁移 + 提示**（与用户选择完全一致）。
> - **本地 `cancel`（点了取消迁移按钮）** → **返回 `Cancelled` 不迁移**。
> - **VSS 服务自身故障或 helper 非取消性故障** → **报错留在当前迁移页**（可取消勾选 VSS 重试），不悄悄关掉 VSS 跑无锁迁移。

### 4.7 `commands.rs` 接入（`start_migrate` 与 `start_restore`）

`start_migrate`（`src-tauri/src/commands.rs`）：

- 删除函数开头的 `ensure_vss_privilege(enable_vss)?;`，其余预检（`migration_conflict`、`managed_root_conflict`、`cancel_token` 槽位锁占用）原样保留，因此 `enable_vss=true` 在未提权时不再被 Conflict 拒绝。
- `spawn_blocking` 闭包内改为（在闭包前准备 `let helper_mgr_for_vss = state.helper_manager.clone();`，闭包参数原有 `plan`、`task_cancel`、`store`、`journal`、`history` 已在 `move` 闭包内）：

```rust
let app_for_degrade = app2.clone();
let on_progress_cb = move |e: ProgressEvent| { let _ = app2.emit("dayu://progress", e); };
let on_degrade = move || {
    let _ = app_for_degrade.emit("dayu://vss-degraded", VssDegradedEvent {
        reason: "未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）".to_string(),
    });
};
let migration_res = {
    // lease 绑定在内层块作用域内，块结束时先于下面的 patch_current_scan 释放快照
    let lease = match crate::vss_lease::acquire_vss_lease(
        &helper_mgr_for_vss,
        plan.enable_vss,
        &plan.src,
        &plan.task_id,
        &task_cancel,
        &on_progress_cb,
        &on_degrade,
    ) {
        Ok(l) => l,
        Err(e) => return Err((e, OperationOutcome::unchanged("vss_failed"))),
    };
    let snapshot_device = lease.as_ref().map(|l| l.device_path());
    migrator::migrate_with_snapshot(
        &RealFileOps, &store, &journal, &history, &plan,
        &on_progress_cb, &task_cancel, snapshot_device,
    )
};
migration_res
// 内层块结束 → lease 在此已 drop（远端 ReleaseSnapshot 完成或宽限结束）→ 外层照常执行 patch_current_scan / emit dayu://scan-patched
```

  - `start_migrate` 的错误处理中，若 `acquire_vss_lease` 因 UAC 期间本地取消返回 `AppError::Cancelled`，包装成 `(AppError::Cancelled, OperationOutcome::unchanged("vss_failed"))` 时：检查 `propagate_migrator_error` / `apply_outcome` 行为——`OperationOutcome::unchanged` 的 `source_changed = false`，不会触发整树失效；但 `start_migrate` 的 `Err(err)` 分支调 `propagate_migrator_error` 会返回 `AppError::Cancelled`，前端 `migrate.ts` 显示 `"用户取消"`（前端 `start_migrate` 的 catch 把字符串放进 `result.value = { ok: false, message }`，`"用户取消"` 是友好的提示，与现有取消行为一致——现有迁移在 `cancel` 时也是走 `migrator` 返回 `AppError::Cancelled`）。

  - 具体代码组织：让 `lease` 用 `{ let lease = ...; migrator::migrate_with_snapshot(...) }` 块级作用域包裹，确保**退出内层块时先释放快照（远端释放最多 5s），再执行外层的 `patch_current_scan` / emit `dayu://scan-patched`**，避免释放快照的等待与扫描树补丁互相影响。
- `start_restore` 同理（`path` 用 `&mig.target`），同样删除 `ensure_vss_privilege`。当前 `LinksView` 的 `links.ts` 固定传 `startRestore(id, false)`，不受影响但后端能力一致。
- `lib.rs` 的 `generate_handler!` **移除** `commands::restart_elevated` 与 `commands::take_startup_scan_intent` 的注册；`AppState` 移除 `startup_scan_intent` 字段；`AppState` 已有 `helper_manager` 直接复用。

`VssDegradedEvent` 定义在 `src-tauri/src/models.rs`：

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VssDegradedEvent {
    pub reason: String,
}
```

与现有 `ScanInvalidatedEvent` / `ScanPatchedEvent` 保持同一风格。它不是扫描契约的一部分，**不改** `src/ipc/__fixtures__/scan-contract.json` 与 `ScanDriveResult`（`scan_contract_dump.rs` 不受影响）。

### 4.8 拆除旧“重启整个软件”链路

确认无其它调用点后彻底删除：

- **后端**：
  - `commands.rs`：删除 `restart_elevated`、`restart_elevated_impl`、`take_startup_scan_intent`、`take_startup_scan_intent_impl`、`temp_app_state_with_intent` 及对应 7 个单测（`take_startup_scan_intent_*` 3 个、`restart_elevated_*` 4 个），清理不再使用的 `use tauri_plugin_window_state::{AppHandleExt, StateFlags};`（先检查 `commands.rs` 其它地方是否还用 `save_window_state`/`StateFlags`：grep 确认只有 `restart_elevated` 用，删后一并删 `use tauri_plugin_window_state`，保留 `lib.rs` 的 window-state 插件本身用于正常记忆窗口尺寸）和 `use crate::win32::{ElevationOutcome, VolumeError}` 中不再用的项。
  - `win32.rs`：删除 `request_elevation`（含非 Windows stub）、`classify_shell_result`、`ElevationOutcome` enum 与 `Display` 实现，以及它们的单测（`classify_shell_result_*`、`request_elevation_manual_gate`）。
  - `lib.rs`：删除 `is_elevated_scan_start` 及其 3 个单测、删除 `let is_elevated_scan = ...`、`startup_scan_intent` 初始化、`.manage` 之前的无用代码，以及 `generate_handler!` 中的两条命令注册。`tauri_plugin_window_state` 插件保留（仅用于正常记住窗口尺寸位置，不再承担“提权重启恢复”语义，注释同步更新）。
  - `app_state.rs`：删除 `pub startup_scan_intent` 字段；`commands.rs` 所有 `AppState { ... }` 测试字面量（含 `temp_app_state` 与 `helper_dispatch_tests::state_with`）同步删除该字段。
- **前端**：
  - `src/App.vue`：删除 `try { if (await ipc.takeStartupScanIntent()) await scanStore.scan('mft') } catch ...` 整段（保留 `await scanStore.initialize()` 与 `checkForUpdates(true)`）。
  - `src/ipc/invoke.ts`：删除 `restartElevated` 与 `takeStartupScanIntent`。
  - `src/views/MigrateView.vue`：
    - 删除 `elevating` ref 与 `restartElevated` 函数；
    - 删除模板第 74-80 行 `v-if="!store.report.vssAvailable"` 的 `<div class="vss-unavailable">…以管理员重启…</div>`（`vssAvailable` 在非 Windows 预览时为 false 时保留 checkbox disabled 状态即可，附一句普通文案 `<p v-if="!store.report.vssAvailable">当前环境不支持 VSS 快照</p>`，不再提供任何重启按钮）。
  - 清理测试中的无用 mock：
    - `src/App.test.ts`：移除 `takeStartupScanIntent` mock 及 `ipc` mock 中不再用到的内容（若 `App.vue` 不再引用 `ipc`，把 `vi.mock('./ipc/invoke', ...)` 与 `takeStartupScanIntent` mock 一并删掉或留 `{}`），新增 1 个测试：“挂载 App 后不调用任何扫描 IPC（启动不自动重扫）”（spy `ipc.scanDrive`）。
    - `src/stores/scan.test.ts`：移除 `mocks.restartElevated` 及 `restartElevated` 断言（或改为断言 `ipc` 上没有调用重启——因为 `ipc` 已无该方法，直接断言 `mocks.scanDrive` 调用序列与 `confirm` 未调用即可，`expect('restartElevated' in ...)` 无需保留死字段；为保持类型整洁，从 hoisted mocks 中删掉 `restartElevated` 和 `takeStartupScanIntent`，测试中改为断言 `mocks.scanDrive` 与 `confirm`）。
    - `src/views/ScanView.test.ts`：从 mocks 中移除 `restartElevated`、`takeStartupScanIntent`（先 grep 确认该文件测试体是否使用它们——前面 grep 显示只在 16、17、32、33、132、133 行声明与 reset，测试体未使用）。

### 4.9 前端迁移状态与 UI（`src/ipc/types.ts`、`src/ipc/events.ts`、`src/stores/migrate.ts`、`src/views/MigrateView.vue`）

- `src/ipc/types.ts` 新增：
  ```ts
  export interface VssDegradedEvent {
    reason: string
  }
  ```
- `src/ipc/events.ts` 新增 `onVssDegraded`（与现有 `onScanInvalidated` 完全同构的 `listen<VssDegradedEvent>('dayu://vss-degraded', ...)` 封装——先读 `src/ipc/events.ts` 确认现有导出命名风格再写）。
- `src/stores/migrate.ts`：
  - 新增 `const vssNotice = ref<string | null>(null)`（UI 展示用横幅）和 `const lastDegradedInRun = ref(false)`（内部记录本次运行是否发生过 VSS 降级，用于拼接最终结果文案）；
  - `precheck()` 开头重置 `vssNotice.value = null`、`lastDegradedInRun.value = false`（原有 `enableVss.value = report.value.vssAvailable` 保持，即非 Windows false，Windows true）；
  - `run()` 开始时重置 `vssNotice.value = null`、`lastDegradedInRun.value = false`（**不要**重置用户手动改过的 `enableVss`）；
  - `initListener` 中除 `onProgress` 外，同时 `await onVssDegraded(...)` 注册监听（用独立变量 `unlistenVss` 管理，与 `unlisten` 在 `cleanup()` / 下次 `initListener` 时一并取消订阅，防内存泄漏）：
    - 回调内：若 `!running.value` 忽略（迟到事件防污染）；否则 `lastDegradedInRun.value = true`、`enableVss.value = false`、`vssNotice.value = event.reason`；
  - `run()` 成功分支：`migration.status === 'old_pending_delete'` 或普通成功时，若 `lastDegradedInRun.value` 为 true，message 末尾追加 `"（本次未使用 VSS 快照）"`；
  - 返回对象中导出 `vssNotice`。
- `src/views/MigrateView.vue`：
  - 在 `<div v-if="store.error" ...>` 下方加一行：
    `<div v-if="store.vssNotice" class="notice notice-warn">{{ store.vssNotice }}</div>`，补 `.notice-warn` 样式（黄底/琥珀边框，与项目现有 `#fff3d8` / `#a96800` 配色一致）。
  - VSS 提示区文案微调：当 `store.report.vssAvailable && !isElevated`（前端不需要知道 `isElevated`，直接把 `vss-option` 下原有说明改准确即可）：
    - 勾选框文案保持 `"启用 VSS 卷影快照（绕过被占用文件）"`；
    - 在 `store.enableVss` 时保留原黄字警告，另加一行普通说明（仅非阻断提示）：`<p class="vss-hint">首次启用快照可能弹出一次系统管理员授权；授权仅在后台完成，不会重启软件。</p>`，样式用 `font-size: 11px; color: var(--text-tertiary); margin: 6px 0 0;`。

## 5. 边界与安全复核

- **快照可读性已实证**：helper（High IL）创建的 `VSS_CTX_BACKUP` 快照 `\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopyN\...` 可被 UAC 非提升 token（Medium IL + Administrators Deny-Only）直接读取。该结论已在本机用真实 VSS 快照 + `CreateRestrictedToken`/`SetTokenInformation` 降权子进程验证。
- **helper 攻击面仍然封闭**：协议新增的 `CreateSnapshot` 只接受严格格式的本地盘根（如 `C:\`、`D:\`），且限制最多 4 个并发快照、`session_id` 按连接隔离、10 分钟自动回收。无法通过 helper 读取指定任意文件、执行命令、写文件或建非本地卷快照。`volume_root` 只能是盘根意味着 VSS 快照粒度与现有本地实现完全一致（现有 `build_vss_snapshot` 也是按卷根建整卷快照）。
- **VSS 线程亲和性严格保持**：
  - 本地 `SnapshotGuard` 在 `spawn_blocking` 的同一个线程内创建并 drop（闭包内局部变量，单线程执行全程）；
  - 远端 helper 快照在专用线程 `vss-snapshot-{id}` 内 `create_snapshot`（`ComInit` 在该线程初始化 MTA）并在**同一专用线程**上收到 `Release` 后 drop（`ComInit` 同线程 `CoUninitialize`）。绝不跨线程 move `SnapshotGuard`。
- **普通权限写源不会碰到快照对象**：迁移的 rename/junction/回收站操作全部在原始路径上进行，只有 `copy_tree` / `manifest` 读源走快照路径。快照是只读的，绝不会被写穿。
- **锁纪律不变**：`HelperManager.session` 锁、写半连接锁均不跨 `.await`；整个建快照+迁移流程在 `tauri::async_runtime::spawn_blocking` 内同步执行；`cancel_migrate` 同步置 `cancel_token` 的 `AtomicBool` 立即返回，helper 创建快照期间若 `cancel` 置位，`create_snapshot_remote` 在 200ms 内感知并发送 `ReleaseSnapshot` 后返回 `Cancelled`。

## 6. 测试策略

1. **协议与路径校验单测（`helper.rs`）**：
   - `CreateSnapshot` / `ReleaseSnapshot` / `SnapshotReady` / `SnapshotFailed` / `SnapshotReleased` serde 编解码往返，校验 `kind` tag 为 `create_snapshot`、`snapshot_ready` 等；
   - `is_valid_local_volume_root` 正例（`"C:\\"`、`"d:\\"` 归一为 `"D:\\"`）与反例（`"C:"`、`"C:\\Users"`、`"\\\\server\\share\\"`、`"\\\\?\\C:\\"`、`""`）。
2. **Helper 端 VSS 会话循环单测（mock `VssSnapshotProvider`）**：
   - 用记录 `std::thread::current().id()` 的 mock `SnapshotResource`：断言 `create` 和 `Drop` 发生在**同一个非主循环线程**上；
   - 正常流程：握手后 `CreateSnapshot` → 收 `SnapshotReady`（`device_path` 匹配）→ `ReleaseSnapshot` → 收 `SnapshotReleased` 且 mock drop 计数 = 1；
   - 同 `session_id` 重复 `CreateSnapshot` → 第二个返回 `SnapshotFailed` 且第一个快照未被破坏，随后释放第一个仍正常；
   - 并发超过 4 个上限 → 第 5 个返回 `SnapshotFailed`；
   - 非法 `volume_root` → 返回 `SnapshotFailed` 且 provider 未被调用；
   - `Release` 期间收到 `Ping` → 主循环不阻塞，照常回 `Pong`；
   - 客户端直接断开 TCP（模拟主进程崩溃/关闭）→ 所有未释放快照在限定时间内被 drop 回收；
   - 测试用 `max_hold_duration` 设短（如 500ms）→ 超时未收到释放也会自动 drop 回收并发 `SnapshotReleased`。
3. **`HelperConnection` 远端快照方法单测（回环 TCP）**：
   - `create_snapshot_remote` 成功返回路径、`release_snapshot_remote` 幂等调用两次不阻塞不 panic；
   - helper 回 `SnapshotFailed` 时映射为 `HelperVssError::Failed(msg)`；
   - 创建快照期间本地 `cancel` 置 true → 返回 `HelperVssError::Cancelled` 且 helper 侧收到 `ReleaseSnapshot` 完成回收。
4. **`acquire_vss_lease` 分流单测（`vss_lease.rs`，mock launcher / mock 本地快照闭包注入）**：
   - `enable_vss = false` → 返回 `Ok(None)`，不调 `on_vss_degraded`；
   - 本地已提权 → 走注入的本地快照闭包（单测不碰真实 COM），返回 `VssLease`，`device_path()` 可读；
   - 未提权 + 已有 Ready helper → 复用连接发 `CreateSnapshot`，launcher 调用 0 次（不弹 UAC）；
   - 未提权 + 首次 `Auto` 拉 helper 成功 → launcher 调 1 次，快照可用；
   - UAC 取消（`Cancelled`）→ 返回 `Ok(None)`、`on_vss_degraded` 被调 1 次、Manager 状态变为 `Declined`；紧接着再调一次 `acquire_vss_lease`（第二次迁移）→ launcher 调用次数不增加、直接返回 `Ok(None)` 降级；
   - 本地 `cancel` 在 UAC 期间置位 → 返回 `Err(AppError::Cancelled)` 且不调 `on_vss_degraded`；
   - 非取消的 VSS 创建失败（`SnapshotFailed`）→ 返回 `Err(AppError::Vss(...))`，**不**触发非 VSS 降级。
5. **`safety.rs` / `commands.rs` 预检与接口单测**：
   - `precheck` 的 `vss_available` 在 Windows 恒为 true（即使非管理员），测试 `system probe` 用现有 mock；
   - `start_migrate` / `start_restore` 在未提权下传 `enable_vss = true` 不再在入口处抛“VSS 需要管理员权限”的 Conflict（单测 mock `scan_engine`/`helper_manager` 或直接测 `acquire_vss_lease` 替代原 `ensure_vss_privilege` 测试点）；
   - 迁移局部补丁测试（既有 `patch_current_scan_*`）保持全绿。
6. **真实二进制跨进程集成测试（`src-tauri/tests/mft_helper_process.rs`）**：
   - 测试进程自身当前是管理员（开发机环境）时用真实 `--mft-helper` 二进制子进程：发 `CreateSnapshot { volume_root: "C:\\" }` 拿 `SnapshotReady.device_path` → 用 `shadow_path` 拼一个已知存在的系统文件（如 `C:\Windows\notepad.exe` 或系统目录）断言主测试进程能 `read_dir`/`metadata` 读到 → 发 `ReleaseSnapshot` 收 `SnapshotReleased` → 断言释放后该 `device_path` 路径不再存在（快照已删除）；
   - 再起一次快照但不发 `ReleaseSnapshot`，直接强杀 helper 子进程（`child.kill()`）→ 等待 Windows VSS 服务自动回收该快照（`device_path` 不可再访问）。
   - **平台实测修正（2026-12-24）**：显式 `ReleaseSnapshot` 在秒级完成（10s 上限充足）；但 `child.kill()` 强杀后，Windows VSS 会把未正常 `Release` 的非持久快照置为 `Auto recovered`，**约 5.5～6.5 分钟后**才由 VSS 服务异步清除（非持久快照崩溃恢复宽限期，应用层无法在强杀后加速），因此强杀回收段的 `wait_until` 上限定为 **480 秒**而非 10 秒。
   - **默认手动门控**：真实快照会占用卷影存储配额（配额接近上限时 Volsnap 事件 95 会按最旧优先驱逐既有持久还原点），且强杀回收段耗时约 6 分钟，故与 `vss.rs` 现有 `vss_snapshot_lifecycle_manual_gate` 一致采用 `DAYU_MANUAL_VSS_TEST=1` 门控：未设置时打印跳过说明直接 return；设置后仍需 `is_elevated_current()` 为 true（否则打印跳过说明并 return）。该测试不破坏常规 `cargo test` 的速度与无副作用性。
7. **前端 Vitest**：
   - `src/stores/migrate.test.ts`：
     - 收到 `onVssDegraded` 回调事件时，`enableVss` 变 `false`、`vssNotice` 有文案，但 `report`、`precheck` 结果不清空；随后 `startMigrate` 成功时 `result.message` 包含“未使用 VSS 快照”；
     - 无降级事件时，`enableVss` 保持 true，结果 message 不含降级后缀；
     - `cleanup()` 取消事件监听。
   - `src/views/MigrateView.test.ts`（若无此文件则新建轻量挂载测试）：断言页面上不存在“以管理员重启”按钮与重启函数调用；存在 `vssNotice` 时渲染提示横幅。
   - `src/App.test.ts`：挂载后不调用 `scanDrive`。
   - `src/stores/scan.test.ts`、`src/views/ScanView.test.ts`：清理已删 IPC mock 后全部通过。
8. **回归命令**：`cargo test --manifest-path src-tauri/Cargo.toml`、`cargo check --release --manifest-path src-tauri/Cargo.toml`、`pnpm test`、`pnpm build`。
