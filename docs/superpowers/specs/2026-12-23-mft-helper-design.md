# 隐藏提权 Helper 替代“MFT 扫描重启窗口”设计规格

日期：2026-12-23
分支：dev

## 1. 背景与目标

当前非管理员运行软件时，点击“开始扫描”触发 `scan_drive(Auto)`，后端打开 `\\.\C:` 卷句柄返回 `AccessDenied`，映射为 `ScanDriveResult::NeedsElevation`。前端 `src/stores/scan.ts` 随后弹确认框、调用 `restart_elevated` 用 `ShellExecuteW(runas, --elevated-scan)` 拉起新 exe 进程，再 `appWindow?.destroy()` 销毁当前窗口。新进程从零挂载前端并自动执行 MFT 扫描。

这导致三个割裂问题：

1. 旧窗口销毁、新窗口创建，页面白屏重载、路由与组件状态丢失。
2. 新进程管理员的命令行参数带 `--elevated-scan`，前端窗口闪没再出现，用户误以为软件崩溃或重开。
3. 每次取消提权走降级，或下次再想要 MFT 时又要经历一轮确认框与换窗口。

**本次目标：**

- 点“开始扫描”使用 MFT 快速扫描时，**主窗口不关闭、不重建、不重新加载页面**。
- 首次需要 MFT 时通过隐藏的提权后台进程（helper）完成扫描；**首次弹 1 次系统 UAC，之后本次软件运行期间所有 MFT 扫描、重扫、自动重扫都不再弹 UAC**。
- 用户在 UAC 点击“取消/否”时，**自动在当前窗口无缝降级为普通文件系统扫描，本次运行内不再主动弹 UAC**（重启软件后恢复首次询问）。
- 主进程退出（无论正常关闭、崩溃还是被强杀）时，helper 必须自动退出，绝不残留孤儿管理员进程。
- 迁移页 VSS 现有的“以管理员重启”显式按钮保持原样（不在本次范围内）。

## 2. 总体架构与组件边界

### 2.1 同 exe 双模式入口

在 `src-tauri/src/main.rs` 的 `main()` 开头检查 `std::env::args()`：

- 若参数中包含 `--mft-helper`，直接调用 `dayu_disk_manager_lib::helper::run_from_args()` 并以返回码退出，**完全不调用 `dayu_disk_manager_lib::run()`，不初始化 Tauri、不创建 WebView/窗口、不加载 window-state、不读写 `store` / `journal` / `history` 用户状态文件**。
- Release 构建已是 `#![windows_subsystem = "windows"]`，helper 启动本身没有窗口。开发构建（console 子系统）在 helper 分支第一行调用 `FreeConsole()`（`windows::Win32::System::Console::FreeConsole`，需在 `Cargo.toml` 的 `windows` features 中启用 `Win32_System_Console`）脱离父进程控制台，避免黑框闪动。

新增模块：`src-tauri/src/helper.rs`，在 `src-tauri/src/lib.rs` 中 `pub mod helper;`。

模块内分两部分（均不依赖 Tauri 类型，便于脱离管理员权限做单元测试）：

1. **纯协议与循环部分**：帧编解码、握手校验、请求分发、扫描任务执行与取消。核心循环抽成 `run_helper_loop(stream: TcpStream, scanner: Arc<dyn HelperScanner>, parent_pid: u32)`，可注入 mock scanner 测试。
2. **Win32 入口与守护**：解析 `--port`、`--token`、`--parent-pid`；`FreeConsole()`；连接 `127.0.0.1:<port>`；启动父进程存活监控线程；进入 `run_helper_loop`。

`HelperScanner` trait（内部接口）：

```rust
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
```

生产实现调用现有 `RealScanEngine` 的 `run(ScanMode::Mft, 'C', cfg, migrations, excluded_paths, cancel, on_progress)`（`Mft` 模式只走 MFT 分支、不会自动降级），返回的 `ScanOutcome.store: Arc<TreeStore>` 用 `Arc::try_unwrap(store).unwrap_or_else(|arc| (*arc).clone())` 转为 owned `TreeStore`。helper **只做只读 MFT 扫描**，不执行迁移、不打开任意路径执行程序、不写任何业务文件。helper 日志仅通过 `log` 宏输出到 stdout（release 下无控制台即丢弃，不污染用户日志目录；主进程侧记录 helper 生命周期与错误日志到现有 dayu 日志文件）。

