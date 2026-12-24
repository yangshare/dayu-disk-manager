use crate::app_state::{recover_pending_decisions, AppState};
use crate::error::{AppError, AppResult};
use crate::file_ops::{FileOps, RealFileOps};
use crate::migrator::{self, MigratePlan};
use crate::models::*;
use crate::safety::{managed_root_conflict, migration_conflict, precheck, Win32Probe};
use crate::scanner::{self, ScanDriveError, TreeStore};
use crate::win32::{ElevationOutcome, VolumeError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

/// VSS 降级提示文案：UAC 被取消或本次运行已拒绝授权时随 `dayu://vss-degraded` 发送。
const VSS_DEGRADED_REASON: &str =
    "未获得快照管理员授权，本次已改用普通模式迁移（未使用 VSS）";

/// 在单个 write lock 内原子失效当前扫描树。
///
/// 取出 store（take），从取出的 store 读 source 决定 auto_rescan，
/// 清 current_scan，emit 失效事件。即使 emit 失败，current_scan 也已清（旧 scan id stale）。
///
/// 调用方按 outcome.source_changed 决定**是否调**本函数：source_changed=false 不调。
/// 本函数内部不做 source_changed 判断（它只管 take+emit）。
fn invalidate_scan_tree(app: &AppHandle, state: &AppState, outcome: &OperationOutcome) {
    let taken = {
        let mut guard = state.current_scan.write().unwrap();
        guard.take()
    };
    let auto_rescan = match taken {
        Some(store) => store.source() == ScanSource::Mft,
        None => false,
    };
    // emit 在锁外（避免 emit 阻塞持锁）。即使事件投递失败，旧 scan id 也已 stale。
    let _ = app.emit(
        "dayu://scan-invalidated",
        ScanInvalidatedEvent {
            reason: outcome.reason.clone(),
            auto_rescan,
        },
    );
}

/// 纯函数版失效辅助：用于单元测试注入 take_fn/emit_fn。
///
/// take_fn 在调用方提供的 current_scan 上取 Option<Arc<TreeStore>>；
/// emit_fn 接收 (reason, auto_rescan) 元组用于断言（emit 抛错时 fn 内部决定）。
#[cfg(test)]
fn invalidate_scan_tree_impl<F, G>(outcome: &OperationOutcome, take_fn: F, mut emit_fn: G)
where
    F: FnOnce() -> Option<Arc<TreeStore>>,
    G: FnMut(&str, bool) -> Result<(), ()>,
{
    let taken = take_fn();
    let auto_rescan = match taken {
        Some(store) => store.source() == ScanSource::Mft,
        None => false,
    };
    let _ = emit_fn(&outcome.reason, auto_rescan);
}

/// 迁移成功后尝试对当前扫描快照做局部补丁（不重扫）并构造 `dayu://scan-patched`
/// 事件载荷。
///
/// 仅当 current_scan 存在、Arc 独占（无并发分页请求持有）且源节点仍在树中时
/// 成功；返回时写锁已释放。任一条件不满足返回 `None`，调用方走现有整树失效兜底。
fn patch_current_scan(
    state: &AppState,
    migration: &Migration,
    link_valid: bool,
) -> Option<ScanPatchedEvent> {
    let mut guard = state.current_scan.write().unwrap();
    let slot = guard.as_mut()?;
    let store = Arc::get_mut(slot)?;
    let patch = store.apply_migration_patch(migration, link_valid)?;
    Some(ScanPatchedEvent {
        scan_id: store.scan_id().to_string(),
        roots: store.roots(),
        updated_nodes: patch.updated_nodes,
        recommended: store.recommended(),
        removed_prefix: patch.removed_prefix,
    })
}

/// 迁移成功后的扫描快照处理：优先局部补丁，补丁不可用才退回整树失效。
///
/// `source_changed=false` 或非成功 reason 且补丁未命中时按需调用
/// `fallback_invalidate`；返回 `Some(event)` 表示应 emit `dayu://scan-patched`。
fn migrate_scan_update<P, I>(
    outcome: &OperationOutcome,
    migration: &Migration,
    link_valid: bool,
    mut try_patch: P,
    mut fallback_invalidate: I,
) -> Option<ScanPatchedEvent>
where
    P: FnMut(&Migration, bool) -> Option<ScanPatchedEvent>,
    I: FnMut(&OperationOutcome),
{
    if !outcome.source_changed {
        return None;
    }
    if outcome.reason == "migrated" {
        if let Some(event) = try_patch(migration, link_valid) {
            return Some(event);
        }
    }
    fallback_invalidate(outcome);
    None
}

/// 把 migrator 返回的 Result<_, (AppError, OperationOutcome)> 转 AppError，
/// 失败时若 outcome.source_changed=true 同步触发扫描树失效。
///
/// 调用方只接 AppError 向上抛；outcome 用于本地副作用。
fn propagate_migrator_error(
    app: &AppHandle,
    state: &AppState,
    err: (AppError, OperationOutcome),
) -> AppError {
    let (app_err, outcome) = err;
    apply_outcome(&outcome, |o| invalidate_scan_tree(app, state, o));
    app_err
}

/// 纯函数版 outcome 应用：仅当 outcome.source_changed=true 时调 on_invalidate_changed。
/// 用于单元测试覆盖命令接线的成功/失败/部分失败三态。
fn apply_outcome<F>(outcome: &OperationOutcome, mut on_invalidate_changed: F)
where
    F: FnMut(&OperationOutcome),
{
    if outcome.source_changed {
        on_invalidate_changed(outcome);
    }
}

/// 构造迁移/还原进度事件转发闭包：把 ProgressEvent emit 到 `dayu://progress`。
fn progress_emitter(app: AppHandle) -> impl Fn(ProgressEvent) {
    move |e| {
        let _ = app.emit("dayu://progress", e);
    }
}

#[tauri::command]
pub async fn scan_drive(
    mode: ScanMode,
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<ScanDriveResult> {
    let emitter = Arc::new(move |evt: ScanProgressEvent| {
        let _ = app.emit("dayu://scan-progress", evt);
    });
    scan_drive_impl(mode, &state, emitter).await
}

async fn scan_drive_impl(
    mode: ScanMode,
    state: &AppState,
    emit_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
) -> AppResult<ScanDriveResult> {
    let cfg = state.store.load_config()?;
    let migrations = state.store.load_migrations()?;
    let excluded_paths = cfg.scan.exclude_paths.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let scan_slot = state.scan_cancel_token.clone();
    {
        let mut active = scan_slot.lock().unwrap();
        if active.is_some() {
            return Err(AppError::Conflict("扫描任务已在运行".into()));
        }
        *active = Some(cancel.clone());
    }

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

    {
        let mut active = scan_slot.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &cancel))
        {
            *active = None;
        }
    }

    match task_result {
        Ok(Ok(_)) if cancel.load(Ordering::Relaxed) => {
            log::info!("扫描: 引擎返回成功但已取消");
            Err(AppError::Cancelled)
        }
        Ok(Ok(outcome)) => {
            let scan_id = outcome.store.scan_id().to_string();
            log::info!(
                "扫描完成: scan_id={scan_id} source={:?} records={} dirs={} files={}",
                outcome.store.source(),
                outcome.diagnostics.scanned_records,
                outcome.diagnostics.scanned_dirs,
                outcome.diagnostics.scanned_files
            );
            // 先发布 store，再从同一 store 构造 snapshot。
            {
                let mut current = state.current_scan.write().unwrap();
                *current = Some(outcome.store.clone());
            }
            let snapshot = ScanSnapshot {
                scan_id: outcome.store.scan_id().to_string(),
                source: outcome.store.source(),
                roots: outcome.store.roots(),
                filtered_root_count: outcome.store.filtered_root_count(),
                root_file_summary: outcome.store.root_file_summary().clone(),
                diagnostics: outcome.diagnostics,
            };
            Ok(ScanDriveResult::Complete { snapshot })
        }
        Ok(Err(ScanDriveError::NeedsElevation)) => {
            log::warn!("扫描: 需要提权（MFT 路径）");
            Ok(ScanDriveResult::NeedsElevation)
        }
        Ok(Err(ScanDriveError::FastScanFailure(f))) => {
            log::warn!("扫描: 快速扫描不可用 {f:?}");
            Ok(ScanDriveResult::FastScanUnavailable { reason: f })
        }
        Ok(Err(ScanDriveError::Cancelled)) => {
            log::info!("扫描: 用户取消");
            Err(AppError::Cancelled)
        }
        Err(e) => Err(e),
    }
}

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
                ScanFailurePayload::Other { message } => {
                    log::warn!("[dayu] helper 扫描失败，本次降级文件系统扫描: {message}");
                    mgr.invalidate_connection(conn, true);
                    HelperScanAttempt::Failed
                }
            }
        }
        Err(HelperCallError::CancelledByUser) => {
            if conn.is_closed() {
                mgr.invalidate_connection(conn, false);
            }
            HelperScanAttempt::Cancelled
        }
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

