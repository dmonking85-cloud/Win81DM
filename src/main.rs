#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod win32;

#[cfg(windows)]
fn main() {
    use win81dm_core::config::PersistedState;
    use win81dm_core::engine::DownloadEngine;
    use win81dm_core::ipc;
    use win81dm_core::os_guard;

    // 1. STRICT WINDOWS 8.1 GATE — runs BEFORE initializing runtime, tray, or GUI.
    //    Uses RtlGetVersion from ntdll.dll so compatibility shims cannot bypass it.
    let os_info = os_guard::enforce_windows_8_1_or_exit();

    // 2. Install friendly panic hook so release GUI builds never fail silently.
    std::panic::set_hook(Box::new(|info| {
        let log_dir = PersistedState::data_dir();
        let _ = std::fs::create_dir_all(&log_dir);
        let msg = format!("Win81DM encountered a fatal error:\n\n{}", info);
        let _ = std::fs::write(log_dir.join("crash.log"), &msg);
        os_guard::show_error_box("Win81DM — Unexpected Error", &msg);
    }));

    // 3. Load saved settings, queues, and download history.
    let persisted = PersistedState::load();

    // 4. Start Tokio multi-threaded runtime for the segmented HTTP/HTTPS engine.
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            os_guard::show_error_box(
                "Win81DM — Runtime Error",
                &format!("Failed to initialize async runtime:\n{}", e),
            );
            std::process::exit(1);
        }
    };
    let _rt_guard = rt.enter();

    let (engine, events_rx) = DownloadEngine::new(
        persisted.config.global_speed_limit_kbps.saturating_mul(1024),
        persisted.config.user_agent.clone(),
        persisted.config.retry_attempts,
        persisted.config.retry_delay_secs,
    );

    // 5. Start token-authenticated loopback IPC listener for the Chrome Native Messaging Host.
    let ipc_rx = match ipc::spawn_ipc_server() {
        Ok((rx, _ep)) => Some(rx),
        Err(e) => {
            eprintln!("Warning: Chrome IPC bridge unavailable: {}", e);
            None
        }
    };

    // 6. Spawn native Win32 system tray icon (Shell_NotifyIconW).
    let tray = win32::spawn_tray_icon();

    // 7. Launch eframe/egui desktop GUI (glow backend, Windows 8.1 friendly).
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Win81DM — Download Manager for Windows 8.1")
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([860.0, 520.0]),
        hardware_acceleration: eframe::HardwareAcceleration::Preferred,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    let result = eframe::run_native(
        "Win81DM",
        native_options,
        Box::new(move |cc| {
            Box::new(ui::Win81DmApp::new(
                cc,
                persisted,
                engine,
                events_rx,
                ipc_rx,
                tray,
                os_info,
            ))
        }),
    );

    ipc::IpcEndpoint::remove();
    win32::remove_tray_icon();

    if let Err(err) = result {
        os_guard::show_error_box(
            "Win81DM — Display Driver Error",
            &format!(
                "Failed to initialize the OpenGL GUI renderer on Windows 8.1:\n{}\n\n\
                 Please make sure your graphics driver supports OpenGL 2.0+.",
                err
            ),
        );
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Win81DM GUI runs exclusively on Windows 8.1 (NT 6.3 Workstation).");
    eprintln!("Run `cargo test --lib` on non-Windows hosts to test the download engine core.");
    std::process::exit(1);
}
