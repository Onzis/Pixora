use crate::i18n::{AppLanguage, t};
use crate::recording::{RecordingController, RecordingFormat};
use crate::system::windows::set_window_exclude_from_capture;
use crate::theme::PixoraTheme;
use gpui::{
    App, AppContext, AsyncWindowContext, Bounds, Context, CursorStyle, FocusHandle, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, point, prelude::*,
    px, rgb, rgba, size, svg,
};
use std::sync::atomic::Ordering;
use std::time::Duration;

pub struct RecordingHudView {
    pub controller: RecordingController,
    pub lang: AppLanguage,
    pub theme: PixoraTheme,
    pub focus_handle: FocusHandle,
    pub drag_offset: Option<(i32, i32)>,
    pub compact: bool,
}

impl RecordingHudView {
    pub fn new(
        controller: RecordingController,
        lang: AppLanguage,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ctrl_watch = controller.clone();
        cx.spawn_in(window, async move |this: WeakEntity<Self>, cx: &mut AsyncWindowContext| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let still_running = ctrl_watch.is_recording.load(Ordering::SeqCst);
                let update_res = this.update_in(cx, |_, window, cx| {
                    if !still_running {
                        window.remove_window();
                    } else {
                        cx.notify();
                    }
                });
                if update_res.is_err() || !still_running {
                    break;
                }
            }
        })
        .detach();

        Self {
            controller,
            lang,
            theme: PixoraTheme::default(),
            focus_handle: cx.focus_handle(),
            drag_offset: None,
            compact,
        }
    }

    #[cfg(windows)]
    fn begin_drag(&mut self, window: &mut Window) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::{HWND, POINT, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};

        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(win32_handle) = handle.as_raw() {
                let hwnd = HWND(win32_handle.hwnd.get() as *mut _);
                let mut pt = POINT::default();
                let mut rc = RECT::default();
                unsafe {
                    if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rc).is_ok() {
                        self.drag_offset = Some((pt.x - rc.left, pt.y - rc.top));
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    fn update_drag(&self, window: &mut Window) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
            SetWindowPos,
        };

        let Some((off_x, off_y)) = self.drag_offset else {
            return;
        };
        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(win32_handle) = handle.as_raw() {
                let hwnd = HWND(win32_handle.hwnd.get() as *mut _);
                let mut pt = POINT::default();
                unsafe {
                    if GetCursorPos(&mut pt).is_ok() {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            pt.x - off_x,
                            pt.y - off_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                        );
                    }
                }
            }
        }
    }

    #[cfg(not(windows))]
    fn begin_drag(&mut self, window: &mut Window) {
        window.start_window_move();
    }

    #[cfg(not(windows))]
    fn update_drag(&self, _window: &mut Window) {}

    fn render_pause_button(
        &self,
        btn_size: f32,
        icon_size: f32,
        is_paused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id("hud-btn-pause")
            .size(px(btn_size))
            .bg(if is_paused {
                rgba(0xC79A5B26)
            } else {
                theme.bg_dark
            })
            .border_1()
            .border_color(if is_paused {
                theme.amber
            } else {
                theme.border_subtle
            })
            .hover(|s| s.bg(theme.bg_hover).border_color(theme.border_strong))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let prev = this.controller.is_paused.load(Ordering::SeqCst);
                this.controller.is_paused.store(!prev, Ordering::SeqCst);
                cx.notify();
            }))
            .child(
                svg()
                    .path(if is_paused {
                        "icons/play.svg"
                    } else {
                        "icons/pause.svg"
                    })
                    .size(px(icon_size))
                    .text_color(if is_paused {
                        theme.amber
                    } else {
                        theme.text_secondary
                    }),
            )
    }
}

pub fn format_elapsed_mm_ss(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{:02}:{:02}", mins, secs)
}

