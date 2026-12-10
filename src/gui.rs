//! NWG 原生控件 + 按显示器 DPI 布局；UI 不参与实时数据处理。
use crate::{
    bridge::BridgeController,
    config::{CloseAction, Config, ThemeMode},
    gui_theme as theme,
};
#[path = "dependency_validation.rs"]
mod dependency_validation;
#[path = "gui_diagnostics.rs"]
mod diagnostics;
#[path = "theme_validation.rs"]
mod theme_validation;
use native_windows_gui as nwg;
use std::{
    cell::{Cell, RefCell},
    ops::{Deref, DerefMut},
    path::PathBuf,
    rc::Rc,
    sync::atomic::Ordering,
};
use winapi::{
    shared::{minwindef::*, windef::*},
    um::{
        wingdi::{SetBkColor, SetBkMode, SetTextColor, TRANSPARENT},
        winuser::*,
    },
};

#[derive(Default)]
struct Controls {
    window: nwg::Window,
    icon: nwg::Icon,
    taskbar_icon: nwg::Icon,
    tray: nwg::TrayNotification,
    menu: nwg::Menu,
    start_menu: nwg::MenuItem,
    stop_menu: nwg::MenuItem,
    show_menu: nwg::MenuItem,
    command_show_menu: nwg::MenuItem,
    command_lock_menu: nwg::MenuItem,
    command_reset_menu: nwg::MenuItem,
    exit_menu: nwg::MenuItem,
    start: nwg::Button,
    stop: nwg::Button,
    connection_details: nwg::Button,
    desktop_shortcut: nwg::Button,
    menu_shortcut: nwg::Button,
    save: nwg::Button,
    refresh: nwg::Button,
    restore: nwg::Button,
    minimize_to_tray: nwg::Button,
    quit: nwg::Button,
    status: nwg::Label,
    count_input: nwg::Label,
    count_output: nwg::Label,
    count_audio: nwg::Label,
    dependencies: nwg::TextBox,
    install_status: nwg::TextBox,
    tips: nwg::Tooltip,
    logs: nwg::TextBox,
    enable_bluetooth: nwg::CheckBox,
    disable_bluetooth: nwg::CheckBox,
    check_updates: nwg::CheckBox,
    update_available: nwg::Button,
    battery_threshold: nwg::TextInput,
    auto_start: nwg::CheckBox,
    start_on_login: nwg::CheckBox,
    reconnect: nwg::CheckBox,
    hide: nwg::CheckBox,
    audio: nwg::CheckBox,
    haptics: nwg::CheckBox,
    microphone: nwg::CheckBox,
    audio_test: nwg::Button,
    native_haptics_test: nwg::Button,
    classic_rumble_test: nwg::Button,
    route: nwg::ComboBox<String>,
    device: nwg::ComboBox<String>,
    buffer: nwg::TextInput,
    port: nwg::TextInput,
    speaker: nwg::TextInput,
    speaker_override: nwg::CheckBox,
    headphone: nwg::TextInput,
    fallback: nwg::TextInput,
    multimedia_priority: nwg::CheckBox,
    #[cfg(feature = "paired-feedback-experiment")]
    paired_device_buffer: nwg::TrackBar,
    #[cfg(feature = "paired-feedback-experiment")]
    paired_device_buffer_input: nwg::TextInput,
    headphone_override: nwg::CheckBox,
    haptic_gain: nwg::ComboBox<String>,
    mic_gain: nwg::TrackBar,
    mic_buffer: nwg::ComboBox<String>,
    close_action: nwg::ComboBox<String>,
    language: nwg::ComboBox<String>,
    theme_choice: nwg::ComboBox<String>,
    import_language: nwg::Button,
    language_folder: nwg::Button,
    language_notice: nwg::Label,
    active: nwg::CheckBox,
    whitelist: nwg::ListBox<String>,
    app_path: nwg::TextInput,
    add: nwg::Button,
    remove: nwg::Button,
    add_self: nwg::Button,
    doctor: nwg::Button,
    usbip: nwg::Button,
    hidhide_link: nwg::Button,
    usbip_location: nwg::Label,
    hidhide_location: nwg::Label,
    usbip_directory: nwg::TextInput,
    hidhide_directory: nwg::TextInput,
    usbip_choose: nwg::Button,
    hidhide_choose: nwg::Button,
    usbip_auto: nwg::Button,
    hidhide_auto: nwg::Button,
    hidhide_open: nwg::Button,
    notice: nwg::Notice,
    nav: Vec<nwg::Button>,
}
struct App {
    ui: Controls,
    controller: RefCell<BridgeController>,
    control: RefCell<Option<crate::control::Server>>,
    config: RefCell<Config>,
    path: PathBuf,
    devices: RefCell<Vec<String>>,
    mic_buffers: Vec<u16>,
    languages: RefCell<Vec<crate::i18n::Language>>,
    saved_login: Cell<bool>,
    initial_language: String,
    language_files_changed: Cell<bool>,
    exiting: Cell<bool>,
    close_prompt_open: Cell<bool>,
    page: Cell<u8>,
    dpi: Cell<u32>,
    fonts: RefCell<theme::Fonts>,
    battery: Rc<Cell<crate::battery::Display>>,
    battery_tip: RefCell<Option<crate::battery_ui::Tooltip>>,
    battery_alert: Cell<crate::battery::LowBatteryAlert>,
    battery_observed: Cell<crate::battery::View>,
    releases: RefCell<Option<std::sync::mpsc::Receiver<crate::updates::Version>>>,
    latest: Cell<Option<crate::updates::Version>>,
    battery_preview: Cell<Option<u8>>,
    placement: RefCell<theme::ControlLayout>,
    last_logs: RefCell<String>,
    displayed_log_revision: Cell<Option<u64>>,
    displayed_issue: RefCell<Option<crate::bridge::ConnectionIssue>>,
    smoke_deadline: Cell<Option<std::time::Instant>>,
    dependency_attention: Cell<bool>,
    connection_issue_visible: Cell<bool>,
    dependency_check: Cell<std::time::Instant>,
    diagnostics: RefCell<diagnostics::Diagnostics>,
    hidhide_available: Cell<bool>,
    hidhide_tool_available: Cell<bool>,
    initial_diagnostics: Cell<bool>,
    smoke: bool,
    installation: RefCell<Option<crate::dependencies::Installation>>,
    monitor_view: RefCell<Option<crate::monitor_view::MonitorView>>,
    audio_test_view: RefCell<Option<crate::audio_test_view::Dialog>>,
    #[cfg(feature = "paired-feedback-experiment")]
    syncing_paired_buffer: Cell<bool>,
}
impl Deref for App {
    type Target = Controls;
    fn deref(&self) -> &Controls {
        &self.ui
    }
}
impl DerefMut for App {
    fn deref_mut(&mut self) -> &mut Controls {
        &mut self.ui
    }
}
// Shell_NotifyIconW reserves 64 UTF-16 units including the terminator.
fn tray_title(title: &str) -> &str {
    let mut units = 0;
    for (index, ch) in title.char_indices() {
        units += ch.len_utf16();
        if units > 63 {
            return &title[..index];
        }
    }
    title
}

#[test]
fn tray_title_preserves_whole_characters_at_the_shell_limit() {
    let prefix = "中".repeat(62);
    assert_eq!(tray_title(&format!("{prefix}🎮")), prefix);
    let exact = format!("{}🎮", "a".repeat(61));
    assert_eq!(tray_title(&exact), exact);
}