### 2.2 `TreeStore` 可序列化传输

helper 完成扫描后把整棵结果树一次性序列化发回主进程，主进程放进自己的 `state.current_scan`。之后 `expand_node`、`reveal_node`、`list_recommended`、`apply_migration_patch` 全部在主进程本地执行，不经过 helper。

为此给以下结构体补充 `Serialize, Deserialize` derive（`models.rs` 中类型大多已有）：

- `TreeStore`（`src-tauri/src/scanner.rs:1225`）：字段为 `String`、`ScanSource`、`RootFileSummary`、`HashMap<String, TreeNode>`、`HashMap<String, Vec<String>>`、`HashMap<String, String>`、`Vec<String>`、`u32`，全部为可 serde 类型。给 `TreeStore` 加 `#[derive(Serialize, Deserialize)]`（移除或保留 `Clone` 均可，建议加 `Clone` 保持一致）。可见节点通常几千至一两万个，序列化 JSON 一般几 MB，单帧传输耗时在毫秒级。
- 检查 `TreeNode`、`RootFileSummary`、`ChildPage`、`RevealLevel` 等关联类型，若缺少 `Deserialize` 一并补齐（前端已有 camelCase / snake_case serde 约定，保持原 serde 属性不变）。

## 3. 通信协议与连接安全

### 3.1 启动握手流程

`HelperManager` 管理当前 helper 会话（见第 4 节），首次拉起时：

1. 主进程 `TcpListener::bind("127.0.0.1:0")` 绑定随机回环端口，设置非阻塞或读超时，取实际端口号 `port`。
2. 生成一次性随机令牌 `token = uuid::Uuid::new_v4().to_string()`。
3. 用 `ShellExecuteExW` 启动当前 exe（`std::env::current_exe()`）：
   - `lpVerb = "runas"`
   - `lpParameters`：`--mft-helper --port <port> --token <token> --parent-pid <当前进程PID>`（token 与数字均为纯 ASCII，直接拼接无注入风险）
   - `nShow = SW_HIDE`
   - `fMask = SEE_MASK_NOCLOSEPROCESS`（拿到 `SHELLEXECUTEINFOW.hProcess`，以便立即检测子进程秒退）
   - 使用 `ShellExecuteExW` 后，`runas` 启动失败时它返回 `FALSE` 且 `GetLastError() == ERROR_CANCELLED (1223)`（用户取消 UAC）或其它错误码——这比现有 `ShellExecuteW` 准确得多，避免把 1223 当成 HINSTANCE 成功值。
4. 主进程在阻塞线程（`spawn_blocking`）中等待 helper 连接，**总超时 15 秒**；等待期间每 100ms 轮询 `hProcess` 是否已退出（`GetExitCodeProcess != STILL_ACTIVE` 或 `WaitForSingleObject(hProcess, 0) == WAIT_OBJECT_0`），若已退出立即判定启动失败。超时或失败时关闭 `hProcess` 句柄并返回对应错误。
5. 收到连接后设置 `TcpStream` 读写超时（如 30 秒），先读握手帧：
   - 客户端第一条消息必须是 `HelperToHost::Hello { token: String }`。
   - 主进程校验 `token` 完全相等；不匹配则立即关闭连接并关闭 `hProcess`、判定失败。
   - 校验通过后回复 `HostToHelper::Welcome`，随后**立即 drop `TcpListener`**——从此不再接受任何新 TCP 连接，helper 也只服务这一条已认证的连接。
   - `hProcess` 句柄保存进会话（关闭时关闭句柄即可，**主进程退出不主动依赖 `hProcess` 杀子进程，而是由 helper 自己监控父进程与 TCP**）。

### 3.2 帧格式与消息类型

帧编码：`u32` 小端字节长度 + UTF-8 JSON 字节。解码器每次读满 4 字节长度头再读满 body（正确处理 TCP 分片/粘包）。单帧长度超过 `MAX_FRAME_BYTES = 64 * 1024 * 1024`（64 MiB）直接报错断开。

协议用 `#[serde(tag = "kind", rename_all = "snake_case")]` 枚举：