impl gpui::Render for RecordingHudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let lang = self.lang;
        let is_paused = self.controller.is_paused.load(Ordering::SeqCst);
        let elapsed = format_elapsed_mm_ss(self.controller.elapsed_ms.load(Ordering::SeqCst));
        let is_mp4 = self.controller.format == RecordingFormat::Mp4;
        let sys_on = self.controller.system_audio_enabled.load(Ordering::SeqCst);
        let mic_on = self.controller.mic_enabled.load(Ordering::SeqCst);

        let indicator_color = if is_paused {
            theme.amber
        } else {
            theme.crimson
        };

        let root = div()
            .id("recording-hud-root")
            .size_full()
            .bg(theme.bg_surface)
            .border_1()
            .border_color(if self.compact && is_paused {
                theme.amber
            } else {
                theme.border_strong
            })
            .flex()
            .items_center()
            .justify_between()
            .cursor(CursorStyle::Arrow)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseDownEvent, window, _| {
                    this.begin_drag(window);
                }),
            )
            .on_mouse_move(cx.listener(|this, _ev: &MouseMoveEvent, window, _| {
                if this.drag_offset.is_some() {
                    this.update_drag(window);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _, _| {
                    this.drag_offset = None;
                }),
            );

        if self.compact {
            return root
                .px_2()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(div().size(px(7.0)).bg(indicator_color))
                        .child(
                            div()
                                .font_family("Cascadia Mono")
                                .text_size(px(10.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(indicator_color)
                                .child(if is_paused {
                                    t(lang, "PAUSE", "ПАУЗА")
                                } else {
                                    "REC"
                                }),
                        )
                        .child(
                            div()
                                .font_family("Cascadia Mono")
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(if is_paused {
                                    theme.amber
                                } else {
                                    theme.text_primary
                                })
                                .child(elapsed),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(self.render_pause_button(20.0, 11.0, is_paused, cx))
                        .child(
                            div()
                                .id("hud-btn-stop")
                                .size(px(20.0))
                                .bg(theme.accent)
                                .border_1()
                                .border_color(theme.accent)
                                .hover(|s| s.bg(theme.accent_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, window, _| {
                                    this.controller.stop_requested.store(true, Ordering::SeqCst);
                                    window.remove_window();
                                }))
                                .child(
                                    svg()
                                        .path("icons/stop.svg")
                                        .size(px(9.0))
                                        .text_color(theme.crimson),
                                ),
                        ),
                );
        }

        root.px_2p5()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(8.0)).bg(indicator_color))
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .bg(theme.bg_dark)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .font_family("Cascadia Mono")
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_secondary)
                            .child(self.controller.format.label()),
                    )
                    .child(
                        div()
                            .font_family("Cascadia Mono")
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(if is_paused {
                                theme.amber
                            } else {
                                theme.text_primary
                            })
                            .child(elapsed),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(is_mp4, |p| {
                        p.child(
                            div()
                                .id("hud-btn-sys-audio")
                                .size(px(28.0))
                                .bg(if sys_on {
                                    theme.accent_muted
                                } else {
                                    theme.bg_dark
                                })
                                .border_1()
                                .border_color(if sys_on {
                                    theme.accent
                                } else {
                                    theme.border_subtle
                                })
                                .hover(|s| s.bg(theme.bg_hover).border_color(theme.border_strong))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let prev =
                                        this.controller.system_audio_enabled.load(Ordering::SeqCst);
                                    this.controller
                                        .system_audio_enabled
                                        .store(!prev, Ordering::SeqCst);
                                    cx.notify();
                                }))
                                .child(svg().path("icons/volume.svg").size(px(14.0)).text_color(
                                    if sys_on {
                                        theme.accent
                                    } else {
                                        theme.text_muted
                                    },
                                )),
                        )
                        .child(
                            div()
                                .id("hud-btn-mic-audio")
                                .size(px(28.0))
                                .bg(if mic_on {
                                    theme.accent_muted
                                } else {
                                    theme.bg_dark
                                })
                                .border_1()
                                .border_color(if mic_on {
                                    theme.accent
                                } else {
                                    theme.border_subtle
                                })
                                .hover(|s| s.bg(theme.bg_hover).border_color(theme.border_strong))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let prev = this.controller.mic_enabled.load(Ordering::SeqCst);
                                    this.controller.mic_enabled.store(!prev, Ordering::SeqCst);
                                    cx.notify();
                                }))
                                .child(svg().path("icons/mic.svg").size(px(14.0)).text_color(
                                    if mic_on {
                                        theme.accent
                                    } else {
                                        theme.text_muted
                                    },
                                )),
                        )
                    })
                    .child(self.render_pause_button(28.0, 14.0, is_paused, cx))
                    .child(
                        div()
                            .id("hud-btn-stop")
                            .h(px(28.0))
                            .px_2p5()
                            .bg(theme.accent)
                            .border_1()
                            .border_color(theme.accent)
                            .hover(|s| s.bg(theme.accent_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, window, _| {
                                this.controller.stop_requested.store(true, Ordering::SeqCst);
                                window.remove_window();
                            }))
                            .child(
                                svg()
                                    .path("icons/stop.svg")
                                    .size(px(11.0))
                                    .text_color(theme.crimson),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_on_accent)
                                    .child(t(lang, "Stop", "Стоп")),
                            ),
                    )
                    .child(
                        div()
                            .id("hud-btn-cancel")
                            .size(px(28.0))
                            .bg(theme.bg_secondary)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .hover(|s| s.bg(rgba(0xFF453A22)).border_color(rgb(0xFF453A)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, window, _| {
                                this.controller
                                    .cancel_requested
                                    .store(true, Ordering::SeqCst);
                                this.controller.stop_requested.store(true, Ordering::SeqCst);
                                window.remove_window();
                            }))
                            .child(
                                svg()
                                    .path("icons/close.svg")
                                    .size(px(13.0))
                                    .text_color(theme.text_muted),
                            ),
                    ),
            )
    }
}

