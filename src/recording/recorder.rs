use crate::capture::screen::capture_virtual_screen;
use crate::image::clipboard::copy_file_to_clipboard;
use crate::recording::audio::{AudioChunk, start_wasapi_capture};
use crate::recording::gif_encoder::GifStreamEncoder;
use crate::recording::mp4_encoder::Mp4StreamEncoder;
use crate::recording::{
    RecordingConfig, RecordingController, RecordingControllerInner, RecordingFormat,
    RecordingTarget, normalize_recording_bounds, set_active_recording,
};
use crate::system::tray::show_tray_notification;
use crate::system::windows::{PhysicalRect, play_capture_sound, set_window_exclude_from_capture};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
struct BorderWindowGuard {
    hwnd_raw: isize,
}

#[cfg(windows)]
impl Drop for BorderWindowGuard {
    fn drop(&mut self) {
        if self.hwnd_raw != 0 {
            use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.hwnd_raw as *mut _)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

#[cfg(windows)]
fn spawn_recording_border_window(
    bounds: PhysicalRect,
    ctrl: RecordingController,
) -> isize {
    use std::sync::mpsc::channel;
    use windows::core::w;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
        PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        LWA_COLORKEY, PeekMessageW, PostQuitMessage, RegisterClassW,
        SetLayeredWindowAttributes, SetTimer, TranslateMessage, HWND_TOPMOST, MSG, PM_REMOVE,
        SetWindowPos, SWP_NOACTIVATE, SWP_SHOWWINDOW, WM_DESTROY, WM_ERASEBKGND, WM_PAINT,
        WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT, WS_POPUP,
    };

    struct BorderState {
        ctrl: RecordingController,
        last_paused: bool,
    }

    unsafe extern "system" fn border_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        use windows::Win32::UI::WindowsAndMessaging::{GWLP_USERDATA, GetWindowLongPtrW, SetWindowLongPtrW};

        unsafe {
            match msg {
                WM_ERASEBKGND => LRESULT(1),
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);

                    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const BorderState;
                    let is_paused = if !state_ptr.is_null() {
                        let state = &*state_ptr;
                        state.ctrl.is_paused.load(Ordering::SeqCst)
                    } else {
                        false
                    };

                    // Crimson #B85D53 -> BGR 0x00535DB8; Paused Amber #C79A5B -> BGR 0x005B9AC7
                    let border_color = if is_paused {
                        COLORREF(0x005B9AC7)
                    } else {
                        COLORREF(0x00535DB8)
                    };
                    let border_brush = CreateSolidBrush(border_color);
                    let _ = FillRect(hdc, &rc, border_brush);
                    let _ = DeleteObject(border_brush.into());

                    // Transparent interior punch-out using color key 0x00010001
                    let inner = RECT {
                        left: rc.left + 2,
                        top: rc.top + 2,
                        right: (rc.right - 2).max(rc.left + 2),
                        bottom: (rc.bottom - 2).max(rc.top + 2),
                    };
                    let key_brush = CreateSolidBrush(COLORREF(0x00010001));
                    let _ = FillRect(hdc, &inner, key_brush);
                    let _ = DeleteObject(key_brush.into());

                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_TIMER => {
                    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BorderState;
                    if !state_ptr.is_null() {
                        let state = &mut *state_ptr;
                        if state.ctrl.stop_requested.load(Ordering::SeqCst) {
                            let _ = DestroyWindow(hwnd);
                            return LRESULT(0);
                        }
                        let cur_paused = state.ctrl.is_paused.load(Ordering::SeqCst);
                        if cur_paused != state.last_paused {
                            state.last_paused = cur_paused;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    LRESULT(0)
                }
                WM_DESTROY => {
                    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BorderState;
                    if !state_ptr.is_null() {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        drop(Box::from_raw(state_ptr));
                    }
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    let (tx, rx) = channel::<isize>();

    std::thread::spawn(move || unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("PIXORA_REC_BORDER_CLASS");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(border_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let ex_style = WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE;

        let hwnd = match CreateWindowExW(
            ex_style,
            class_name,
            w!("Pixora Recording Border"),
            WS_POPUP,
            bounds.x - 2,
            bounds.y - 2,
            bounds.width as i32 + 4,
            bounds.height as i32 + 4,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                let _ = tx.send(0);
                return;
            }
        };

        let state = Box::new(BorderState {
            ctrl,
            last_paused: false,
        });
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            Box::into_raw(state) as isize,
        );

        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0x00010001), 255, LWA_COLORKEY);
        set_window_exclude_from_capture(hwnd);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            bounds.x - 2,
            bounds.y - 2,
            bounds.width as i32 + 4,
            bounds.height as i32 + 4,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = SetTimer(Some(hwnd), 1, 100, None);
        let _ = tx.send(hwnd.0 as isize);

        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    });

    rx.recv_timeout(Duration::from_millis(500)).unwrap_or(0)
}

/// Scales or copies a top-down BGRA surface slice (`src_w x src_h`, row stride `src_pitch`)
/// into a packed `dst_w x dst_h` BGRA frame buffer.
pub fn scale_bgra_nearest(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_pitch: usize,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let dst_stride = (dst_w * 4) as usize;
    let mut out = vec![0u8; dst_stride * dst_h as usize];
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return out;
    }