```rust
pub enum HostToHelper {
    Welcome,
    Scan {
        request_id: u64,
        cfg: Config,
        migrations: Vec<Migration>,
        excluded_paths: Vec<String>,
    },
    Cancel { request_id: u64 },
    Ping, // 连接保活/可用性探测
    Shutdown,
}

pub enum HelperToHost {
    Hello { token: String },
    Ready, // 回应 Welcome：主进程收到 Ready 后才视为会话可用
    Progress { request_id: u64, event: ScanProgressEvent },
    ScanResult {
        request_id: u64,
        outcome: HelperScanOutcome,
    },
    Pong,
}

#[serde(tag = "status", rename_all = "snake_case")]
pub enum HelperScanOutcome {
    Complete { store: TreeStore, diagnostics: ScanDiagnostics },
    Failed { error: ScanFailurePayload },
}

#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScanFailurePayload {
    Cancelled,
    FastScanUnavailable(FastScanFailure),
    Other(String),
}
```

- `HelperScanOutcome` 与 `ScanFailurePayload` 均实现 `Serialize`/`Deserialize`（`FastScanFailure` 已是 serde 类型）。不在 helper 与主进程之间直接 serde 传输非 serde 的 `ScanDriveError`，由 `ScanFailurePayload` 显式转换：`ScanDriveError::NeedsElevation` 在已是管理员的 helper 中理论上不出现，万一出现映射为 `Other("需要提权")`。
- `request_id` 单调递增（主进程每次发起扫描 +1）。helper 同一时刻只跑一个扫描（收到 `Scan` 时起 worker 线程跑，主循环线程继续读 socket 收 `Cancel`/`Ping`/`Shutdown`）；收到新 `Scan` 时若上一任务未结束，先置旧任务取消并等其结束或拒绝并发（主进程已有 `scan_cancel_token` 槽位锁保证不会并发下发，双保险）。
- `helper` 主循环读 socket 时采用 200ms `read_timeout` 轮询：超时未到数据（`WouldBlock`/`TimedOut`）则检查子任务是否完成或父进程是否退出；收到 `Ping` 立即回 `Pong`（主进程可用来判断 helper 是否假死）。

### 3.3 孤儿提权进程三重兜底

helper 启动后建立以下三层退出保证（MFT 扫描纯只读，任何时刻退出进程都安全）：

1. **父进程句柄监控线程**：helper 启动时用 `OpenProcess(SYNCHRONIZE, false, parent_pid)` 打开主进程句柄，起一个独立线程 `WaitForSingleObject(hParent, INFINITE)`。主进程无论正常退出、崩溃还是被任务管理器强杀，内核都会将该句柄置为 signaled，线程醒来后调用 `std::process::exit(0)` 立即终止 helper。
   - 若 `OpenProcess` 失败（极少见，如权限/句柄限制），不视为致命错误，继续依赖下面两层兜底。
2. **TCP EOF / 读写错误退出**：主进程关闭或异常断开时，helper socket 读到 EOF（0 字节）或连接重置错误，立即置当前任务取消标志并退出进程。
3. **空闲心跳超时退出**：helper 主循环每 200ms 唤醒一次，维护 `last_host_msg_at: Instant`（每次成功从主进程收到任何帧都刷新它）。当**当前没有在跑的扫描任务**且 `last_host_msg_at.elapsed() > 45 秒` 时，helper 主动退出进程。主进程 `HelperConnection` 在连接建立后启动一个后台心跳任务（15 秒间隔），仅在当前没有在途扫描请求时向 helper 发送 `Ping`（有在途扫描时不发，避免与 `Cancel` 写帧交错出错；helper 收到 `Ping` 立即回 `Pong`）。这样即使 TCP 半开，helper 也能在空闲 45 秒内自愈退出。

## 4. 主进程 `HelperManager` 与 `scan_drive` 分流

### 4.1 `HelperManager` 状态

放在 `src-tauri/src/helper.rs`（或单独 `helper_client.rs`），实例存入 `AppState.helper_manager: Arc<HelperManager>`：

```rust
pub struct HelperManager {
    inner: Mutex<HelperManagerState>,
}

enum HelperSessionState {
    NotStarted, // 尚未尝试过
    Ready(HelperConnection), // 已握手、可复用
    Declined, // 用户在本次运行中取消过 UAC（仅内存，不落盘）
    FailedCooldown, // 上次非取消原因启动失败/掉线（手动扫描允许重试一次，自动重扫不弹）
}
```