/// 扫描分流（运行在 spawn_blocking 线程内，不跨 await 持有锁）：
/// 1. Filesystem 或主进程已提权 -> 本地 engine.run；
/// 2. 已有存活 Ready helper -> 下发 helper 扫描（失败本地 Filesystem 兜底）；
/// 3. mode == Mft（后台自动重扫）无存活 helper -> 不弹 UAC，本地 Filesystem；
/// 4. mode == Auto（用户手动点击）无存活 helper -> 拉 helper（最多弹 1 次 UAC），取消/失败均本地降级。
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
        return engine.run(
            mode,
            'C',
            cfg,
            migrations,
            excluded_paths,
            cancel,
            emit_progress,
        );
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

#[tauri::command]
pub fn cancel_scan(state: State<AppState>) -> bool {
    if let Some(token) = state.scan_cancel_token.lock().unwrap().as_ref() {
        token.store(true, Ordering::Relaxed);
        return true;
    }
    false
}

#[tauri::command]
pub async fn expand_node(
    scan_id: String,
    path: String,
    offset: u32,
    limit: u32,
    state: State<'_, AppState>,
) -> AppResult<ChildPage> {
    expand_node_impl(&state, &scan_id, &path, offset, limit)
}

fn expand_node_impl(
    state: &AppState,
    scan_id: &str,
    path: &str,
    offset: u32,
    limit: u32,
) -> AppResult<ChildPage> {
    let store = acquire_store(state, scan_id)?;
    Ok(store.children_page(path, offset, limit))
}

#[tauri::command]
pub async fn reveal_node(
    scan_id: String,
    path: String,
    limit: u32,
    state: State<'_, AppState>,
) -> AppResult<Vec<RevealLevel>> {
    reveal_node_impl(&state, &scan_id, &path, limit)
}

fn reveal_node_impl(
    state: &AppState,
    scan_id: &str,
    path: &str,
    limit: u32,
) -> AppResult<Vec<RevealLevel>> {
    let store = acquire_store(state, scan_id)?;
    store.reveal_pages(path, limit)
}

#[tauri::command]
pub async fn list_recommended(
    scan_id: String,
    state: State<'_, AppState>,
) -> AppResult<Vec<TreeNode>> {
    list_recommended_impl(&state, &scan_id)
}

fn list_recommended_impl(state: &AppState, scan_id: &str) -> AppResult<Vec<TreeNode>> {
    let store = acquire_store(state, scan_id)?;
    Ok(store.recommended())
}

fn acquire_store(state: &AppState, scan_id: &str) -> AppResult<Arc<TreeStore>> {
    let guard = state.current_scan.read().unwrap();
    match guard.as_ref() {
        Some(store) if store.scan_id() == scan_id => Ok(store.clone()),
        _ => Err(AppError::StaleScan),
    }
}

#[tauri::command]
pub async fn precheck_migrate(
    src: String,
    state: State<'_, AppState>,
) -> AppResult<PrecheckReport> {
    let cfg = state.store.load_config()?;
    let existing = state.store.load_migrations()?;
    let src_label = src.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let src_size = scanner::dir_size(std::path::Path::new(&src));
        Ok(precheck(
            std::path::Path::new(&src),
            &cfg,
            &existing,
            src_size,
            &Win32Probe,
        ))
    })
    .await
    .map_err(|e| {
        log::error!("预检失败: src={src_label} {e}");
        AppError::Store(format!("预检任务失败: {e}"))
    })?
}

#[tauri::command]
pub async fn start_migrate(
    migration_id: String,
    src: String,
    preset_id: Option<String>,
    enable_vss: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Migration> {
    let cfg = state.store.load_config()?;
    let src_path = PathBuf::from(&src);
    let existing = state.store.load_migrations()?;
    if let Some(conflict) = migration_conflict(&src_path, &existing) {
        return Err(AppError::Conflict(conflict));
    }
    if let Some(conflict) = managed_root_conflict(&src_path, &cfg) {
        return Err(AppError::Conflict(conflict));
    }
    let preset = preset_id
        .as_ref()
        .and_then(|id| cfg.presets.iter().find(|p| &p.id == id));
    let subdir = preset
        .map(|p| p.target_subdir.clone())
        .unwrap_or_else(|| "custom".into());
    let target = format!(
        "{}/{}/{}/data",
        cfg.repository.trim_end_matches('/'),
        subdir,
        migration_id
    );
    let tmp = format!("{}.tmp", target);
    let old_path = format!("{}.dayu-old-{}", src.replace('/', "\\"), migration_id);
    let task_id = format!("task-{migration_id}");
    let (src_serial, _) = crate::win32::volume_info(&src_path).unwrap_or((String::new(), false));
    let (tgt_serial, _) =
        crate::win32::volume_info(std::path::Path::new(&target)).unwrap_or((String::new(), false));

    let plan = MigratePlan {
        task_id: task_id.clone(),
        migration_id: migration_id.clone(),
        src: src_path,
        target: target.into(),
        tmp: tmp.into(),
        old_path: old_path.into(),
        preset_id: preset_id.clone(),
        source_volume_serial: src_serial,
        target_volume_serial: tgt_serial,
        enable_vss,
        copy_concurrency: None,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_slot = state.cancel_token.clone();
    {
        let mut active = cancel_slot.lock().unwrap();
        if active.is_some() {
            return Err(AppError::Conflict("已有迁移或还原任务正在运行".into()));
        }
        *active = Some(cancel.clone());
    }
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
    .await
    .map_err(|e| {
        log::error!("迁移任务失败: {e}");
        AppError::Store(format!("迁移任务失败: {e}"))
    });

    {
        let mut active = cancel_slot.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &cancel))
        {
            *active = None;
        }
    }

    match task_result {
        Ok(Ok((migration, outcome))) => {
            let link_valid = crate::junction::verify(Path::new(&migration.source));
            if let Some(event) = migrate_scan_update(
                &outcome,
                &migration,
                link_valid,
                |m, valid| patch_current_scan(&state, m, valid),
                |o| invalidate_scan_tree(&app, &state, o),
            ) {
                let _ = app.emit("dayu://scan-patched", event);
            }
            Ok(migration)
        }
        Ok(Err(err)) => Err(propagate_migrator_error(&app, &state, err)),
        Err(join_err) => Err(AppError::Store(format!("迁移任务失败: {join_err}"))),
    }
}

