use serde::Serialize;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WindowEvent};

#[cfg(windows)]
use windows::{
    core::w,
    Win32::{
        Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM},
        Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY},
        System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        UI::{
            Input::KeyboardAndMouse::{RegisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_SHIFT},
            WindowsAndMessaging::{
                EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow,
                GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, IsZoomed,
                PeekMessageW, SendMessageTimeoutW, SetForegroundWindow, SetParent,
                SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE,
                GWL_STYLE, HWND_BOTTOM, MSG, PM_NOREMOVE, SMTO_NORMAL, SM_CXSCREEN, SM_CYSCREEN,
                SPI_GETDESKWALLPAPER, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_HOTKEY, WS_CHILD, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
};

struct EngineState {
    is_active: AtomicBool,
    is_manual_frozen: AtomicBool,
    pause_fullscreen: AtomicBool,
    pause_battery: AtomicBool,
    baseline_wallpaper: Mutex<String>,
    startup_file: Mutex<Option<String>>,
}

#[derive(Clone, Serialize)]
struct WallpaperPayload {
    src: String,
    volume: f64,
    fit: String,
    quality: String,
}

#[derive(Clone, Serialize)]
struct FreezePayload {
    frozen: bool,
    reason: String,
}

#[cfg(windows)]
fn get_windows_static_wallpaper() -> String {
    let mut buf = [0u16; 260];
    unsafe {
        let ok = SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if ok.is_ok() {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return String::from_utf16_lossy(&buf[..len]);
        }
    }
    String::new()
}

#[cfg(not(windows))]
fn get_windows_static_wallpaper() -> String {
    String::new()
}

#[cfg(windows)]
unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let shell_view = FindWindowExW(hwnd, HWND(std::ptr::null_mut()), w!("SHELLDLL_DefView"), None);
    if let Ok(sv) = shell_view {
        if !sv.0.is_null() {
            let worker_w = FindWindowExW(HWND(std::ptr::null_mut()), hwnd, w!("WorkerW"), None);
            if let Ok(ww) = worker_w {
                if !ww.0.is_null() {
                    let target_ptr = lparam.0 as *mut HWND;
                    *target_ptr = ww;
                    return BOOL(0);
                }
            }
        }
    }
    BOOL(1)
}

#[cfg(windows)]
fn attach_behind_desktop_icons(window: &WebviewWindow) -> Result<(), String> {
    let raw_hwnd = window.hwnd().map_err(|e| e.to_string())?;
    let wp_hwnd = HWND(raw_hwnd.0 as *mut _);

    unsafe {
        let progman = FindWindowW(w!("Progman"), None).map_err(|e| e.to_string())?;
        let mut result: usize = 0;
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0xD),
            LPARAM(0x1),
            SMTO_NORMAL,
            1000,
            Some(&mut result),
        );

        let mut worker_w = HWND(std::ptr::null_mut());
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut worker_w as *mut HWND as isize),
        );

        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);

        let style = GetWindowLongPtrW(wp_hwnd, GWL_STYLE);
        SetWindowLongPtrW(
            wp_hwnd,
            GWL_STYLE,
            (style & !(WS_POPUP.0 as isize)) | (WS_CHILD.0 as isize),
        );

        let ex_style = GetWindowLongPtrW(wp_hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            wp_hwnd,
            GWL_EXSTYLE,
            ex_style
                | (WS_EX_NOACTIVATE.0 as isize)
                | (WS_EX_TOOLWINDOW.0 as isize)
                | (WS_EX_TRANSPARENT.0 as isize),
        );

        if !worker_w.0.is_null() {
            let _ = SetParent(wp_hwnd, worker_w);
            let _ = SetWindowPos(
                wp_hwnd,
                HWND(std::ptr::null_mut()),
                0,
                0,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        } else {
            let _ = SetParent(wp_hwnd, progman);
            let shell_view = FindWindowExW(
                progman,
                HWND(std::ptr::null_mut()),
                w!("SHELLDLL_DefView"),
                None,
            )
            .unwrap_or(HWND_BOTTOM);
            let _ = SetWindowPos(
                wp_hwnd,
                shell_view,
                0,
                0,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }

        let _ = ShowWindow(wp_hwnd, SW_SHOW);
    }

    Ok(())
}

