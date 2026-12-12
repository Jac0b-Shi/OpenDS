//! OpenDS：蓝牙 DualSense 与本机虚拟 USB DualSense 之间的桥接。
#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]
#[cfg(test)]
mod alloc_probe;
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_probe::Counting = alloc_probe::Counting;

#[cfg(windows)]
mod appearance;
#[cfg_attr(target_os = "linux", path = "linux/attach.rs")]
mod attach;
mod audio;
#[cfg(windows)]
mod audio_test;
mod audio_test_source;
#[cfg(windows)]
mod audio_test_view;
mod audio_thread;
mod battery;
#[cfg(windows)]
mod battery_ui;
mod bridge;
mod command_recording;
mod commands;
mod config;
#[cfg(windows)]
mod control;
#[cfg_attr(target_os = "linux", path = "linux/dependencies.rs")]
mod dependencies;
#[cfg_attr(target_os = "linux", path = "linux/dependency_paths.rs")]
mod dependency_paths;
#[cfg(windows)]
mod gdi_buffer;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod gui_close;
#[cfg(windows)]
mod gui_language;
#[cfg(windows)]
mod gui_theme;
#[cfg_attr(target_os = "linux", path = "linux/hid.rs")]
mod hid;
#[cfg_attr(target_os = "linux", path = "linux/hidhide.rs")]
mod hidhide;
mod i18n;
mod language_pack;
mod logging;
mod microphone;
mod monitor;
mod monitor_recording;
#[cfg(windows)]
mod monitor_view;
#[cfg(not(feature = "bundled-opus"))]
mod opus;
#[cfg(feature = "bundled-opus")]
#[path = "opus_bundled.rs"]
mod opus;
mod output;
#[cfg_attr(target_os = "linux", path = "linux/persistence.rs")]
mod persistence;
mod report;
#[cfg(windows)]
mod restart;
#[cfg(windows)]
mod shortcuts;
mod shutdown;
#[cfg(windows)]
mod startup;
#[cfg(windows)]
mod theme_controls;
#[cfg(windows)]
mod theme_dialog;
#[cfg(windows)]
mod updates;
mod viiper;