#[tauri::command]
pub fn cancel_migrate(state: State<AppState>) -> bool {
    if let Some(tok) = state.cancel_token.lock().unwrap().as_ref() {
        tok.store(true, Ordering::SeqCst);
        return true;
    }
    false
}

/// 进程在 restore 的复制阶段前意外退出时，journal 只会停在 `created`。
/// 该状态尚未改动 source junction；清理本次专属 tmp 后可安全重试。
/// 其它阶段可能已移除 junction 或切换目录，必须保留给人工恢复处理。
fn release_retryable_restore_lock<F>(
    journal: &crate::journal::Journal,
    migration_id: &str,
    mut cleanup_tmp: F,
) -> AppResult<bool>
where
    F: FnMut(&std::path::Path) -> AppResult<()>,
{
    let task_id = format!("restore-{migration_id}");
    let pending = journal.recover_pending()?;
    let Some(entry) = pending.into_iter().find(|entry| entry.task_id == task_id) else {
        return Ok(false);
    };

    if entry.op != "restore" || entry.migration_id != migration_id {
        return Err(AppError::Conflict(format!(
            "任务 {task_id} 的 journal 记录不匹配，无法自动恢复"
        )));
    }
    if entry.stage != "created" {
        return Err(AppError::Conflict(format!(
            "检测到中断的还原任务，当前阶段为 {}，请先处理恢复建议",
            entry.stage
        )));
    }

    cleanup_tmp(std::path::Path::new(&entry.tmp))?;
    journal.cancel(&task_id)?;
    Ok(true)
}

#[tauri::command]
pub async fn start_restore(
    migration_id: String,
    enable_vss: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<bool> {
    let migs = state.store.load_migrations()?;
    let mig = migs
        .into_iter()
        .find(|m| m.id == migration_id)
        .ok_or_else(|| AppError::Store("迁移记录不存在".into()))?;
    let app2 = app.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_slot = state.cancel_token.clone();
    {
        let mut active = cancel_slot.lock().unwrap();
        if active.is_some() {
            return Err(AppError::Conflict("已有迁移或还原任务正在运行".into()));
        }
        *active = Some(cancel.clone());
    }
    let cleanup_result = release_retryable_restore_lock(&state.journal, &migration_id, |tmp| {
        let ops = RealFileOps;
        if ops.is_reparse_point(tmp) {
            return Err(AppError::Conflict(format!(
                "中断还原的临时路径是链接，拒绝自动清理: {}",
                tmp.display()
            )));
        }
        ops.remove_tree(tmp)
    });
    if let Err(err) = cleanup_result {
        let mut active = cancel_slot.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &cancel))
        {
            *active = None;
        }
        return Err(err);
    }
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
    .await
    .map_err(|e| {
        log::error!("还原任务失败: {e}");
        AppError::Store(format!("还原任务失败: {e}"))
    });

    {
        let mut active = cancel_slot.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &cancel))
        {
            *active = None;
        }
    }

    match task_result {
        Ok(Ok(outcome)) => {
            if outcome.source_changed {
                invalidate_scan_tree(&app, &state, &outcome);
            }
            Ok(true)
        }
        Ok(Err(err)) => Err(propagate_migrator_error(&app, &state, err)),
        Err(join_err) => Err(AppError::Store(format!("还原任务失败: {join_err}"))),
    }
}

#[tauri::command]
pub fn list_links(state: State<AppState>) -> AppResult<Vec<crate::app_state::LinkItem>> {
    use crate::app_state::LinkItem;
    let migs = state.store.load_migrations()?;
    Ok(migs
        .into_iter()
        .map(|m| {
            let valid = crate::junction::verify(std::path::Path::new(&m.source));
            let target_exists = std::path::Path::new(&m.target).exists();
            LinkItem {
                id: m.id.clone(),
                source: m.source.clone(),
                target: m.target.clone(),
                preset: m.preset.clone(),
                created_at: m.created_at.clone(),
                status: serde_json::to_string(&m.status)
                    .unwrap_or_default()
                    .trim_matches('"')
                    .into(),
                valid,
                broken: !target_exists,
            }
        })
        .collect())
}

#[tauri::command]
pub fn break_link_cmd(
    migration_id: String,
    app: AppHandle,
    state: State<AppState>,
) -> AppResult<bool> {
    let migs = state.store.load_migrations()?;
    let mig = migs
        .into_iter()
        .find(|m| m.id == migration_id)
        .ok_or_else(|| AppError::Store("迁移记录不存在".into()))?;
    match migrator::break_link(&RealFileOps, &state.store, &state.history, &mig) {
        Ok(outcome) => {
            if outcome.source_changed {
                invalidate_scan_tree(&app, &state, &outcome);
            }
            Ok(true)
        }
        Err(err) => Err(propagate_migrator_error(&app, &state, err)),
    }
}

#[tauri::command]
pub fn list_history(
    op: Option<String>,
    from: Option<String>,
    to: Option<String>,
    state: State<AppState>,
) -> AppResult<Vec<HistoryEntry>> {
    let range = match (from.as_ref(), to.as_ref()) {
        (Some(a), Some(b)) => Some((a.as_str(), b.as_str())),
        _ => None,
    };
    state.history.list(op.as_deref(), range)
}

#[tauri::command]
pub fn get_config(state: State<AppState>) -> AppResult<Config> {
    state.store.load_config()
}

#[tauri::command]
pub fn save_config(config: Config, state: State<AppState>) -> AppResult<()> {
    state.store.save_config(&config)
}

#[tauri::command]
pub fn export_history(state: State<AppState>) -> AppResult<String> {
    state.history.export_all_json()
}

#[tauri::command]
pub fn get_recovery_advice(state: State<AppState>) -> AppResult<Vec<(String, String, String)>> {
    let pending = state.journal.recover_pending()?;
    Ok(recover_pending_decisions(&pending))
}

#[tauri::command]
pub async fn restart_elevated(app: AppHandle, _state: State<'_, AppState>) -> AppResult<bool> {
    // 新进程启动时会读取窗口状态文件；必须在启动提权实例前落盘，否则恢复的是上一次的状态。
    if let Err(e) = app.save_window_state(StateFlags::all()) {
        log::warn!("提权重启前保存窗口状态失败: {e}");
    }
    restart_elevated_impl(crate::win32::request_elevation).await
}

async fn restart_elevated_impl(
    elevation_fn: impl Fn(&str) -> Result<ElevationOutcome, VolumeError> + Send + 'static,
) -> AppResult<bool> {
    let outcome = tauri::async_runtime::spawn_blocking(move || elevation_fn("--elevated-scan"))
        .await
        .map_err(|e| {
            log::error!("提权任务失败: {e}");
            AppError::Store(format!("提权任务失败: {e}"))
        })?
        .map_err(|e| AppError::Win32(e.to_string()))?;

    match outcome {
        ElevationOutcome::Launched => Ok(true),
        ElevationOutcome::Cancelled => Err(AppError::Win32("用户取消 UAC 提权".into())),
        ElevationOutcome::Failed { code } => {
            Err(AppError::Win32(format!("UAC 提权启动失败，code={code}")))
        }
    }
    // 关键：后端任何分支都不退出当前进程。"成功后关闭旧窗口"由前端 T11 处理。
}

#[tauri::command]
pub async fn take_startup_scan_intent(state: State<'_, AppState>) -> AppResult<bool> {
    take_startup_scan_intent_impl(&state)
}

fn take_startup_scan_intent_impl(state: &AppState) -> AppResult<bool> {
    let mut guard = state.startup_scan_intent.lock().unwrap();
    let intent = guard.unwrap_or(false);
    *guard = Some(false);
    Ok(intent)
}

