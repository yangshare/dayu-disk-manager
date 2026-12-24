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
    CreateSnapshot {
        session_id: u64,
        volume_root: String,
    },
    ReleaseSnapshot {
        session_id: u64,
    },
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

/// 注意：内部标签（tag = "kind"）枚举的所有非单元变体都必须用结构体变体 `{ ... }`，
/// 既避免 FastScanUnavailable 与内层 FastScanFailure 的 `kind` 键冲突，也避免
/// Other(String) 这类 newtype 变体在 serde 内部标签下直接报 "cannot serialize ... into newtype variant"。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScanFailurePayload {
    Cancelled,
    FastScanUnavailable { reason: FastScanFailure },
    Other { message: String },
}

impl From<ScanDriveError> for ScanFailurePayload {
    fn from(err: ScanDriveError) -> Self {
        match err {
            ScanDriveError::Cancelled => ScanFailurePayload::Cancelled,
            ScanDriveError::FastScanFailure(f) => {
                ScanFailurePayload::FastScanUnavailable { reason: f }
            }
            ScanDriveError::NeedsElevation => ScanFailurePayload::Other {
                message: "需要提权".to_string(),
            },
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

use crate::models::ScanMode;
use crate::scanner::{RealScanEngine, ScanEngine};
use std::net::TcpStream;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

const LOOP_POLL_TIMEOUT: Duration = Duration::from_millis(200);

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

enum VssCmd {
    Release,
    KeepAlive,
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

enum LoopControl {
    Continue,
    Break(HelperLoopExit),
}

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
            for entry in snapshot_sessions.values() {
                let _ = entry.cmd_tx.send(VssCmd::KeepAlive);
            }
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
            let mut deadline = Instant::now() + max_hold;
            loop {
                let now = Instant::now();
                if now >= deadline {
                    log::info!("[mft-helper] 快照会话 {session_id} 超过保持时限，自动释放");
                    break;
                }
                match cmd_rx.recv_timeout(deadline - now) {
                    Ok(VssCmd::Release) | Err(RecvTimeoutError::Disconnected) => break,
                    Ok(VssCmd::KeepAlive) => {
                        deadline = Instant::now() + max_hold;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        log::info!("[mft-helper] 快照会话 {session_id} 超过保持时限，自动释放");
                        break;
                    }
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
        OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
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
    match exit {
        HelperLoopExit::Shutdown | HelperLoopExit::Eof | HelperLoopExit::IdleTimeout => 0,
        HelperLoopExit::IoError | HelperLoopExit::HandshakeFailed => 1,
    }
}

use std::collections::{HashMap, HashSet};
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
pub struct ChildProcessHandle {
    raw: Option<usize>,
}

impl ChildProcessHandle {
    pub fn none() -> Self {
        Self { raw: None }
    }

    #[cfg(windows)]
    pub fn from_raw(raw: usize) -> Self {
        Self {
            raw: if raw == 0 { None } else { Some(raw) },
        }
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
    next_vss_session_id: AtomicU64,
    pending_snapshots: Mutex<HashMap<u64, mpsc::Sender<HelperToHost>>>,
    active_snapshots: Mutex<HashSet<u64>>,
    pending_disconnect: AtomicBool,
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
            next_vss_session_id: AtomicU64::new(1),
            pending_snapshots: Mutex::new(HashMap::new()),
            active_snapshots: Mutex::new(HashSet::new()),
            pending_disconnect: AtomicBool::new(false),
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
                        let _ = c.send_host_msg(&HostToHelper::Ping);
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
                } else {
                    log::warn!(
                        "[dayu] 收到非预期或迟到的 SnapshotReleased（session_id={session_id}）"
                    );
                }
            }
        }
    }

    fn has_active_snapshots(&self) -> bool {
        !self
            .active_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    fn close_if_deferred(&self) {
        if self.pending_disconnect.load(Ordering::SeqCst) && !self.has_active_snapshots() {
            self.handle_transport_dead();
        }
    }

    fn handle_transport_dead(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.active_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.pending_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.in_flight.store(0, Ordering::Relaxed);
        let _ = self
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutdown(Shutdown::Both);
    }

    pub fn disconnect(&self) {
        self.pending_disconnect.store(true, Ordering::SeqCst);
        if !self.has_active_snapshots() {
            self.handle_transport_dead();
        }
    }

    pub fn shutdown(&self) {
        if !self.has_active_snapshots() {
            let _ = self.send_host_msg(&HostToHelper::Shutdown);
        }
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

        self.take_pending(request_id);
        self.disconnect();
        Err(HelperCallError::CancelledByUser)
    }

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
                    self.active_snapshots
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(session_id);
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
            self.active_snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&session_id);
            self.close_if_deferred();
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
        self.active_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&session_id);
        self.close_if_deferred();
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
                        drop(listener);
                        let mut s = stream;
                        // Windows 的 accept 继承 listener 的非阻塞标志；必须显式恢复阻塞模式，
                        // 否则 set_read_timeout(SO_RCVTIMEO) 不生效且 read 立即返回 WSAEWOULDBLOCK。
                        let _ = s.set_nonblocking(false);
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

#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod test_support {
    use super::*;
    pub use crate::models::ScanSource;
    use crate::models::{
        AccessState, PresetCategory, RootFileSummary, ScanMode, TreeNode,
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

    #[test]
    fn scan_failure_other_serializes_and_roundtrips() {
        let outcome = HelperToHost::ScanResult {
            request_id: 3,
            outcome: HelperScanOutcome::Failed {
                error: ScanFailurePayload::Other {
                    message: "需要提权".to_string(),
                },
            },
        };
        let bytes = encode_frame(&outcome).expect("Other 消息必须可序列化");
        let mut cursor = io::Cursor::new(bytes);
        let decoded: HelperToHost = read_frame(&mut cursor).expect("Other 消息必须可反序列化");
        assert!(matches!(
            decoded,
            HelperToHost::ScanResult {
                outcome: HelperScanOutcome::Failed {
                    error: ScanFailurePayload::Other { .. }
                },
                ..
            }
        ));
    }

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
}

#[cfg(test)]
mod loop_tests {
    use super::*;
    use crate::helper::test_support::*;
    use crate::models::{CurrentPhase, ScanMode, ScanSource};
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

    #[test]
    fn ping_renews_snapshot_hold_and_timeout_still_reclaims_when_ping_stops() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let mut h = spawn_vss_helper(provider.clone(), Duration::from_millis(700), Duration::from_secs(30));
        assert!(matches!(
            create_session(&mut h, 1, r"C:\"),
            HelperToHost::SnapshotReady { .. }
        ));
        // 1.2s > 700ms：持续发 Ping 心跳时不应超时回收
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(150));
            write_frame(&mut h.client, &HostToHelper::Ping).unwrap();
            assert!(matches!(
                read_msg(&mut h.client, Duration::from_secs(2)),
                HelperToHost::Pong
            ));
        }
        assert_eq!(provider.drop_count(), 0, "心跳存活期间快照不得被超时回收");
        // 停止发 Ping：700ms 后超时兜底仍应回收
        match read_msg(&mut h.client, Duration::from_secs(3)) {
            HelperToHost::SnapshotReleased { session_id } => assert_eq!(session_id, 1),
            other => panic!("期望超时自动 SnapshotReleased，实际 {other:?}"),
        }
        wait_until(Duration::from_secs(2), || provider.drop_count() == 1);
        write_frame(&mut h.client, &HostToHelper::Shutdown).unwrap();
        let _ = h.handle.join().unwrap();
    }
}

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

    #[test]
    fn disconnect_defers_transport_close_until_last_snapshot_released() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let (conn, server) = connect_vss_pair(provider.clone(), Duration::from_secs(10));
        let cancel = Arc::new(AtomicBool::new(false));
        let remote = conn
            .create_snapshot_remote(r"C:\", &cancel, Duration::from_secs(5))
            .unwrap();

        // 模拟并发扫描失败触发 invalidate_connection -> conn.disconnect()
        conn.disconnect();
        assert!(!conn.is_closed(), "仍有活跃快照租约时不得立即关闭 TCP");

        // 租约释放后快照被正常删除，且延迟关闭生效
        conn.release_snapshot_remote(remote.session_id, Duration::from_secs(3));
        assert_eq!(provider.drop_count(), 1, "快照必须在释放请求后被删除");
        assert!(conn.is_closed(), "最后一个活跃租约释放后应完成延迟关闭");
        let _ = server.join().unwrap();
    }

    #[test]
    fn disconnect_deferred_until_all_snapshots_released_multi_session() {
        let provider = Arc::new(MockVssProvider::ok(DEVICE));
        let (conn, server) = connect_vss_pair(provider.clone(), Duration::from_secs(10));
        let cancel = Arc::new(AtomicBool::new(false));
        let r1 = conn
            .create_snapshot_remote(r"C:\", &cancel, Duration::from_secs(5))
            .unwrap();
        let r2 = conn
            .create_snapshot_remote(r"D:\", &cancel, Duration::from_secs(5))
            .unwrap();
        conn.disconnect();
        assert!(!conn.is_closed());
        conn.release_snapshot_remote(r1.session_id, Duration::from_secs(3));
        assert_eq!(provider.drop_count(), 1);
        assert!(!conn.is_closed(), "仍有第二个租约存活时不应关闭 TCP");
        conn.release_snapshot_remote(r2.session_id, Duration::from_secs(3));
        assert_eq!(provider.drop_count(), 2);
        assert!(conn.is_closed(), "全部租约释放后应关闭 TCP");
        let _ = server.join().unwrap();
    }
}