#[cfg(windows)]
use std::{
    sync::{atomic::Ordering, Arc, RwLock},
    time::Duration,
};
#[cfg(windows)]
static CONSOLE_STATE: RwLock<Option<Arc<bridge::BridgeState>>> = RwLock::new(None);
#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
}
#[cfg(windows)]
extern "system" fn console_stop(kind: u32) -> i32 {
    if !matches!(kind, 0 | 1 | 2 | 5 | 6) {
        return 0;
    }
    if let Ok(g) = CONSOLE_STATE.try_read() {
        if let Some(s) = g.as_ref() {
            if matches!(kind, 5 | 6) {
                shutdown::begin();
            }
            s.stop.store(true, Ordering::Release);
        }
    }
    if matches!(kind, 2 | 5 | 6) {
        for _ in 0..40 {
            let done = CONSOLE_STATE
                .try_read()
                .map(|g| {
                    g.as_ref()
                        .is_none_or(|s| !s.running.load(Ordering::Acquire))
                })
                .unwrap_or(false);
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    1
}
#[cfg(windows)]
fn cli() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let command = args.get(1).map(String::as_str).unwrap_or("gui");
    match command {
        "stop" | "quit" => {
            if args.len() != 2 {
                return Err(crate::tr!(main_control_usage).into());
            }
            return control::send(if command == "stop" {
                control::Command::Stop
            } else {
                control::Command::Quit
            });
        }
        "language" => {
            if args.get(2).map(String::as_str) != Some("check") || args.len() != 4 {
                return Err(crate::tr!(language_check_usage).into());
            }
            let (catalog, _) = i18n::read_pack(std::path::Path::new(&args[3]))
                .map_err(|e| crate::tr!(language_check_error, error = e.localized()))?;
            let english = i18n::english_catalog();
            let count = language_pack::compare(&catalog, &english)
                .map_err(|e| i18n::LoadError::Catalog(e).localized())?;
            println!(
                "{}",
                crate::tr!(
                    language_check_result,
                    language = catalog.name,
                    translated = count,
                    total = english.variables.len(),
                    percent = count * 100 / english.variables.len().max(1)
                )
            );
            for id in english
                .variables
                .keys()
                .filter(|id| !catalog.variables.contains_key(*id))
            {
                println!("{}", crate::tr!(language_check_missing, id = id.as_str()));
            }
            return Ok(());
        }
        "startup" => {
            match args.get(2).map(String::as_str) {
                Some("enable") => startup::set_enabled(true)?,
                Some("disable") => startup::set_enabled(false)?,
                Some("status") | None => {}
                _ => return Err(crate::tr!(main_use_startup_enable_disable_status).into()),
            }
            println!(
                "{}",
                crate::tr!(
                    main_windows_sign_in_startup,
                    state = crate::i18n_arg!(if startup::enabled()? {
                        crate::tr!(main_enabled)
                    } else {
                        crate::tr!(main_disabled)
                    })
                )
            );
            return Ok(());
        }
        "--help" | "-h" | "help" => {
            println!(
                "{}\n{}",
                crate::tr!(main_opends_opends_gui_settings_and_tray_default),
                crate::tr!(main_control_usage)
            );
            return Ok(());
        }
        "doctor" => {
            println!(
                "{}",
                dependencies::summary(&config::Config::load(&config::Config::path())?)
            );
            return Ok(());
        }
        "ui-smoke-test" => {
            gui::smoke_test()?;
            restart::finish_smoke()?;
            println!(
                "{}",
                crate::tr!(main_gui_creation_icons_event_loop_and_clean)
            );
            return Ok(());
        }
        "list" | "probe" => {
            for p in hid::HidDevice::enum_paths() {
                if let Some(d) = hid::HidDevice::open(&p) {
                    if d.is_dualsense_bluetooth() {
                        println!(
                            "PID={:04X} IN={} OUT={}\n{}",
                            d.product_id, d.input_len, d.output_len, p
                        );
                        if command == "probe" {
                            match d.read_result(500) {
                                Ok(Some(b)) => {
                                    println!("{:02X?}", b);
                                    if let Some(s) =
                                        report::InputReport::new(b).and_then(|r| r.parse())
                                    {
                                        println!("{s:?}");
                                    }
                                }
                                Ok(None) => {
                                    println!("{}", crate::tr!(main_no_input_received_within_500_ms))
                                }
                                Err(e) => return Err(e.to_string()),
                            }
                        }
                    }
                }
            }
            return Ok(());
        }
        "gui" | "tray" | "bridge" | "restore" => {}
        _ => {
            return Err(crate::tr!(
                main_unknown_command_use_opends_help,
                command = crate::i18n_arg!(command)
            ))
        }
    }
    let _instance = match persistence::InstanceGuard::acquire() {
        Err(persistence::InstanceError::AlreadyRunning) if command == "tray" => return Ok(()),
        result => result.map_err(|e| e.to_string())?,
    };
    let recovery = hidhide::recover_if_needed();
    if command == "restore" {
        match recovery? {
            Some(_) => println!(
                "{}",
                crate::tr!(main_hidhide_recovery_succeeded_and_was_verified)
            ),
            None => println!("{}", crate::tr!(main_no_hidhide_session_needs_recovery)),
        };
        return Ok(());
    }
    let path = config::Config::path();
    let cfg = config::Config::load(&path)?;
    if command == "gui" || command == "tray" {
        return gui::run(cfg, path, recovery.err(), command == "tray");
    }
    recovery?;
    let limit = match args.get(2) {
        Some(v) => {
            let secs = v
                .parse::<u64>()
                .map_err(|_| crate::tr!(main_seconds_must_be_a_non_negative_integer))?;
            (secs > 0).then_some(Duration::from_secs(secs))
        }
        None => None,
    };
    let mut controller = bridge::BridgeController::default();
    let mut control = control::Server::new()
        .map_err(|e| crate::tr!(main_control_server_failed, error = e.to_string()))?;
    controller.start(cfg, limit)?;
    *CONSOLE_STATE
        .write()
        .map_err(|_| crate::tr!(main_console_state_lock_is_poisoned))? =
        Some(controller.state.clone());
    unsafe {
        SetConsoleCtrlHandler(Some(console_stop), 1);
    }
    loop {
        controller.poll();
        if control.poll(&mut controller)
            || (controller.is_idle() && !control.has_request())
            || shutdown::ending()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    controller.wait();
    unsafe {
        SetConsoleCtrlHandler(Some(console_stop), 0);
    }
    *CONSOLE_STATE
        .write()
        .map_err(|_| crate::tr!(main_console_state_lock_is_poisoned))? = None;
    let error = controller
        .state
        .last_error
        .lock()
        .ok()
        .and_then(|e| e.clone());
    error.map_or(Ok(()), Err)
}
#[cfg(windows)]
fn main() {
    let language = if std::env::args().nth(1).as_deref() == Some("ui-smoke-test") {
        std::env::var("OPENDS_UI_SMOKE_LANGUAGE").unwrap_or_else(|_| "auto".into())
    } else {
        config::Config::load(&config::Config::path())
            .map(|c| c.language)
            .unwrap_or_else(|_| "auto".into())
    };
    i18n::initialize(&language);
    let gui = std::env::args()
        .nth(1)
        .is_none_or(|s| s == "gui" || s == "tray");
    #[cfg(all(windows, not(debug_assertions), not(test)))]
    if !gui {
        // 保留调用方的重定向句柄；GUI 子系统启动时不弹出控制台。
        unsafe {
            extern "system" {
                fn AttachConsole(id: u32) -> i32;
                fn GetStdHandle(kind: u32) -> isize;
                fn SetStdHandle(kind: u32, handle: isize) -> i32;
            }
            let kinds = [-10i32 as u32, -11i32 as u32, -12i32 as u32];
            let original = kinds.map(|k| GetStdHandle(k));
            AttachConsole(u32::MAX);
            for (kind, handle) in kinds.into_iter().zip(original) {
                if handle != 0 && handle != -1 {
                    SetStdHandle(kind, handle);
                }
            }
        }
    }
    if let Err(e) = cli().and_then(|_| {
        if shutdown::ending() {
            Ok(())
        } else {
            restart::launch_pending().map_err(|e| crate::tr!(language_restart_error, error = e))
        }
    }) {
        eprintln!("OpenDS：{e}");
        if gui && !shutdown::ending() {
            appearance::initialize(
                config::Config::load(&config::Config::path())
                    .map(|c| c.theme)
                    .unwrap_or_default(),
            );
            theme_dialog::message(std::ptr::null_mut(), "OpenDS", &e);
        }
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
#[path = "linux/runtime.rs"]
mod linux;
#[cfg(target_os = "linux")]
mod shared_library;
#[cfg(target_os = "linux")]
fn main() {
    linux::main();
}
#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("OpenDS supports Windows and Linux");