#[tauri::command]
pub fn open_directory(path: String) -> AppResult<()> {
    crate::win32::open_directory(Path::new(&path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{RootFileSummary, ScanDiagnostics, ScanSource};
    use crate::scanner::{ScanEngine, ScanOutcome};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, RwLock};

    struct MockScanEngine {
        result: Mutex<Option<Result<ScanOutcome, ScanDriveError>>>,
        cancel_before_return: bool,
    }

    impl MockScanEngine {
        fn success(store: Arc<TreeStore>, diagnostics: ScanDiagnostics) -> Self {
            Self {
                result: Mutex::new(Some(Ok(ScanOutcome { store, diagnostics }))),
                cancel_before_return: false,
            }
        }

        fn success_after_cancellation(store: Arc<TreeStore>, diagnostics: ScanDiagnostics) -> Self {
            Self {
                result: Mutex::new(Some(Ok(ScanOutcome { store, diagnostics }))),
                cancel_before_return: true,
            }
        }

        fn needs_elevation() -> Self {
            Self {
                result: Mutex::new(Some(Err(ScanDriveError::NeedsElevation))),
                cancel_before_return: false,
            }
        }

        fn fast_scan_failure(f: FastScanFailure) -> Self {
            Self {
                result: Mutex::new(Some(Err(ScanDriveError::FastScanFailure(f)))),
                cancel_before_return: false,
            }
        }

        fn cancelled() -> Self {
            Self {
                result: Mutex::new(Some(Err(ScanDriveError::Cancelled))),
                cancel_before_return: false,
            }
        }
    }

    impl ScanEngine for MockScanEngine {
        fn run(
            &self,
            _mode: ScanMode,
            _root_drive: char,
            _cfg: Config,
            _migrations: Vec<Migration>,
            _excluded_paths: Vec<String>,
            cancel: Arc<AtomicBool>,
            _on_progress: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>,
        ) -> Result<ScanOutcome, ScanDriveError> {
            let result = self
                .result
                .lock()
                .unwrap()
                .take()
                .expect("MockScanEngine 只能使用一次");
            if self.cancel_before_return {
                cancel.store(true, Ordering::Relaxed);
            }
            result
        }
    }

    fn empty_store(scan_id: &str) -> Arc<TreeStore> {
        let summary = RootFileSummary {
            direct_file_size_bytes: 0,
            direct_file_count: 0,
            system_metadata_size_bytes: None,
            total_known_size_bytes: 0,
            incomplete: false,
        };
        Arc::new(TreeStore::from_parts(
            scan_id.into(),
            ScanSource::Mft,
            summary,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            Vec::new(),
        ))
    }

    fn temp_app_state(engine: Arc<dyn ScanEngine>) -> AppState {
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
            helper_manager: Arc::new(crate::helper::HelperManager::with_launcher(
                Arc::new(crate::helper::Win32HelperLauncher),
                Arc::new(|| true),
            )),
        }
    }

    fn no_op_progress() -> Arc<dyn Fn(ScanProgressEvent) + Send + Sync> {
        Arc::new(|_| {})
    }

    #[test]
    fn retryable_created_restore_lock_cleans_tmp_and_allows_retry() {
        let dir = tempfile::tempdir().unwrap();
        let journal = crate::journal::Journal::new(dir.path().join("journal.jsonl")).unwrap();
        let tmp = dir.path().join("restore-tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("partial.bin"), b"partial").unwrap();
        journal
            .begin(
                "restore-m1",
                "m1",
                "restore",
                "C:/source",
                "D:/target",
                &tmp.to_string_lossy(),
                "C:/source.old",
            )
            .unwrap();

        let released = release_retryable_restore_lock(&journal, "m1", |path| {
            std::fs::remove_dir_all(path)?;
            Ok(())
        })
        .unwrap();

        assert!(released);
        assert!(!tmp.exists());
        assert!(journal.recover_pending().unwrap().is_empty());
        assert!(
            journal
                .begin(
                    "restore-m1",
                    "m1",
                    "restore",
                    "C:/source",
                    "D:/target",
                    &tmp.to_string_lossy(),
                    "C:/source.old",
                )
                .is_ok(),
            "释放后同一还原任务应可重试"
        );
    }

    #[test]
    fn later_restore_stage_requires_manual_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let journal = crate::journal::Journal::new(dir.path().join("journal.jsonl")).unwrap();
        journal
            .begin(
                "restore-m2",
                "m2",
                "restore",
                "C:/source",
                "D:/target",
                "C:/restore-tmp",
                "C:/source.old",
            )
            .unwrap();
        journal.mark_stage("restore-m2", "restore_copied").unwrap();

        let result =
            release_retryable_restore_lock(&journal, "m2", |_| panic!("后续阶段不应自动清理"));

        assert!(
            matches!(result, Err(AppError::Conflict(message)) if message.contains("restore_copied"))
        );
        assert_eq!(journal.recover_pending().unwrap().len(), 1);
    }

    #[test]
    fn needs_elevation_returns_before_lock_released() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        let result = tauri::async_runtime::block_on(scan_drive_impl(
            ScanMode::Auto,
            &state,
            no_op_progress(),
        ))
        .unwrap();
        assert!(matches!(result, ScanDriveResult::NeedsElevation));
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
    }

    #[test]
    fn fast_scan_failure_preserves_old_snapshot() {
        let old_store = empty_store("old");
        let state = temp_app_state(Arc::new(MockScanEngine::fast_scan_failure(
            FastScanFailure::UnsupportedFilesystem {
                actual: "fat32".into(),
            },
        )));
        *state.current_scan.write().unwrap() = Some(old_store.clone());

        let result = tauri::async_runtime::block_on(scan_drive_impl(
            ScanMode::Auto,
            &state,
            no_op_progress(),
        ))
        .unwrap();

        assert!(matches!(
            result,
            ScanDriveResult::FastScanUnavailable {
                reason: FastScanFailure::UnsupportedFilesystem { .. }
            }
        ));
        assert_eq!(
            state
                .current_scan
                .read()
                .unwrap()
                .as_ref()
                .map(|s| s.scan_id().to_string()),
            Some("old".to_string())
        );
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
    }

    #[test]
    fn cancelled_preserves_old_snapshot() {
        let old_store = empty_store("old");
        let state = temp_app_state(Arc::new(MockScanEngine::cancelled()));
        *state.current_scan.write().unwrap() = Some(old_store.clone());

        let result = tauri::async_runtime::block_on(scan_drive_impl(
            ScanMode::Auto,
            &state,
            no_op_progress(),
        ));

        assert!(matches!(result, Err(AppError::Cancelled)));
        assert_eq!(
            state
                .current_scan
                .read()
                .unwrap()
                .as_ref()
                .map(|s| s.scan_id().to_string()),
            Some("old".to_string())
        );
    }

    #[test]
    fn late_cancellation_does_not_publish_completed_snapshot() {
        let old_store = empty_store("old");
        let new_store = empty_store("new");
        let diagnostics = ScanDiagnostics {
            scanned_records: 1,
            scanned_dirs: 0,
            scanned_files: 0,
            skipped_records: 0,
            orphan_entries: 0,
            hard_link_entries: 0,
            unresolved_extensions: 0,
        };
        let state = temp_app_state(Arc::new(MockScanEngine::success_after_cancellation(
            new_store,
            diagnostics,
        )));
        *state.current_scan.write().unwrap() = Some(old_store);

        let result = tauri::async_runtime::block_on(scan_drive_impl(
            ScanMode::Auto,
            &state,
            no_op_progress(),
        ));

        assert!(matches!(result, Err(AppError::Cancelled)));
        assert_eq!(
            state
                .current_scan
                .read()
                .unwrap()
                .as_ref()
                .map(|store| store.scan_id()),
            Some("old")
        );
    }

    #[test]
    fn success_atomically_replaces_snapshot() {
        let old_store = empty_store("old");
        let new_store = empty_store("new");
        let diagnostics = ScanDiagnostics {
            scanned_records: 1,
            scanned_dirs: 2,
            scanned_files: 3,
            skipped_records: 0,
            orphan_entries: 0,
            hard_link_entries: 0,
            unresolved_extensions: 0,
        };
        let state = temp_app_state(Arc::new(MockScanEngine::success(
            new_store.clone(),
            diagnostics.clone(),
        )));
        *state.current_scan.write().unwrap() = Some(old_store);

        let result = tauri::async_runtime::block_on(scan_drive_impl(
            ScanMode::Auto,
            &state,
            no_op_progress(),
        ))
        .unwrap();

        match result {
            ScanDriveResult::Complete { snapshot } => {
                assert_eq!(snapshot.scan_id, "new");
                assert_eq!(snapshot.diagnostics.scanned_records, 1);
            }
            _ => panic!("期望 Complete"),
        }
        assert_eq!(
            state
                .current_scan
                .read()
                .unwrap()
                .as_ref()
                .map(|s| s.scan_id().to_string()),
            Some("new".to_string())
        );
    }

    #[test]
    fn stale_scan_on_id_mismatch() {
        let store = empty_store("a");
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(store);

        let result = expand_node_impl(&state, "b", "C:\\", 0, 10);
        assert!(matches!(result, Err(AppError::StaleScan)));
    }

    #[test]
    fn stale_scan_on_empty() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        let result = expand_node_impl(&state, "x", "C:\\", 0, 10);
        assert!(matches!(result, Err(AppError::StaleScan)));
    }

    fn sample_store() -> Arc<TreeStore> {
        let summary = RootFileSummary {
            direct_file_size_bytes: 0,
            direct_file_count: 0,
            system_metadata_size_bytes: None,
            total_known_size_bytes: 0,
            incomplete: false,
        };
        let mut nodes = HashMap::new();
        let a = TreeNode {
            path: r"C:\A".into(),
            display_name: "A".into(),
            size_bytes: 100,
            linked_target_size_bytes: None,
            file_count: 0,
            dir_count: 1,
            depth: 1,
            is_reparse: false,
            reparse_tag: None,
            is_junction: false,
            access_state: AccessState::Unknown,
            matched_preset: None,
            category: None,
            auto_migrate: false,
            scan_status: None,
            migration_id: None,
            child_count: 1,
            filtered_child_count: 0,
        };
        let b = TreeNode {
            path: r"C:\A\B".into(),
            display_name: "B".into(),
            size_bytes: 50,
            linked_target_size_bytes: None,
            file_count: 0,
            dir_count: 1,
            depth: 2,
            is_reparse: false,
            reparse_tag: None,
            is_junction: false,
            access_state: AccessState::Unknown,
            matched_preset: None,
            category: None,
            auto_migrate: false,
            scan_status: None,
            migration_id: None,
            child_count: 0,
            filtered_child_count: 0,
        };
        nodes.insert(r"c:\a".into(), a);
        nodes.insert(r"c:\a\b".into(), b);
        let mut children = HashMap::new();
        children.insert(r"c:\".into(), vec![r"c:\a".into()]);
        children.insert(r"c:\a".into(), vec![r"c:\a\b".into()]);
        let mut parent = HashMap::new();
        parent.insert(r"c:\a".into(), r"c:\".into());
        parent.insert(r"c:\a\b".into(), r"c:\a".into());
        Arc::new(TreeStore::from_parts(
            "sample".into(),
            ScanSource::Mft,
            summary,
            nodes,
            children,
            parent,
            vec![r"c:\a".into()],
            0,
            Vec::new(),
        ))
    }

    #[test]
    fn expand_node_returns_child_page() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(sample_store());

        let page = expand_node_impl(&state, "sample", r"C:\A", 0, 10).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].path, r"C:\A\B");
    }

    #[test]
    fn reveal_node_returns_chain() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(sample_store());

        let levels = reveal_node_impl(&state, "sample", r"C:\A\B", 10).unwrap();
        assert_eq!(levels.len(), 2);
        assert!(levels.iter().any(|l| l.parent_path == r"c:\"));
        assert!(levels.iter().any(|l| l.parent_path == r"C:\A"));
    }

    #[test]
    fn list_recommended_returns_nodes() {
        let summary = RootFileSummary {
            direct_file_size_bytes: 0,
            direct_file_count: 0,
            system_metadata_size_bytes: None,
            total_known_size_bytes: 0,
            incomplete: false,
        };
        let mut nodes = HashMap::new();
        let a = TreeNode {
            path: r"C:\A".into(),
            display_name: "A".into(),
            size_bytes: 100,
            linked_target_size_bytes: None,
            file_count: 0,
            dir_count: 1,
            depth: 1,
            is_reparse: false,
            reparse_tag: None,
            is_junction: false,
            access_state: AccessState::Unknown,
            matched_preset: Some("p1".into()),
            category: None,
            auto_migrate: false,
            scan_status: None,
            migration_id: None,
            child_count: 0,
            filtered_child_count: 0,
        };
        nodes.insert(r"c:\a".into(), a);
        let store_with_rec = Arc::new(TreeStore::from_parts(
            "rec".into(),
            ScanSource::Mft,
            summary,
            nodes,
            HashMap::new(),
            HashMap::new(),
            vec![r"c:\a".into()],
            0,
            vec![r"c:\a".into()],
        ));
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(store_with_rec);

        let nodes = list_recommended_impl(&state, "rec").unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].path, r"C:\A");
    }

    #[test]
    fn cancel_scan_returns_false_when_idle() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        assert!(!cancel_scan_impl(&state));
    }

    fn cancel_scan_impl(state: &AppState) -> bool {
        if let Some(token) = state.scan_cancel_token.lock().unwrap().as_ref() {
            token.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    #[test]
    fn read_commands_dont_hold_scan_lock() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(sample_store());

        // 读树命令使用短读锁，scan_slot（scan_cancel_token）应保持空闲
        let _ = expand_node_impl(&state, "sample", r"C:\A", 0, 10).unwrap();
        let _ = reveal_node_impl(&state, "sample", r"C:\A\B", 10).unwrap();
        let _ = list_recommended_impl(&state, "sample").unwrap();

        assert!(state.scan_cancel_token.try_lock().is_ok());
    }

    fn temp_app_state_with_intent(intent: Option<bool>) -> AppState {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.startup_scan_intent.lock().unwrap() = intent;
        state
    }

    #[test]
    fn take_startup_scan_intent_one_shot_true() {
        let state = temp_app_state_with_intent(Some(true));
        assert!(take_startup_scan_intent_impl(&state).unwrap());
        assert!(!take_startup_scan_intent_impl(&state).unwrap());
        assert!(!take_startup_scan_intent_impl(&state).unwrap());
    }

    #[test]
    fn take_startup_scan_intent_false_on_normal_start() {
        let state = temp_app_state_with_intent(Some(false));
        assert!(!take_startup_scan_intent_impl(&state).unwrap());
    }

    #[test]
    fn take_startup_scan_intent_false_when_none() {
        let state = temp_app_state_with_intent(None);
        assert!(!take_startup_scan_intent_impl(&state).unwrap());
    }

    #[test]
    fn restart_elevated_returns_true_on_launched() {
        let result = tauri::async_runtime::block_on(restart_elevated_impl(|_| {
            Ok(ElevationOutcome::Launched)
        }));
        assert!(result.unwrap());
    }

    #[test]
    fn restart_elevated_returns_err_on_cancelled() {
        let result = tauri::async_runtime::block_on(restart_elevated_impl(|_| {
            Ok(ElevationOutcome::Cancelled)
        }));
        let err = result.unwrap_err().to_string();
        assert!(err.contains("取消"), "错误信息应提示取消: {}", err);
    }

    #[test]
    fn restart_elevated_returns_err_on_failed() {
        let result = tauri::async_runtime::block_on(restart_elevated_impl(|_| {
            Ok(ElevationOutcome::Failed { code: 5 })
        }));
        let err = result.unwrap_err().to_string();
        assert!(err.contains("code=5"), "错误信息应包含 code: {}", err);
    }

    #[test]
    fn restart_elevated_never_exits_process() {
        let called = Arc::new(AtomicBool::new(false));
        let c = called.clone();
        let result = tauri::async_runtime::block_on(restart_elevated_impl(move |_| {
            c.store(true, Ordering::SeqCst);
            Ok(ElevationOutcome::Launched)
        }));
        assert!(called.load(Ordering::SeqCst), "mock 应被调用");
        assert!(result.unwrap(), "函数应正常返回而非退出进程");
    }

    #[test]
    fn csp_is_non_null_and_local_only() {
        let raw = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tauri.conf.json"))
            .expect("读取 tauri.conf.json 失败");
        let conf: serde_json::Value = serde_json::from_str(&raw).expect("tauri.conf.json 解析失败");
        let csp = conf["app"]["security"]["csp"]
            .as_str()
            .expect("CSP 必须是非空字符串");
        assert!(
            csp.contains("default-src 'self'"),
            "CSP 必须限制 default-src 为 'self': {csp}"
        );
        assert!(
            !csp.contains("http://"),
            "CSP 不得包含 http:// 远程源: {csp}"
        );
        assert!(
            !csp.contains("https://"),
            "CSP 不得包含 https:// 远程源: {csp}"
        );
    }

    #[test]
    fn no_shell_execute_permission() {
        let raw = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/capabilities/default.json"
        ))
        .expect("读取 capabilities/default.json 失败");
        let cap: serde_json::Value =
            serde_json::from_str(&raw).expect("capabilities/default.json 解析失败");
        let perms = cap["permissions"]
            .as_array()
            .expect("capabilities 必须有 permissions 数组");
        for p in perms {
            let s = p.as_str().unwrap_or("");
            assert!(
                !s.contains("shell:allow-execute"),
                "禁止 shell:allow-execute: {s}"
            );
            assert!(!s.contains("shell:default"), "禁止 shell:default: {s}");
            // process 插件仅放行 updater 安装完成后重启自身所需的 allow-restart；
            // 其余 process:* 权限（如 spawn / kill）一律禁止。
            if s.contains("process:") {
                assert_eq!(
                    s, "process:allow-restart",
                    "仅允许 process:allow-restart（updater 重启），禁止其它 process 类 permission: {s}"
                );
            }
        }
    }

    // ===== T10: 文件系统操作后整树失效 =====

    /// 构造合成 TreeStore 用于注入 current_scan。
    fn synthetic_store(scan_id: &str, source: ScanSource) -> Arc<TreeStore> {
        let summary = RootFileSummary {
            direct_file_size_bytes: 0,
            direct_file_count: 0,
            system_metadata_size_bytes: None,
            total_known_size_bytes: 0,
            incomplete: false,
        };
        Arc::new(TreeStore::from_parts(
            scan_id.into(),
            source,
            summary,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            0,
            Vec::new(),
        ))
    }

    fn sample_node(
        path: &str,
        display_name: &str,
        depth: u32,
        size_bytes: u64,
        file_count: u64,
        dir_count: u64,
        child_count: u32,
    ) -> TreeNode {
        TreeNode {
            path: path.into(),
            display_name: display_name.into(),
            size_bytes,
            linked_target_size_bytes: None,
            file_count,
            dir_count,
            depth,
            is_reparse: false,
            reparse_tag: None,
            is_junction: false,
            access_state: AccessState::Unknown,
            matched_preset: None,
            category: None,
            auto_migrate: false,
            scan_status: None,
            migration_id: None,
            child_count,
            filtered_child_count: 0,
        }
    }

    /// 构造含 C:\A\S（含后代 Deep）的 TreeStore，供迁移补丁接线测试使用。
    fn populated_store(scan_id: &str) -> Arc<TreeStore> {
        let summary = RootFileSummary {
            direct_file_size_bytes: 0,
            direct_file_count: 0,
            system_metadata_size_bytes: None,
            total_known_size_bytes: 0,
            incomplete: false,
        };
        let mut nodes = HashMap::new();
        nodes.insert(
            r"c:\a".to_string(),
            sample_node(r"C:\A", "A", 1, 1000, 10, 4, 2),
        );
        let mut source = sample_node(r"C:\A\S", "S", 2, 600, 6, 2, 1);
        source.matched_preset = Some("p1".into());
        nodes.insert(r"c:\a\s".to_string(), source);
        nodes.insert(
            r"c:\a\s\deep".to_string(),
            sample_node(r"C:\A\S\Deep", "Deep", 3, 100, 0, 1, 0),
        );
        nodes.insert(
            r"c:\a\b".to_string(),
            sample_node(r"C:\A\B", "B", 2, 400, 4, 1, 0),
        );
        let mut children = HashMap::new();
        children.insert("c:".to_string(), vec![r"c:\a".to_string()]);
        children.insert(
            r"c:\a".to_string(),
            vec![r"c:\a\s".to_string(), r"c:\a\b".to_string()],
        );
        children.insert(r"c:\a\s".to_string(), vec![r"c:\a\s\deep".to_string()]);
        let mut parent = HashMap::new();
        parent.insert(r"c:\a".to_string(), "c:".to_string());
        parent.insert(r"c:\a\s".to_string(), r"c:\a".to_string());
        parent.insert(r"c:\a\s\deep".to_string(), r"c:\a\s".to_string());
        parent.insert(r"c:\a\b".to_string(), r"c:\a".to_string());
        Arc::new(TreeStore::from_parts(
            scan_id.into(),
            ScanSource::Mft,
            summary,
            nodes,
            children,
            parent,
            vec![r"c:\a".to_string()],
            0,
            vec![r"c:\a\s".to_string()],
        ))
    }

    fn migration_for_source(id: &str, source: &str) -> Migration {
        Migration {
            id: id.into(),
            schema_version: 1,
            source: source.into(),
            target: format!(r"D:\Migrated\custom\{id}\data"),
            old_path: String::new(),
            preset: None,
            created_at: "2026-07-20T00:00:00Z".into(),
            status: MigrationStatus::Active,
            source_volume_serial: "C".into(),
            target_volume_serial: "D".into(),
            recycle_bin_ref: String::new(),
            pending_cleanup: None,
        }
    }

    #[test]
    fn patch_current_scan_updates_snapshot_in_place_and_builds_event() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(populated_store("scan-1"));
        let mig = migration_for_source("m1", r"C:\A\S");

        let event = patch_current_scan(&state, &mig, true).expect("补丁应命中");

        assert_eq!(event.scan_id, "scan-1");
        assert_eq!(event.removed_prefix, r"C:\A\S");
        assert_eq!(event.roots.len(), 1);
        assert_eq!(event.roots[0].size_bytes, 400);
        assert_eq!(
            event.roots[0].scan_status,
            Some(ScanItemStatus::ContainsMigrated)
        );
        assert_eq!(event.updated_nodes.len(), 2);
        assert!(event.recommended.is_empty());

        let guard = state.current_scan.read().unwrap();
        let store = guard.as_ref().unwrap();
        assert_eq!(
            store.scan_id(),
            "scan-1",
            "scan id 保持不变，前端缓存继续有效"
        );
        let source = store.node(r"C:\A\S").unwrap();
        assert_eq!(source.scan_status, Some(ScanItemStatus::Migrated));
        assert_eq!(source.linked_target_size_bytes, Some(600));
        assert!(store.node(r"C:\A\S\Deep").is_none());
    }

    #[test]
    fn patch_current_scan_falls_back_when_missing_or_busy() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(populated_store("scan-1"));

        let missing = migration_for_source("m1", r"C:\NotInTree");
        assert!(patch_current_scan(&state, &missing, true).is_none());

        let mig = migration_for_source("m1", r"C:\A\S");
        let held = state.current_scan.read().unwrap().clone().unwrap();
        assert!(
            patch_current_scan(&state, &mig, true).is_none(),
            "Arc 被并发读取持有时应退回失效兜底"
        );
        drop(held);
        assert!(patch_current_scan(&state, &mig, true).is_some());
    }

    /// 1. 发布 ScanSource::Mft 合成 store，调失效，断言 current_scan 变 None + auto_rescan=true。
    #[test]
    fn invalidate_clears_published_mft_store_and_auto_rescans() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(synthetic_store("old", ScanSource::Mft));

        let outcome = OperationOutcome::changed("migrated");
        let emitted = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let current_scan = state.current_scan.clone();
        let emitted_c = emitted.clone();
        invalidate_scan_tree_impl(
            &outcome,
            move || current_scan.write().unwrap().take(),
            move |reason, auto_rescan| {
                emitted_c
                    .lock()
                    .unwrap()
                    .push((reason.to_string(), auto_rescan));
                Ok(())
            },
        );

        assert!(
            state.current_scan.read().unwrap().is_none(),
            "current_scan 应被 take 清空"
        );
        assert_eq!(
            emitted.lock().unwrap().clone(),
            vec![("migrated".to_string(), true)],
            "auto_rescan 必须为 true（MFT 模式）"
        );
    }

    /// 2. 发布 ScanSource::Filesystem store，调失效，断言 auto_rescan=false。
    #[test]
    fn invalidate_filesystem_store_no_auto_rescan() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(synthetic_store("old", ScanSource::Filesystem));

        let outcome = OperationOutcome::changed("migrated");
        let emitted = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let current_scan = state.current_scan.clone();
        let emitted_c = emitted.clone();
        invalidate_scan_tree_impl(
            &outcome,
            move || current_scan.write().unwrap().take(),
            move |reason, auto_rescan| {
                emitted_c
                    .lock()
                    .unwrap()
                    .push((reason.to_string(), auto_rescan));
                Ok(())
            },
        );

        assert!(state.current_scan.read().unwrap().is_none());
        assert_eq!(
            emitted.lock().unwrap().clone(),
            vec![("migrated".to_string(), false)],
            "filesystem 模式 auto_rescan=false"
        );
    }

    /// 3. 无活跃扫描时调失效：auto_rescan=false 且不 panic。
    #[test]
    fn invalidate_when_no_store_no_auto_rescan() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        assert!(state.current_scan.read().unwrap().is_none());

        let outcome = OperationOutcome::changed("migrated");
        let emitted = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let current_scan = state.current_scan.clone();
        let emitted_c = emitted.clone();
        invalidate_scan_tree_impl(
            &outcome,
            move || current_scan.write().unwrap().take(),
            move |reason, auto_rescan| {
                emitted_c
                    .lock()
                    .unwrap()
                    .push((reason.to_string(), auto_rescan));
                Ok(())
            },
        );

        assert_eq!(
            emitted.lock().unwrap().clone(),
            vec![("migrated".to_string(), false)],
            "无 store 时 auto_rescan=false"
        );
    }

    /// 4. emit 失败不影响 take 完成的 current_scan 清除（take 在锁内完成）。
    #[test]
    fn invalidate_clears_before_emit_failure() {
        let state = temp_app_state(Arc::new(MockScanEngine::needs_elevation()));
        *state.current_scan.write().unwrap() = Some(synthetic_store("old", ScanSource::Mft));

        let outcome = OperationOutcome::changed("migrated");
        let emitted = Arc::new(Mutex::new(false));
        let current_scan = state.current_scan.clone();
        let emitted_c = emitted.clone();
        invalidate_scan_tree_impl(
            &outcome,
            move || current_scan.write().unwrap().take(),
            move |_reason, _auto_rescan| {
                *emitted_c.lock().unwrap() = true;
                Err(()) // 模拟 emit 失败
            },
        );

        // 关键断言：take 在锁内已完成，即使 emit 失败 current_scan 也已清。
        assert!(state.current_scan.read().unwrap().is_none());
        assert!(*emitted.lock().unwrap(), "emit_fn 应被调用过");
    }

    /// 5. start_migrate 成功路径优先局部补丁；补丁可用时不触发整树失效。
    #[test]
    fn start_migrate_success_prefers_local_patch() {
        let outcome = OperationOutcome::changed("migrated");
        let mig = migration_for_source("m1", r"C:\A\S");
        let invalidated = Arc::new(Mutex::new(false));
        let invalidated_c = invalidated.clone();
        let event = migrate_scan_update(
            &outcome,
            &mig,
            true,
            |_m, valid| {
                assert!(valid);
                Some(ScanPatchedEvent {
                    scan_id: "scan-1".into(),
                    roots: Vec::new(),
                    updated_nodes: Vec::new(),
                    recommended: Vec::new(),
                    removed_prefix: r"C:\A\S".into(),
                })
            },
            move |_o| {
                *invalidated_c.lock().unwrap() = true;
            },
        );
        assert!(event.is_some(), "补丁命中应返回待 emit 的事件");
        assert!(!*invalidated.lock().unwrap(), "补丁命中不应整树失效");
    }

    /// 5b. 补丁不可用时，source_changed=true 的迁移成功必须退回整树失效。
    #[test]
    fn start_migrate_success_falls_back_to_invalidation() {
        let outcome = OperationOutcome::changed("migrated");
        let mig = migration_for_source("m1", r"C:\A\S");
        let invalidated = Arc::new(Mutex::new(false));
        let invalidated_c = invalidated.clone();
        let event = migrate_scan_update(
            &outcome,
            &mig,
            true,
            |_m, _valid| None,
            move |_o| {
                *invalidated_c.lock().unwrap() = true;
            },
        );
        assert!(event.is_none());
        assert!(*invalidated.lock().unwrap(), "补丁不可用必须退回整树失效");
    }

    /// 6. start_migrate 失败但完全回滚（source_changed=false）不应触发失效。
    #[test]
    fn start_migrate_rolled_back_failure_does_not_invalidate() {
        let outcome = OperationOutcome::unchanged("migrate_rolled_back");
        let called = Arc::new(Mutex::new(false));
        let called_c = called.clone();
        apply_outcome(&outcome, move |_o| {
            *called_c.lock().unwrap() = true;
        });
        assert!(!*called.lock().unwrap(), "完全回滚的失败不应触发失效");
        assert_eq!(outcome.reason, "migrate_rolled_back");
    }

    /// 7. start_migrate 改名后失败（source_changed=true）必须触发失效。
    #[test]
    fn start_migrate_partial_failure_source_changed_invalidates() {
        let outcome = OperationOutcome::changed("migrate_partial");
        let called = Arc::new(Mutex::new(false));
        let called_c = called.clone();
        apply_outcome(&outcome, move |_o| {
            *called_c.lock().unwrap() = true;
        });
        assert!(*called.lock().unwrap(), "源路径已变的失败必须触发失效");
        assert_eq!(outcome.reason, "migrate_partial");
    }

    /// 8. start_restore 成功（source_changed=true）应触发失效。
    #[test]
    fn start_restore_success_invalidates() {
        let outcome = OperationOutcome::changed("restored");
        let called = Arc::new(Mutex::new(false));
        let called_c = called.clone();
        apply_outcome(&outcome, move |_o| {
            *called_c.lock().unwrap() = true;
        });
        assert!(*called.lock().unwrap(), "start_restore 成功必须触发失效");
    }

    /// 9. break_link 成功（source_changed=true）应触发失效。
    #[test]
    fn break_link_success_invalidates() {
        let outcome = OperationOutcome::changed("broken_link");
        let called = Arc::new(Mutex::new(false));
        let called_c = called.clone();
        apply_outcome(&outcome, move |_o| {
            *called_c.lock().unwrap() = true;
        });
        assert!(*called.lock().unwrap(), "break_link 成功必须触发失效");
    }

    /// 10. break_link 失败（remove_junction 失败 source_changed=false）不应失效。
    #[test]
    fn break_link_failure_does_not_invalidate() {
        let outcome = OperationOutcome::unchanged("break_link_rolled_back");
        let called = Arc::new(Mutex::new(false));
        let called_c = called.clone();
        apply_outcome(&outcome, move |_o| {
            *called_c.lock().unwrap() = true;
        });
        assert!(
            !*called.lock().unwrap(),
            "break_link 失败 source_changed=false 不应触发失效"
        );
    }

    #[test]
    fn open_directory_rejects_empty_path() {
        assert!(open_directory(String::new()).is_err());
    }

    #[test]
    fn open_directory_rejects_relative_path() {
        assert!(open_directory("relative\\dir".into()).is_err());
    }
}