`HelperConnection` 内含：写半连接（`Arc<Mutex<TcpStream>>`，所有发往 helper 的写帧加锁串行化）、下一 `request_id` 原子计数器、读取分发线程（启动后一直循环读 helper 消息，按 `request_id` 路由到在途扫描的 `std::sync::mpsc` channel / 进度回调）。**锁纪律**：所有 `std::sync::Mutex`（`inner`、写半连接锁）都只在短暂的同步临界区内获取并立即释放，绝不跨 `.await` 持有（避免 Tauri async 任务死锁或 `!Send` future 编译失败）。

### 4.2 `scan_drive_impl` 分流规则

保持现有 IPC 签名与返回类型 `ScanDriveResult` 不变。`AppState` 继续维护 `scan_cancel_token` 槽位互斥锁（helper 扫描与本地扫描共用同一槽位锁，`cancel_scan` 无感复用）。

进入 `scan_drive_impl(mode, ...)` 后按以下顺序决策：

1. **`mode == Filesystem`**：直接走本地 `engine.run(ScanMode::Filesystem, ...)`（现状不变）。
2. **主进程本身已提权**（`is_elevated` 判断为 true，生产实现即 `crate::win32::is_elevated_current() == true`；为可测试性通过 `HelperManager` 上的可注入闭包 `is_elevated_fn` 判断）：直接本地 `engine.run(mode, ...)`，不拉起 helper。这也兼容用户从迁移页“以管理员重启”后的整体提权实例（`--elevated-scan` 启动意图与 `take_startup_scan_intent` 继续正常工作）。
3. **主进程未提权，判断是否需要 helper**：
   - 若 `HelperSessionState::Declined`：**直接本地跑 `ScanMode::Filesystem`**（不弹 UAC、不返回 `NeedsElevation`）。包括显式 `mode == Mft` 也降级为 Filesystem（因为 UAC 已拒绝，MFT 权限做不到，给用户结果优于报错）。
   - 若已有 `Ready` 的存活 helper（先用非阻塞写 `Ping` 或直接下发 `Scan`，写失败说明连接已死，清理为 `NotStarted` 后按“无 helper”重新判断）：
     - 下发 `Scan` 到 helper，收集 `Progress` 事件并通过现有 `emit_progress` 回调原样 emit `dayu://scan-progress`（前端进度条与阶段标题完全无感复用）。
     - 收到匹配的 `request_id` 的 `ScanResult`：
       - 成功：将 `TreeStore` 包成 `Arc<TreeStore>` 存入 `state.current_scan`，构造 `ScanSnapshot` 返回 `ScanDriveResult::Complete`（与本地路径完全一致的代码收尾）。
       - `Cancelled` 或本地 `cancel` 标志为 true：返回 `AppError::Cancelled`。
       - `FastScanUnavailable(reason)`：返回 `ScanDriveResult::FastScanUnavailable { reason }`（前端保留原有“文件系统不支持/原因说明，是否改用文件系统扫描”的询问框）。
       - `Other` / 扫描中途 TCP 断开：记 `logger`/`log` 警告，清理死掉的 helper 连接（状态置 `FailedCooldown`），**本次自动降级在本地跑 `ScanMode::Filesystem` 兜底**，保证用户拿到结果。
     - 若等待结果期间本地 `cancel` 被置 true：先向 helper 发 `Cancel { request_id }`；若 5 秒内 helper 未返回 `Cancelled` 结果，断开 TCP 连接（触发 helper 自杀），清理会话状态为 `NotStarted`，返回 `AppError::Cancelled`。
   - **当前无存活 helper 且状态为 `NotStarted` 或 `FailedCooldown`**：
     - 若 `mode == Mft`（**后台自动重扫**路径）：**直接本地跑 `Filesystem`，不弹 UAC**。
     - 若 `mode == Auto`（**用户手动点击“开始扫描”/“重新扫描”**路径）：调用 `ShellExecuteExW` 拉起 helper（弹 UAC）：
       - **UAC 取消（`ERROR_CANCELLED`）**：把状态设为 `Declined`，**同一次 `scan_drive_impl` 内直接继续执行本地 `ScanMode::Filesystem`** 并返回其结果。前端 `store.loading` 全程为 true，进度无缝切到 `walking_fs`。
       - **非取消的启动失败或握手超时**：记警告日志，状态设为 `FailedCooldown`，本次同样降级跑本地 `Filesystem`。
       - **用户等待 UAC 期间已点“停止扫描”**（本地 `cancel` 标志已 true）：UAC 弹窗关闭后（无论用户点了是还是否）先检查 `cancel`，若已取消直接返回 `AppError::Cancelled`，不扫描也不降级。（极端情况用户点“是”但本地已取消，拉起的 helper 完成握手后立即发 `Shutdown` 让它退出。）