    if src_w == dst_w && src_h == dst_h {
        let copy_bytes = dst_stride.min(src_pitch);
        for row in 0..dst_h as usize {
            let src_start = row * src_pitch;
            if src_start + copy_bytes > src.len() {
                break;
            }
            let dst_start = row * dst_stride;
            out[dst_start..dst_start + copy_bytes]
                .copy_from_slice(&src[src_start..src_start + copy_bytes]);
        }
        return out;
    }

    let x_map: Vec<usize> = (0..dst_w)
        .map(|dx| (((dx as u64 * src_w as u64) / dst_w as u64).min(src_w as u64 - 1)) as usize * 4)
        .collect();

    for dy in 0..dst_h {
        let sy = (((dy as u64 * src_h as u64) / dst_h as u64).min(src_h as u64 - 1)) as usize;
        let src_row_off = sy * src_pitch;
        let dst_row_off = (dy as usize) * dst_stride;
        for (dx, &sx_off) in x_map.iter().enumerate() {
            let s = src_row_off + sx_off;
            let d = dst_row_off + dx * 4;
            if s + 4 <= src.len() {
                out[d..d + 4].copy_from_slice(&src[s..s + 4]);
            }
        }
    }
    out
}

/// Resolves the active foreground game/window HWND and its normalized recording bounds.
/// Falls back to the monitor under the cursor if desktop shell or Pixora itself is focused.
#[cfg(windows)]
pub fn detect_game_capture_target() -> (RecordingTarget, PhysicalRect) {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        MonitorFromWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
        IsIconic,
    };

    unsafe {
        let current_pid = std::process::id();
        let fg = GetForegroundWindow();
        let mut valid_hwnd: Option<HWND> = None;

        if !fg.0.is_null() && !IsIconic(fg).as_bool() {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid != 0 && pid != current_pid {
                let mut cls_buf = [0u16; 128];
                let len = GetClassNameW(fg, &mut cls_buf);
                let cls = String::from_utf16_lossy(&cls_buf[..len.max(0) as usize]);
                if cls != "Progman"
                    && cls != "WorkerW"
                    && cls != "Shell_TrayWnd"
                    && cls != "Shell_SecondaryTrayWnd"
                {
                    valid_hwnd = Some(fg);
                }
            }
        }

        if let Some(hwnd) = valid_hwnd {
            let mut rect = RECT::default();
            let got_dwm = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut rect as *mut _ as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok();
            if !got_dwm {
                let _ = GetWindowRect(hwnd, &mut rect);
            }

            let w = (rect.right - rect.left).max(0) as u32;
            let h = (rect.bottom - rect.top).max(0) as u32;
            if w >= 64 && h >= 64 {
                let norm = normalize_recording_bounds(PhysicalRect {
                    x: rect.left,
                    y: rect.top,
                    width: w,
                    height: h,
                });
                return (RecordingTarget::GameWindow(hwnd.0 as isize), norm);
            }

            // Fallback to window's monitor if window rect is invalid
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                let mon_rect = normalize_recording_bounds(PhysicalRect {
                    x: mi.rcMonitor.left,
                    y: mi.rcMonitor.top,
                    width: (mi.rcMonitor.right - mi.rcMonitor.left).max(64) as u32,
                    height: (mi.rcMonitor.bottom - mi.rcMonitor.top).max(64) as u32,
                });
                return (RecordingTarget::GameWindow(hwnd.0 as isize), mon_rect);
            }
        }

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let mon_rect = normalize_recording_bounds(PhysicalRect {
                x: mi.rcMonitor.left,
                y: mi.rcMonitor.top,
                width: (mi.rcMonitor.right - mi.rcMonitor.left).max(64) as u32,
                height: (mi.rcMonitor.bottom - mi.rcMonitor.top).max(64) as u32,
            });
            return (RecordingTarget::GameWindow(0), mon_rect);
        }
    }

    (
        RecordingTarget::GameWindow(0),
        PhysicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
    )
}

