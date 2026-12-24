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

    #[test]
    fn launch_failed_returns_vss_error_without_degrade() {
        let launcher = StubLauncher::new(vec![Reply::Failed("启动超时".into())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let cancel = Arc::new(AtomicBool::new(false));
        let degraded = Arc::new(AtomicUsize::new(0));
        let progress = Arc::new(Mutex::new(Vec::new()));
        let err = match run_acquire(&mgr, true, &cancel, &degraded, &progress) {
            Err(e) => e,
            Ok(_) => panic!("启动失败应返回错误"),
        };
        match err {
            AppError::Vss(msg) => assert!(msg.contains("管理员快照服务启动失败"), "msg={msg}"),
            other => panic!("期望 AppError::Vss，实际 {other:?}"),
        }
        assert_eq!(degraded.load(Ordering::SeqCst), 0);
        assert_eq!(launcher.calls(), 1);
    }
}
