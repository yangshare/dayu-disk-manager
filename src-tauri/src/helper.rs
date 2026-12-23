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

        if current_task.is_none() && last_host_msg_at.elapsed() > idle_timeout {
            log::info!("[mft-helper] 空闲超过 {:?}，自动退出", idle_timeout);
            cancel_and_join_running(&mut current_task, Duration::from_millis(500));
            return HelperLoopExit::IdleTimeout;
        }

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
        HostToHelper::Welcome => LoopControl::Continue,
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
        self.in_flight.store(0, Ordering::Relaxed);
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