#[cfg(not(windows))]
pub fn detect_game_capture_target() -> (RecordingTarget, PhysicalRect) {
    (
        RecordingTarget::GameWindow(0),
        PhysicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
    )
}

#[cfg(windows)]
enum FrameSource {
    WgcStream {
        d3d_device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
        d3d_context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
        winrt_device: windows::Graphics::DirectX::Direct3D11::IDirect3DDevice,
        frame_pool: windows::Graphics::Capture::Direct3D11CaptureFramePool,
        session: windows::Graphics::Capture::GraphicsCaptureSession,
        pool_size: windows::Graphics::SizeInt32,
        staging: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>,
        staging_w: u32,
        staging_h: u32,
        offset_x: u32,
        offset_y: u32,
        crop_to_offset: bool,
        last_bgra: Vec<u8>,
    },
    GdiFallback {
        bounds: PhysicalRect,
    },
}

#[cfg(windows)]
impl FrameSource {
    fn open(target: RecordingTarget, bounds: PhysicalRect, capture_cursor: bool) -> Self {
        Self::try_open_wgc(target, bounds, capture_cursor).unwrap_or(Self::GdiFallback { bounds })
    }

    fn try_open_wgc(
        target: RecordingTarget,
        bounds: PhysicalRect,
        capture_cursor: bool,
    ) -> Option<Self> {
        use windows::core::{BOOL, Interface, factory};
        use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
        use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
        use windows::Graphics::DirectX::DirectXPixelFormat;
        use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT};
        use windows::Win32::Graphics::Direct3D::{
            D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_11_1,
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
            ID3D11Device, ID3D11DeviceContext,
        };
        use windows::Win32::Graphics::Dxgi::IDXGIDevice;
        use windows::Win32::Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
            MONITORINFO, MonitorFromWindow,
        };
        use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
        use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

        let mut d3d_device: Option<ID3D11Device> = None;
        let mut d3d_context: Option<ID3D11DeviceContext> = None;
        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_0,
        ];
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )
            .ok()?;
        }

        let d3d_device = d3d_device?;
        let d3d_context = d3d_context?;
        let dxgi_device: IDXGIDevice = d3d_device.cast().ok()?;
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device).ok()? };
        let winrt_device: IDirect3DDevice = inspectable.cast().ok()?;

        let interop: IGraphicsCaptureItemInterop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;

        let (item, offset_x, offset_y, crop_to_offset) = match target {
            RecordingTarget::GameWindow(hwnd_raw) if hwnd_raw != 0 => {
                let hwnd = HWND(hwnd_raw as *mut _);
                if let Ok(win_item) = unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(hwnd) } {
                    (win_item, 0, 0, false)
                } else {
                    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    let mon_item = unsafe { interop.CreateForMonitor(hmon).ok()? };
                    if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
                        let ox = (bounds.x - mi.rcMonitor.left).max(0) as u32;
                        let oy = (bounds.y - mi.rcMonitor.top).max(0) as u32;
                        (mon_item, ox, oy, true)
                    } else {
                        (mon_item, 0, 0, false)
                    }
                }
            }
            _ => {
                struct MonEntry {
                    hmon: HMONITOR,
                    rect: RECT,
                }

                unsafe extern "system" fn enum_proc(
                    hmon: HMONITOR,
                    _hdc: HDC,
                    _rect: *mut RECT,
                    lparam: LPARAM,
                ) -> BOOL {
                    let list = unsafe { &mut *(lparam.0 as *mut Vec<MonEntry>) };
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
                        list.push(MonEntry {
                            hmon,
                            rect: mi.rcMonitor,
                        });
                    }
                    BOOL(1)
                }

                let mut mons: Vec<MonEntry> = Vec::new();
                unsafe {
                    let _ = EnumDisplayMonitors(
                        None,
                        None,
                        Some(enum_proc),
                        LPARAM(&mut mons as *mut _ as isize),
                    );
                }

                let target_mon = mons.into_iter().find(|m| {
                    bounds.x >= m.rect.left
                        && bounds.y >= m.rect.top
                        && bounds.x + bounds.width as i32 <= m.rect.right
                        && bounds.y + bounds.height as i32 <= m.rect.bottom
                })?;

                let mon_item: GraphicsCaptureItem =
                    unsafe { interop.CreateForMonitor(target_mon.hmon).ok()? };
                let ox = (bounds.x - target_mon.rect.left).max(0) as u32;
                let oy = (bounds.y - target_mon.rect.top).max(0) as u32;
                (mon_item, ox, oy, true)
            }
        };

        let size = item.Size().ok()?;
        if size.Width <= 0 || size.Height <= 0 {
            return None;
        }

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )
        .ok()?;

        let session = frame_pool.CreateCaptureSession(&item).ok()?;
        crate::capture::wgc::configure_wgc_session(&session, capture_cursor);
        session.StartCapture().ok()?;

        Some(Self::WgcStream {
            d3d_device,
            d3d_context,
            winrt_device,
            frame_pool,
            session,
            pool_size: size,
            staging: None,
            staging_w: 0,
            staging_h: 0,
            offset_x,
            offset_y,
            crop_to_offset,
            last_bgra: vec![0u8; (bounds.width * bounds.height * 4) as usize],
        })
    }

    fn capture_bgra(&mut self, crop_w: u32, crop_h: u32) -> Result<Vec<u8>, String> {
        match self {
            Self::WgcStream {
                d3d_device,
                d3d_context,
                winrt_device,
                frame_pool,
                pool_size,
                staging,
                staging_w,
                staging_h,
                offset_x,
                offset_y,
                crop_to_offset,
                last_bgra,
                ..
            } => {
                use windows::core::Interface;
                use windows::Graphics::DirectX::DirectXPixelFormat;
                use windows::Win32::Graphics::Direct3D11::{
                    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D,
                };
                use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;

                // Drain queue to always encode the freshest frame available
                let mut latest_frame = None;
                while let Ok(frame) = frame_pool.TryGetNextFrame() {
                    latest_frame = Some(frame);
                }

                let Some(frame) = latest_frame else {
                    return Ok(last_bgra.clone());
                };

                // Adapt to live game resolution / Alt+Enter switches seamlessly
                if let Ok(content_sz) = frame.ContentSize() {
                    if content_sz.Width > 0
                        && content_sz.Height > 0
                        && (content_sz.Width != pool_size.Width
                            || content_sz.Height != pool_size.Height)
                    {
                        let _ = frame_pool.Recreate(
                            &*winrt_device,
                            DirectXPixelFormat::B8G8R8A8UIntNormalized,
                            2,
                            content_sz,
                        );
                        *pool_size = content_sz;
                    }
                }

                let surface = frame.Surface().map_err(|e| format!("Surface: {}", e))?;
                let access: IDirect3DDxgiInterfaceAccess =
                    surface.cast().map_err(|e| format!("Cast DXGI: {}", e))?;
                let tex: ID3D11Texture2D = unsafe {
                    access
                        .GetInterface()
                        .map_err(|e| format!("GetInterface tex: {}", e))?
                };

                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { tex.GetDesc(&mut desc) };

                if staging.is_none() || *staging_w != desc.Width || *staging_h != desc.Height {
                    let mut st_desc = desc;
                    st_desc.BindFlags = 0;
                    st_desc.MiscFlags = 0;
                    st_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    st_desc.Usage = D3D11_USAGE_STAGING;
                    let mut new_st = None;
                    unsafe {
                        d3d_device
                            .CreateTexture2D(&st_desc, None, Some(&mut new_st))
                            .map_err(|e| format!("CreateTexture2D staging: {}", e))?;
                    }
                    *staging = new_st;
                    *staging_w = desc.Width;
                    *staging_h = desc.Height;
                }

                let st = staging.as_ref().ok_or("Missing staging texture")?;
                unsafe { d3d_context.CopyResource(st, &tex) };

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                unsafe {
                    d3d_context
                        .Map(st, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        .map_err(|e| format!("Map staging: {}", e))?;
                }

                let pitch = mapped.RowPitch as usize;
                let out = if *crop_to_offset {
                    let max_x = (*offset_x).min(desc.Width.saturating_sub(1));
                    let max_y = (*offset_y).min(desc.Height.saturating_sub(1));
                    let copy_w = crop_w.min(desc.Width.saturating_sub(max_x));
                    let copy_h = crop_h.min(desc.Height.saturating_sub(max_y));
                    let out_stride = (crop_w * 4) as usize;
                    let mut buf = vec![0u8; out_stride * crop_h as usize];

                    unsafe {
                        let base = mapped.pData as *const u8;
                        for row in 0..copy_h as usize {
                            let src_row = std::slice::from_raw_parts(
                                base.add((max_y as usize + row) * pitch + (max_x as usize) * 4),
                                copy_w as usize * 4,
                            );
                            let dst_row =
                                &mut buf[row * out_stride..row * out_stride + copy_w as usize * 4];
                            dst_row.copy_from_slice(src_row);
                        }
                    }
                    buf
                } else {
                    let slice_len = pitch.saturating_mul(desc.Height as usize);
                    let src_slice =
                        unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, slice_len) };
                    scale_bgra_nearest(src_slice, desc.Width, desc.Height, pitch, crop_w, crop_h)
                };

                unsafe {
                    d3d_context.Unmap(st, 0);
                }

                *last_bgra = out.clone();
                Ok(out)
            }
            Self::GdiFallback { bounds } => {
                let cap = capture_virtual_screen()?;
                let rel_x = (bounds.x - cap.bounds.x).max(0) as u32;
                let rel_y = (bounds.y - cap.bounds.y).max(0) as u32;
                let mut out = vec![0u8; (crop_w * crop_h * 4) as usize];
                for y in 0..crop_h {
                    for x in 0..crop_w {
                        let sx = (rel_x + x).min(cap.image.width().saturating_sub(1));
                        let sy = (rel_y + y).min(cap.image.height().saturating_sub(1));
                        let p = cap.image.get_pixel(sx, sy);
                        let idx = ((y * crop_w + x) * 4) as usize;
                        out[idx] = p[2];
                        out[idx + 1] = p[1];
                        out[idx + 2] = p[0];
                        out[idx + 3] = 255;
                    }
                }
                Ok(out)
            }
        }
    }

    fn close(self) {
        if let Self::WgcStream {
            frame_pool,
            session,
            ..
        } = self
        {
            let _ = session.Close();
            let _ = frame_pool.Close();
        }
    }
}