#[cfg(windows)]
unsafe fn is_desktop_or_shell_window(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        return true;
    }
    let class_name = String::from_utf16_lossy(&buf[..len as usize]);
    matches!(
        class_name.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow"
    )
}

#[tauri::command]
fn get_startup_file(state: tauri::State<'_, Arc<EngineState>>) -> Option<String> {
    state.startup_file.lock().ok().and_then(|mut f| f.take())
}

#[tauri::command]
fn apply_wallpaper(
    app: AppHandle,
    state: tauri::State<'_, Arc<EngineState>>,
    src: String,
    volume: f64,
    fit: String,
    quality: String,
) -> Result<(), String> {
    let wp_win = app
        .get_webview_window("wallpaper")
        .ok_or("Wallpaper window missing")?;

    if let Ok(mut base) = state.baseline_wallpaper.lock() {
        *base = get_windows_static_wallpaper();
    }

    let _ = wp_win.set_ignore_cursor_events(true);
    wp_win.show().map_err(|e| e.to_string())?;

    #[cfg(windows)]
    attach_behind_desktop_icons(&wp_win)?;

    state.is_active.store(true, Ordering::Relaxed);
    state.is_manual_frozen.store(false, Ordering::Relaxed);

    let _ = app.emit_to(
        "wallpaper",
        "wallpaper:update",
        WallpaperPayload {
            src,
            volume,
            fit,
            quality,
        },
    );

    Ok(())
}

#[tauri::command]
fn remove_wallpaper(app: AppHandle, state: tauri::State<'_, Arc<EngineState>>) {
    state.is_active.store(false, Ordering::Relaxed);
    state.is_manual_frozen.store(false, Ordering::Relaxed);

    if let Some(wp_win) = app.get_webview_window("wallpaper") {
        let _ = wp_win.hide();
    }

    let _ = app.emit("wallpaper:clear", ());
}

#[tauri::command]
fn update_wallpaper_audio(app: AppHandle, volume: f64) {
    let _ = app.emit_to("wallpaper", "wallpaper:volume", volume);
}

#[tauri::command]
fn set_manual_freeze(app: AppHandle, state: tauri::State<'_, Arc<EngineState>>, frozen: bool) {
    if !state.is_active.load(Ordering::Relaxed) {
        return;
    }
    state.is_manual_frozen.store(frozen, Ordering::Relaxed);
    let _ = app.emit(
        "wallpaper:freeze",
        FreezePayload {
            frozen,
            reason: if frozen {
                "Manual Pause".into()
            } else {
                "Active".into()
            },
        },
    );
}

#[tauri::command]
fn set_protection_flags(
    state: tauri::State<'_, Arc<EngineState>>,
    pause_fullscreen: bool,
    pause_battery: bool,
) {
    state
        .pause_fullscreen
        .store(pause_fullscreen, Ordering::Relaxed);
    state.pause_battery.store(pause_battery, Ordering::Relaxed);
}

#[tauri::command]
fn quit_bgedit(app: AppHandle) {
    app.exit(0);
}