**如何区分“用户手动扫描”与“后台自动重扫”而不改 IPC 签名：**

- 后端现状中，`scheduleAutoRescan()`（`src/stores/scan.ts`）在文件系统失效事件且原快照 `source === 'mft'` 时调用 `scan('mft')`；提权新窗口启动意图调用的是 `scan('mft')`（整体提权时主进程已提权，第 2 步就本地处理了，不会走到 helper）；用户在界面上点击“开始扫描”/“重新扫描”按钮调用的是 `scan()`，默认参数即 `requestedMode = 'auto'`（`mode = Auto`）。
- 因此后端规则天然成立：
  - `mode == Auto` → 视为用户手动发起，允许拉起 helper（弹 UAC）。
  - `mode == Mft` → 仅当已有存活 `Ready` helper 时用 helper；**没有存活 helper 时不弹 UAC**，直接本地降级 `Filesystem`（既符合“后台自动重扫不打扰”，也不会在重启软件后用户只点了 `Mft` 时意外弹窗）。同时前端 `scheduleAutoRescan` 改为传 `'auto'` 还是保持 `'mft'` 都不影响：保持 `'mft'` 即可让自动重扫在 helper 已存活时继续享受 MFT 秒扫、未存活时静默走本地文件系统。

### 4.3 `cancel_scan` 命令改动

`cancel_scan(state)` 保留原有逻辑（把 `state.scan_cancel_token` 的 `AtomicBool` 置 true）。在 `scan_drive_impl` 中当后端发现 `cancel.load() == true` 且当前正在等待 helper 结果时，负责发送 `Cancel` 或断开连接（见 4.2）。`cancel_scan` 本身仍是同步立即返回，不阻塞 IPC。

### 4.4 `AppState` 字段调整

- 新增 `pub helper_manager: Arc<HelperManager>`。
- `src-tauri/src/commands.rs` 中测试用的 `temp_app_state` 构造函数同步补上该字段（默认 `NotStarted`，测试可注入 mock launcher）。
- 为可测试性，`HelperManager` 内部把“拉起进程并握手”的动作抽象为可注入的工厂闭包或 trait（`HelperLauncher`），生产用 `Win32HelperLauncher`，测试用 mock 返回模拟会话或 `Cancelled`/`Failed` 错误，无需在测试里真的弹 UAC。

## 5. 前端改动（`src/stores/scan.ts` 等）

1. `scan.ts` 的 `scan()` 中删除 `result.kind === 'needs_elevation'` 的 `userConfirm('需要管理员权限读取卷元数据...')` + `ipc.restartElevated()` + `appWindow?.destroy()` 整段。
2. 移除 `scan.ts` 顶部不再使用的 `getCurrentWindow` 与 `appWindow` 常量（若其他函数未使用）。
3. 防御性保留：万一后端仍返回 `{ kind: 'needs_elevation' }`（例如未来改动漏网），前端**不弹窗、不重启**，直接 `mode = 'filesystem'; continue` 静默降级继续扫描。
4. `userConfirm` 保留给 `FastScanUnavailable`（非权限类快速扫描失败原因）使用，原有原因提示弹窗行为不变。
5. `src/App.vue` 中 `takeStartupScanIntent` 逻辑**保留不动**：它只会在 exe 带 `--elevated-scan` 参数启动时返回 true，而 `--elevated-scan` 现在只会由迁移页用户主动点击“以管理员重启”产生，属于用户显式要求的重启行为。
6. `ipc.restartElevated`、`ipc.takeStartupScanIntent`、`ScanDriveResult` 中的 `needs_elevation` 类型、`scan-contract.json` 契约全部保留，不破坏契约测试与迁移页按钮。

## 6. 迁移页 VSS 与旧重启命令的边界

- `restart_elevated` Tauri 命令、`win32::request_elevation`（`ShellExecuteW(runas, "--elevated-scan")`）、`--elevated-scan` 启动意图、`MigrateView.vue` 的“以管理员重启”按钮全部**保持原样**。
- 原因：
  1. VSS 快照 `SnapshotGuard`（`src-tauri/src/vss.rs`）持有绑定创建线程 COM 套间（apartment）的 `IVssBackupComponents` 指针，且 `Drop` 必须在创建它的同一线程执行；跨进程无法把 COM 快照对象句柄交给主进程使用。
  2. 迁移本身涉及写目标盘、创建 junction、删源文件、写 journal/history，把它整体放进最小权限原则的只读 MFT helper 会扩大 helper 的攻击面与职责复杂度。
  3. 迁移页的按钮文案就是“以管理员重启”，用户预期明确，不属于“点扫描莫名重开窗口”的问题。