fn check(v: bool) -> nwg::CheckBoxState {
    if v {
        nwg::CheckBoxState::Checked
    } else {
        nwg::CheckBoxState::Unchecked
    }
}
fn checked(c: &nwg::CheckBox) -> bool {
    c.check_state() == nwg::CheckBoxState::Checked
}
fn mic_buffer_label(ms: u16) -> String {
    crate::tr!(
        gui_ms_samples,
        milliseconds = crate::i18n_arg!(ms),
        samples = crate::i18n_arg!(ms as u32 * 48)
    )
}
fn selected_mic_buffer(combo: &nwg::ComboBox<String>, values: &[u16]) -> u16 {
    combo
        .selection()
        .and_then(|i| values.get(i).copied())
        .unwrap_or(128)
        .clamp(16, 512)
}
impl App {
    fn build(
        cfg: Config,
        path: PathBuf,
        error: Option<String>,
        background: bool,
        smoke: bool,
    ) -> Result<Rc<Self>, String> {
        crate::appearance::initialize(cfg.theme);
        nwg::init().map_err(|e| e.to_string())?;
        let dpi = unsafe { crate::gui_theme::system_dpi() }.max(96);
        let fonts = theme::Fonts::new(dpi)?;
        let control = if smoke {
            None
        } else {
            Some(
                crate::control::Server::new()
                    .map_err(|e| crate::tr!(main_control_server_failed, error = e.to_string()))?,
            )
        };
        let mut a = Self {
            ui: Controls::default(),
            controller: RefCell::new(BridgeController::default()),
            control: RefCell::new(control),
            config: RefCell::new(cfg.clone()),
            path,
            devices: RefCell::new(vec![]),
            mic_buffers: vec![],
            languages: RefCell::new(vec![]),
            saved_login: Cell::new(crate::startup::enabled().unwrap_or(false)),
            initial_language: cfg.language.clone(),
            language_files_changed: Cell::new(false),
            exiting: Cell::new(false),
            close_prompt_open: Cell::new(false),
            page: Cell::new(0),
            dpi: Cell::new(dpi),
            fonts: RefCell::new(fonts),
            battery: Rc::new(Cell::new(crate::battery::Display::default())),
            battery_tip: RefCell::new(None),
            battery_alert: Cell::default(),
            battery_observed: Cell::new(crate::battery::View::default()),
            releases: RefCell::default(),
            latest: Cell::default(),
            battery_preview: Cell::new(None),
            placement: RefCell::new(theme::ControlLayout::default()),
            last_logs: RefCell::new(String::new()),
            displayed_log_revision: Cell::new(None),
            displayed_issue: RefCell::new(None),
            smoke_deadline: Cell::new(None),
            dependency_attention: Cell::new(false),
            connection_issue_visible: Cell::new(false),
            dependency_check: Cell::new(std::time::Instant::now()),
            diagnostics: RefCell::new(diagnostics::Diagnostics::default()),
            hidhide_available: Cell::new(false),
            hidhide_tool_available: Cell::new(false),
            initial_diagnostics: Cell::new(true),
            smoke,
            installation: RefCell::new(None),
            monitor_view: RefCell::new(None),
            audio_test_view: RefCell::new(None),
            #[cfg(feature = "paired-feedback-experiment")]
            syncing_paired_buffer: Cell::new(false),
        };
        let resources = nwg::EmbedResource::load(None).map_err(|e| e.to_string())?;
        a.ui.icon = nwg::Icon::from_embed(&resources, Some(1), None).map_err(|e| e.to_string())?;
        nwg::Icon::builder()
            .source_embed(Some(&resources))
            .source_embed_id(1)
            .size(Some((64, 64)))
            .build(&mut a.ui.taskbar_icon)
            .map_err(|e| e.to_string())?;
        let build = (|| -> Result<(), nwg::NwgError> {
            let mut work: RECT = unsafe { std::mem::zeroed() };
            unsafe {
                SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut _ as _, 0);
            }
            let available = (work.right - work.left, work.bottom - work.top);
            let size = (
                theme::px(1180, dpi)
                    .min((available.0 - theme::px(24, dpi)).max(theme::px(860, dpi))),
                theme::px(800, dpi)
                    .min((available.1 - theme::px(54, dpi)).max(theme::px(660, dpi))),
            );
            nwg::Window::builder()
                .size(size)
                .position((
                    work.left + (available.0 - size.0).max(0) / 2,
                    work.top + (available.1 - size.1 - theme::px(40, dpi)).max(0) / 2,
                ))
                .title(if smoke { "OpenDS · UI test" } else { "OpenDS" })
                .flags(
                    nwg::WindowFlags::WINDOW
                        | nwg::WindowFlags::RESIZABLE
                        | nwg::WindowFlags::MINIMIZE_BOX,
                )
                .icon(Some(&a.ui.icon))
                .build(&mut a.ui.window)?;
            // NWG 1.0.13 sets ICON_SMALL only; the taskbar and Alt+Tab need ICON_BIG.
            unsafe {
                SendMessageW(
                    theme::hwnd(&a.ui.window.handle),
                    WM_SETICON,
                    ICON_BIG as usize,
                    a.ui.taskbar_icon.handle as isize,
                );
            }
            unsafe {
                crate::appearance::install(theme::hwnd(&a.ui.window.handle));
            }
            let ui = &mut a.ui;
            let window = &ui.window;
            macro_rules! button {
                ($field:ident,$text:expr) => {
                    nwg::Button::builder()
                        .parent(window)
                        .text($text)
                        .build(&mut ui.$field)?;
                    theme::owner_button(&ui.$field.handle);
                };
            }
            macro_rules! cb {
                ($field:ident,$text:expr,$v:expr) => {
                    nwg::CheckBox::builder()
                        .parent(window)
                        .text($text)
                        .background_color(None)
                        .check_state(check($v))
                        .build(&mut ui.$field)?;
                };
            }
            macro_rules! input {
                ($field:ident,$text:expr) => {
                    nwg::TextInput::builder()
                        .parent(window)
                        .text($text)
                        .build(&mut ui.$field)?;
                };
            }
            button!(start, crate::tr!(gui_start_bridge));
            button!(stop, crate::tr!(gui_stop));
            button!(connection_details, crate::tr!(gui_connection_details));
            button!(desktop_shortcut, crate::tr!(shortcut_desktop));
            button!(menu_shortcut, crate::tr!(shortcut_start_menu));
            button!(save, crate::tr!(gui_save_settings));
            button!(refresh, crate::tr!(gui_refresh_devices));
            button!(audio_test, crate::tr!(gui_microphone_test));
            button!(native_haptics_test, crate::tr!(gui_native_haptics_test));
            button!(classic_rumble_test, crate::tr!(gui_classic_rumble_test));
            button!(restore, crate::tr!(gui_restore_controller_visibility));
            button!(minimize_to_tray, crate::tr!(gui_minimize_to_tray));
            button!(quit, crate::tr!(gui_exit_opends));
            button!(import_language, crate::tr!(language_import));
            button!(language_folder, crate::tr!(language_open_folder));
            nwg::ComboBox::builder()
                .flags(unsafe {
                    nwg::ComboBoxFlags::from_bits_unchecked(
                        WS_VISIBLE | WS_TABSTOP | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS,
                    )
                })
                .parent(window)
                .collection(Vec::<String>::new())
                .build(&mut ui.language)?;
            nwg::ComboBox::builder()
                .flags(unsafe {
                    nwg::ComboBoxFlags::from_bits_unchecked(
                        WS_VISIBLE | WS_TABSTOP | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS,
                    )
                })
                .parent(window)
                .collection(vec![
                    crate::tr!(appearance_system).to_owned(),
                    crate::tr!(appearance_light).to_owned(),
                    crate::tr!(appearance_dark).to_owned(),
                ])
                .selected_index(Some(cfg.theme.index()))
                .build(&mut ui.theme_choice)?;
            for label in [
                &mut ui.status,
                &mut ui.count_input,
                &mut ui.count_output,
                &mut ui.count_audio,
                &mut ui.language_notice,
                &mut ui.usbip_location,
                &mut ui.hidhide_location,
            ] {
                nwg::Label::builder()
                    .parent(window)
                    .background_color(None)
                    .text("")
                    .build(label)?;
            }
            for textbox in [&mut ui.logs, &mut ui.dependencies, &mut ui.install_status] {
                nwg::TextBox::builder()
                    .parent(window)
                    .readonly(true)
                    .flags(
                        nwg::TextBoxFlags::VISIBLE
                            | nwg::TextBoxFlags::AUTOVSCROLL
                            | nwg::TextBoxFlags::VSCROLL,
                    )
                    .build(textbox)?;
            }
            cb!(
                enable_bluetooth,
                crate::tr!(gui_enable_bluetooth),
                cfg.enable_bluetooth
            );
            cb!(
                disable_bluetooth,
                crate::tr!(gui_disable_bluetooth),
                cfg.disable_bluetooth
            );
            cb!(check_updates, crate::tr!(check_updates), cfg.check_updates);
            button!(update_available, crate::tr!(update_available));
            input!(battery_threshold, &cfg.battery_threshold.to_string());
            cb!(
                auto_start,
                crate::tr!(gui_start_bridging_when_opends_opens),
                cfg.auto_start
            );
            cb!(
                start_on_login,
                crate::tr!(gui_run_in_the_tray_at_windows_sign),
                a.saved_login.get()
            );
            cb!(
                reconnect,
                crate::tr!(gui_reconnect_automatically),
                cfg.reconnect
            );
            cb!(
                hide,
                crate::tr!(gui_hide_the_physical_controller_to_avoid_duplicate),
                cfg.hide_device
            );
            cb!(audio, crate::tr!(gui_forward_game_audio), cfg.audio_enabled);
            cb!(
                haptics,
                crate::tr!(gui_forward_native_stereo_haptics),
                cfg.haptics_enabled
            );
            cb!(
                microphone,
                crate::tr!(gui_forward_controller_microphone),
                cfg.microphone_enabled
            );
            nwg::ComboBox::builder()
                .flags(unsafe {
                    nwg::ComboBoxFlags::from_bits_unchecked(
                        WS_VISIBLE | WS_TABSTOP | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS,
                    )
                })
                .parent(window)
                .collection(vec![
                    crate::tr!(gui_ask).into(),
                    crate::tr!(gui_minimize_to_tray).into(),
                    crate::tr!(gui_exit_application).into(),
                ])
                .selected_index(Some(match cfg.close_action {
                    CloseAction::Ask => 0,
                    CloseAction::Tray => 1,
                    CloseAction::Exit => 2,
                }))
                .build(&mut ui.close_action)?;
            nwg::ComboBox::builder()
                .flags(unsafe {
                    nwg::ComboBoxFlags::from_bits_unchecked(
                        WS_VISIBLE | WS_TABSTOP | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS,
                    )
                })
                .parent(window)
                .collection(vec![crate::tr!(gui_auto_select_bluetooth_dualsense).into()])
                .selected_index(Some(0))
                .build(&mut ui.device)?;
            nwg::ComboBox::builder()
                .flags(unsafe {
                    nwg::ComboBoxFlags::from_bits_unchecked(
                        WS_VISIBLE | WS_TABSTOP | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS,
                    )
                })
                .parent(window)
                .collection(vec![
                    crate::tr!(gui_automatic_game_setting_headphone_connection).into(),
                    crate::tr!(gui_controller_speaker).into(),
                    crate::tr!(gui_headphones).into(),
                ])
                .selected_index(Some(cfg.audio_route as usize))
                .build(&mut ui.route)?;
            input!(port, &cfg.port.to_string());
            input!(buffer, &cfg.buffer.to_string());
            input!(speaker, &cfg.speaker_volume_percent.to_string());
            cb!(
                speaker_override,
                crate::tr!(gui_override_game_speaker_volume),
                cfg.override_game_speaker_volume
            );
            ui.speaker_override.set_enabled(cfg.audio_route == 1);
            cb!(
                headphone_override,
                crate::tr!(gui_override_headphone_volume),
                cfg.headphone_volume_override
            );
            input!(
                headphone,
                &cfg.headphone_override_volume
                    .min(Config::MAX_HEADPHONE_VOLUME)
                    .to_string()
            );
            input!(fallback, &cfg.headphone_fallback_volume.to_string());
            cb!(
                multimedia_priority,
                crate::tr!(gui_multimedia_priority),
                cfg.multimedia_priority
            );
            ui.headphone.set_enabled(cfg.headphone_volume_override);
            nwg::ComboBox::builder()
                .flags(unsafe {
                    nwg::ComboBoxFlags::from_bits_unchecked(
                        WS_VISIBLE | WS_TABSTOP | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS,
                    )
                })
                .parent(window)
                .collection(
                    (10..=20)
                        .map(|gain| {
                            if gain == 10 {
                                crate::tr!(gui_haptics_original_strength).into()
                            } else {
                                format!("{}%", gain * 10)
                            }
                        })
                        .collect(),
                )
                .selected_index(Some(usize::from(cfg.haptics_gain - 10)))
                .build(&mut ui.haptic_gain)?;
            #[cfg(feature = "paired-feedback-experiment")]
            {
                input!(
                    paired_device_buffer_input,
                    &cfg.paired_device_buffer.to_string()
                );
                nwg::TrackBar::builder()
                    .parent(window)
                    .range(Some(16..128))
                    .pos(Some(usize::from(cfg.paired_device_buffer)))
                    .background_color(None)
                    .build(&mut ui.paired_device_buffer)?;
            }
            let mut mic_buffers = vec![
                16u16,
                24,
                32,
                48,
                64,
                80,
                96,
                112,
                128,
                144,
                160,
                176,
                192,
                208,
                224,
                240,
                256,
                320,
                384,
                512,
                cfg.microphone_buffer_ms,
            ];
            mic_buffers.sort_unstable();
            mic_buffers.dedup();
            a.mic_buffers = mic_buffers.clone();
            nwg::ComboBox::builder()
                .flags(unsafe {
                    nwg::ComboBoxFlags::from_bits_unchecked(
                        WS_VISIBLE | WS_TABSTOP | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS,
                    )
                })
                .parent(window)
                .selected_index(
                    mic_buffers
                        .iter()
                        .position(|ms| *ms == cfg.microphone_buffer_ms),
                )
                .collection(mic_buffers.iter().map(|ms| mic_buffer_label(*ms)).collect())
                .build(&mut ui.mic_buffer)?;
            nwg::TrackBar::builder()
                .parent(window)
                .range(Some(0..50))
                .pos(Some(cfg.microphone_gain_db as usize))
                .background_color(None)
                .build(&mut ui.mic_gain)?;
            cb!(active, crate::tr!(gui_enable_hidhide_device_hiding), false);
            nwg::ListBox::builder()
                .parent(window)
                .collection(Vec::<String>::new())
                .build(&mut ui.whitelist)?;
            input!(app_path, "");
            button!(add, crate::tr!(gui_add_application));
            button!(remove, crate::tr!(gui_remove_selected));
            button!(add_self, crate::tr!(gui_allow_opends_access));
            button!(doctor, crate::tr!(gui_check_again));
            button!(usbip, crate::tr!(gui_install_usb_ip_win2));
            button!(hidhide_link, crate::tr!(gui_install_hidhide));
            button!(usbip_choose, crate::tr!(dependency_choose_directory));
            button!(hidhide_choose, crate::tr!(dependency_choose_directory));
            button!(usbip_auto, crate::tr!(dependency_use_auto));
            button!(hidhide_auto, crate::tr!(dependency_use_auto));
            button!(hidhide_open, crate::tr!(dependency_open_hidhide));
            for input in [&mut ui.usbip_directory, &mut ui.hidhide_directory] {
                nwg::TextInput::builder()
                    .parent(window)
                    .readonly(true)
                    .build(input)?;
            }
            for name in [
                crate::tr!(gui_overview),
                crate::tr!(gui_live_monitor),
                crate::tr!(gui_connection_feedback),
                crate::tr!(gui_device_hiding),
                crate::tr!(gui_diagnostics_logs),
                crate::tr!(language_settings_title),
            ] {
                let mut b = Default::default();
                nwg::Button::builder()
                    .parent(window)
                    .text(name)
                    .build(&mut b)?;
                theme::owner_button(&b.handle);
                ui.nav.push(b);
            }
            nwg::TrayNotification::builder()
                .parent(window)
                .icon(Some(&ui.icon))
                .tip(Some("OpenDS"))
                .build(&mut ui.tray)?;
            nwg::Menu::builder()
                .parent(window)
                .popup(true)
                .build(&mut ui.menu)?;
            for (text, item) in [
                (crate::tr!(gui_start_bridge), &mut ui.start_menu),
                (crate::tr!(gui_stop_bridge), &mut ui.stop_menu),
                (crate::tr!(gui_open_settings), &mut ui.show_menu),
                (crate::tr!(command_menu_show), &mut ui.command_show_menu),
                (crate::tr!(command_menu_lock), &mut ui.command_lock_menu),
                (crate::tr!(command_reset), &mut ui.command_reset_menu),
                (crate::tr!(gui_exit_opends), &mut ui.exit_menu),
            ] {
                nwg::MenuItem::builder()
                    .parent(&ui.menu)
                    .text(text)
                    .build(item)?;
            }
            nwg::Notice::builder()
                .parent(window)
                .build(&mut ui.notice)?;
            nwg::Tooltip::builder()
                .register_callback(&ui.count_input)
                .register_callback(&ui.count_output)
                .register_callback(&ui.count_audio)
                .register_callback(&ui.nav[4])
                .register(
                    &ui.usbip,
                    crate::tr!(gui_stop_bridging_to_download_and_open_the),
                )
                .register(
                    &ui.hidhide_link,
                    crate::tr!(gui_stop_bridging_to_download_and_open_the_2),
                )
                .build(&mut ui.tips)?;
            ui.install_status.set_text(crate::tr!(
                gui_installation_requires_administrator_approval_dependencies_will_be
            ));
            Ok(())
        })();
        build.map_err(|e| e.to_string())?;
        a.dpi
            .set(unsafe { crate::gui_theme::window_dpi(theme::hwnd(&a.window.handle)) }.max(96));
        unsafe {
            let h = theme::hwnd(&a.window.handle);
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            SetWindowLongPtrW(h, GWL_STYLE, style | WS_CLIPCHILDREN as isize);
        }
        let a = Rc::new(a);
        *a.battery_tip.borrow_mut() =
            Some(unsafe { crate::battery_ui::Tooltip::new(theme::hwnd(&a.window.handle)) });
        a.show_dependency_locations(None, None);
        *a.monitor_view.borrow_mut() = Some(crate::monitor_view::MonitorView::new(
            theme::hwnd(&a.window.handle),
            a.controller.borrow().state.monitor.clone(),
            &cfg,
            a.path.clone(),
            a.battery.clone(),
        )?);
        unsafe {
            crate::appearance::install(theme::hwnd(&a.window.handle));
            crate::appearance::install(theme::hwnd(&a.tips.handle));
        }
        a.apply_fonts()?;
        unsafe {
            for handle in [
                &a.logs.handle,
                &a.dependencies.handle,
                &a.install_status.handle,
            ] {
                let hwnd = theme::hwnd(handle);
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_CLIENTEDGE as isize));
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_BORDER as isize));
            }
        }
        a.apply_devices(Vec::new());
        a.refresh();
        a.refresh_languages();
        a.restart_update_check();
        a.layout();
        if let Some(e) = error {
            a.controller.borrow().state.error(e);
        } else if !smoke
            && crate::restart::startup_override().unwrap_or(cfg.auto_start || background)
        {
            a.start_bridge();
        }
        Ok(a)
    }
    fn all(&self) -> Vec<&nwg::ControlHandle> {
        vec![
            &self.start.handle,
            &self.stop.handle,
            &self.connection_details.handle,
            &self.desktop_shortcut.handle,
            &self.menu_shortcut.handle,
            &self.save.handle,
            &self.refresh.handle,
            &self.restore.handle,
            &self.minimize_to_tray.handle,
            &self.quit.handle,
            &self.status.handle,
            &self.count_input.handle,
            &self.count_output.handle,
            &self.count_audio.handle,
            &self.dependencies.handle,
            &self.install_status.handle,
            &self.logs.handle,
            &self.check_updates.handle,
            &self.update_available.handle,
            &self.enable_bluetooth.handle,
            &self.disable_bluetooth.handle,
            &self.battery_threshold.handle,
            &self.auto_start.handle,
            &self.start_on_login.handle,
            &self.reconnect.handle,
            &self.hide.handle,
            &self.audio.handle,
            &self.haptics.handle,
            &self.microphone.handle,
            &self.audio_test.handle,
            &self.native_haptics_test.handle,
            &self.classic_rumble_test.handle,
            &self.route.handle,
            &self.device.handle,
            &self.buffer.handle,
            &self.port.handle,
            &self.speaker.handle,
            &self.speaker_override.handle,
            &self.headphone.handle,
            &self.fallback.handle,
            &self.multimedia_priority.handle,
            #[cfg(feature = "paired-feedback-experiment")]
            &self.paired_device_buffer.handle,
            #[cfg(feature = "paired-feedback-experiment")]
            &self.paired_device_buffer_input.handle,
            &self.headphone_override.handle,
            &self.haptic_gain.handle,
            &self.mic_gain.handle,
            &self.mic_buffer.handle,
            &self.close_action.handle,
            &self.language.handle,
            &self.theme_choice.handle,
            &self.import_language.handle,
            &self.language_folder.handle,
            &self.language_notice.handle,
            &self.active.handle,
            &self.whitelist.handle,
            &self.app_path.handle,
            &self.add.handle,
            &self.remove.handle,
            &self.add_self.handle,
            &self.doctor.handle,
            &self.usbip.handle,
            &self.hidhide_link.handle,
            &self.usbip_location.handle,
            &self.hidhide_location.handle,
            &self.usbip_directory.handle,
            &self.hidhide_directory.handle,
            &self.usbip_choose.handle,
            &self.hidhide_choose.handle,
            &self.usbip_auto.handle,
            &self.hidhide_auto.handle,
            &self.hidhide_open.handle,
        ]
    }
    fn apply_fonts(&self) -> Result<(), String> {
        *self.fonts.borrow_mut() = theme::Fonts::new(self.dpi.get())?;
        let f = self.fonts.borrow();
        for h in self.all() {
            theme::set_font(h, &f.body);
        }
        for b in &self.nav {
            theme::set_font(&b.handle, &f.body);
        }
        for h in [
            &self.count_input.handle,
            &self.count_output.handle,
            &self.count_audio.handle,
        ] {
            theme::set_font(h, &f.value);
        }
        Ok(())
    }
    fn dimensions(&self) -> (i32, i32) {
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(theme::hwnd(&self.window.handle), &mut r);
            let dpi = self.dpi.get() as i32;
            (
                (r.right * 96 / dpi).max(760),
                (r.bottom * 96 / dpi).max(600),
            )
        }
    }
    fn overview_layout(&self, width: i32) -> crate::battery_ui::OverviewLayout {
        unsafe {
            let hwnd = theme::hwnd(&self.window.handle);
            let dc = GetDC(hwnd);
            let result =
                crate::battery_ui::overview_layout(dc, self.dpi.get(), width, &self.fonts.borrow());
            ReleaseDC(hwnd, dc);
            result
        }
    }
    fn refresh_battery(&self, force: bool) {
        let hub = self.controller.borrow().state.monitor.clone();
        let mut display = self.battery.get();
        let snapshot = hub.battery.snapshot();
        let now = hub.battery.now();
        display.update(snapshot, now, force);
        let view = snapshot.view(now);
        let threshold = self.config.borrow().battery_threshold;
        let mut alert = self.battery_alert.get();
        let notify = alert.update(snapshot.session, view, threshold);
        self.battery_alert.set(alert);
        if notify && !self.smoke {
            self.tray.show(
                &view.tooltip(),
                Some(tray_title(crate::tr!(gui_battery_low))),
                None,
                None,
            );
        }
        self.battery.set(display);
        if self.battery_observed.replace(display.view) != display.view && self.page.get() == 0 {
            let (w, _) = self.dimensions();
            let b = self.overview_layout(w - 260).battery;
            let dpi = self.dpi.get();
            let rect = RECT {
                left: theme::px(228 + b.left, dpi),
                right: theme::px(228 + b.right, dpi),
                top: theme::px(b.top, dpi),
                bottom: theme::px(b.bottom, dpi),
            };
            unsafe {
                InvalidateRect(theme::hwnd(&self.window.handle), &rect, 0);
            }
            if let Some(tip) = self.battery_tip.borrow_mut().as_mut() {
                unsafe {
                    tip.update(rect, &display.view.tooltip());
                }
            }
        }
    }
    fn fast_tick(&self) -> bool {
        let hwnd = theme::hwnd(&self.window.handle);
        (unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 })
            || self.exiting.get()
            || self
                .monitor_view
                .borrow()
                .as_ref()
                .is_some_and(|view| view.visible())
    }
    // Painting and native child placement share the same logical coordinates.
    fn settings_layout(
        &self,
        x: i32,
        width: i32,
        height: i32,
        mut control: impl FnMut(&nwg::ControlHandle, i32, i32, i32, i32),
        mut card: impl FnMut(i32, i32, i32, i32, &str),
        mut label: impl FnMut(i32, i32, i32, &str),
    ) {
        let y = |row: i32| 100 + (row - 100) * (height - 172).clamp(475, 660) / 488;
        let mut group =
            |left, top, w, bottom, title| card(left, y(top), w, y(bottom) - y(top), title);
        let mut put = |h: &nwg::ControlHandle, left, top, w, ht| control(h, left, y(top), w, ht);
        let mut caption = |left, top, w, title: &str| label(left, y(top), w, title);
        if self.page.get() == 5 {
            let inner = width - 32;
            let left = x + 16;
            let field = left + inner / 3;
            let fw = inner - inner / 3;
            let half = (inner - 12) / 2;
            group(x, 100, width, 259, crate::tr!(settings_language_appearance));
            caption(left, 145, inner / 3, crate::tr!(language_label));
            put(&self.language.handle, field, 145, fw, 220);
            put(&self.import_language.handle, field, 176, (fw - 8) / 2, 28);
            put(
                &self.language_folder.handle,
                field + (fw + 8) / 2,
                176,
                (fw - 8) / 2,
                28,
            );
            caption(left, 211, inner / 3, crate::tr!(appearance_label));
            put(&self.theme_choice.handle, field, 211, fw, 150);
            put(&self.language_notice.handle, left, 237, inner, 20);
            group(x, 275, width, 493, crate::tr!(settings_startup_tray));
            put(&self.auto_start.handle, left, 318, inner, 26);
            put(&self.start_on_login.handle, left, 347, inner, 26);
            caption(left, 377, inner / 3, crate::tr!(gui_on_close));
            put(&self.close_action.handle, field, 377, fw, 150);
            put(&self.enable_bluetooth.handle, left, 408, inner, 26);
            put(&self.disable_bluetooth.handle, left, 437, inner, 26);
            put(&self.desktop_shortcut.handle, left, 468, half, 30);
            put(&self.menu_shortcut.handle, left + half + 12, 468, half, 30);
            group(x, 509, width, 588, crate::tr!(settings_notifications));
            put(
                &self.check_updates.handle,
                left + inner * 2 / 3,
                552,
                inner / 3,
                26,
            );
            caption(
                left,
                553,
                inner * 2 / 3 - 88,
                crate::tr!(gui_battery_threshold),
            );
            put(
                &self.battery_threshold.handle,
                left + inner * 2 / 3 - 80,
                552,
                64,
                26,
            );
            return;
        }
        let lw = (width - 16) * 46 / 100;
        let right = x + lw + 16;
        let rw = width - lw - 16;
        let l = x + 16;
        let r = right + 16;
        let li = lw - 32;
        let ri = rw - 32;
        group(x, 100, lw, 314, crate::tr!(settings_device_connection));
        caption(l, 142, li, crate::tr!(gui_physical_controller));
        put(&self.device.handle, l, 165, li, 240);
        put(&self.reconnect.handle, l, 194, li, 26);
        put(&self.hide.handle, l, 222, li, 26);
        put(&self.multimedia_priority.handle, l, 250, li, 26);
        caption(l, 281, li - 64, crate::tr!(gui_local_service_port));
        put(&self.port.handle, l + li - 64, 279, 64, 26);
        group(x, 330, lw, 494, crate::tr!(settings_haptic_buffer));
        put(&self.haptics.handle, l, 370, li, 25);
        caption(l, 398, li / 2, crate::tr!(gui_haptics_strength));
        put(&self.haptic_gain.handle, l + li / 2, 398, li - li / 2, 240);
        #[cfg(feature = "paired-feedback-experiment")]
        {
            caption(l, 424, li - 54, crate::tr!(gui_paired_device_buffer));
            put(
                &self.paired_device_buffer_input.handle,
                l + li - 48,
                422,
                48,
                22,
            );
            put(&self.paired_device_buffer.handle, l, 446, li, 18);
        }
        caption(
            l,
            468,
            li - 52,
            crate::tr!(gui_speaker_haptics_buffer_blocks),
        );
        put(&self.buffer.handle, l + li - 48, 466, 48, 24);
        group(right, 100, rw, 513, crate::tr!(settings_audio_microphone));
        put(&self.audio.handle, r, 143, ri, 26);
        put(&self.microphone.handle, r, 175, ri - 102, 26);
        put(&self.audio_test.handle, r + ri - 100, 174, 100, 28);
        caption(r, 209, ri, crate::tr!(settings_microphone_gain));
        put(&self.mic_gain.handle, r, 232, ri - 66, 22);
        caption(
            r + ri - 58,
            232,
            58,
            &format!("+{} dB", self.mic_gain.pos()),
        );
        caption(r, 262, ri, crate::tr!(gui_audio_output));
        put(&self.route.handle, r, 285, ri, 160);
        put(&self.headphone_override.handle, r, 322, ri - 55, 28);
        put(&self.headphone.handle, r + ri - 50, 322, 50, 26);
        caption(r, 359, ri - 55, crate::tr!(gui_headphone_fallback));
        put(&self.fallback.handle, r + ri - 50, 358, 50, 26);
        caption(r, 396, ri - 55, crate::tr!(gui_speaker_volume_percent));
        put(&self.speaker.handle, r + ri - 50, 395, 50, 26);
        put(&self.speaker_override.handle, r, 421, ri, 26);
        caption(r, 452, ri, crate::tr!(gui_microphone_safety_buffer_ms));
        put(&self.mic_buffer.handle, r, 475, ri, 220);
        group(x, 521, width, 588, crate::tr!(settings_feedback_tests));
        let half = (width - 44) / 2;
        put(&self.native_haptics_test.handle, l, 552, half, 28);
        put(
            &self.classic_rumble_test.handle,
            l + half + 12,
            552,
            half,
            28,
        );
    }
    fn layout(&self) {
        self.refresh_battery(true);
        let (w, h) = self.dimensions();
        let dpi = self.dpi.get();
        let x = 228;
        let cw = w - x - 32;
        let page = self.page.get();
        #[cfg(feature = "paired-feedback-experiment")]
        if page != 2 {
            self.commit_paired_device_buffer_input();
        }
        if let Some(v) = self.monitor_view.borrow_mut().as_mut() {
            v.place(
                theme::px(x, dpi),
                theme::px(112, dpi),
                theme::px(cw, dpi),
                theme::px(h - 136, dpi),
                page == 1,
            );
        }
        let mut wanted = Vec::new();
        let mut put = |control: &nwg::ControlHandle, x, y, w, h| {
            wanted.push((theme::hwnd(control), x, y, w, h));
        };
        for (i, b) in self.nav.iter().enumerate() {
            put(&b.handle, 16, 156 + i as i32 * 54, 176, 42);
        }
        put(&self.minimize_to_tray.handle, 16, h - 102, 176, 36);
        if self.latest.get().is_some() {
            put(&self.update_available.handle, 82, h - 161, 108, 24);
        }
        put(&self.quit.handle, 16, h - 58, 176, 36);
        match page {
            0 => {
                let layout = self.overview_layout(cw);
                put(
                    &self.status.handle,
                    x + 28,
                    layout.status_y,
                    layout.left_width,
                    24,
                );
                put(&self.start.handle, x + 28, layout.button_y, 128, 36);
                put(&self.stop.handle, x + 168, layout.button_y, 88, 36);
                if self.connection_issue_visible.get() {
                    put(
                        &self.connection_details.handle,
                        x + 272,
                        layout.button_y,
                        156,
                        36,
                    );
                }
                let card = (cw - 32) / 3;
                put(
                    &self.count_input.handle,
                    x + 24,
                    layout.stats_y + 46,
                    card - 48,
                    42,
                );
                put(
                    &self.count_output.handle,
                    x + card + 40,
                    layout.stats_y + 46,
                    card - 48,
                    42,
                );
                put(
                    &self.count_audio.handle,
                    x + card * 2 + 56,
                    layout.stats_y + 46,
                    card - 48,
                    42,
                );
                put(
                    &self.logs.handle,
                    x + 24,
                    layout.logs_y + 46,
                    cw - 48,
                    (h - layout.logs_y - 94).max(52),
                );
            }
            1 => {}
            2 | 5 => {
                self.settings_layout(x, cw, h, &mut put, |_, _, _, _, _| {}, |_, _, _, _| {});
                if page == 2 {
                    put(&self.refresh.handle, x, h - 54, 136, 36);
                }
                put(&self.save.handle, w - 176, h - 54, 144, 36);
            }
            3 => {
                put(&self.active.handle, x + 24, 176, cw - 48, 28);
                put(&self.whitelist.handle, x + 24, 244, cw - 48, 174);
                put(&self.app_path.handle, x + 24, 443, cw - 48, 34);
                put(&self.add.handle, x + 24, 497, 114, 36);
                put(&self.remove.handle, x + 150, 497, 114, 36);
                put(&self.add_self.handle, x + 276, 497, 176, 36);
                put(&self.restore.handle, x, 580, 176, 38);
            }
            4 => {
                put(&self.dependencies.handle, x + 24, 136, cw - 48, 110);
                put(&self.doctor.handle, x + 24, 259, 120, 36);
                put(&self.usbip.handle, x + 156, 259, 176, 36);
                put(&self.hidhide_link.handle, x + 344, 259, 150, 36);
                put(&self.usbip_location.handle, x + 24, 305, cw - 48, 22);
                put(&self.hidhide_location.handle, x + 24, 369, cw - 222, 22);
                put(&self.hidhide_open.handle, x + cw - 188, 366, 164, 26);
                for (field, choose, auto, y) in [
                    (
                        &self.usbip_directory,
                        &self.usbip_choose,
                        &self.usbip_auto,
                        331,
                    ),
                    (
                        &self.hidhide_directory,
                        &self.hidhide_choose,
                        &self.hidhide_auto,
                        395,
                    ),
                ] {
                    put(&field.handle, x + 24, y, cw - 236, 30);
                    put(&choose.handle, x + cw - 200, y, 92, 30);
                    put(&auto.handle, x + cw - 100, y, 76, 30);
                }
                put(&self.install_status.handle, x + 24, 439, cw - 48, 54);
                put(&self.logs.handle, x + 24, 554, cw - 48, (h - 602).max(52));
            }
            _ => {}
        }
        let all: Vec<_> = self
            .all()
            .into_iter()
            .chain(self.nav.iter().map(|b| &b.handle))
            .map(theme::hwnd)
            .collect();
        self.placement.borrow_mut().apply(&all, &wanted, dpi);
        if matches!(page, 2 | 5) {
            self.refresh_save_button();
        }
        unsafe {
            if let Some(tip) = self.battery_tip.borrow_mut().as_mut() {
                let rect = if page == 0 {
                    let r = self.overview_layout(cw).battery;
                    RECT {
                        left: theme::px(x + r.left, dpi),
                        right: theme::px(x + r.right, dpi),
                        top: theme::px(r.top, dpi),
                        bottom: theme::px(r.bottom, dpi),
                    }
                } else {
                    std::mem::zeroed()
                };
                tip.update(rect, &self.battery.get().view.tooltip());
            }
            // Child placement suppresses intermediate paints; invalidate once
            // after every control has reached its final position and visibility.
            RedrawWindow(
                theme::hwnd(&self.window.handle),
                std::ptr::null(),
                std::ptr::null_mut(),
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME | RDW_ERASE,
            );
        }
    }
    unsafe fn paint(&self, hwnd: HWND) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let (w, h) = self.dimensions();
        let dpi = self.dpi.get();
        let f = self.fonts.borrow();
        let x = 228;
        let cw = w - x - 32;
        let rect = |x, y, w, h| RECT {
            left: theme::px(x, dpi),
            top: theme::px(y, dpi),
            right: theme::px(x + w, dpi),
            bottom: theme::px(y + h, dpi),
        };
        theme::fill(dc, &rect(0, 0, w, h), theme::palette().bg);
        theme::fill(dc, &rect(0, 0, 208, h), theme::palette().surface);
        theme::fill(dc, &rect(207, 0, 1, h), theme::palette().line);
        let text = |x, y, w, h, s: &str, font: &nwg::Font, color| {
            theme::text(
                dc,
                &rect(x, y, w, h),
                s,
                font,
                color,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            )
        };
        text(28, 36, 160, 40, "OpenDS", &f.title, theme::palette().text);
        text(
            28,
            78,
            164,
            24,
            crate::tr!(gui_dualsense_control_center),
            &f.small,
            theme::palette().muted,
        );
        text(
            28,
            h - 189,
            154,
            25,
            crate::tr!(gui_bluetooth_connection_usb_experience),
            &f.small,
            theme::palette().muted,
        );
        text(
            28,
            h - 160,
            154,
            22,
            concat!("v", env!("CARGO_PKG_VERSION")),
            &f.small,
            theme::palette().muted,
        );
        let titles = [
            crate::tr!(gui_overview),
            crate::tr!(gui_live_monitor),
            crate::tr!(gui_connection_feedback),
            crate::tr!(gui_device_hiding),
            crate::tr!(gui_diagnostics_logs),
            crate::tr!(language_settings_title),
        ];
        let descriptions = [
            crate::tr!(gui_connection_status_and_feedback_at_a_glance),
            crate::tr!(gui_view_controller_input_and_audio_start_capture),
            crate::tr!(gui_choose_your_controller_and_adjust_audio_haptics),
            crate::tr!(gui_let_games_see_only_the_virtual_controller),
            crate::tr!(gui_check_dependencies_and_review_connection_and_recovery),
            crate::tr!(language_settings_description),
        ];
        let p = self.page.get() as usize;
        text(x, 28, cw, 42, titles[p], &f.title, theme::palette().text);
        text(
            x,
            73,
            cw,
            24,
            descriptions[p],
            &f.body,
            theme::palette().muted,
        );
        let card = |x, y, w, h| {
            theme::round(
                dc,
                &rect(x, y, w, h),
                theme::px(16, dpi),
                theme::palette().surface,
                theme::palette().line,
            )
        };
        match p {
            0 => {
                let layout = self.overview_layout(cw);
                card(x, 112, cw, layout.card_height);
                text(
                    x + 28,
                    132,
                    layout.left_width,
                    layout.title_height,
                    crate::tr!(gui_native_feedback_wireless_freedom),
                    &f.title,
                    theme::palette().text,
                );
                text(
                    x + 28,
                    layout.subtitle_y,
                    layout.left_width,
                    layout.subtitle_height,
                    crate::tr!(gui_dualsense_bluetooth_local_virtual_usb_controller),
                    &f.body,
                    theme::palette().muted,
                );
                let c = (cw - 32) / 3;
                for (i, name) in [
                    crate::tr!(gui_input_reports),
                    crate::tr!(gui_output_feedback),
                    crate::tr!(gui_audio_blocks),
                ]
                .iter()
                .enumerate()
                {
                    let left = x + i as i32 * (c + 16);
                    card(left, layout.stats_y, c, 112);
                    text(
                        left + 24,
                        layout.stats_y + 17,
                        c - 48,
                        24,
                        name,
                        &f.small,
                        theme::palette().muted,
                    );
                }
                let b = layout.battery;
                crate::battery_ui::overview(
                    dc,
                    rect(x + b.left, b.top, b.right - b.left, b.bottom - b.top),
                    dpi,
                    self.battery.get().view,
                    &f,
                    layout.compact,
                );
                card(x, layout.logs_y, cw, (h - layout.logs_y - 24).max(98));
                text(
                    x + 24,
                    layout.logs_y + 14,
                    cw - 48,
                    26,
                    if self.connection_issue_visible.get() {
                        crate::tr!(gui_connection_recovery_heading)
                    } else {
                        crate::tr!(gui_recent_activity)
                    },
                    &f.strong,
                    theme::palette().text,
                );
                if self.last_logs.borrow().is_empty() {
                    text(
                        x + 24,
                        layout.logs_y + 54,
                        cw - 48,
                        30,
                        crate::tr!(gui_ready_start_bridging_to_see_connection_and),
                        &f.body,
                        theme::palette().muted,
                    );
                }
            }
            1 => {}
            2 | 5 => self.settings_layout(
                x,
                cw,
                h,
                |_, _, _, _, _| {},
                |left, top, width, height, title| {
                    card(left, top, width, height);
                    text(
                        left + 16,
                        top + 8,
                        width - 32,
                        24,
                        title,
                        &f.strong,
                        theme::palette().text,
                    );
                    theme::fill(
                        dc,
                        &rect(left + 16, top + 36, width - 32, 1),
                        theme::palette().line,
                    );
                },
                |left, top, width, label| {
                    text(
                        left,
                        top,
                        width,
                        24,
                        label,
                        &f.small,
                        theme::palette().muted,
                    )
                },
            ),
            3 => {
                card(x, 112, cw, 448);
                text(
                    x + 24,
                    131,
                    cw - 48,
                    26,
                    crate::tr!(gui_application_whitelist),
                    &f.strong,
                    theme::palette().text,
                );
                text(
                    x + 24,
                    211,
                    cw - 48,
                    25,
                    crate::tr!(gui_listed_applications_can_still_see_the_physical),
                    &f.small,
                    theme::palette().muted,
                );
                text(
                    x,
                    630,
                    cw,
                    24,
                    crate::tr!(gui_stopping_the_bridge_restores_the_hiding_settings),
                    &f.small,
                    theme::palette().muted,
                );
            }
            4 => {
                card(x, 112, cw, 391);
                card(x, 519, cw, h - 543);
                text(
                    x + 24,
                    528,
                    cw - 48,
                    25,
                    crate::tr!(gui_application_log),
                    &f.strong,
                    theme::palette().text,
                );
            }
            _ => {}
        }
        EndPaint(hwnd, &ps);
    }
    fn raw(&self, hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        unsafe {
            if let Some(result) = crate::theme_controls::parent_message(hwnd, msg, w, l) {
                return Some(result);
            }
            match msg {
                WM_TIMER if w == 0x4f44 => {
                    if self
                        .smoke_deadline
                        .get()
                        .is_some_and(|t| std::time::Instant::now() >= t)
                    {
                        self.confirm_close();
                    }
                    self.update();
                    SetTimer(
                        hwnd,
                        0x4f44,
                        if self.fast_tick() { 500 } else { 5000 },
                        None,
                    );
                    Some(0)
                }
                WM_QUERYENDSESSION => Some(1),
                WM_ENDSESSION => {
                    if w != 0 && !crate::shutdown::ending() {
                        crate::shutdown::begin();
                        self.exiting.set(true);
                        self.controller.borrow().stop();
                        self.controller.borrow().state.monitor.stop();
                        self.controller.borrow_mut().wait();
                        nwg::stop_thread_dispatch();
                    }
                    Some(0)
                }
                WM_PAINT => {
                    self.paint(hwnd);
                    Some(0)
                }
                #[cfg(feature = "paired-feedback-experiment")]
                WM_COMMAND
                    if ((w >> 16) & 0xFFFF) as u16 == EN_KILLFOCUS
                        && l as HWND == theme::hwnd(&self.paired_device_buffer_input.handle) =>
                {
                    self.commit_paired_device_buffer_input();
                    None
                }
                WM_ERASEBKGND => Some(1),
                WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                    let dc = w as HDC;
                    SetBkColor(dc, theme::palette().surface);
                    SetBkMode(dc, TRANSPARENT as i32);
                    SetTextColor(
                        dc,
                        if l as HWND == theme::hwnd(&self.logs.handle)
                            && self.last_logs.borrow().is_empty()
                        {
                            theme::palette().muted
                        } else {
                            theme::palette().text
                        },
                    );
                    Some(crate::appearance::surface_brush() as isize)
                }
                WM_DRAWITEM => {
                    let item = &*(l as *const DRAWITEMSTRUCT);
                    let nav = self
                        .nav
                        .iter()
                        .position(|b| theme::hwnd(&b.handle) == item.hwndItem);
                    theme::draw_button(
                        item,
                        &self.fonts.borrow(),
                        item.hwndItem == theme::hwnd(&self.start.handle)
                            || item.hwndItem == theme::hwnd(&self.save.handle),
                        nav.is_some(),
                        nav == Some(self.page.get() as usize),
                        self.dpi.get(),
                    );
                    if nav == Some(4) && self.dependency_attention.get() {
                        let dpi = self.dpi.get();
                        let radius = theme::px(8, dpi);
                        let right = item.rcItem.right - theme::px(14, dpi);
                        let top = (item.rcItem.top + item.rcItem.bottom - radius) / 2;
                        let color = theme::rgb(224, 58, 64);
                        theme::round(
                            item.hDC,
                            &RECT {
                                left: right - radius,
                                top,
                                right,
                                bottom: top + radius,
                            },
                            radius,
                            color,
                            color,
                        );
                    }
                    Some(1)
                }
                WM_DPICHANGED => {
                    self.dpi.set((w & 0xffff) as u32);
                    if let Err(e) = self.apply_fonts() {
                        self.controller.borrow().state.error(e);
                    }
                    let r = &*(l as *const RECT);
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    self.layout();
                    Some(0)
                }
                _ => None,
            }
        }
    }
    fn error(&self, e: impl Into<String>) {
        let e = e.into();
        self.controller.borrow().state.error(e.clone());
        crate::theme_dialog::message(theme::hwnd(&self.window.handle), "OpenDS", &e);
    }
    fn error_message(&self, id: crate::i18n::MessageId, e: impl Into<String>) {
        let e = e.into();
        self.controller.borrow().state.error_message(id, e.clone());
        crate::theme_dialog::message(theme::hwnd(&self.window.handle), "OpenDS", &e);
    }
    fn refresh_languages(&self) {
        let mut languages = crate::i18n::languages_in(&crate::i18n::directory());
        let requested = self.config.borrow().language.clone();
        if requested != "auto" && !languages.iter().any(|l| l.code == requested) {
            languages.push(crate::i18n::Language {
                code: requested.clone(),
                name: requested.clone(),
                local: false,
                translated: 0,
                total: 1,
            });
        }
        let mut labels = vec![crate::tr!(language_auto).to_owned()];
        labels.extend(languages.iter().map(|l| {
            crate::tr!(
                language_option,
                name = l.name.as_str(),
                source = if l.translated == 0 {
                    crate::tr!(language_unavailable)
                } else if l.local {
                    crate::tr!(language_local)
                } else {
                    crate::tr!(language_builtin)
                },
                coverage = l.translated * 100 / l.total.max(1)
            )
        }));
        self.language.set_collection(labels);
        self.language.set_selection(Some(
            languages
                .iter()
                .position(|l| l.code == requested)
                .map_or(0, |i| i + 1),
        ));
        *self.languages.borrow_mut() = languages;
        self.language_notice.set_text(
            if requested != self.initial_language || self.language_files_changed.get() {
                crate::tr!(language_pending)
            } else {
                ""
            },
        );
    }
    fn select_theme(&self) -> Result<(), String> {
        let value = ThemeMode::from_index(self.theme_choice.selection().unwrap_or(0));
        let previous = self.config.borrow().theme;
        if value == previous {
            return Ok(());
        }
        if let Err(error) = Config::load(&self.path).and_then(|mut c| {
            c.theme = value;
            c.save(&self.path)
        }) {
            self.theme_choice.set_selection(Some(previous.index()));
            return Err(error);
        }
        self.config.borrow_mut().theme = value;
        crate::appearance::set_mode(value);
        Ok(())
    }
    fn select_language(&self) -> Result<(), String> {
        let code = self
            .language
            .selection()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| self.languages.borrow().get(i).map(|l| l.code.clone()))
            .unwrap_or_else(|| "auto".into());
        if code == self.config.borrow().language && !self.language_files_changed.get() {
            return Ok(());
        }
        let result = Config::load(&self.path).and_then(|mut c| {
            c.language = code.clone();
            c.save(&self.path)
        });
        if let Err(e) = result {
            self.refresh_languages();
            return Err(e);
        }
        self.config.borrow_mut().language = code.clone();
        self.refresh_languages();
        self.offer_language_restart(&code)
    }
    fn offer_language_restart(&self, code: &str) -> Result<(), String> {
        let target = crate::i18n::Localizer::load(
            code,
            crate::i18n::system_language().as_deref(),
            &crate::i18n::directory(),
        );
        let name = self
            .languages
            .borrow()
            .iter()
            .find(|l| l.code == target.code)
            .map(|l| l.name.clone())
            .unwrap_or_else(|| target.code.clone());
        let bridging = self
            .controller
            .borrow()
            .state
            .running
            .load(Ordering::Acquire);
        // No RefCell borrow may cross the native dialog's nested message loop.
        if crate::gui_language::restart_prompt(
            theme::hwnd(&self.window.handle),
            &target,
            &name,
            bridging,
        )? {
            crate::restart::request(bridging);
            self.request_exit();
        }
        Ok(())
    }
    fn import_language(&self) -> Result<(), String> {
        let hwnd = theme::hwnd(&self.window.handle);
        let Some(path) = crate::gui_language::choose_file(hwnd)? else {
            return Ok(());
        };
        let (catalog, text) = crate::i18n::read_pack(&path)
            .map_err(|e| crate::tr!(language_import_error, error = e.localized()))?;
        if crate::i18n::languages_in(&crate::i18n::directory())
            .iter()
            .any(|l| l.code == catalog.code)
            && !crate::gui_language::confirm_replace(hwnd, &catalog.name)
        {
            return Ok(());
        }
        let imported = crate::i18n::install_text(catalog, &text, &crate::i18n::directory())
            .map_err(|e| crate::tr!(language_import_error, error = e.localized()))?;
        let requested = self.config.borrow().language.clone();
        let resolved = crate::i18n::resolve(
            &requested,
            crate::i18n::system_language().as_deref(),
            &crate::i18n::languages_in(&crate::i18n::directory()),
        );
        if resolved == imported.code {
            self.language_files_changed.set(true);
        }
        self.refresh_languages();
        if resolved == imported.code {
            return self.offer_language_restart(&requested);
        }
        crate::theme_dialog::message(
            theme::hwnd(&self.window.handle),
            crate::tr!(language_import_title),
            &crate::tr!(language_import_done, language = imported.name),
        );
        Ok(())
    }
    #[cfg(feature = "paired-feedback-experiment")]
    fn set_paired_device_buffer_slider(&self, depth: u8) {
        self.syncing_paired_buffer.set(true);
        self.paired_device_buffer.set_pos(usize::from(depth));
        self.syncing_paired_buffer.set(false);
    }
    #[cfg(feature = "paired-feedback-experiment")]
    fn set_paired_device_buffer_input(&self, depth: u8) {
        self.syncing_paired_buffer.set(true);
        self.paired_device_buffer_input.set_text(&depth.to_string());
        self.syncing_paired_buffer.set(false);
    }
    #[cfg(feature = "paired-feedback-experiment")]
    fn commit_paired_device_buffer_input(&self) {
        if self.syncing_paired_buffer.get() {
            return;
        }
        let raw = self.paired_device_buffer_input.text();
        let trimmed = raw.trim();
        let active = self.config.borrow().paired_device_buffer;
        if let Ok(parsed) = trimmed.parse::<u32>() {
            let clamped = parsed.clamp(16, 128) as u8;
            self.apply_paired_device_buffer(clamped, true, true, true);
        } else if trimmed != active.to_string() {
            self.set_paired_device_buffer_input(active);
            self.set_paired_device_buffer_slider(active);
        }
    }
    #[cfg(feature = "paired-feedback-experiment")]
    fn apply_paired_device_buffer(
        &self,
        depth: u8,
        persist: bool,
        update_slider: bool,
        update_input: bool,
    ) {
        let depth = depth.clamp(16, 128);
        let state = self.controller.borrow().state.clone();
        state.paired_device_buffer.store(depth, Ordering::Relaxed);
        if update_slider {
            self.set_paired_device_buffer_slider(depth);
        }
        if update_input {
            self.set_paired_device_buffer_input(depth);
        }
        if !persist {
            return;
        }
        let previous = self.config.borrow().paired_device_buffer;
        if depth != previous {
            let saved = Config::load(&self.path).and_then(|mut config| {
                config.paired_device_buffer = depth;
                config.save(&self.path)
            });
            if let Err(error) = saved {
                self.set_paired_device_buffer_slider(previous);
                self.set_paired_device_buffer_input(previous);
                state
                    .paired_device_buffer
                    .store(previous, Ordering::Relaxed);
                self.error(error);
            } else {
                self.config.borrow_mut().paired_device_buffer = depth;
            }
        }
    }
    fn read_config(&self) -> Result<Config, String> {
        let mut c = self.read_form()?;
        // The command editor saves independently from the general settings form.
        let monitor = self.controller.borrow().state.monitor.clone();
        c.commands = monitor
            .commands
            .history
            .lock()
            .map_err(|_| crate::tr!(monitor_monitor_cache_unavailable))?
            .settings
            .clone();
        Ok(c)
    }
    fn refresh_save_button(&self) {
        let changed = checked(&self.start_on_login) != self.saved_login.get()
            || self
                .read_form()
                .map_or(true, |form| form != *self.config.borrow());
        if self.save.enabled() != changed {
            self.save.set_enabled(changed);
        }
    }
    fn read_form(&self) -> Result<Config, String> {
        let mut c = self.config.borrow().clone();
        c.port = self
            .port
            .text()
            .parse()
            .map_err(|_| crate::tr!(gui_port_must_be_1_65535))?;
        c.buffer = self
            .buffer
            .text()
            .parse()
            .map_err(|_| crate::tr!(gui_buffer_must_be_1_128_blocks))?;
        c.speaker_volume_percent = self
            .speaker
            .text()
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|volume| *volume <= Config::MAX_SPEAKER_VOLUME_PERCENT)
            .ok_or(crate::tr!(gui_speaker_volume_must_be_0_200))?;
        let fallback = self
            .fallback
            .text()
            .trim()
            .parse::<u8>()
            .map_err(|_| crate::tr!(gui_headphone_volume_must_be_0_127))?;
        if fallback > Config::MAX_HEADPHONE_VOLUME && fallback != c.headphone_fallback_volume {
            return Err(crate::tr!(gui_headphone_volume_must_be_0_127).into());
        }
        c.headphone_fallback_volume = fallback;
        c.multimedia_priority = checked(&self.multimedia_priority);
        c.headphone_volume_override = checked(&self.headphone_override);
        if c.headphone_volume_override {
            c.headphone_override_volume = self
                .headphone
                .text()
                .parse::<u8>()
                .ok()
                .filter(|&volume| volume <= Config::MAX_HEADPHONE_VOLUME)
                .ok_or(crate::tr!(gui_headphone_volume_must_be_0_127))?;
        }
        if let Some(index @ 0..=10) = self.haptic_gain.selection() {
            c.haptics_gain = 10 + index as u8;
        }
        if c.port == 0 {
            return Err(crate::tr!(gui_port_must_be_1_65535).into());
        }
        if !(1..=128).contains(&c.buffer) {
            return Err(crate::tr!(gui_buffer_must_be_1_128_blocks).into());
        }
        c.enable_bluetooth = checked(&self.enable_bluetooth);
        c.disable_bluetooth = checked(&self.disable_bluetooth);
        c.battery_threshold = self
            .battery_threshold
            .text()
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|v| *v <= 100)
            .ok_or(crate::tr!(gui_battery_threshold_error))?;
        c.auto_start = checked(&self.auto_start);
        c.reconnect = checked(&self.reconnect);
        c.hide_device = checked(&self.hide);
        c.audio_enabled = checked(&self.audio);
        c.haptics_enabled = checked(&self.haptics);
        c.microphone_enabled = checked(&self.microphone);
        c.microphone_gain_db = self.mic_gain.pos().min(50) as u8;
        c.microphone_buffer_ms = selected_mic_buffer(&self.mic_buffer, &self.mic_buffers);
        c.audio_route = self.route.selection().unwrap_or(0) as u8;
        c.override_game_speaker_volume = checked(&self.speaker_override);
        c.device_path = self
            .device
            .selection()
            .and_then(|i| self.devices.borrow().get(i).cloned())
            .unwrap_or_default();
        c.validate()?;
        Ok(c)
    }
    fn show_dependency_locations(
        &self,
        usbip: Option<&std::path::Path>,
        hidhide: Option<&std::path::Path>,
    ) {
        use crate::dependency_paths::Component;
        let config = self.config.borrow();
        for (component, name, label, field, resolved) in [
            (
                Component::Usbip,
                "USB/IP Win2",
                &self.usbip_location,
                &self.usbip_directory,
                usbip,
            ),
            (
                Component::HidHide,
                "HidHide",
                &self.hidhide_location,
                &self.hidhide_directory,
                hidhide,
            ),
        ] {
            let directory = component.directory(&config);
            label.set_text(&crate::tr!(
                dependency_location,
                component = name,
                mode = if directory.is_empty() {
                    crate::tr!(dependency_mode_auto)
                } else {
                    crate::tr!(dependency_mode_manual)
                }
            ));
            let text = if let Some(path) = resolved {
                path.display().to_string()
            } else if directory.is_empty() {
                crate::tr!(dependency_tool_not_found).into()
            } else {
                crate::tr!(
                    dependency_selected_missing,
                    path = directory,
                    executable = component.executable()
                )
            };
            field.set_text(&text);
        }
        self.hidhide_tool_available.set(hidhide.is_some());
    }
    fn set_dependency_directory(
        &self,
        component: crate::dependency_paths::Component,
        directory: String,
    ) -> Result<(), String> {
        if self.installation.borrow().is_some()
            || self
                .controller
                .borrow()
                .state
                .running
                .load(Ordering::Acquire)
        {
            return Err(crate::tr!(dependency_stop_before_changing).into());
        }
        if !directory.is_empty() {
            component.validate_directory(std::path::Path::new(&directory))?;
        }
        // Update only this preference; unrelated unsaved controls stay untouched.
        let mut disk = Config::load(&self.path)?;
        component.set_directory(&mut disk, directory.clone());
        disk.save(&self.path)?;
        component.set_directory(&mut self.config.borrow_mut(), directory);
        self.refresh_dependencies();
        Ok(())
    }
    fn choose_dependency_directory(
        &self,
        component: crate::dependency_paths::Component,
    ) -> Result<(), String> {
        if self.installation.borrow().is_some()
            || self
                .controller
                .borrow()
                .state
                .running
                .load(Ordering::Acquire)
        {
            return Err(crate::tr!(dependency_stop_before_changing).into());
        }
        let current = component.directory(&self.config.borrow()).to_owned();
        let mut dialog = nwg::FileDialog::default();
        let mut builder = nwg::FileDialog::builder()
            .title(crate::tr!(
                dependency_directory_title,
                executable = component.executable()
            ))
            .action(nwg::FileDialogAction::OpenDirectory);
        if !current.is_empty() && std::path::Path::new(&current).is_dir() {
            builder = builder.default_folder(current);
        }
        builder.build(&mut dialog).map_err(|e| e.to_string())?;
        // The folder picker runs a nested message loop; hold no RefCell borrows.
        if !dialog.run(Some(&self.window)) {
            return Ok(());
        }
        let directory = PathBuf::from(dialog.get_selected_item().map_err(|e| e.to_string())?);
        self.set_dependency_directory(
            component,
            directory
                .to_str()
                .ok_or(crate::tr!(dependency_directory_encoding))?
                .to_owned(),
        )
    }
    fn open_hidhide(&self) -> Result<(), String> {
        if self.installation.borrow().is_some()
            || self
                .controller
                .borrow()
                .state
                .running
                .load(Ordering::Acquire)
        {
            return Err(crate::tr!(dependency_stop_before_changing).into());
        }
        let directory = self.config.borrow().hidhide_directory.clone();
        let path = crate::dependency_paths::Component::HidHide
            .resolve(&directory)
            .ok_or(crate::tr!(dependency_hidhide_not_found))?;
        std::process::Command::new(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn save_settings(&self) -> Result<Config, String> {
        #[cfg(feature = "paired-feedback-experiment")]
        self.commit_paired_device_buffer_input();
        let mut c = self.read_config()?;
        if let Some(v) = self.monitor_view.borrow().as_ref() {
            (c.monitor_sample_hz, c.monitor_fps, c.monitor_seconds) = v.preferences();
        }
        c.save(&self.path)?;
        let startup = checked(&self.start_on_login);
        if crate::startup::enabled()? != startup {
            crate::startup::set_enabled(startup)?;
        }
        self.saved_login.set(startup);
        *self.config.borrow_mut() = c.clone();
        self.refresh_save_button();
        Ok(c)
    }
    fn start_bridge(&self) {
        if self.smoke {
            return;
        }
        if self.installation.borrow().is_some() {
            self.error_message(
                crate::i18n::MessageId::gui_driver_installation_is_in_progress_wait_for,
                crate::tr!(gui_driver_installation_is_in_progress_wait_for),
            );
            return;
        }
        match self.save_settings() {
            Ok(c) => {
                let result = self.controller.borrow_mut().start(c, None);
                if let Err(e) = result {
                    self.error(e);
                }
            }
            Err(e) => self.error(e),
        }
        self.update();
    }
    fn refresh(&self) {
        self.request_diagnostics(true);
    }
    fn request_diagnostics(&self, scan: bool) {
        self.dependency_check.set(std::time::Instant::now());
        if self.smoke || self.exiting.get() {
            return;
        }
        let owned = self
            .controller
            .borrow()
            .state
            .hidhide_healthy
            .load(Ordering::Acquire);
        let result =
            self.diagnostics
                .borrow_mut()
                .request(scan, owned, self.config.borrow().clone());
        if let Err(error) = result {
            self.controller.borrow().state.log_message(
                crate::i18n::MessageId::gui_diagnostics_failed,
                crate::tr!(gui_diagnostics_failed, error = error.to_string()),
            );
        }
    }
    fn apply_devices(&self, devices: Vec<(String, String)>) {
        let mut paths = vec![String::new()];
        let mut names = vec![crate::tr!(gui_auto_select_bluetooth_dualsense).to_string()];
        // A completed background scan must preserve a user's unsaved selection.
        let selected = self
            .device
            .selection()
            .and_then(|i| self.devices.borrow().get(i).cloned())
            .unwrap_or_else(|| self.config.borrow().device_path.clone());
        for (path, name) in devices {
            paths.push(path);
            names.push(name);
        }
        if !selected.is_empty() && !paths.iter().any(|p| p.eq_ignore_ascii_case(&selected)) {
            names.push(crate::tr!(gui_saved_controller_currently_disconnected).into());
            paths.push(selected.clone());
        }
        let index = paths
            .iter()
            .position(|p| p.eq_ignore_ascii_case(&selected))
            .unwrap_or(0);
        let changed = *self.devices.borrow() != paths || *self.device.collection() != names;
        if changed {
            self.device.set_collection(names);
            self.device.set_selection(Some(index));
        }
        *self.devices.borrow_mut() = paths;
    }
    fn refresh_dependencies(&self) {
        self.request_diagnostics(false);
    }
    fn poll_diagnostics(&self) {
        let result = self.diagnostics.borrow_mut().poll();
        let Some(result) = result else {
            return;
        };
        let Ok(mut snapshot) = result else {
            self.controller.borrow().state.log_message(
                crate::i18n::MessageId::gui_diagnostics_worker_failed,
                crate::tr!(gui_diagnostics_worker_failed),
            );
            return;
        };
        let current = self.config.borrow();
        let stale = snapshot.directories
            != (
                current.usbip_directory.clone(),
                current.hidhide_directory.clone(),
            );
        drop(current);
        if stale {
            self.request_diagnostics(true);
            return;
        }
        let state = self.controller.borrow().state.clone();
        snapshot
            .status
            .confirm_hidhide_owned(state.hidhide_healthy.load(Ordering::Acquire));
        let status = snapshot.status;
        self.show_dependency_locations(
            status.usbip_path.as_deref(),
            status.hidhide_path.as_deref(),
        );
        let summary = status.summary().replace('\n', "\r\n");
        if self.dependencies.text() != summary {
            self.dependencies.set_text(&summary);
        }
        self.hidhide_available.set(status.hidhide_available());
        let attention = !status.ready();
        if self.dependency_attention.replace(attention) != attention {
            unsafe {
                InvalidateRect(theme::hwnd(&self.nav[4].handle), std::ptr::null(), 1);
            }
        }
        if let Some(devices) = snapshot.devices {
            self.apply_devices(devices);
        }
        if !state.running.load(Ordering::Acquire) {
            if let Some((active, whitelist)) = snapshot.hiding {
                self.active.set_check_state(check(active));
                self.whitelist.set_collection(whitelist);
            }
        }
        if self.initial_diagnostics.replace(false) && attention {
            state.log_message(
                crate::i18n::MessageId::gui_first_install_the_missing_drivers_on_this,
                crate::tr!(gui_first_install_the_missing_drivers_on_this),
            );
            if self.page.get() == 0 {
                self.page.set(4);
                self.layout();
            }
        }
        let rescan = self.diagnostics.borrow_mut().take_pending_scan();
        if rescan {
            self.request_diagnostics(true);
        }
    }
    fn begin_installation(&self, component: &str) -> Result<(), String> {
        if self.installation.borrow().is_some() {
            return Err(crate::tr!(gui_another_driver_installation_is_in_progress_wait).into());
        }
        if self
            .controller
            .borrow()
            .state
            .running
            .load(Ordering::Acquire)
        {
            return Err(crate::tr!(gui_stop_bridging_before_installing_drivers).into());
        }
        let job = crate::dependencies::install(component)?;
        let message = crate::tr!(
            gui_preparing_complete_the_installation_in_the_official,
            component = crate::i18n_arg!(job.component)
        );
        self.install_status.set_text(&message);
        self.controller.borrow().state.log_message(
            crate::i18n::MessageId::gui_installation_log,
            crate::tr!(
                gui_installation_log,
                message = crate::i18n_arg!(message),
                path = crate::i18n_arg!(job.log_path.display())
            ),
        );
        *self.installation.borrow_mut() = Some(job);
        Ok(())
    }
    fn poll_installation(&self) {
        let outcome = {
            let mut slot = self.installation.borrow_mut();
            match slot.as_mut() {
                None => return,
                Some(job) => match job.poll() {
                    Ok(None) => return,
                    result => Some((slot.take().unwrap(), result)),
                },
            }
        };
        if let Some((job, result)) = outcome {
            let state = self.controller.borrow().state.clone();
            let tail = job.log_tail();
            for line in tail.lines().filter(|l| !l.trim().is_empty()).take(40) {
                state.log(line);
            }
            let success = matches!(&result,Ok(Some(status)) if status.success());
            if let Err(error) = &result {
                state.log(error);
            }
            let message = if success {
                crate::tr!(dependency_installer_finished, component = job.component)
            } else {
                crate::tr!(
                    gui_installation_failed_or_was_cancelled_see_the,
                    component = crate::i18n_arg!(job.component)
                )
            };
            self.install_status.set_text(&message);
            state.log(&message);
            self.refresh();
        }
    }
    fn restart_update_check(&self) {
        self.latest.set(None);
        *self.releases.borrow_mut() =
            (self.config.borrow().check_updates && !self.smoke).then(crate::updates::start);
    }

    fn poll_updates(&self) {
        let mut latest = self.latest.get();
        if let Some(rx) = self.releases.borrow().as_ref() {
            for version in rx.try_iter() {
                latest = latest.max(Some(version));
            }
        }
        if self.latest.replace(latest) != latest {
            self.layout();
        }
    }

    fn update(&self) {
        if self.smoke {
            if let Some(raw) = self.battery_preview.get() {
                self.controller.borrow().state.monitor.battery.observe(raw);
            }
        }
        self.poll_updates();
        self.refresh_battery(false);
        self.poll_diagnostics();
        if let Some(v) = self.monitor_view.borrow_mut().as_mut() {
            v.refresh();
        }
        self.poll_installation();
        let mut c = self.controller.borrow_mut();
        c.poll();
        let mut control = self.control.borrow_mut();
        if control.as_mut().is_some_and(|server| server.poll(&mut c)) {
            self.exiting.set(true);
        }
        let control_pending = control.as_ref().is_some_and(|server| server.has_request());
        drop(control);
        let s = c.state.clone();
        let idle = c.is_idle();
        drop(c);
        let running = s.running.load(Ordering::Acquire);
        let stopping = s.stop.load(Ordering::Acquire) && running;
        if self.exiting.get() || control_pending {
            unsafe {
                SetTimer(theme::hwnd(&self.window.handle), 0x4f44, 500, None);
            }
        }
        let installing = self.installation.borrow().is_some();
        let preview = self.battery_preview.get().is_some();
        let issue = s.connection_issue.lock().ok().and_then(|v| v.clone());
        let issue_visible = issue.is_some() && !s.stop.load(Ordering::Acquire);
        if self.connection_issue_visible.replace(issue_visible) != issue_visible {
            self.layout();
        }
        self.start_menu
            .set_enabled(!preview && !running && !installing && !control_pending);
        self.stop_menu.set_enabled(running && !stopping);
        let (native_test, classic_test) = s.feedback_test_options();
        self.native_haptics_test.set_enabled(native_test);
        self.classic_rumble_test.set_enabled(classic_test);
        if self.exiting.get() && idle && !control_pending {
            nwg::stop_thread_dispatch();
        }
        let phase = if preview {
            crate::tr!(battery_preview_hint).to_string()
        } else if stopping {
            crate::tr!(gui_stopping_and_restoring_devices).to_string()
        } else if s.connected.load(Ordering::Acquire) && issue_visible {
            crate::tr!(gui_connection_confirming).to_string()
        } else if s.connected.load(Ordering::Acquire) {
            crate::tr!(gui_connected_forwarding).to_string()
        } else if issue_visible && !running {
            crate::tr!(gui_connection_stopped).to_string()
        } else if issue_visible {
            if issue.as_ref().is_some_and(|i| i.connected_for.is_some()) {
                crate::tr!(gui_connection_interrupted).to_string()
            } else {
                crate::tr!(gui_connection_retrying).to_string()
            }
        } else if running {
            crate::tr!(gui_bridge_started_waiting_for_controller).to_string()
        } else {
            s.last_error
                .lock()
                .ok()
                .and_then(|e| e.clone())
                .map(|e| {
                    crate::tr!(
                        gui_bridge_stopped,
                        error = crate::i18n_arg!(e.chars().take(64).collect::<String>())
                    )
                })
                .unwrap_or_else(|| crate::tr!(gui_bridge_not_started).to_string())
        };
        if self.status.text() != phase {
            self.status.set_text(&phase);
        }
        let hwnd = theme::hwnd(&self.window.handle);
        if unsafe { IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 } {
            return;
        }
        if self.dependency_check.get().elapsed() >= std::time::Duration::from_secs(5) {
            self.refresh_dependencies();
        }
        for (label, value) in [
            (&self.count_input, s.frames_out.load(Ordering::Relaxed)),
            (
                &self.count_output,
                s.output_callbacks.load(Ordering::Relaxed),
            ),
            (&self.count_audio, s.audio_blocks.load(Ordering::Relaxed)),
        ] {
            let value = theme::compact_count(value);
            if label.text() != value {
                label.set_text(&value);
            }
        }
        self.start
            .set_enabled(!preview && !running && !installing && !control_pending);
        self.start_menu
            .set_enabled(!preview && !running && !installing && !control_pending);
        self.stop.set_enabled(running && !stopping);
        self.stop_menu.set_enabled(running && !stopping);
        self.restore.set_enabled(!running);
        self.active
            .set_enabled(!running && self.hidhide_available.get());
        for button in [&self.add, &self.remove, &self.add_self] {
            button.set_enabled(!running);
        }
        self.usbip.set_enabled(!running && !installing);
        self.hidhide_link.set_enabled(!running && !installing);
        for button in [
            &self.usbip_choose,
            &self.hidhide_choose,
            &self.usbip_auto,
            &self.hidhide_auto,
        ] {
            button.set_enabled(!running && !installing);
        }
        // Changing HidHide settings externally during bridging can break hiding.
        self.hidhide_open
            .set_enabled(!running && !installing && self.hidhide_tool_available.get());
        if !installing {
            let hint = crate::tr!(gui_bridging_is_running_stop_it_before_installing);
            if running && self.install_status.text() != hint {
                self.install_status.set_text(hint);
            } else if !running && self.install_status.text() == hint {
                self.install_status.set_text(crate::tr!(
                    gui_installation_requires_administrator_approval_dependencies_will_be
                ));
            }
        }
        if matches!(self.page.get(), 0 | 4) && self.window.visible() {
            let revision = s.log_revision.load(Ordering::Acquire);
            let visible_issue = issue.filter(|_| issue_visible);
            if self.displayed_log_revision.replace(Some(revision)) != Some(revision)
                || *self.displayed_issue.borrow() != visible_issue
            {
                let logs = if let Some(issue) = &visible_issue {
                    format!(
                        "{}\r\n\r\n{}",
                        issue.detail().replace('\n', "\r\n"),
                        s.logs()
                    )
                } else {
                    s.logs()
                };
                if *self.last_logs.borrow() != logs {
                    self.logs.set_text(&logs);
                    if issue_visible {
                        self.logs.scroll(-self.logs.linecount());
                    } else {
                        self.logs.scroll_lastline();
                    }
                    *self.last_logs.borrow_mut() = logs;
                }
                *self.displayed_issue.borrow_mut() = visible_issue;
                if self.last_logs.borrow().is_empty() && self.logs.text().is_empty() {
                    self.logs.set_text(crate::tr!(
                        gui_ready_start_bridging_to_see_connection_feedback
                    ));
                }
            }
        }
        if self.exiting.get() && idle && !control_pending {
            nwg::stop_thread_dispatch();
        }
    }
    fn show_window(&self) {
        let previous_focus = unsafe { GetFocus() };
        self.window.set_visible(true);
        // Showing a hidden iconic window alone leaves it minimized on the taskbar.
        if unsafe { IsIconic(theme::hwnd(&self.window.handle)) } != 0 {
            self.window.restore();
        }
        self.refresh_battery(true);
        self.update();
        unsafe {
            SetTimer(theme::hwnd(&self.window.handle), 0x4f44, 500, None);
        }
        // A top-level HWND is not a useful input target. Choose a navigation
        // button on first display instead of leaving initial focus to Windows.
        // Preserve a deliberately focused field when restoring an existing UI.
        unsafe {
            if !previous_focus.is_null()
                && IsChild(theme::hwnd(&self.window.handle), previous_focus) != 0
                && IsWindowVisible(previous_focus) != 0
                && IsWindowEnabled(previous_focus) != 0
            {
                SetFocus(previous_focus);
            } else if let Some(button) = self.nav.get(self.page.get() as usize) {
                button.set_focus();
            }
        }
    }
    fn minimize_to_tray(&self) {
        if let Some(dialog) = self.audio_test_view.borrow().as_ref() {
            dialog.hide();
        }
        self.window.set_visible(false);
        unsafe {
            SetTimer(
                theme::hwnd(&self.window.handle),
                0x4f44,
                if self.fast_tick() { 500 } else { 5000 },
                None,
            );
        }
    }
    fn request_exit(&self) {
        self.exiting.set(true);
        self.controller.borrow().stop();
        self.update();
    }
    fn apply_close_choice(&self, choice: crate::gui_close::Choice) {
        match choice {
            crate::gui_close::Choice::Tray => self.minimize_to_tray(),
            crate::gui_close::Choice::Exit => self.request_exit(),
            crate::gui_close::Choice::Cancel => {}
        }
    }
    fn confirm_close(&self) {
        if self.exiting.get() || self.close_prompt_open.replace(true) {
            return;
        }
        let saved = self.config.borrow().close_action;
        if saved != CloseAction::Ask {
            self.close_prompt_open.set(false);
            self.apply_close_choice(match saved {
                CloseAction::Tray => crate::gui_close::Choice::Tray,
                CloseAction::Exit => crate::gui_close::Choice::Exit,
                CloseAction::Ask => unreachable!(),
            });
            return;
        }
        // The modal dialog pumps timer messages; hold no controller/view borrow.
        let result = crate::gui_close::ask(theme::hwnd(&self.window.handle));
        self.close_prompt_open.set(false);
        match result {
            Ok(decision) => {
                if decision.remember {
                    let action = match decision.choice {
                        crate::gui_close::Choice::Tray => CloseAction::Tray,
                        crate::gui_close::Choice::Exit => CloseAction::Exit,
                        crate::gui_close::Choice::Cancel => CloseAction::Ask,
                    };
                    if let Err(error) = self.set_close_action(action) {
                        self.error(error);
                        return;
                    }
                }
                self.apply_close_choice(decision.choice);
            }
            Err(error) => self.error(error),
        }
    }
    fn set_close_action(&self, action: CloseAction) -> Result<(), String> {
        let result = Config::load(&self.path).and_then(|mut c| {
            c.close_action = action;
            c.save(&self.path)
        });
        if result.is_ok() {
            self.config.borrow_mut().close_action = action;
        }
        self.close_action
            .set_selection(Some(match self.config.borrow().close_action {
                CloseAction::Ask => 0,
                CloseAction::Tray => 1,
                CloseAction::Exit => 2,
            }));
        result
    }
    fn event(&self, event: nwg::Event, data: nwg::EventData, handle: nwg::ControlHandle) {
        use nwg::Event as E;
        if event == E::OnButtonClick && handle == self.check_updates {
            let enabled = checked(&self.check_updates);
            if let Err(e) = Config::load(&self.path).and_then(|mut c| {
                c.check_updates = enabled;
                c.save(&self.path)
            }) {
                self.check_updates
                    .set_check_state(check(self.config.borrow().check_updates));
                self.error(e);
            } else {
                self.config.borrow_mut().check_updates = enabled;
                self.restart_update_check();
                self.layout();
            }
            return;
        }
        if event == E::OnButtonClick && handle == self.update_available {
            if let Some(version) = self.latest.get() {
                if let Err(e) = crate::updates::show(theme::hwnd(&self.window.handle), version) {
                    self.error(e);
                }
            }
            return;
        }
        if event == E::OnComboxBoxSelection && handle == self.theme_choice {
            if let Err(e) = self.select_theme() {
                self.error(e);
            }
            return;
        }
        if event == E::OnComboxBoxSelection && handle == self.language {
            if let Err(e) = self.select_language() {
                self.error(e);
            }
            return;
        }
        if event == E::OnComboxBoxSelection && handle == self.close_action {
            let action = match self.close_action.selection() {
                Some(1) => CloseAction::Tray,
                Some(2) => CloseAction::Exit,
                _ => CloseAction::Ask,
            };
            if let Err(error) = self.set_close_action(action) {
                self.error(error);
            }
            return;
        }
        #[cfg(feature = "paired-feedback-experiment")]
        if matches!(event, E::OnHorizontalScroll | E::TrackBarUpdated)
            && handle == self.paired_device_buffer
        {
            if self.syncing_paired_buffer.get() {
                return;
            }
            let depth = self.paired_device_buffer.pos().clamp(16, 128) as u8;
            let dragging = unsafe { event == E::OnHorizontalScroll && GetKeyState(VK_LBUTTON) < 0 };
            self.apply_paired_device_buffer(depth, !dragging, false, true);
            return;
        }
        #[cfg(feature = "paired-feedback-experiment")]
        if event == E::OnTextInput
            && handle == self.paired_device_buffer_input
            && !self.syncing_paired_buffer.get()
        {
            if let Ok(depth @ 16..=128) =
                self.paired_device_buffer_input.text().trim().parse::<u8>()
            {
                self.apply_paired_device_buffer(depth, true, true, false);
            }
            return;
        }
        if event == E::OnComboxBoxSelection && handle == self.mic_buffer {
            let ms = selected_mic_buffer(&self.mic_buffer, &self.mic_buffers);
            let result = Config::load(&self.path).and_then(|mut c| {
                c.microphone_buffer_ms = ms;
                c.save(&self.path)
            });
            if let Err(e) = result {
                self.mic_buffer.set_selection(
                    self.mic_buffers
                        .iter()
                        .position(|ms| *ms == self.config.borrow().microphone_buffer_ms),
                );
                self.error(e);
            } else {
                self.config.borrow_mut().microphone_buffer_ms = ms;
                self.controller
                    .borrow()
                    .state
                    .monitor
                    .microphone_buffer_ms
                    .store(ms as u32, Ordering::Relaxed);
            }
            return;
        }
        if event == E::OnHorizontalScroll && handle == self.mic_gain {
            let db = self.mic_gain.pos().min(50) as u8;
            self.controller
                .borrow()
                .state
                .monitor
                .microphone_gain_db
                .store(db as u32, Ordering::Relaxed);
            unsafe {
                InvalidateRect(theme::hwnd(&self.window.handle), std::ptr::null(), 0);
                if GetKeyState(VK_LBUTTON) < 0 {
                    return;
                }
            }
        }
        if matches!(event, E::TrackBarUpdated | E::OnHorizontalScroll) && handle == self.mic_gain {
            let db = self.mic_gain.pos().min(50) as u8;
            if self.config.borrow().microphone_gain_db == db {
                return;
            }
            let result = Config::load(&self.path).and_then(|mut c| {
                c.microphone_gain_db = db;
                c.save(&self.path)
            });
            if let Err(e) = result {
                self.mic_gain
                    .set_pos(self.config.borrow().microphone_gain_db as usize);
                self.controller
                    .borrow()
                    .state
                    .monitor
                    .microphone_gain_db
                    .store(self.mic_gain.pos() as u32, Ordering::Relaxed);
                self.error(e);
            } else {
                self.config.borrow_mut().microphone_gain_db = db;
                self.controller
                    .borrow()
                    .state
                    .monitor
                    .microphone_gain_db
                    .store(db as u32, Ordering::Relaxed);
            }
            return;
        }
        if event == E::OnComboxBoxSelection && handle == self.route {
            self.speaker_override
                .set_enabled(self.route.selection() == Some(1));
        }
        if matches!(self.page.get(), 2 | 5)
            && (event == E::OnTextInput
                && [
                    &self.port.handle,
                    &self.buffer.handle,
                    &self.speaker.handle,
                    &self.headphone.handle,
                    &self.fallback.handle,
                    &self.battery_threshold.handle,
                ]
                .contains(&&handle)
                || event == E::OnComboxBoxSelection
                    && [
                        &self.device.handle,
                        &self.route.handle,
                        &self.haptic_gain.handle,
                    ]
                    .contains(&&handle)
                || event == E::OnButtonClick
                    && [
                        &self.reconnect.handle,
                        &self.hide.handle,
                        &self.multimedia_priority.handle,
                        &self.audio.handle,
                        &self.microphone.handle,
                        &self.haptics.handle,
                        &self.speaker_override.handle,
                        &self.headphone_override.handle,
                        &self.auto_start.handle,
                        &self.start_on_login.handle,
                        &self.enable_bluetooth.handle,
                        &self.disable_bluetooth.handle,
                    ]
                    .contains(&&handle))
        {
            self.refresh_save_button();
        }
        if event == E::OnTooltipText {
            let state = self.controller.borrow().state.clone();
            let value = if handle == self.count_input {
                Some((
                    crate::tr!(gui_input_reports),
                    state.frames_out.load(Ordering::Relaxed),
                ))
            } else if handle == self.count_output {
                Some((
                    crate::tr!(gui_output_feedback),
                    state.output_callbacks.load(Ordering::Relaxed),
                ))
            } else if handle == self.count_audio {
                Some((
                    crate::tr!(gui_audio_blocks),
                    state.audio_blocks.load(Ordering::Relaxed),
                ))
            } else {
                None
            };
            if let Some((name, count)) = value {
                data.on_tooltip_text().set_text(&format!("{name}：{count}"));
            } else if handle == self.nav[4] {
                data.on_tooltip_text()
                    .set_text(if self.dependency_attention.get() {
                        crate::tr!(gui_some_dependencies_are_missing_or_inaccessible_open)
                    } else {
                        crate::tr!(gui_dependencies_are_ready)
                    });
            }
            return;
        }
        if event == E::OnNotice && handle == self.notice {
            if self
                .smoke_deadline
                .get()
                .is_some_and(|t| std::time::Instant::now() >= t)
            {
                self.confirm_close();
            }
            self.update();
            return;
        }
        if event == E::OnResize && handle == self.window {
            self.layout();
            return;
        }
        if event == E::OnMinMaxInfo {
            if let nwg::EventData::OnMinMaxInfo(v) = data {
                v.set_min_size(
                    theme::px(860, self.dpi.get()),
                    theme::px(700, self.dpi.get()),
                );
            }
            return;
        }
        if event == E::OnWindowClose && handle == self.window {
            if let nwg::EventData::OnWindowClose(v) = data {
                v.close(false);
            }
            self.confirm_close();
            return;
        }
        if event == E::OnContextMenu && handle == self.tray {
            self.update();
            let (x, y) = nwg::GlobalCursor::position();
            self.menu.popup(x, y);
            return;
        }
        if event == E::OnMousePress(nwg::MousePressEvent::MousePressLeftUp) && handle == self.tray {
            self.show_window();
            return;
        }
        if event == E::OnMenuItemSelected {
            if handle == self.start_menu {
                self.start_bridge();
            } else if handle == self.stop_menu {
                self.controller.borrow().stop();
            } else if handle == self.show_menu {
                self.show_window();
            } else if handle == self.command_show_menu
                || handle == self.command_lock_menu
                || handle == self.command_reset_menu
            {
                let action = if handle == self.command_show_menu {
                    101
                } else if handle == self.command_lock_menu {
                    102
                } else {
                    103
                };
                if let Some(v) = self.monitor_view.borrow().as_ref() {
                    v.command_action(action);
                }
            } else if handle == self.exit_menu {
                self.request_exit();
            }
            return;
        }
        if event != E::OnButtonClick {
            return;
        }
        if handle == self.headphone_override {
            self.headphone
                .set_enabled(checked(&self.headphone_override));
            return;
        }
        if let Some(i) = self.nav.iter().position(|b| handle == *b) {
            if i == usize::from(self.page.get()) {
                return;
            }
            if i != 2 {
                if let Some(d) = self.audio_test_view.borrow().as_ref() {
                    d.hide();
                }
            }
            self.page.set(i as u8);
            self.layout();
            self.update();
            return;
        }
        let result: Result<(), String> = if handle == self.start {
            self.start_bridge();
            return;
        } else if handle == self.stop {
            self.controller.borrow().stop();
            Ok(())
        } else if handle == self.connection_details {
            let issue = self
                .controller
                .borrow()
                .state
                .connection_issue
                .lock()
                .ok()
                .and_then(|i| i.clone());
            if let Some(issue) = issue {
                crate::theme_dialog::message(
                    theme::hwnd(&self.window.handle),
                    crate::tr!(gui_connection_issue_title),
                    &issue.detail(),
                );
            }
            Ok(())
        } else if handle == self.desktop_shortcut || handle == self.menu_shortcut {
            let location = if handle == self.desktop_shortcut {
                crate::shortcuts::Location::Desktop
            } else {
                crate::shortcuts::Location::StartMenu
            };
            crate::shortcuts::create(location).map(|path| {
                crate::theme_dialog::message(
                    theme::hwnd(&self.window.handle),
                    "OpenDS",
                    &crate::tr!(shortcut_created, path = path.display().to_string()),
                );
            })
        } else if handle == self.quit {
            self.request_exit();
            return;
        } else if handle == self.minimize_to_tray {
            self.minimize_to_tray();
            return;
        } else if handle == self.import_language {
            self.import_language()
        } else if handle == self.language_folder {
            let folder = crate::i18n::directory();
            std::fs::create_dir_all(&folder)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    std::process::Command::new("explorer.exe")
                        .arg(folder)
                        .spawn()
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                })
        } else if handle == self.save {
            self.save_settings().map(|_| {
                self.controller.borrow().state.log_message(
                    crate::i18n::MessageId::gui_settings_saved_applied_the_next_time_bridging,
                    crate::tr!(gui_settings_saved_applied_the_next_time_bridging),
                )
            })
        } else if handle == self.refresh {
            self.refresh();
            Ok(())
        } else if handle == self.audio_test {
            (|| -> Result<(), String> {
                let mut dialog = self.audio_test_view.borrow_mut();
                if dialog.is_none() {
                    *dialog = Some(crate::audio_test_view::Dialog::new(
                        theme::hwnd(&self.window.handle),
                        self.controller.borrow().state.monitor.clone(),
                    )?);
                }
                if let Some(dialog) = dialog.as_ref() {
                    dialog.show();
                }
                Ok(())
            })()
        } else if handle == self.native_haptics_test || handle == self.classic_rumble_test {
            let test = if handle == self.native_haptics_test {
                crate::audio_thread::FeedbackTest::NativeHaptics
            } else {
                crate::audio_thread::FeedbackTest::ClassicRumble
            };
            self.controller.borrow().state.request_feedback_test(test);
            Ok(())
        } else if handle == self.restore {
            crate::hidhide::recover_if_needed().map(|_| self.refresh())
        } else if handle == self.add {
            crate::hidhide::add_application(&self.app_path.text()).map(|_| {
                self.app_path.set_text("");
                self.refresh();
            })
        } else if handle == self.remove {
            match self.whitelist.selection_string() {
                Some(p) => crate::hidhide::remove_application(&p).map(|_| self.refresh()),
                None => Err(crate::tr!(gui_select_a_whitelist_entry_first).into()),
            }
        } else if handle == self.add_self {
            std::env::current_exe()
                .map_err(|e| e.to_string())
                .and_then(|p| crate::hidhide::add_application(&p.display().to_string()))
                .map(|_| self.refresh())
        } else if handle == self.active {
            let desired = checked(&self.active);
            match crate::hidhide::HidHide::open() {
                Some(h) if h.set_active(desired) && h.get_active() == Some(desired) => Ok(()),
                _ => Err(crate::tr!(gui_could_not_change_hidhide_state).into()),
            }
        } else if handle == self.doctor {
            self.refresh_dependencies();
            Ok(())
        } else if handle == self.usbip {
            self.begin_installation("usbip")
        } else if handle == self.hidhide_link {
            self.begin_installation("hidhide")
        } else if handle == self.usbip_choose {
            self.choose_dependency_directory(crate::dependency_paths::Component::Usbip)
        } else if handle == self.hidhide_choose {
            self.choose_dependency_directory(crate::dependency_paths::Component::HidHide)
        } else if handle == self.usbip_auto {
            self.set_dependency_directory(crate::dependency_paths::Component::Usbip, String::new())
        } else if handle == self.hidhide_auto {
            self.set_dependency_directory(
                crate::dependency_paths::Component::HidHide,
                String::new(),
            )
        } else if handle == self.hidhide_open {
            self.open_hidhide()
        } else {
            Ok(())
        };
        if let Err(e) = result {
            self.error(e);
        }
        self.update();
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.battery_tip.get_mut().take();
        self.audio_test_view.get_mut().take();
        self.monitor_view.get_mut().take();
    }
}
pub fn run(
    cfg: Config,
    path: PathBuf,
    error: Option<String>,
    background: bool,
) -> Result<(), String> {
    run_inner(cfg, path, error, false, background)
}
pub fn smoke_test() -> Result<(), String> {
    if std::env::args().any(|a| a == "--smoke-background-response") {
        return theme_validation::background_response();
    }
    // Exercise the ownerless startup-error path before NWG creates any window.
    crate::theme_dialog::smoke_unowned()?;
    let path = std::env::temp_dir().join(format!("opends-ui-smoke-{}.ini", std::process::id()));
    let result = run_inner(Config::default(), path.clone(), None, true, false);
    let _ = std::fs::remove_file(path);
    result
}
fn run_inner(
    cfg: Config,
    path: PathBuf,
    error: Option<String>,
    smoke: bool,
    background: bool,
) -> Result<(), String> {
    let mut cfg = cfg;
    if smoke {
        cfg.theme = ThemeMode::parse(
            &std::env::var("OPENDS_UI_SMOKE_THEME").unwrap_or_else(|_| "system".into()),
        );
    }
    let command_benchmark = smoke && std::env::args().any(|a| a == "--smoke-command-benchmark");
    if command_benchmark {
        cfg.commands.enabled =
            std::env::var("OPENDS_COMMAND_BENCH_MODE").as_deref() != Ok("disabled");
    }
    let app = App::build(cfg, path, error, background, smoke)?;
    #[cfg(debug_assertions)]
    let demo = if smoke && std::env::var_os("OPENDS_UI_SMOKE_DEMO").is_some() {
        app.window
            .set_text(crate::tr!(gui_opends_ui_test_simulated_signals));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        Some((
            stop.clone(),
            crate::monitor::demo(app.controller.borrow().state.monitor.clone(), stop),
        ))
    } else {
        None
    };
    if smoke {
        // Exercise tray-first startup before showing the overview: background
        // refresh must publish waiting/error states even while hidden.
        app.window.set_visible(false);
        let state = app.controller.borrow().state.clone();
        state.running.store(true, Ordering::Release);
        app.update();
        if app.status.text() != crate::tr!(gui_bridge_started_waiting_for_controller) {
            return Err(crate::tr!(gui_tray_startup_did_not_display_the_waiting).into());
        }
        state.running.store(false, Ordering::Release);
        *state
            .last_error
            .lock()
            .map_err(|_| crate::tr!(gui_state_unavailable))? =
            Some(crate::tr!(gui_ui_smoke_error).into());
        app.update();
        if !app.status.text().contains(crate::tr!(gui_ui_smoke_error)) {
            return Err(crate::tr!(gui_overview_did_not_display_the_bridge_error).into());
        }
        *state
            .last_error
            .lock()
            .map_err(|_| crate::tr!(gui_state_unavailable))? = None;
        app.show_window();
        if unsafe { GetFocus() } != theme::hwnd(&app.nav[app.page.get() as usize].handle) {
            return Err("Startup focus was not placed on navigation".into());
        }
        state.running.store(true, Ordering::Release);
        *state.connection_issue.lock().map_err(|e| e.to_string())? =
            Some(crate::bridge::ConnectionIssue {
                error: "device disconnected (os error 1167)".into(),
                connected_for: Some(std::time::Duration::from_millis(300)),
                resource_busy: false,
                hidhide_active: false,
            });
        app.update();
        if app.status.text() != crate::tr!(gui_connection_interrupted)
            || !app.last_logs.borrow().contains("1167")
            || !app.connection_issue_visible.get()
        {
            return Err("Recoverable disconnect was not shown in the overview".into());
        }
        state.connected.store(true, Ordering::Release);
        app.update();
        if app.status.text() != crate::tr!(gui_connection_confirming) {
            return Err("Brief reconnect hid the connection warning".into());
        }
        *state.connection_issue.lock().map_err(|e| e.to_string())? = None;
        state.connected.store(false, Ordering::Release);
        state.running.store(false, Ordering::Release);
        app.update();
        if app.status.text() != crate::tr!(gui_bridge_not_started) {
            return Err(crate::tr!(gui_opening_from_tray_did_not_refresh_the).into());
        }
        let hwnd = theme::hwnd(&app.window.handle);
        if unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & WS_MINIMIZEBOX as isize == 0 {
            return Err(crate::tr!(gui_main_window_is_missing_its_minimize_button).into());
        }
        app.window.minimize();
        if unsafe { IsIconic(hwnd) == 0 || IsWindowVisible(hwnd) == 0 } {
            return Err(crate::tr!(gui_minimizing_did_not_preserve_the_taskbar_window).into());
        }
        app.apply_close_choice(crate::gui_close::Choice::Tray);
        if unsafe { IsWindowVisible(hwnd) } != 0 || app.exiting.get() {
            return Err(crate::tr!(gui_minimizing_to_tray_did_not_hide_the).into());
        }
        app.show_window();
        if unsafe { IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 } {
            return Err(crate::tr!(gui_restoring_from_tray_did_not_restore_the).into());
        }
        if std::env::var_os("OPENDS_UI_SMOKE_SKIP_DIALOGS").is_none() {
            crate::gui_close::smoke_test(hwnd)?;
            crate::gui_language::smoke(hwnd)?;
        }
        app.apply_close_choice(crate::gui_close::Choice::Cancel);
        if app.exiting.get() || unsafe { IsWindowVisible(hwnd) } == 0 {
            return Err(crate::tr!(gui_cancelling_close_changed_the_window_or_exit).into());
        }
        app.set_close_action(CloseAction::Tray)?;
        if Config::load(&app.path)?.close_action != CloseAction::Tray
            || app.close_action.selection() != Some(1)
        {
            return Err(crate::tr!(gui_close_preference_was_not_persisted_or_synchronized).into());
        }
        app.confirm_close();
        if unsafe { IsWindowVisible(hwnd) } != 0 || app.exiting.get() {
            return Err(crate::tr!(gui_remembered_tray_action_did_not_take_effect).into());
        }
        app.show_window();
        app.set_close_action(CloseAction::Ask)?;
        if Config::load(&app.path)?.close_action != CloseAction::Ask
            || app.close_action.selection() != Some(0)
        {
            return Err(crate::tr!(gui_could_not_restore_the_close_confirmation).into());
        }
        app.window.set_visible(true);
        for page in 0..6 {
            app.page.set(page);
            app.layout();
            if std::env::args().any(|arg| arg == "--smoke-commands") {
                if let Some(view) = app.monitor_view.borrow().as_ref() {
                    view.validate_scroll_motion()?;
                }
                unsafe {
                    for button in &app.nav {
                        crate::theme_controls::validate_button_motion(theme::hwnd(&button.handle))?;
                    }
                    for control in [
                        &app.logs.handle,
                        &app.dependencies.handle,
                        &app.install_status.handle,
                        &app.auto_start.handle,
                        &app.reconnect.handle,
                        &app.hide.handle,
                        &app.audio.handle,
                        &app.haptics.handle,
                        &app.microphone.handle,
                    ] {
                        let hwnd = theme::hwnd(control);
                        if IsWindowVisible(hwnd) != 0 {
                            crate::theme_controls::validate_hover_stability(hwnd)?;
                        }
                    }
                }
            }
        }
        app.page.set(
            std::env::var("OPENDS_UI_SMOKE_PAGE")
                .ok()
                .and_then(|s| s.parse::<u8>().ok())
                .filter(|&p| p < 6)
                .unwrap_or(1),
        );
        app.layout();
        if let Some(v) = app.monitor_view.borrow_mut().as_mut() {
            v.smoke();
        }
        if std::env::args().any(|a| a == "--smoke-commands") {
            let m = app.controller.borrow().state.monitor.clone();
            m.start(100)?;
            m.connection(true);
            m.input(crate::monitor::neutral());
            let original = m
                .commands
                .history
                .lock()
                .map_err(|e| e.to_string())?
                .settings
                .clone();
            let mut changed = original.clone();
            changed.source = 1;
            changed.rows = 6;
            m.commands.configure(changed.clone(), m.now());
            if app.read_config()?.commands != changed {
                return Err("General preferences discarded command settings".into());
            }
            m.commands.configure(original, m.now());
            if let Some(v) = app.monitor_view.borrow().as_ref() {
                v.command_action(101);
                if !std::env::args().any(|a| a == "--smoke-commands-locked") {
                    v.command_action(104);
                }
                v.validate_commands()?;
                if std::env::args().any(|a| a == "--smoke-commands-locked") {
                    v.command_action(102);
                }
            }
        }
        let hwnd = theme::hwnd(&app.window.handle);
        for kind in [ICON_SMALL, ICON_BIG] {
            if unsafe { SendMessageW(hwnd, WM_GETICON, kind as usize, 0) } == 0 {
                return Err(crate::tr!(gui_window_or_taskbar_icon_was_not_loaded).into());
            }
        }
        // The deadline follows the saved exit path through confirm_close.
        app.set_close_action(CloseAction::Exit)?;
        if std::env::args().any(|a| a == "--smoke-restart") {
            crate::restart::request(crate::restart::startup_override().unwrap_or(false));
        }
        app.smoke_deadline.set(Some(
            std::time::Instant::now()
                + std::time::Duration::from_secs(
                    std::env::var("OPENDS_UI_SMOKE_SECONDS")
                        .ok()
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(2)
                        .clamp(2, 600),
                ),
        ));
    }
    let command_fixture = if command_benchmark {
        let mode = std::env::var("OPENDS_COMMAND_BENCH_MODE").unwrap_or_else(|_| "main".into());
        app.page.set(0);
        app.layout();
        if let Some(v) = app.monitor_view.borrow().as_ref() {
            v.command_action(111);
        }
        let m = app.controller.borrow().state.monitor.clone();
        m.start(100)?;
        m.connection(true);
        if matches!(mode.as_str(), "overlay" | "both") {
            if let Some(v) = app.monitor_view.borrow().as_ref() {
                v.command_action(101);
            }
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let end = stop.clone();
        let workload =
            std::env::var("OPENDS_COMMAND_BENCH_WORKLOAD").unwrap_or_else(|_| "idle".into());
        let thread = std::thread::spawn(move || {
            let mut i = 0u64;
            let mut connected = true;
            let clock = std::time::Instant::now();
            while !end.load(Ordering::Acquire) {
                let mut p = crate::monitor::neutral();
                let phase = if workload == "mixed" {
                    ["idle", "held", "rapid", "offline"]
                        [(clock.elapsed().as_secs().saturating_sub(3) / 15).min(3) as usize]
                } else {
                    workload.as_str()
                };
                let want_connected = phase != "offline";
                if want_connected != connected {
                    m.connection(want_connected);
                    connected = want_connected;
                }
                match phase {
                    "held" => {
                        p.ly = 0;
                        p.buttons0 |= 16;
                        p.l2 = 200;
                    }
                    "rapid" => {
                        p.lx = if i % 2 == 0 { 0 } else { 255 };
                        p.ly = if i % 3 == 0 { 0 } else { 128 };
                        p.buttons0 |= if i % 2 == 0 { 16 } else { 32 };
                        p.l2 = (i % 256) as u8;
                    }
                    "offline" => {
                        if connected {
                            m.connection(false);
                            connected = false;
                        }
                    }
                    _ => {}
                }
                if connected {
                    m.input(p);
                }
                i += 1;
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
        });
        println!("command_benchmark_ready mode={mode}");
        Some((stop, thread))
    } else {
        None
    };
    let weak = Rc::downgrade(&app);
    let handler = nwg::full_bind_event_handler(&app.window.handle, move |e, d, h| {
        if let Some(a) = weak.upgrade() {
            a.event(e, d, h);
        }
    });
    let weak = Rc::downgrade(&app);
    let raw = nwg::bind_raw_event_handler(&app.window.handle, 0x10001, move |hwnd, m, w, l| {
        weak.upgrade().and_then(|a| a.raw(hwnd, m, w, l))
    })
    .map_err(|e| e.to_string())?;
    if unsafe { SetTimer(theme::hwnd(&app.window.handle), 0x4f44, 500, None) } == 0 {
        nwg::unbind_raw_event_handler(&raw).map_err(|e| e.to_string())?;
        nwg::unbind_event_handler(&handler);
        return Err(crate::tr!(gui_could_not_create_the_ui_status_timer).into());
    }
    app.update();
    app.layout();
    if !background && !smoke {
        app.show_window();
    }
    if smoke && std::env::args().any(|a| a == "--smoke-responsiveness") {
        app.test_responsiveness()?;
    }
    if smoke && std::env::args().any(|a| a == "--smoke-battery") {
        app.test_battery()?;
        if std::env::args().any(|a| a == "--battery-preview") {
            app.battery_preview.set(Some(7));
            app.window.set_text(crate::tr!(battery_preview_title));
            app.tray.set_visibility(false);
            for button in app.nav.iter().skip(2) {
                button.set_enabled(false);
            }
            app.smoke_deadline.set(Some(
                std::time::Instant::now() + std::time::Duration::from_secs(600),
            ));
        }
    }
    if smoke && std::env::args().any(|a| a == "--smoke-dependencies") {
        app.test_dependency_directories()?;
    }
    if smoke && std::env::var("OPENDS_UI_SMOKE_THEME_STRESS").as_deref() == Ok("1") {
        // Modal acceptance dialogs pump the main window's timer too. The normal
        // two-second smoke exit must not close them during the stress loop.
        app.smoke_deadline.set(None);
        app.test_themes()?;
        app.smoke_deadline.set(Some(
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        ));
    }
    if smoke && std::env::args().any(|a| a == "--smoke-shutdown") {
        let hwnd = theme::hwnd(&app.window.handle);
        app.set_close_action(CloseAction::Tray)?;
        unsafe {
            if SendMessageW(hwnd, WM_QUERYENDSESSION, 0, 0) != 1 {
                return Err("Shutdown query was refused".into());
            }
            SendMessageW(hwnd, WM_ENDSESSION, 0, 0);
        }
        if crate::shutdown::ending()
            || app.exiting.get()
            || app.controller.borrow().state.stop.load(Ordering::Acquire)
        {
            return Err("Cancelled shutdown stopped the application".into());
        }
        crate::restart::request(false);
        let monitor = app.controller.borrow().state.monitor.clone();
        let csv = app.path.with_extension("shutdown.csv");
        monitor.start(100)?;
        monitor.start_recording(csv.clone())?;
        std::thread::sleep(std::time::Duration::from_millis(100));
        if std::env::args().any(|a| a == "--smoke-shutdown-stalled") {
            app.controller.borrow_mut().test_stalled_shutdown_worker();
        }
        let shutdown_started = std::time::Instant::now();
        let result = crate::theme_dialog::show(
            hwnd,
            crate::theme_dialog::Request {
                title: "OpenDS · shutdown test",
                message: "Shutdown test / 关机消息测试",
                buttons: &[(IDOK, "OK")],
                default: IDOK,
                cancel: IDCANCEL,
                verification: None,
                test: Some(crate::theme_dialog::TestAction::EndSession),
            },
        )?;
        eprintln!(
            "shutdown_cleanup_ms={}",
            shutdown_started.elapsed().as_millis()
        );
        if result.button != IDCANCEL || !crate::shutdown::ending() || !app.exiting.get() {
            return Err("Confirmed shutdown did not unwind the modal dialog".into());
        }
        if !std::fs::read_to_string(&csv)
            .map_err(|e| e.to_string())?
            .lines()
            .last()
            .is_some_and(|line| line.starts_with("end,"))
        {
            return Err("Shutdown did not flush the CSV end record".into());
        }
        let _ = std::fs::remove_file(csv);
    }
    nwg::dispatch_thread_events();
    if let Some((stop, thread)) = command_fixture {
        stop.store(true, Ordering::Release);
        let _ = thread.join();
    }
    #[cfg(debug_assertions)]
    if let Some((stop, worker)) = demo {
        stop.store(true, Ordering::Release);
        let _ = worker.join();
    }
    unsafe {
        KillTimer(theme::hwnd(&app.window.handle), 0x4f44);
    }
    nwg::unbind_raw_event_handler(&raw).map_err(|e| e.to_string())?;
    nwg::unbind_event_handler(&handler);
    drop(app);
    Ok(())
}