/// Starts a background screen recording session and returns its controller handle.
pub fn start_screen_recording(config: RecordingConfig, lang: crate::i18n::AppLanguage) -> RecordingController {
    let norm_bounds = normalize_recording_bounds(config.bounds);
    let controller = Arc::new(RecordingControllerInner {
        format: config.format,
        bounds: norm_bounds,
        fps: config.fps.max(1),
        output_path: config.output_path.clone(),
        is_recording: AtomicBool::new(true),
        is_paused: AtomicBool::new(false),
        stop_requested: AtomicBool::new(false),
        cancel_requested: AtomicBool::new(false),
        elapsed_ms: AtomicU64::new(0),
        frame_count: AtomicU64::new(0),
        system_audio_enabled: AtomicBool::new(config.record_system_audio),
        mic_enabled: AtomicBool::new(config.record_mic),
        border_hwnd: AtomicIsize::new(0),
        last_error: Mutex::new(None),
    });

    set_active_recording(Some(controller.clone()));

    let ctrl = controller.clone();
    std::thread::spawn(move || {
        #[cfg(windows)]
        let border_hwnd = if config.show_overlay_ui {
            spawn_recording_border_window(norm_bounds, ctrl.clone())
        } else {
            0isize
        };
        #[cfg(not(windows))]
        let border_hwnd = 0isize;

        ctrl.border_hwnd.store(border_hwnd, Ordering::SeqCst);

        // Keep border pause visual synchronized via lightweight monitor closure or guard
        #[cfg(windows)]
        let _border_guard = BorderWindowGuard {
            hwnd_raw: border_hwnd,
        };

        let run_result = run_recording_loop(&ctrl, &config, norm_bounds);
        if let Err(ref err) = run_result {
            if let Ok(mut lock) = ctrl.last_error.lock() {
                *lock = Some(err.clone());
            }
            crate::logging::log_error("recording", format!("Recording failed: {}", err));
        }

        let cancelled = ctrl.cancel_requested.load(Ordering::SeqCst);
        ctrl.is_recording.store(false, Ordering::SeqCst);
        set_active_recording(None);

        if cancelled || run_result.is_err() {
            let _ = std::fs::remove_file(&config.output_path);
            if let Err(err) = run_result {
                let title = "Pixora";
                let msg = format!(
                    "{}: {}",
                    crate::i18n::t(lang, "Recording failed", "Ошибка записи"),
                    err
                );
                show_tray_notification(title, &msg);
            }
        } else {
            if config.auto_copy_file {
                let _ = copy_file_to_clipboard(&config.output_path);
            }
            if crate::config::AppConfig::load().sound_effects {
                play_capture_sound();
            }
            let title = "Pixora";
            let file_name = config
                .output_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "recording".to_string());
            let msg = format!(
                "{}: {}",
                crate::i18n::t(lang, "Recording saved", "Запись сохранена"),
                file_name
            );
            show_tray_notification(title, &msg);
        }
    });

    controller
}