#[cfg(windows)]
fn start_background_watchers(app: AppHandle, state: Arc<EngineState>) {
    let hotkey_app = app.clone();
    let hotkey_state = state.clone();
    thread::spawn(move || unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);

        let _ = RegisterHotKey(None, 1, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 0x42);
        let _ = RegisterHotKey(None, 2, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 0x46);

        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_HOTKEY {
                match msg.wParam.0 {
                    1 => {
                        if let Some(main_win) = hotkey_app.get_webview_window("main") {
                            let is_min = main_win.is_minimized().unwrap_or(false);
                            let is_vis = main_win.is_visible().unwrap_or(false);

                            if !is_vis || is_min {
                                let _ = main_win.unminimize();
                                let _ = main_win.show();
                                if let Ok(raw) = main_win.hwnd() {
                                    let hwnd = HWND(raw.0 as *mut _);
                                    let _ = ShowWindow(hwnd, SW_RESTORE);
                                    let _ = SetForegroundWindow(hwnd);
                                }
                                let _ = main_win.set_focus();
                            } else {
                                let _ = main_win.hide();
                            }
                        }
                    }
                    2 => {
                        if hotkey_state.is_active.load(Ordering::Relaxed) {
                            let next = !hotkey_state.is_manual_frozen.load(Ordering::Relaxed);
                            hotkey_state.is_manual_frozen.store(next, Ordering::Relaxed);
                            let _ = hotkey_app.emit(
                                "wallpaper:freeze",
                                FreezePayload {
                                    frozen: next,
                                    reason: if next {
                                        "Hotkey Pause".into()
                                    } else {
                                        "Active".into()
                                    },
                                },
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    });

    thread::spawn(move || {
        let mut last_auto_frozen = false;

        loop {
            thread::sleep(Duration::from_millis(800));

            if !state.is_active.load(Ordering::Relaxed) {
                last_auto_frozen = false;
                continue;
            }

            let current_static = get_windows_static_wallpaper();
            let yielded = if let Ok(base) = state.baseline_wallpaper.lock() {
                !base.is_empty() && !current_static.is_empty() && *base != current_static
            } else {
                false
            };

            if yielded {
                state.is_active.store(false, Ordering::Relaxed);
                state.is_manual_frozen.store(false, Ordering::Relaxed);
                last_auto_frozen = false;

                if let Some(wp_win) = app.get_webview_window("wallpaper") {
                    let _ = wp_win.hide();
                }

                let _ = app.emit("wallpaper:clear", ());
                continue;
            }

            if state.is_manual_frozen.load(Ordering::Relaxed) {
                continue;
            }

            let mut should_freeze = false;
            let mut reason = String::new();

            unsafe {
                if state.pause_battery.load(Ordering::Relaxed) {
                    let mut pwr = SYSTEM_POWER_STATUS::default();
                    if GetSystemPowerStatus(&mut pwr).is_ok() && pwr.ACLineStatus == 0 {
                        should_freeze = true;
                        reason = "Battery Saver".into();
                    }
                }

                if !should_freeze && state.pause_fullscreen.load(Ordering::Relaxed) {
                    let fg = GetForegroundWindow();
                    let main_hwnd = app
                        .get_webview_window("main")
                        .and_then(|w| w.hwnd().ok())
                        .map(|h| HWND(h.0 as *mut _))
                        .unwrap_or_default();

                    if !fg.0.is_null() && fg != main_hwnd && !is_desktop_or_shell_window(fg) {
                        if IsZoomed(fg).as_bool() {
                            should_freeze = true;
                            reason = "Maximized App".into();
                        } else {
                            let mut win_rect = RECT::default();
                            if GetWindowRect(fg, &mut win_rect).is_ok() {
                                let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
                                let mut mon_info = MONITORINFO {
                                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                                    ..Default::default()
                                };
                                if GetMonitorInfoW(mon, &mut mon_info).as_bool() {
                                    let w = mon_info.rcWork;
                                    if win_rect.left <= w.left
                                        && win_rect.top <= w.top
                                        && win_rect.right >= w.right
                                        && win_rect.bottom >= w.bottom
                                    {
                                        should_freeze = true;
                                        reason = "Maximized App".into();
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if should_freeze != last_auto_frozen {
                last_auto_frozen = should_freeze;
                let _ = app.emit(
                    "wallpaper:freeze",
                    FreezePayload {
                        frozen: should_freeze,
                        reason: if should_freeze {
                            reason
                        } else {
                            "Active".into()
                        },
                    },
                );
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Capture video path if launched via File Explorer right-click ("Open with / Set as BGedit Wallpaper")
    let cli_video = std::env::args()
        .skip(1)
        .find(|arg| !arg.starts_with('-') && Path::new(arg).exists());

    let state = Arc::new(EngineState {
        is_active: AtomicBool::new(false),
        is_manual_frozen: AtomicBool::new(false),
        pause_fullscreen: AtomicBool::new(true),
        pause_battery: AtomicBool::new(true),
        baseline_wallpaper: Mutex::new(get_windows_static_wallpaper()),
        startup_file: Mutex::new(cli_video),
    });

    let setup_state = state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_startup_file,
            apply_wallpaper,
            remove_wallpaper,
            update_wallpaper_audio,
            set_manual_freeze,
            set_protection_flags,
            quit_bgedit
        ])
        .setup(move |app| {
            #[cfg(windows)]
            start_background_watchers(app.handle().clone(), setup_state);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running BGedit");
}