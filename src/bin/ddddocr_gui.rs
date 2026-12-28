#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("ddddocr-gui is only supported on Windows. Use `ddddocr-rs serve` on this platform.");
}

#[cfg(windows)]
fn main() {
    win_app::run();
}

#[cfg(windows)]
mod win_app {
    use std::cell::RefCell;
    use std::env;
    use std::ffi::c_void;
    use std::fs;
    use std::mem::{size_of, zeroed};
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;

    use serde::{Deserialize, Serialize};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT,
        RECT, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreateBitmap, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush,
        DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, InvalidateRect, SelectObject,
        SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_LEFT,
        DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, FW_NORMAL, HBRUSH, HFONT, HGDIOBJ,
        PAINTSTRUCT, PS_SOLID, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::Controls::{
        InitCommonControlsEx, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
    };
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD,
        NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
        GetMessageW, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
        LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW,
        RegisterWindowMessageW, SendMessageW, SetForegroundWindow, SetProcessDPIAware,
        SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, BM_GETCHECK, BM_SETCHECK,
        BS_AUTOCHECKBOX, BS_PUSHBUTTON, CBN_SELCHANGE, CBS_DROPDOWNLIST, CB_ADDSTRING,
        CB_GETCURSEL, CB_SETCURSEL, ES_NUMBER, HICON, ICONINFO, IDC_ARROW, MB_ICONERROR,
        MB_ICONINFORMATION, MB_OK, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
        SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TPM_RETURNCMD, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY,
        WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP, WM_SETFONT, WNDCLASSEXW, WS_BORDER,
        WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };

    use ddddocr_rs::server::{start_http_server_background, ServerHandle};
    use ddddocr_rs::{CharsetRange, DdddOcr, DdddOcrConfig, OcrOptions};

    const CLASS_NAME: &str = "DdddOcrRsMainWindow";
    const WINDOW_TITLE: &str = "纪念币验证码识别助手";
    const MUTEX_NAME: &str = r"Local\DdddOcrRsGuiSingleInstance";
    const AUTOSTART_REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const AUTOSTART_VALUE_NAME: &str = "DdddOcrRsHelper";

    const WM_APP_TRAY: u32 = WM_APP + 1;
    const WM_APP_STATS_UPDATED: u32 = WM_APP + 2;
    const WM_APP_SHOW_WINDOW: u32 = WM_APP + 3;

    const TRAY_ICON_ID: u32 = 1001;

    // Child control IDs
    const ID_EDIT_PORT: usize = 2001;
    const ID_COMBO_MODEL: usize = 2002;
    const ID_COMBO_RANGE: usize = 2003;
    const ID_CHECK_AUTOSTART: usize = 2004;
    const ID_CHECK_START_MIN: usize = 2005;
    const ID_BTN_TOGGLE: usize = 2006;
    const ID_BTN_TEST: usize = 2007;
    const ID_BTN_HIDE: usize = 2008;
    const ID_BTN_EXIT: usize = 2009;

    // Tray menu command IDs
    const ID_TRAY_SHOW: usize = 3001;
    const ID_TRAY_TOGGLE_SVC: usize = 3002;
    const ID_TRAY_AUTOSTART: usize = 3003;
    const ID_TRAY_EXIT: usize = 3004;

    const BST_CHECKED: usize = 1;
    const BST_UNCHECKED: usize = 0;

    const RANGE_LABELS: [&str; 5] = [
        "字母 + 数字（银行推荐）",
        "仅数字 (0-9)",
        "小写字母 + 数字",
        "大写字母 + 数字",
        "不限制（含中文）",
    ];

    const MODEL_LABELS: [&str; 2] = [
        "默认轻量模型 (common_old.onnx)",
        "Beta 增强模型 (common.onnx)",
    ];

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct GuiConfig {
        port: u16,
        beta: bool,
        range_index: usize,
        start_minimized: bool,
    }

    impl Default for GuiConfig {
        fn default() -> Self {
            Self {
                port: 9898,
                beta: false,
                range_index: 0, // Preset(6): letters + digits
                start_minimized: false,
            }
        }
    }

    struct AppState {
        hwnd: HWND,
        dpi: u32,
        config: GuiConfig,
        server: Option<ServerHandle>,
        last_start_error: Option<String>,
        tray_added: bool,
        tray_hint_shown: bool,
        taskbar_created_msg: u32,
        app_icon: HICON,
        font_regular: HFONT,
        font_bold: HFONT,
        font_title: HFONT,
        font_small: HFONT,
        bg_brush: HBRUSH,
        card_brush: HBRUSH,
        // Controls
        edit_port: HWND,
        combo_model: HWND,
        combo_range: HWND,
        check_autostart: HWND,
        check_start_min: HWND,
        btn_toggle: HWND,
        btn_test: HWND,
        btn_hide: HWND,
        btn_exit: HWND,
        label_status: HWND,
        label_stats: HWND,
        label_tip: HWND,
    }

    fn scale_px(px: i32, dpi: u32) -> i32 {
        ((i64::from(px) * i64::from(dpi) + 48) / 96) as i32
    }

    impl AppState {
        fn new() -> Self {
            Self {
                hwnd: null_mut(),
                dpi: 96,
                config: load_gui_config(),
                server: None,
                last_start_error: None,
                tray_added: false,
                tray_hint_shown: false,
                taskbar_created_msg: 0,
                app_icon: null_mut(),
                font_regular: null_mut(),
                font_bold: null_mut(),
                font_title: null_mut(),
                font_small: null_mut(),
                bg_brush: null_mut(),
                card_brush: null_mut(),
                edit_port: null_mut(),
                combo_model: null_mut(),
                combo_range: null_mut(),
                check_autostart: null_mut(),
                check_start_min: null_mut(),
                btn_toggle: null_mut(),
                btn_test: null_mut(),
                btn_hide: null_mut(),
                btn_exit: null_mut(),
                label_status: null_mut(),
                label_stats: null_mut(),
                label_tip: null_mut(),
            }
        }

        fn scale(&self, px: i32) -> i32 {
            scale_px(px, self.dpi)
        }

        fn selected_charset_range(&self) -> Option<CharsetRange> {
            match self.config.range_index {
                0 => Some(CharsetRange::Preset(6)),
                1 => Some(CharsetRange::Preset(0)),
                2 => Some(CharsetRange::Preset(4)),
                3 => Some(CharsetRange::Preset(5)),
                _ => None,
            }
        }

        fn is_running(&self) -> bool {
            self.server.is_some()
        }
    }

    thread_local! {
        static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
    }

    fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
        APP.with(|cell| {
            // Win32 can dispatch window messages synchronously during a UI update.
            let mut borrow = cell.try_borrow_mut().ok()?;
            borrow.as_mut().map(f)
        })
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn config_file_path() -> PathBuf {
        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                return dir.join("gui_config.json");
            }
        }
        PathBuf::from("gui_config.json")
    }

    fn load_gui_config() -> GuiConfig {
        let path = config_file_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<GuiConfig>(&text) {
                return cfg;
            }
        }
        GuiConfig::default()
    }

    fn save_gui_config(cfg: &GuiConfig) {
        let path = config_file_path();
        if let Ok(json) = serde_json::to_string_pretty(cfg) {
            let _ = fs::write(path, json);
        }
    }

    fn is_autostart_enabled() -> bool {
        unsafe {
            let subkey = wide(AUTOSTART_REG_PATH);
            let value_name = wide(AUTOSTART_VALUE_NAME);
            let mut hkey = null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
                return false;
            }
            let mut value_type: u32 = 0;
            let mut data_len: u32 = 0;
            let status = RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                null_mut(),
                &mut value_type,
                null_mut(),
                &mut data_len,
            );
            RegCloseKey(hkey);
            status == 0 && data_len > 0
        }
    }

    fn set_autostart_enabled(enable: bool) -> std::result::Result<(), String> {
        unsafe {
            let subkey = wide(AUTOSTART_REG_PATH);
            let value_name = wide(AUTOSTART_VALUE_NAME);
            let mut hkey = null_mut();
            let open_status =
                RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey);
            if open_status != 0 {
                return Err(format!("无法打开启动项注册表键 (错误码 {open_status})"));
            }

            let res = if enable {
                let exe = env::current_exe().map_err(|e| e.to_string())?;
                let cmd = format!(r#""{}" --minimized"#, exe.display());
                let cmd_wide = wide(&cmd);
                let byte_len = (cmd_wide.len() * size_of::<u16>()) as u32;
                let st = RegSetValueExW(
                    hkey,
                    value_name.as_ptr(),
                    0,
                    REG_SZ,
                    cmd_wide.as_ptr() as *const u8,
                    byte_len,
                );
                if st == 0 {
                    Ok(())
                } else {
                    Err(format!("写入开机自启失败 (错误码 {st})"))
                }
            } else {
                let st = RegDeleteValueW(hkey, value_name.as_ptr());
                if st == 0 || st == 2 {
                    Ok(())
                } else {
                    Err(format!("取消开机自启失败 (错误码 {st})"))
                }
            };
            RegCloseKey(hkey);
            res
        }
    }

    /// Generate a crisp 32x32 blue/white vector app icon in memory (no .rc tool needed).
    fn create_app_icon() -> HICON {
        const SIZE: i32 = 32;
        unsafe {
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = SIZE;
            bmi.bmiHeader.biHeight = -SIZE; // top-down BGRA
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let mut bits: *mut c_void = null_mut();
            let color_bmp =
                CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if color_bmp.is_null() || bits.is_null() {
                return null_mut();
            }

            let pixels =
                std::slice::from_raw_parts_mut(bits as *mut u8, (SIZE * SIZE * 4) as usize);
            let cx = 15.5f32;
            let cy = 15.5f32;
            for y in 0..SIZE {
                for x in 0..SIZE {
                    let fx = x as f32;
                    let fy = y as f32;
                    let idx = ((y * SIZE + x) * 4) as usize;

                    // Rounded square mask (radius 6)
                    let dx = (fx - cx).abs() - 9.5;
                    let dy = (fy - cy).abs() - 9.5;
                    let corner_dist = dx.max(0.0).hypot(dy.max(0.0));
                    if corner_dist > 6.0 {
                        pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                        continue;
                    }

                    // Background blue gradient (#174EA6 -> #1D68D8)
                    let t = fy / 31.0;
                    let mut r = (23.0 + 10.0 * t) as u8;
                    let mut g = (78.0 + 30.0 * t) as u8;
                    let mut b = (166.0 + 50.0 * t) as u8;

                    // White coin ring + center inner square (commemorative coin + OCR reticle)
                    let dist = (fx - cx).hypot(fy - cy);
                    let in_ring = (dist >= 7.2 && dist <= 10.0);
                    let in_center_dot = (fx - cx).abs() <= 2.6 && (fy - cy).abs() <= 2.6;
                    if in_ring || in_center_dot {
                        r = 255;
                        g = 255;
                        b = 255;
                    }

                    // BGRA
                    pixels[idx] = b;
                    pixels[idx + 1] = g;
                    pixels[idx + 2] = r;
                    pixels[idx + 3] = 255;
                }
            }

            let mask_bmp = CreateBitmap(SIZE, SIZE, 1, 1, null());
            let mut info: ICONINFO = zeroed();
            info.fIcon = 1;
            info.hbmMask = mask_bmp;
            info.hbmColor = color_bmp;
            let icon = CreateIconIndirect(&info);

            DeleteObject(color_bmp as HGDIOBJ);
            if !mask_bmp.is_null() {
                DeleteObject(mask_bmp as HGDIOBJ);
            }
            icon
        }
    }

    fn create_font(dpi: u32, pt: i32, bold: bool) -> HFONT {
        unsafe {
            let height = -((pt * dpi as i32) / 72);
            let face = wide("Microsoft YaHei UI");
            CreateFontW(
                height,
                0,
                0,
                0,
                if bold {
                    FW_BOLD as i32
                } else {
                    FW_NORMAL as i32
                },
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_DONTCARE) as u32,
                face.as_ptr(),
            )
        }
    }

    fn set_control_text(hwnd: HWND, text: &str) {
        if hwnd.is_null() {
            return;
        }
        let w = wide(text);
        unsafe {
            SetWindowTextW(hwnd, w.as_ptr());
        }
    }

    fn get_control_text(hwnd: HWND) -> String {
        if hwnd.is_null() {
            return String::new();
        }
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..copied.max(0) as usize])
        }
    }

    fn copy_wide_fixed<const N: usize>(dst: &mut [u16; N], text: &str) {
        dst.fill(0);
        for (i, ch) in text.encode_utf16().take(N.saturating_sub(1)).enumerate() {
            dst[i] = ch;
        }
    }

    fn add_or_update_tray_icon(state: &mut AppState, balloon: Option<(&str, &str)>) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = state.hwnd;
            nid.uID = TRAY_ICON_ID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_APP_TRAY;
            nid.hIcon = state.app_icon;

            let tip = if state.is_running() {
                format!("{WINDOW_TITLE} - 运行中 (127.0.0.1:{})", state.config.port)
            } else {
                format!("{WINDOW_TITLE} - 已停止")
            };
            copy_wide_fixed(&mut nid.szTip, &tip);

            if let Some((title, info)) = balloon {
                nid.uFlags |= NIF_INFO;
                nid.dwInfoFlags = NIIF_INFO;
                copy_wide_fixed(&mut nid.szInfoTitle, title);
                copy_wide_fixed(&mut nid.szInfo, info);
            }

            let op = if state.tray_added {
                NIM_MODIFY
            } else {
                NIM_ADD
            };
            if Shell_NotifyIconW(op, &nid) != 0 {
                state.tray_added = true;
            }
        }
    }

    fn remove_tray_icon(state: &mut AppState) {
        if !state.tray_added {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = state.hwnd;
            nid.uID = TRAY_ICON_ID;
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        state.tray_added = false;
    }

    fn show_main_window(state: &AppState) {
        unsafe {
            ShowWindow(state.hwnd, SW_RESTORE);
            ShowWindow(state.hwnd, SW_SHOW);
            SetForegroundWindow(state.hwnd);
        }
    }

    fn hide_to_tray(state: &mut AppState, show_balloon: bool) {
        if !state.tray_added {
            add_or_update_tray_icon(state, None);
            if !state.tray_added {
                show_main_window(state);
                return;
            }
        }
        unsafe {
            ShowWindow(state.hwnd, SW_HIDE);
        }
        if show_balloon && !state.tray_hint_shown {
            state.tray_hint_shown = true;
            add_or_update_tray_icon(
                state,
                Some((
                    WINDOW_TITLE,
                    "已隐藏到系统托盘，继续在后台提供识别服务。双击托盘图标可重新打开，右键可退出。",
                )),
            );
        }
    }

    fn read_port_from_ui(state: &AppState) -> std::result::Result<u16, String> {
        let raw = get_control_text(state.edit_port).trim().to_string();
        let port = raw
            .parse::<u16>()
            .map_err(|_| "请输入有效的端口号 (1024 - 65535)".to_string())?;
        if port < 1024 {
            return Err("端口请使用 1024 - 65535（推荐默认 9898）".to_string());
        }
        Ok(port)
    }

    fn start_service(state: &mut AppState) {
        if let Some(mut old) = state.server.take() {
            old.stop();
        }
        state.last_start_error = None;

        if !state.edit_port.is_null() {
            match read_port_from_ui(state) {
                Ok(p) => state.config.port = p,
                Err(msg) => {
                    state.last_start_error = Some(msg);
                    refresh_ui(state);
                    return;
                }
            }
        }
        save_gui_config(&state.config);

        let ocr_cfg = DdddOcrConfig {
            ocr: true,
            det: false,
            beta: state.config.beta,
            default_range: state.selected_charset_range(),
            ..Default::default()
        };

        let hwnd_raw = state.hwnd as isize;
        let on_update: Arc<dyn Fn() + Send + Sync> = Arc::new(move || unsafe {
            PostMessageW(hwnd_raw as HWND, WM_APP_STATS_UPDATED, 0, 0);
        });

        let addr = format!("127.0.0.1:{}", state.config.port);
        match DdddOcr::new(ocr_cfg)
            .and_then(|engine| start_http_server_background(&addr, engine, Some(on_update)))
        {
            Ok(handle) => {
                state.server = Some(handle);
                state.last_start_error = None;
            }
            Err(err) => {
                state.last_start_error = Some(friendly_error(&err.to_string()));
            }
        }
        refresh_ui(state);
    }

    fn stop_service(state: &mut AppState) {
        if let Some(mut handle) = state.server.take() {
            handle.stop();
        }
        state.last_start_error = None;
        refresh_ui(state);
    }

    fn friendly_error(raw: &str) -> String {
        if raw.contains("onnxruntime") {
            "缺少 onnxruntime.dll，请确保它位于程序同目录或 models 目录".to_string()
        } else if raw.contains("common.onnx") {
            "未找到 Beta 模型 models/common.onnx，请先下载或切回默认轻量模型".to_string()
        } else if raw.contains("common_old.onnx") {
            "未找到模型 models/common_old.onnx，请将模型放入 models 目录".to_string()
        } else if raw.contains("failed to bind") {
            "端口被占用，请更换端口号后重试".to_string()
        } else {
            raw.to_string()
        }
    }

    fn refresh_ui(state: &mut AppState) {
        let running = state.is_running();
        if running {
            set_control_text(
                state.label_status,
                &format!("运行中 · http://127.0.0.1:{}", state.config.port),
            );
            set_control_text(state.btn_toggle, "停止服务");
            if let Some(handle) = &state.server {
                let s = handle.stats_snapshot();
                let last = match (&s.last_text, &s.last_error) {
                    (Some(t), None) => format!("{t} ({} ms)", s.last_elapsed_ms),
                    (_, Some(e)) => format!("失败: {e}"),
                    _ => "等待插件请求…".to_string(),
                };
                set_control_text(
                    state.label_stats,
                    &format!("累计识别 {} 次   |   最近结果：{}", s.success_count, last),
                );
            }
        } else {
            if let Some(err) = &state.last_start_error {
                set_control_text(state.label_status, &format!("启动失败：{err}"));
            } else {
                set_control_text(state.label_status, "已停止（浏览器插件将退回手动输入）");
            }
            set_control_text(state.btn_toggle, "启动服务");
            set_control_text(
                state.label_stats,
                "服务未运行，点击“启动服务”后即可自动识别",
            );
        }

        unsafe {
            EnableWindow(state.edit_port, if running { 0 } else { 1 });
            EnableWindow(state.btn_test, if running { 1 } else { 0 });
            InvalidateRect(state.hwnd, null(), 1);
        }
        add_or_update_tray_icon(state, None);
    }

    fn run_test_image_dialog(state: &mut AppState) {
        if !state.is_running() {
            show_message_box(state.hwnd, "请先启动识别服务后再测试图片。", true);
            return;
        }

        let mut file_buf = vec![0u16; 1024];
        let filter: Vec<u16> = "图片文件 (*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp)\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title = wide("选择验证码图片进行识别测试");

        let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = state.hwnd;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

        let chosen = unsafe { GetOpenFileNameW(&mut ofn) != 0 };
        if !chosen {
            return;
        }
        let end = file_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(file_buf.len());
        let path = PathBuf::from(String::from_utf16_lossy(&file_buf[..end]));

        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                show_message_box(state.hwnd, &format!("读取图片失败：{e}"), true);
                return;
            }
        };

        let result = state
            .server
            .as_ref()
            .map(|h| h.recognize_bytes_local(&bytes, &OcrOptions::default()));

        refresh_ui(state);

        if let Some(res) = result {
            match res {
                Ok((text, ms)) => {
                    let display = if text.is_empty() {
                        "(未识别到有效字符)".to_string()
                    } else {
                        text
                    };
                    show_message_box(
                        state.hwnd,
                        &format!(
                            "图片：{}
识别结果：{display}
耗时：{ms} ms",
                            path.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        ),
                        false,
                    );
                }
                Err(e) => {
                    show_message_box(state.hwnd, &format!("识别失败：{e}"), true);
                }
            }
        }
    }

    fn show_message_box(hwnd: HWND, text: &str, is_error: bool) {
        let msg = wide(text);
        let cap = wide(WINDOW_TITLE);
        let flags = MB_OK
            | if is_error {
                MB_ICONERROR
            } else {
                MB_ICONINFORMATION
            };
        unsafe {
            MessageBoxW(hwnd, msg.as_ptr(), cap.as_ptr(), flags);
        }
    }

    fn show_tray_context_menu(state: &AppState) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }

            let visible = IsWindowVisible(state.hwnd) != 0;
            let show_label = wide(if visible {
                "隐藏到托盘"
            } else {
                "显示主窗口"
            });
            let svc_label = wide(if state.is_running() {
                "停止识别服务"
            } else {
                "启动识别服务"
            });
            let autostart_label = wide("开机自动启动");
            let exit_label = wide("退出程序");

            AppendMenuW(menu, MF_STRING, ID_TRAY_SHOW, show_label.as_ptr());
            AppendMenuW(menu, MF_STRING, ID_TRAY_TOGGLE_SVC, svc_label.as_ptr());
            let auto_flag = if is_autostart_enabled() {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            AppendMenuW(menu, auto_flag, ID_TRAY_AUTOSTART, autostart_label.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, ID_TRAY_EXIT, exit_label.as_ptr());

            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            SetForegroundWindow(state.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                state.hwnd,
                null(),
            );
            DestroyMenu(menu);
            if command != 0 {
                PostMessageW(state.hwnd, WM_COMMAND, command as WPARAM, 0);
            }
        }
    }

    fn create_child_controls(state: &mut AppState, hwnd: HWND) {
        unsafe {
            let hinst = GetModuleHandleW(null());
            let dpi = state.dpi;
            let s = |v: i32| scale_px(v, dpi);

            let make_static = |text: &str, x: i32, y: i32, w: i32, h: i32, font: HFONT| -> HWND {
                let cls = wide("STATIC");
                let txt = wide(text);
                let ctrl = CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    txt.as_ptr(),
                    WS_CHILD | WS_VISIBLE,
                    s(x),
                    s(y),
                    s(w),
                    s(h),
                    hwnd,
                    null_mut(),
                    hinst,
                    null(),
                );
                SendMessageW(ctrl, WM_SETFONT, font as WPARAM, 1);
                ctrl
            };

            let font_regular = state.font_regular;
            let make_button = |text: &str, x: i32, y: i32, w: i32, h: i32, id: usize| -> HWND {
                let cls = wide("BUTTON");
                let txt = wide(text);
                let ctrl = CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    txt.as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
                    s(x),
                    s(y),
                    s(w),
                    s(h),
                    hwnd,
                    id as _,
                    hinst,
                    null(),
                );
                SendMessageW(ctrl, WM_SETFONT, font_regular as WPARAM, 1);
                ctrl
            };

            // Status card text
            state.label_status = make_static("正在启动服务…", 42, 92, 344, 22, state.font_bold);
            state.label_stats = make_static(
                "累计识别 0 次   |   最近结果：等待插件请求…",
                28,
                120,
                360,
                20,
                state.font_small,
            );

            // Settings rows
            make_static("监听端口：", 28, 168, 80, 24, state.font_regular);
            let edit_cls = wide("EDIT");
            let port_txt = wide(&state.config.port.to_string());
            state.edit_port = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                port_txt.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_NUMBER as u32,
                s(110),
                s(165),
                s(96),
                s(26),
                hwnd,
                ID_EDIT_PORT as _,
                hinst,
                null(),
            );
            SendMessageW(state.edit_port, WM_SETFONT, state.font_regular as WPARAM, 1);
            make_static(
                "默认 9898（与浏览器插件对应）",
                216,
                169,
                185,
                20,
                state.font_small,
            );

            make_static("识别模型：", 28, 206, 80, 24, state.font_regular);
            let combo_cls = wide("COMBOBOX");
            state.combo_model = CreateWindowExW(
                0,
                combo_cls.as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
                s(110),
                s(202),
                s(278),
                s(140),
                hwnd,
                ID_COMBO_MODEL as _,
                hinst,
                null(),
            );
            SendMessageW(
                state.combo_model,
                WM_SETFONT,
                state.font_regular as WPARAM,
                1,
            );
            for label in MODEL_LABELS {
                let w = wide(label);
                SendMessageW(state.combo_model, CB_ADDSTRING, 0, w.as_ptr() as LPARAM);
            }
            SendMessageW(
                state.combo_model,
                CB_SETCURSEL,
                if state.config.beta { 1 } else { 0 },
                0,
            );

            make_static("字符范围：", 28, 244, 80, 24, state.font_regular);
            state.combo_range = CreateWindowExW(
                0,
                combo_cls.as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
                s(110),
                s(240),
                s(278),
                s(180),
                hwnd,
                ID_COMBO_RANGE as _,
                hinst,
                null(),
            );
            SendMessageW(
                state.combo_range,
                WM_SETFONT,
                state.font_regular as WPARAM,
                1,
            );
            for label in RANGE_LABELS {
                let w = wide(label);
                SendMessageW(state.combo_range, CB_ADDSTRING, 0, w.as_ptr() as LPARAM);
            }
            let safe_idx = state.config.range_index.min(RANGE_LABELS.len() - 1);
            SendMessageW(state.combo_range, CB_SETCURSEL, safe_idx, 0);

            // Checkboxes
            let btn_cls = wide("BUTTON");
            let auto_txt = wide("开机自动启动");
            state.check_autostart = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                auto_txt.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                s(28),
                s(282),
                s(140),
                s(24),
                hwnd,
                ID_CHECK_AUTOSTART as _,
                hinst,
                null(),
            );
            SendMessageW(
                state.check_autostart,
                WM_SETFONT,
                state.font_regular as WPARAM,
                1,
            );
            SendMessageW(
                state.check_autostart,
                BM_SETCHECK,
                if is_autostart_enabled() {
                    BST_CHECKED
                } else {
                    BST_UNCHECKED
                },
                0,
            );

            let min_txt = wide("启动时自动隐藏到托盘");
            state.check_start_min = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                min_txt.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                s(184),
                s(282),
                s(200),
                s(24),
                hwnd,
                ID_CHECK_START_MIN as _,
                hinst,
                null(),
            );
            SendMessageW(
                state.check_start_min,
                WM_SETFONT,
                state.font_regular as WPARAM,
                1,
            );
            SendMessageW(
                state.check_start_min,
                BM_SETCHECK,
                if state.config.start_minimized {
                    BST_CHECKED
                } else {
                    BST_UNCHECKED
                },
                0,
            );

            // Action buttons
            state.btn_toggle = make_button("停止服务", 28, 322, 86, 32, ID_BTN_TOGGLE);
            state.btn_test = make_button("测试图片", 122, 322, 86, 32, ID_BTN_TEST);
            state.btn_hide = make_button("隐藏到托盘", 216, 322, 86, 32, ID_BTN_HIDE);
            state.btn_exit = make_button("退出程序", 310, 322, 78, 32, ID_BTN_EXIT);

            state.label_tip = make_static(
                "提示：点右上角 × 会最小化到右下角托盘继续运行；右键托盘图标可彻底退出。",
                28,
                366,
                372,
                20,
                state.font_small,
            );
        }
    }

    fn paint_window(state: &AppState, hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let s = |v: i32| state.scale(v);

            // Full background
            FillRect(hdc, &ps.rcPaint, state.bg_brush);

            // Top blue header banner
            let header_rect = RECT {
                left: 0,
                top: 0,
                right: s(430),
                bottom: s(70),
            };
            let header_brush = CreateSolidBrush(rgb(23, 78, 166));
            FillRect(hdc, &header_rect, header_brush);
            DeleteObject(header_brush as HGDIOBJ);

            SetBkMode(hdc, TRANSPARENT as i32);

            let old_font = SelectObject(hdc, state.font_title as HGDIOBJ);
            SetTextColor(hdc, rgb(255, 255, 255));
            let mut title_rect = RECT {
                left: s(20),
                top: s(12),
                right: s(400),
                bottom: s(38),
            };
            let mut title_w = wide(WINDOW_TITLE);
            DrawTextW(
                hdc,
                title_w.as_mut_ptr(),
                -1,
                &mut title_rect,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER,
            );

            SelectObject(hdc, state.font_small as HGDIOBJ);
            SetTextColor(hdc, rgb(216, 230, 255));
            let mut sub_rect = RECT {
                left: s(20),
                top: s(40),
                right: s(400),
                bottom: s(60),
            };
            let mut sub_w = wide("本机离线 OCR 识别服务 · Chrome 插件自动对接");
            DrawTextW(
                hdc,
                sub_w.as_mut_ptr(),
                -1,
                &mut sub_rect,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER,
            );
            SelectObject(hdc, old_font);

            // White status card & settings card
            let border_pen = CreatePen(PS_SOLID, 1, rgb(228, 233, 240));
            let old_pen = SelectObject(hdc, border_pen as HGDIOBJ);
            let old_brush = SelectObject(hdc, state.card_brush as HGDIOBJ);

            let card1 = RECT {
                left: s(16),
                top: s(82),
                right: s(400),
                bottom: s(148),
            };
            FillRect(hdc, &card1, state.card_brush);

            let card2 = RECT {
                left: s(16),
                top: s(156),
                right: s(400),
                bottom: s(312),
            };
            FillRect(hdc, &card2, state.card_brush);

            // Live status indicator dot inside status card
            let dot_color = if state.is_running() {
                rgb(18, 183, 106)
            } else {
                rgb(240, 68, 56)
            };
            let dot_brush = CreateSolidBrush(dot_color);
            let dot_pen = CreatePen(PS_SOLID, 1, dot_color);
            SelectObject(hdc, dot_brush as HGDIOBJ);
            SelectObject(hdc, dot_pen as HGDIOBJ);
            Ellipse(hdc, s(26), s(98), s(36), s(108));

            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(dot_brush as HGDIOBJ);
            DeleteObject(dot_pen as HGDIOBJ);
            DeleteObject(border_pen as HGDIOBJ);

            EndPaint(hwnd, &ps);
        }
    }

    fn handle_command(state: &mut AppState, wparam: WPARAM) {
        let id = (wparam & 0xFFFF) as usize;
        let code = ((wparam >> 16) & 0xFFFF) as u32;

        match id {
            ID_BTN_TOGGLE | ID_TRAY_TOGGLE_SVC => {
                if state.is_running() {
                    stop_service(state);
                } else {
                    start_service(state);
                }
            }
            ID_BTN_TEST => {
                run_test_image_dialog(state);
            }
            ID_BTN_HIDE => {
                hide_to_tray(state, true);
            }
            ID_TRAY_SHOW => unsafe {
                if IsWindowVisible(state.hwnd) != 0 {
                    hide_to_tray(state, false);
                } else {
                    show_main_window(state);
                }
            },
            ID_COMBO_MODEL if code == CBN_SELCHANGE => unsafe {
                let idx = SendMessageW(state.combo_model, CB_GETCURSEL, 0, 0);
                let next_beta = idx == 1;
                if next_beta != state.config.beta {
                    state.config.beta = next_beta;
                    save_gui_config(&state.config);
                    if state.is_running() {
                        start_service(state);
                    }
                }
            },
            ID_COMBO_RANGE if code == CBN_SELCHANGE => unsafe {
                let idx = SendMessageW(state.combo_range, CB_GETCURSEL, 0, 0).max(0) as usize;
                if idx != state.config.range_index && idx < RANGE_LABELS.len() {
                    state.config.range_index = idx;
                    save_gui_config(&state.config);
                    let range = state.selected_charset_range();
                    if let Some(handle) = &state.server {
                        let _ = handle.set_ranges(range);
                    }
                }
            },
            ID_CHECK_AUTOSTART => unsafe {
                let checked =
                    SendMessageW(state.check_autostart, BM_GETCHECK, 0, 0) as usize == BST_CHECKED;
                if let Err(err) = set_autostart_enabled(checked) {
                    show_message_box(state.hwnd, &err, true);
                    SendMessageW(
                        state.check_autostart,
                        BM_SETCHECK,
                        if !checked { BST_CHECKED } else { BST_UNCHECKED },
                        0,
                    );
                }
            },
            ID_TRAY_AUTOSTART => {
                let next = !is_autostart_enabled();
                if let Err(err) = set_autostart_enabled(next) {
                    show_message_box(state.hwnd, &err, true);
                } else {
                    unsafe {
                        SendMessageW(
                            state.check_autostart,
                            BM_SETCHECK,
                            if next { BST_CHECKED } else { BST_UNCHECKED },
                            0,
                        );
                    }
                }
            }
            ID_CHECK_START_MIN => unsafe {
                let checked =
                    SendMessageW(state.check_start_min, BM_GETCHECK, 0, 0) as usize == BST_CHECKED;
                state.config.start_minimized = checked;
                save_gui_config(&state.config);
            },
            _ => {}
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let taskbar_msg = with_app(|s| s.taskbar_created_msg).unwrap_or(0);
        if taskbar_msg != 0 && msg == taskbar_msg {
            with_app(|s| {
                s.tray_added = false;
                add_or_update_tray_icon(s, None);
            });
            return 0;
        }

        match msg {
            WM_CREATE => {
                with_app(|s| {
                    s.hwnd = hwnd;
                    let dpi = GetDpiForWindow(hwnd);
                    s.dpi = if dpi >= 96 { dpi } else { 96 };
                    s.font_regular = create_font(s.dpi, 9, false);
                    s.font_bold = create_font(s.dpi, 10, true);
                    s.font_title = create_font(s.dpi, 13, true);
                    s.font_small = create_font(s.dpi, 8, false);
                    s.bg_brush = CreateSolidBrush(rgb(243, 246, 250));
                    s.card_brush = CreateSolidBrush(rgb(255, 255, 255));
                    create_child_controls(s, hwnd);
                    add_or_update_tray_icon(s, None);
                });
                0
            }
            WM_PAINT => match with_app(|s| paint_window(s, hwnd)) {
                Some(()) => 0,
                None => DefWindowProcW(hwnd, msg, wparam, lparam),
            },
            WM_CTLCOLORSTATIC => {
                let hdc = wparam as windows_sys::Win32::Graphics::Gdi::HDC;
                let ctrl = lparam as HWND;
                let brush = with_app(|s| {
                    SetBkMode(hdc, TRANSPARENT as i32);
                    if ctrl == s.label_status {
                        SetTextColor(
                            hdc,
                            if s.is_running() {
                                rgb(6, 118, 71)
                            } else {
                                rgb(180, 35, 24)
                            },
                        );
                        s.card_brush
                    } else if ctrl == s.label_stats {
                        SetTextColor(hdc, rgb(71, 84, 103));
                        s.card_brush
                    } else if ctrl == s.label_tip {
                        SetTextColor(hdc, rgb(102, 112, 133));
                        s.bg_brush
                    } else {
                        SetTextColor(hdc, rgb(52, 64, 84));
                        s.card_brush
                    }
                })
                .unwrap_or(null_mut());
                brush as LRESULT
            }
            WM_COMMAND => {
                match (wparam & 0xFFFF) as usize {
                    ID_BTN_EXIT | ID_TRAY_EXIT => {
                        DestroyWindow(hwnd);
                    }
                    _ => {
                        with_app(|s| handle_command(s, wparam));
                    }
                }
                0
            }
            WM_APP_STATS_UPDATED => {
                with_app(refresh_ui);
                0
            }
            WM_APP_SHOW_WINDOW => {
                with_app(|s| show_main_window(s));
                0
            }
            WM_APP_TRAY => {
                let event = (lparam as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        with_app(|s| show_main_window(s));
                    }
                    WM_RBUTTONUP => {
                        with_app(|s| show_tray_context_menu(s));
                    }
                    _ => {}
                }
                0
            }
            WM_CLOSE => {
                with_app(|s| hide_to_tray(s, true));
                0
            }
            WM_DESTROY => {
                with_app(|s| {
                    stop_service(s);
                    remove_tray_icon(s);
                    for gdi in [
                        s.font_regular as HGDIOBJ,
                        s.font_bold as HGDIOBJ,
                        s.font_title as HGDIOBJ,
                        s.font_small as HGDIOBJ,
                        s.bg_brush as HGDIOBJ,
                        s.card_brush as HGDIOBJ,
                    ] {
                        if !gdi.is_null() {
                            DeleteObject(gdi);
                        }
                    }
                    if !s.app_icon.is_null() {
                        DestroyIcon(s.app_icon);
                        s.app_icon = null_mut();
                    }
                });
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn run() {
        unsafe {
            // Enable Per-Monitor DPI awareness so Chinese text stays sharp on high-DPI displays.
            if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
                SetProcessDPIAware();
            }

            let icc = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_STANDARD_CLASSES,
            };
            InitCommonControlsEx(&icc);

            // Single-instance check: if already running, bring the existing window out of the tray.
            let mutex_name = wide(MUTEX_NAME);
            let mutex_handle = CreateMutexW(null(), 0, mutex_name.as_ptr());
            if !mutex_handle.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                let cls = wide(CLASS_NAME);
                let existing = FindWindowW(cls.as_ptr(), null());
                if !existing.is_null() {
                    PostMessageW(existing, WM_APP_SHOW_WINDOW, 0, 0);
                }
                CloseHandle(mutex_handle);
                return;
            }

            let hinst = GetModuleHandleW(null());
            let app_icon = create_app_icon();
            let taskbar_msg_name = wide("TaskbarCreated");
            let taskbar_created_msg = RegisterWindowMessageW(taskbar_msg_name.as_ptr());

            let mut state = AppState::new();
            state.app_icon = app_icon;
            state.taskbar_created_msg = taskbar_created_msg;
            let start_minimized = state.config.start_minimized
                || env::args().any(|a| a == "--minimized" || a == "--tray");

            APP.with(|cell| {
                *cell.borrow_mut() = Some(state);
            });

            let cls_name = wide(CLASS_NAME);
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: app_icon,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls_name.as_ptr(),
                hIconSm: app_icon,
            };
            RegisterClassExW(&wc);

            let win_w = 432;
            let win_h = 436;
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let x = ((screen_w - win_w) / 2).max(40);
            let y = ((screen_h - win_h) / 2).max(40);

            let title = wide(WINDOW_TITLE);
            let hwnd = CreateWindowExW(
                0,
                cls_name.as_ptr(),
                title.as_ptr(),
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                x,
                y,
                win_w,
                win_h,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );

            if hwnd.is_null() {
                if !mutex_handle.is_null() {
                    CloseHandle(mutex_handle);
                }
                return;
            }

            // Adjust window size to actual monitor DPI after creation.
            with_app(|s| {
                let scaled_w = s.scale(432);
                let scaled_h = s.scale(436);
                let sx = ((screen_w - scaled_w) / 2).max(20);
                let sy = ((screen_h - scaled_h) / 2).max(20);
                windows_sys::Win32::UI::WindowsAndMessaging::MoveWindow(
                    hwnd, sx, sy, scaled_w, scaled_h, 0,
                );
                start_service(s);
                if start_minimized {
                    hide_to_tray(s, false);
                } else {
                    show_main_window(s);
                }
            });

            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !mutex_handle.is_null() {
                CloseHandle(mutex_handle);
            }
        }
    }
}