fn run_recording_loop(
    ctrl: &RecordingController,
    config: &RecordingConfig,
    bounds: PhysicalRect,
) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let _ = (ctrl, config, bounds);
        return Err("Recording is only supported on Windows".to_string());
    }

    #[cfg(windows)]
    {
        use std::sync::mpsc::channel;
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }

        struct ComGuard;
        impl Drop for ComGuard {
            fn drop(&mut self) {
                unsafe { CoUninitialize() };
            }
        }
        let _com_guard = ComGuard;

        struct TimerPeriodGuard;
        impl Drop for TimerPeriodGuard {
            fn drop(&mut self) {
                #[link(name = "winmm")]
                unsafe extern "system" {
                    fn timeEndPeriod(uperiod: u32) -> u32;
                }
                unsafe {
                    timeEndPeriod(1);
                }
            }
        }
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeBeginPeriod(uperiod: u32) -> u32;
        }
        unsafe {
            timeBeginPeriod(1);
        }
        let _timer_guard = TimerPeriodGuard;

        let fps = match config.format {
            RecordingFormat::Mp4 => config.fps.clamp(1, 120),
            RecordingFormat::Gif => config.fps.clamp(5, 25),
        };
        let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
        let frame_duration_hns = (10_000_000i64 / fps as i64).max(10_000);
        let frame_duration_cs = ((100 / fps).max(2)) as u16;

        let mut source = FrameSource::open(config.target, bounds, config.capture_cursor);

        // Give WGC a short moment to deliver initial surface frame
        std::thread::sleep(Duration::from_millis(45));

        match config.format {
            RecordingFormat::Mp4 => {
                let want_audio = config.record_system_audio || config.record_mic;
                let encoder = Mp4StreamEncoder::new_with_codec(
                    &config.output_path,
                    bounds.width,
                    bounds.height,
                    fps,
                    want_audio,
                    config.codec,
                )?;

                let (audio_tx, audio_rx) = channel::<AudioChunk>();
                let audio_stop = Arc::new(AtomicBool::new(false));
                let audio_paused = Arc::new(AtomicBool::new(false));
                let sys_flag = Arc::new(AtomicBool::new(
                    ctrl.system_audio_enabled.load(Ordering::SeqCst),
                ));
                let mic_flag = Arc::new(AtomicBool::new(ctrl.mic_enabled.load(Ordering::SeqCst)));

                let audio_handle = if want_audio {
                    Some(start_wasapi_capture(
                        audio_tx,
                        audio_stop.clone(),
                        audio_paused.clone(),
                        sys_flag.clone(),
                        mic_flag.clone(),
                    ))
                } else {
                    drop(audio_tx);
                    None
                };

                let mut active_hns: i64 = 0;
                let mut last_tick = Instant::now();

                while !ctrl.stop_requested.load(Ordering::SeqCst) {
                    let is_paused = ctrl.is_paused.load(Ordering::SeqCst);
                    audio_paused.store(is_paused, Ordering::SeqCst);
                    sys_flag.store(
                        ctrl.system_audio_enabled.load(Ordering::SeqCst),
                        Ordering::SeqCst,
                    );
                    mic_flag.store(ctrl.mic_enabled.load(Ordering::SeqCst), Ordering::SeqCst);

                    while let Ok(chunk) = audio_rx.try_recv() {
                        let _ = encoder.write_audio_pcm16(&chunk.pcm16_stereo, chunk.timestamp_hns);
                    }

                    if is_paused {
                        last_tick = Instant::now();
                        std::thread::sleep(Duration::from_millis(25));
                        continue;
                    }

                    let tick_start = Instant::now();
                    let bgra = source.capture_bgra(bounds.width, bounds.height)?;
                    let step_hns = (tick_start.duration_since(last_tick).as_nanos() as i64 / 100)
                        .clamp(10_000, frame_duration_hns * 4);
                    last_tick = tick_start;

                    encoder.write_video_frame(&bgra, active_hns, frame_duration_hns)?;
                    active_hns += step_hns.max(frame_duration_hns);

                    ctrl.frame_count.fetch_add(1, Ordering::SeqCst);
                    ctrl.elapsed_ms
                        .store((active_hns / 10_000) as u64, Ordering::SeqCst);

                    let work_spent = tick_start.elapsed();
                    if work_spent < frame_interval {
                        std::thread::sleep(frame_interval - work_spent);
                    }
                }

                audio_stop.store(true, Ordering::SeqCst);
                if let Some(handle) = audio_handle {
                    handle.join();
                }
                while let Ok(chunk) = audio_rx.try_recv() {
                    let _ = encoder.write_audio_pcm16(&chunk.pcm16_stereo, chunk.timestamp_hns);
                }

                source.close();
                if !ctrl.cancel_requested.load(Ordering::SeqCst) {
                    encoder.finalize()?;
                }
                Ok(())
            }
            RecordingFormat::Gif => {
                let mut encoder =
                    GifStreamEncoder::new(&config.output_path, bounds.width, bounds.height, 10)?;

                let mut active_ms: u64 = 0;
                let mut last_tick = Instant::now();

                while !ctrl.stop_requested.load(Ordering::SeqCst) {
                    if ctrl.is_paused.load(Ordering::SeqCst) {
                        last_tick = Instant::now();
                        std::thread::sleep(Duration::from_millis(30));
                        continue;
                    }

                    let tick_start = Instant::now();
                    let bgra = source.capture_bgra(bounds.width, bounds.height)?;
                    let delta_ms = tick_start
                        .duration_since(last_tick)
                        .as_millis()
                        .clamp(10, 500) as u64;
                    last_tick = tick_start;

                    let delay_cs = ((delta_ms / 10) as u16).max(frame_duration_cs);
                    encoder.write_bgra_frame(&bgra, delay_cs)?;

                    active_ms += delta_ms.max((frame_duration_cs as u64) * 10);
                    ctrl.frame_count.fetch_add(1, Ordering::SeqCst);
                    ctrl.elapsed_ms.store(active_ms, Ordering::SeqCst);

                    let work_spent = tick_start.elapsed();
                    if work_spent < frame_interval {
                        std::thread::sleep(frame_interval - work_spent);
                    }
                }

                source.close();
                if !ctrl.cancel_requested.load(Ordering::SeqCst) {
                    encoder.finish()?;
                }
                Ok(())
            }
        }
    }
}
