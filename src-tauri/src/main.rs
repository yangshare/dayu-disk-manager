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