## 7. 安全边界复核

对照 2026-07-20 设计文档中“提权实例不能接收任意命令”的约束：

- 主窗口 WebView 保持**普通用户权限（中完整性级别）**，CSP 维持 `default-src 'self'`、禁止远程导航不变。
- Helper 以高完整性级别运行，只监听**由主进程指定并验令牌、握手后立即关闭监听器**的单条回环连接；除这一条来自启动者（本用户的主进程）的连接外，不接受任何外部连接。
- Helper 协议指令集是**封闭白名单**：`Scan`（仅触发固定的 C 盘 MFT 只读扫描，参数只有配置阈值、排除路径、迁移标注记录，其中路径只用于预设/排除匹配，不执行任意文件读写）、`Cancel`、`Ping`、`Shutdown`。没有执行命令、删除文件、任意路径读取等指令。即使恶意网页代码注入主窗口调用 IPC，最多让 helper 做一次只读磁盘扫描，无法借助提权 helper 读写或执行任意内容。

## 8. 测试策略

1. **`helper.rs` 协议与循环单测（普通权限可跑）**：
   - 帧编解码：空载荷、跨多次 write 的分片帧、连续两帧粘包、超过 64 MiB 长度头拒绝。
   - 用本地 `TcpListener` 双端 + `MockHelperScanner`（可控返回进度、延迟、取消、成功 `TreeStore`、各类 `ScanFailurePayload`）跑 `run_helper_loop`：
     - token 不匹配拒绝；
     - 正常扫描返回 `Progress*` + `ScanResult`；
     - 扫描中途收到 `Cancel` 或断开连接时 scanner 收到取消信号；
     - 收到 `Shutdown` 或 TCP EOF 时循环及时退出。
2. **`HelperManager` 与 `scan_drive_impl` 单测（mock `HelperLauncher`，不弹 UAC）**：
   - 本地已提权（通过注入 `is_elevated` 判断闭包）时不拉起 helper，直接本地引擎 MFT 扫描。
   - 首次 `Auto` 拉起 helper 成功：返回 `source = Mft` 的 `Complete` 快照，`current_scan` 可直接用于 `expand_node`；第二次 `Auto` 复用同一 helper，launcher 只被调用 1 次。
   - 首次 `Auto` 时 UAC 取消：同一次调用返回 `source = Filesystem` 的 `Complete` 快照；状态变为 `Declined`；紧接着第二次 `Auto`、以及 `Mft` 都不再调用 launcher，直接走本地 Filesystem。
   - 无存活 helper 时收到 `mode == Mft`（后台自动重扫路径）：launcher 不被调用，直接本地 Filesystem。
   - 非取消启动失败 / 扫描中途 helper 掉线：本次降级 Filesystem 成功返回；状态记为 `FailedCooldown`，下次手动 `Auto` 会再次尝试 launcher。
   - 扫描中途调用 `cancel_scan`：向 helper 发送 `Cancel` 并返回 `AppError::Cancelled`；helper 超时不响应时断开连接并返回取消。
   - 本地 `cancel` 在拉起 helper 前/等待 UAC 期间已置位：不进入扫描，返回取消。
3. **序列化往返测试**：`TreeStore` 构造包含中文路径、各 `scanStatus`/`accessState`/`recommended` 的树，serde 序列化后反序列化，断言 `children_page`、`roots()`、`reveal_pages`、`apply_migration_patch` 结果与原对象一致。
4. **前端 `src/stores/scan.test.ts`**：
   - mock `scanDrive` 首次返回 `needs_elevation`，断言不再调用 `restartElevated`、不调用窗口 `destroy`，而是接着调 `scanDrive('filesystem')` 并正常完成。
   - 现有 `Auto` / `filesystem` 流程测试保持通过。
5. **回归验证**：运行 `cargo test`（含 `scan_contract_dump` 契约测试）、`pnpm test`（或 `package.json` 中的 vitest 脚本）与 `pnpm build`（确认前端 TS 与 Vite 构建通过）。
