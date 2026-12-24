//! 真实二进制级集成测试：验证 `dayu-disk-manager --mft-helper` 入口、回环握手、
//! 父进程被强杀时的孤儿自动退出、以及真实 MFT 扫描结果传输（不弹 UAC，直接 spawn 子进程）。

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

fn helper_bin() -> &'static str {
    env!("CARGO_BIN_EXE_dayu-disk-manager")
}

fn accept_with_timeout(listener: &TcpListener, timeout: Duration) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let start = Instant::now();
    while start.elapsed() < timeout {
        match listener.accept() {
            Ok((s, _)) => {
                listener.set_nonblocking(false).unwrap();
                s.set_nonblocking(false).unwrap();
                s.set_nodelay(true).unwrap();
                return s;
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(30));
            }
            Err(e) => panic!("accept 失败: {e}"),
        }
    }
    panic!("等待 helper 连接超时 ({timeout:?})");
}

fn spawn_helper(port: u16, token: &str, parent_pid: u32, cwd: &std::path::Path) -> Child {
    Command::new(helper_bin())
        .args([
            "--mft-helper",
            "--port",
            &port.to_string(),
            "--token",
            token,
            "--parent-pid",
            &parent_pid.to_string(),
        ])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("启动 --mft-helper 子进程失败")
}

fn read_host_msg(stream: &mut TcpStream, timeout: Duration) -> HelperToHost {
    stream.set_read_timeout(Some(timeout)).unwrap();
    let msg: HelperToHost = read_frame(stream).expect("读取 helper 消息失败");
    stream.set_read_timeout(None).unwrap();
    msg
}

#[test]
fn helper_binary_handshakes_serves_ping_and_exits_on_shutdown() {
    let cwd = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let token = uuid::Uuid::new_v4().to_string();
    let pid = std::process::id();

    let mut child = spawn_helper(port, &token, pid, cwd.path());
    let mut stream = accept_with_timeout(&listener, Duration::from_secs(10));
    drop(listener); // 与生产一致：握手前不再接受新连接

    complete_host_handshake(&mut stream, &token, Duration::from_secs(5)).unwrap();

    // Ping -> Pong
    write_frame(&mut stream, &HostToHelper::Ping).unwrap();
    assert!(matches!(
        read_host_msg(&mut stream, Duration::from_secs(3)),
        HelperToHost::Pong
    ));

    // Shutdown -> 进程退出码 0
    write_frame(&mut stream, &HostToHelper::Shutdown).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait().unwrap() {
            Some(status) => {
                assert!(status.success(), "helper 退出码应 0，实际 {status:?}");
                break;
            }
            None if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            None => {
                let _ = child.kill();
                panic!("helper 收到 Shutdown 后 5 秒内未退出");
            }
        }
    }

    // helper 模式绝不创建 store/journal/history 文件（cwd 保持空）。
    assert_eq!(
        std::fs::read_dir(cwd.path()).unwrap().count(),
        0,
        "helper 模式不得在工作目录写入任何状态文件"
    );
}