pub fn open_recording_hud_window(
    cx: &mut App,
    controller: RecordingController,
    lang: AppLanguage,
) {
    let hud_w = if controller.format == RecordingFormat::Mp4 {
        334.0f32
    } else {
        268.0f32
    };
    let hud_h = 44.0f32;

    let reg = controller.bounds;
    let init_x = (reg.x as f32 + (reg.width as f32 - hud_w) / 2.0).max(16.0);
    let mut init_y = reg.y as f32 + reg.height as f32 + 12.0;
    if init_y + hud_h > 1020.0 {
        init_y = (reg.y as f32 - hud_h - 12.0).max(16.0);
    }

    open_hud_window_with_layout(cx, controller, lang, false, hud_w, hud_h, init_x, init_y);
}

#[allow(clippy::too_many_arguments)]
fn open_hud_window_with_layout(
    cx: &mut App,
    controller: RecordingController,
    lang: AppLanguage,
    compact: bool,
    hud_w: f32,
    hud_h: f32,
    init_x: f32,
    init_y: f32,
) {
    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(init_x), px(init_y)),
            size: size(px(hud_w), px(hud_h)),
        })),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    };

    let _ = cx.open_window(window_options, |window, cx| {
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowLongW, HWND_TOPMOST, SetWindowLongW, SetWindowPos, GWL_EXSTYLE,
                GWL_STYLE, SWP_NOACTIVATE, SWP_NOSIZE,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            };

            if let Ok(wh) = window.window_handle() {
                if let RawWindowHandle::Win32(h) = wh.as_raw() {
                    let hwnd = HWND(h.hwnd.get() as *mut _);
                    unsafe {
                        let style = GetWindowLongW(hwnd, GWL_STYLE);
                        let _ = SetWindowLongW(
                            hwnd,
                            GWL_STYLE,
                            (style | (WS_POPUP.0 as i32)) & !(0x00CF0000 | 0x00040000),
                        );
                        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                        let _ = SetWindowLongW(
                            hwnd,
                            GWL_EXSTYLE,
                            ex_style
                                | (WS_EX_TOPMOST.0 as i32)
                                | (WS_EX_TOOLWINDOW.0 as i32)
                                | (WS_EX_NOACTIVATE.0 as i32),
                        );
                        let no_round: u32 = 1;
                        let _ = DwmSetWindowAttribute(
                            hwnd,
                            DWMWINDOWATTRIBUTE(33),
                            &no_round as *const _ as *const _,
                            std::mem::size_of::<u32>() as u32,
                        );
                        set_window_exclude_from_capture(hwnd);
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            init_x.round() as i32,
                            init_y.round() as i32,
                            0,
                            0,
                            SWP_NOSIZE
                                | SWP_NOACTIVATE
                                | windows::Win32::UI::WindowsAndMessaging::SWP_ASYNCWINDOWPOS,
                        );
                    }
                }
            }
        }

        cx.new(|cx| RecordingHudView::new(controller, lang, compact, window, cx))
    });
}