#[cfg(test)]
mod helper_dispatch_tests {
    use super::*;
    use crate::helper::{
        run_helper_loop_with_token, HelperConnection, HelperLaunchError, HelperLauncher,
        HelperLoopExit, HelperManager, HelperScanner, HelperSessionKind,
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
        children.insert("c:".to_string(), vec![r"c:\a".to_string()]);
        let mut parent = HashMap::new();
        parent.insert(r"c:\a".to_string(), "c:".to_string());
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
    }

    impl ScriptedEngine {
        fn new(results: Vec<Result<ScanOutcome, ScanDriveError>>) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                results: Mutex::new(results.into()),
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
            if cancel.load(Ordering::Relaxed) {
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
            Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: false }),
            Duration::from_secs(30),
        );
        let engine = ScriptedEngine::new(vec![]);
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

        let page = expand_node_impl(&state, &sid, r"c:\", 0, 50).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].path, r"C:\A");
        assert!(state.scan_cancel_token.lock().unwrap().is_none());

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

        let r1 = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        assert!(matches!(r1, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Filesystem));
        assert_eq!(mgr.state_kind(), HelperSessionKind::Declined);

        let _ = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state, noop_progress())).unwrap();
        let _ = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Mft, &state, noop_progress())).unwrap();
        assert_eq!(launcher.calls(), 1);
        assert_eq!(engine.modes(), vec![ScanMode::Filesystem, ScanMode::Filesystem, ScanMode::Filesystem]);
        assert!(state.scan_cancel_token.lock().unwrap().is_none());
    }

    #[test]
    fn mft_mode_without_live_helper_never_prompts_uac() {
        let engine = ScriptedEngine::new(vec![ok_local("fs-auto")]);
        let launcher = StubLauncher::new(vec![]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher.clone(), Arc::new(|| false)));
        let state = state_with(engine.clone(), mgr);

        let r = tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Mft, &state, noop_progress())).unwrap();
        assert!(matches!(r, ScanDriveResult::Complete { ref snapshot } if snapshot.source == ScanSource::Filesystem));
        assert_eq!(launcher.calls(), 0);
    }

    #[test]
    fn failed_launch_and_other_error_fallback_to_filesystem_and_cooldown_retries_on_auto() {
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

        let (conn_b, srv_b) = spawn_fake_helper(
            Arc::new(FixedMftScanner { fail_with_other: true, fast_fail: false }),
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
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_with_token(
                s,
                "disp-tok".into(),
                Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: false }),
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
            )
        });
        let (mut host, _) = listener.accept().unwrap();
        drop(listener);
        crate::helper::complete_host_handshake(&mut host, "disp-tok", Duration::from_secs(3)).unwrap();
        let conn = crate::helper::HelperConnection::from_authenticated_stream(host, None);
        conn.disconnect();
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
            Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: true }),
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
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        // 预热一次握手，把连接放入 Ready 槽位（不触发扫描）。
        assert!(matches!(
            mgr.launch_for_manual_scan(&Arc::new(AtomicBool::new(false))),
            crate::helper::ManualLaunchOutcome::Ready(_)
        ));

        let state = Arc::new(state_with(ScriptedEngine::new(vec![]), mgr.clone()));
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
    fn cancel_during_uac_window_returns_cancelled_and_shuts_down_launched_helper() {
        let (conn, srv) = spawn_fake_helper(
            Arc::new(FixedMftScanner { fail_with_other: false, fast_fail: false }),
            Duration::from_secs(30),
        );
        let slot: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
        let slot_for_hook = slot.clone();
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        *launcher.on_launch.lock().unwrap() = Some(Arc::new(move || {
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

    #[test]
    fn helper_stubborn_cancel_timeout_disconnects_and_sets_not_started() {
        struct IgnoreCancelScanner;
        impl HelperScanner for IgnoreCancelScanner {
            fn run_mft(&self, _: Config, _: Vec<Migration>, _: Vec<String>, _: Arc<AtomicBool>, _: Arc<dyn Fn(ScanProgressEvent) + Send + Sync>) -> Result<(TreeStore, ScanDiagnostics), ScanDriveError> {
                thread::sleep(Duration::from_secs(30));
                Err(ScanDriveError::Cancelled)
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            run_helper_loop_with_token(
                s,
                "disp-tok".into(),
                Arc::new(IgnoreCancelScanner),
                0,
                Duration::from_secs(30),
                Duration::from_secs(3),
            )
        });
        let (mut host, _) = listener.accept().unwrap();
        drop(listener);
        crate::helper::complete_host_handshake(&mut host, "disp-tok", Duration::from_secs(3)).unwrap();
        let conn = crate::helper::HelperConnection::from_authenticated_stream_with_grace(
            host,
            None,
            Duration::from_millis(300),
        );
        let launcher = StubLauncher::new(vec![LaunchReply::Ready(conn.clone())]);
        let mgr = Arc::new(HelperManager::with_launcher(launcher, Arc::new(|| false)));
        assert!(matches!(
            mgr.launch_for_manual_scan(&Arc::new(AtomicBool::new(false))),
            crate::helper::ManualLaunchOutcome::Ready(_)
        ));
        let state = Arc::new(state_with(ScriptedEngine::new(vec![]), mgr.clone()));
        let state2 = state.clone();

        let handle = thread::spawn(move || {
            tauri::async_runtime::block_on(scan_drive_impl(ScanMode::Auto, &state2, noop_progress()))
        });
        thread::sleep(Duration::from_millis(100));
        if let Some(tok) = state.scan_cancel_token.lock().unwrap().as_ref() {
            tok.store(true, Ordering::Relaxed);
        }
        let res = handle.join().unwrap();
        assert!(matches!(res, Err(AppError::Cancelled)), "实际: {res:?}");
        assert!(conn.is_closed(), "5s/超时未响应取消必须断开连接");
        assert_eq!(mgr.state_kind(), HelperSessionKind::NotStarted, "断连后状态应清理为 NotStarted");
        let _ = srv.join().unwrap();
    }
}