#[test]
fn helper_survives_socket_open_but_exits_immediately_when_parent_killed() {
    let cwd = tempfile::tempdir().unwrap();
    // 起一个傀儡父进程；TCP 连接由本测试进程持有，因此杀掉傀儡父进程时 TCP 不会 EOF。
    // 这能严格隔离验证“第 1 层兜底：父进程句柄监控”独立生效。
    let mut fake_parent = Command::new("cmd")
        .args(["/c", "ping -n 60 127.0.0.1 >nul"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("启动傀儡父进程失败");
    let fake_pid = fake_parent.id();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let token = uuid::Uuid::new_v4().to_string();

    let mut helper = spawn_helper(port, &token, fake_pid, cwd.path());
    let mut stream = accept_with_timeout(&listener, Duration::from_secs(10));
    drop(listener);
    complete_host_handshake(&mut stream, &token, Duration::from_secs(5)).unwrap();

    write_frame(&mut stream, &HostToHelper::Ping).unwrap();
    assert!(matches!(
        read_host_msg(&mut stream, Duration::from_secs(3)),
        HelperToHost::Pong
    ));

    // 强杀傀儡父进程（模拟主进程被任务管理器结束进程树中的主进程/异常崩溃），保持本进程 socket 仍连着。
    fake_parent.kill().expect("强杀傀儡父进程失败");
    let _ = fake_parent.wait();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut exited = false;
    while Instant::now() < deadline {
        if let Some(status) = helper.try_wait().unwrap() {
            assert_eq!(status.code(), Some(0), "父进程消失触发的退出码应为 0");
            exited = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if !exited {
        let _ = helper.kill();
        panic!("主进程（父句柄 owner）被强杀后，TCP 仍连通的情况下 helper 也未在 5 秒内退出！");
    }
}

#[test]
fn real_mft_scan_over_socket_returns_tree_or_elevation_error_and_cleans_up() {
    let cwd = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let token = uuid::Uuid::new_v4().to_string();
    let pid = std::process::id();

    let mut child = spawn_helper(port, &token, pid, cwd.path());
    let mut stream = accept_with_timeout(&listener, Duration::from_secs(10));
    drop(listener);
    complete_host_handshake(&mut stream, &token, Duration::from_secs(5)).unwrap();

    let cfg = dayu_disk_manager_lib::store::Store::new(cwd.path())
        .unwrap()
        .load_config()
        .unwrap();
    write_frame(
        &mut stream,
        &HostToHelper::Scan {
            request_id: 1,
            cfg,
            migrations: vec![],
            excluded_paths: vec![],
        },
    )
    .unwrap();

    let mut progress_frames = 0usize;
    let mut result: Option<HelperScanOutcome> = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && result.is_none() {
        match read_host_msg(&mut stream, Duration::from_secs(20)) {
            HelperToHost::Progress { request_id, .. } => {
                assert_eq!(request_id, 1);
                progress_frames += 1;
            }
            HelperToHost::ScanResult { request_id, outcome } => {
                assert_eq!(request_id, 1);
                result = Some(outcome);
            }
            other => panic!("意外消息: {other:?}"),
        }
    }

    let outcome = result.expect("helper 应在超时前返回扫描结果");
    if dayu_disk_manager_lib::win32::is_elevated_current() {
        match outcome {
            HelperScanOutcome::Complete { store, diagnostics } => {
                assert_eq!(store.source(), ScanSource::Mft);
                assert!(!store.roots().is_empty(), "MFT 扫描根目录不应为空");
                assert!(diagnostics.scanned_records > 0);
                assert!(progress_frames > 0, "MFT 扫描应推送进度事件");
                eprintln!(
                    "[it] 真实 MFT helper 扫描成功：roots={} records={} progress_frames={progress_frames}",
                    store.roots().len(),
                    diagnostics.scanned_records
                );
            }
            other => panic!("已提权环境下 helper MFT 扫描应成功，实际 {other:?}"),
        }
    } else {
        assert!(
            matches!(
                outcome,
                HelperScanOutcome::Failed { .. }
            ),
            "非提权环境下 MFT 应返回失败负载，实际收到其他消息"
        );
    }

    write_frame(&mut stream, &HostToHelper::Shutdown).unwrap();
    drop(stream);
    let _ = child.wait();
}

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
    // 手动门控：真实创建/删除快照会占用卷影存储配额（配额紧张时 Volsnap 会按最旧优先
    // 驱逐既有持久还原点），且强杀回收段需等 VSS 服务约 6 分钟清理 "Auto recovered"
    // 非持久快照。默认跳过，设 DAYU_MANUAL_VSS_TEST=1 并以管理员运行时启用。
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
    // 实测 Windows 11 VSS：helper 被强杀后快照先进入 "Auto recovered" 状态，
    // VSS 服务约 5~6 分钟后才异步完成自动回收（非持久快照的崩溃恢复宽限期），
    // 因此这里放宽等待上限（断言仍为最终必须被回收）。
    wait_until(Duration::from_secs(480), || !mapped2.exists());
}
