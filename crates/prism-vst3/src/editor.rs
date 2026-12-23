//! Native VST3 (`IPlugView` + `IPlugFrame`) and VST2 (`EFF_EDIT_OPEN`) plugin editor window host.
//!
//! Opens real native plugin GUIs (EastWest Opus, Kontakt 7, Odin III, MLDrums, Ample Bass, etc.)
//! inside a floating Win32 window while PrismDAW's real-time audio engine keeps playing, and reads
//! back updated plugin state (`IComponent::getState` / `EFF_GET_CHUNK`) when the window closes!

use anyhow::{Result, anyhow};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "windows")]
use std::ffi::{c_void, c_int};
#[cfg(target_os = "windows")]
use vst3::{
    Class, ComPtr, ComWrapper,
    Steinberg::{
        IPlugFrame, IPlugFrameTrait, IPlugView, IPlugViewTrait, ViewRect, kPlatformTypeHWND,
        kResultOk, tresult,
        Vst::{IComponent, IEditController, IEditControllerTrait},
    },
};

/// Thread-safe handle to a live loaded plugin's UI controller / VST2 effect so the main UI thread
/// can open/close its native plugin editor window while audio renders in real time.
#[derive(Clone)]
pub enum VstEditorHandle {
    #[cfg(target_os = "windows")]
    Vst3 {
        component: ComPtr<IComponent>,
        controller: ComPtr<IEditController>,
        alive: Arc<AtomicBool>,
    },
    #[cfg(target_os = "windows")]
    Vst2 {
        effect_addr: usize,
        alive: Arc<AtomicBool>,
    },
    #[cfg(target_os = "linux")]
    Proton {
        port: u16,
        instance_id: u64,
        alive: Arc<AtomicBool>,
    },
    Unsupported,
}

unsafe impl Send for VstEditorHandle {}
unsafe impl Sync for VstEditorHandle {}

impl VstEditorHandle {
    pub fn is_alive(&self) -> bool {
        match self {
            #[cfg(target_os = "windows")]
            Self::Vst3 { alive, .. } | Self::Vst2 { alive, .. } => alive.load(Ordering::Acquire),
            #[cfg(target_os = "linux")]
            Self::Proton { alive, .. } => alive.load(Ordering::Acquire),
            Self::Unsupported => false,
        }
    }

    pub fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported)
    }

    /// Snapshot the plugin's current preset state so edits made in the native GUI can be saved!
    pub fn capture_state(&self) -> Option<Vec<u8>> {
        if !self.is_alive() {
            return None;
        }
        match self {
            #[cfg(target_os = "windows")]
            Self::Vst3 { component, .. } => crate::host::get_component_state(component).ok(),
            #[cfg(target_os = "windows")]
            Self::Vst2 { effect_addr, .. } => {
                crate::vst2::get_effect_chunk(*effect_addr as *mut std::ffi::c_void).ok()
            }
            #[cfg(target_os = "linux")]
            Self::Proton {
                port, instance_id, ..
            } => crate::proton_bridge::proton_get_state(*port, *instance_id).ok(),
            Self::Unsupported => None,
        }
    }
}

// =================================================================================================
// Native Windows Win32 Floating Plugin Window Host
// =================================================================================================

#[cfg(target_os = "windows")]
mod win32_editor {
    use super::*;
    use std::sync::Once;

    type Hwnd = *mut c_void;
    type Hinstance = *mut c_void;
    type Hcursor = *mut c_void;
    type Hbrush = *mut c_void;
    type Hicon = *mut c_void;
    type Hmenu = *mut c_void;
    type Wparam = usize;
    type Lparam = isize;
    type Lresult = isize;

    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    const WS_CLIPCHILDREN: u32 = 0x0200_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const CW_USEDEFAULT: c_int = -0x8000_0000;
    const SW_SHOW: c_int = 5;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const WM_CLOSE: u32 = 0x0010;
    const WM_SIZE: u32 = 0x0005;
    const GWLP_USERDATA: c_int = -21;
    const IDC_ARROW: usize = 32512;

    const EFF_EDIT_GET_RECT: i32 = 13;
    const EFF_EDIT_OPEN: i32 = 14;
    const EFF_EDIT_CLOSE: i32 = 15;
    const EFF_EDIT_IDLE: i32 = 19;

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct ERect {
        top: i16,
        left: i16,
        bottom: i16,
        right: i16,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult,
        cb_cls_extra: c_int,
        cb_wnd_extra: c_int,
        h_instance: Hinstance,
        h_icon: Hicon,
        h_cursor: Hcursor,
        hbr_background: Hbrush,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: Hicon,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> Hinstance;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: c_int,
            y: c_int,
            n_width: c_int,
            n_height: c_int,
            h_wnd_parent: Hwnd,
            h_menu: Hmenu,
            h_instance: Hinstance,
            lp_param: *mut c_void,
        ) -> Hwnd;
        fn AdjustWindowRectEx(lp_rect: *mut Rect, dw_style: u32, b_menu: c_int, dw_ex_style: u32) -> c_int;
        fn SetWindowPos(
            h_wnd: Hwnd,
            h_wnd_insert_after: Hwnd,
            x: c_int,
            y: c_int,
            cx: c_int,
            cy: c_int,
            u_flags: u32,
        ) -> c_int;
        fn ShowWindow(h_wnd: Hwnd, n_cmd_show: c_int) -> c_int;
        fn SetForegroundWindow(h_wnd: Hwnd) -> c_int;
        fn DestroyWindow(h_wnd: Hwnd) -> c_int;
        fn IsWindow(h_wnd: Hwnd) -> c_int;
        fn DefWindowProcW(h_wnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> Lresult;
        fn SetWindowLongPtrW(h_wnd: Hwnd, n_index: c_int, dw_new_long: isize) -> isize;
        fn GetWindowLongPtrW(h_wnd: Hwnd, n_index: c_int) -> isize;
        fn LoadCursorW(h_instance: Hinstance, lp_cursor_name: *const u16) -> Hcursor;
        fn GetClientRect(h_wnd: Hwnd, lp_rect: *mut Rect) -> c_int;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct WindowState {
        close_requested: AtomicBool,
        resized_w: std::sync::atomic::AtomicI32,
        resized_h: std::sync::atomic::AtomicI32,
        resize_pending: AtomicBool,
    }

    unsafe extern "system" fn editor_wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        wparam: Wparam,
        lparam: Lparam,
    ) -> Lresult {
        let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
        if !state_ptr.is_null() {
            let st = unsafe { &*state_ptr };
            if msg == WM_CLOSE {
                st.close_requested.store(true, Ordering::Release);
                return 0; // Let PrismDAW detach IPlugView / EFF_EDIT_CLOSE cleanly before DestroyWindow!
            } else if msg == WM_SIZE {
                let w = (lparam & 0xFFFF) as i32;
                let h = ((lparam >> 16) & 0xFFFF) as i32;
                if w > 0 && h > 0 {
                    st.resized_w.store(w, Ordering::Relaxed);
                    st.resized_h.store(h, Ordering::Relaxed);
                    st.resize_pending.store(true, Ordering::Release);
                }
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn ensure_window_class() -> Vec<u16> {
        static INIT: Once = Once::new();
        let class_name = to_wide("PrismDAW_VstEditorWindow");
        INIT.call_once(|| unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: editor_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: std::ptr::null_mut(),
                h_cursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW as *const u16),
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: std::ptr::null_mut(),
            };
            let _ = RegisterClassExW(&wc);
        });
        class_name
    }

    fn resize_hwnd_client(hwnd: Hwnd, client_w: i32, client_h: i32) {
        let mut r = Rect {
            left: 0,
            top: 0,
            right: client_w.max(200),
            bottom: client_h.max(150),
        };
        unsafe {
            AdjustWindowRectEx(&mut r, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, 0, 0);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    struct PrismPlugFrame {
        hwnd: Hwnd,
    }

    impl Class for PrismPlugFrame {
        type Interfaces = (IPlugFrame,);
    }

    impl IPlugFrameTrait for PrismPlugFrame {
        unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
            if new_size.is_null() {
                return vst3::Steinberg::kInvalidArgument;
            }
            let r = unsafe { *new_size };
            let w = (r.right - r.left).max(200);
            let h = (r.bottom - r.top).max(150);
            resize_hwnd_client(self.hwnd, w, h);
            if !view.is_null() {
                let mut vr = ViewRect {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                unsafe {
                    let _ = ((*(*view).vtbl).onSize)(view, &mut vr);
                }
            }
            kResultOk
        }
    }

    enum EditorInner {
        Vst3 {
            view: ComPtr<IPlugView>,
            _frame: ComWrapper<PrismPlugFrame>,
        },
        Vst2 {
            effect_addr: usize,
        },
    }

    /// A live floating native Win32 editor window hosting a VST3 or VST2 plugin GUI.
    pub struct NativeVstEditorWindow {
        hwnd: Hwnd,
        win_state: Box<WindowState>,
        handle: VstEditorHandle,
        inner: Option<EditorInner>,
    }

    impl NativeVstEditorWindow {
        pub fn open(handle: VstEditorHandle, title: &str) -> Result<Self> {
            if !handle.is_alive() {
                return Err(anyhow!("Plugin is not loaded yet"));
            }
            let class_name = ensure_window_class();
            let title_w = to_wide(title);
            let win_state = Box::new(WindowState {
                close_requested: AtomicBool::new(false),
                resized_w: std::sync::atomic::AtomicI32::new(0),
                resized_h: std::sync::atomic::AtomicI32::new(0),
                resize_pending: AtomicBool::new(false),
            });

            let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
            let mut init_rect = Rect {
                left: 0,
                top: 0,
                right: 900,
                bottom: 620,
            };
            unsafe {
                AdjustWindowRectEx(&mut init_rect, style, 0, 0);
            }

            let hwnd = unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title_w.as_ptr(),
                    style,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    init_rect.right - init_rect.left,
                    init_rect.bottom - init_rect.top,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    std::ptr::null_mut(),
                )
            };
            if hwnd.is_null() {
                return Err(anyhow!("Failed to create native Win32 editor window"));
            }
            unsafe {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    (&*win_state as *const WindowState) as isize,
                );
            }

            let inner = match &handle {
                VstEditorHandle::Vst3 { controller, .. } => {
                    let editor_str = b"editor\0";
                    let view_raw = unsafe {
                        controller.createView(editor_str.as_ptr() as *const i8)
                    };
                    let view = unsafe { ComPtr::<IPlugView>::from_raw(view_raw) }.ok_or_else(|| {
                        unsafe { DestroyWindow(hwnd) };
                        anyhow!("VST3 plugin returned no editor view")
                    })?;

                    let frame = ComWrapper::new(PrismPlugFrame { hwnd });
                    if let Some(frame_ref) = frame.as_com_ref::<IPlugFrame>() {
                        let _ = unsafe { view.setFrame(frame_ref.as_ptr()) };
                    }

                    let mut vr = ViewRect {
                        left: 0,
                        top: 0,
                        right: 900,
                        bottom: 620,
                    };
                    if unsafe { view.getSize(&mut vr) } == kResultOk {
                        let w = vr.right - vr.left;
                        let h = vr.bottom - vr.top;
                        if w >= 100 && h >= 80 {
                            resize_hwnd_client(hwnd, w, h);
                        }
                    }

                    let att = unsafe { view.attached(hwnd, kPlatformTypeHWND) };
                    if att != kResultOk {
                        unsafe {
                            let _ = view.setFrame(std::ptr::null_mut());
                            DestroyWindow(hwnd);
                        }
                        return Err(anyhow!("IPlugView::attached failed (tresult={att})"));
                    }

                    // Re-check size after attach (some plugins report true size only once attached!)
                    if unsafe { view.getSize(&mut vr) } == kResultOk {
                        let w = vr.right - vr.left;
                        let h = vr.bottom - vr.top;
                        if w >= 100 && h >= 80 {
                            resize_hwnd_client(hwnd, w, h);
                        }
                    }

                    unsafe {
                        ShowWindow(hwnd, SW_SHOW | (WS_VISIBLE as c_int & 0));
                        SetForegroundWindow(hwnd);
                    }

                    EditorInner::Vst3 {
                        view,
                        _frame: frame,
                    }
                }
                VstEditorHandle::Vst2 { effect_addr, .. } => {
                    let eff = *effect_addr as *mut c_void;
                    unsafe {
                        // Show host HWND first & call EFF_EDIT_OPEN before EFF_EDIT_GET_RECT
                        // (required by JUCE / EastWest Opus VST2 so it initializes cleanly!).
                        ShowWindow(hwnd, SW_SHOW);
                        let _ = crate::vst2::call_dispatcher(eff, EFF_EDIT_OPEN, 0, 0, hwnd, 0.0);
                        let mut erect_ptr: *mut ERect = std::ptr::null_mut();
                        let _ = crate::vst2::call_dispatcher(
                            eff,
                            EFF_EDIT_GET_RECT,
                            0,
                            0,
                            &mut erect_ptr as *mut *mut ERect as *mut c_void,
                            0.0,
                        );
                        if !erect_ptr.is_null() {
                            let er = &*erect_ptr;
                            let w = (er.right - er.left) as i32;
                            let h = (er.bottom - er.top) as i32;
                            if w >= 100 && h >= 80 {
                                resize_hwnd_client(hwnd, w, h);
                            }
                        }
                        SetForegroundWindow(hwnd);
                    }
                    EditorInner::Vst2 {
                        effect_addr: *effect_addr,
                    }
                }
                VstEditorHandle::Unsupported => {
                    unsafe { DestroyWindow(hwnd) };
                    return Err(anyhow!("Native editor not supported for this track"));
                }
            };

            Ok(Self {
                hwnd,
                win_state,
                handle,
                inner: Some(inner),
            })
        }

        pub fn bring_to_front(&self) {
            if !self.hwnd.is_null() && unsafe { IsWindow(self.hwnd) } != 0 {
                unsafe {
                    ShowWindow(self.hwnd, SW_SHOW);
                    SetForegroundWindow(self.hwnd);
                }
            }
        }

        /// Pump idle / resize notifications. Returns `false` when the user closed the window or the
        /// underlying plugin was unloaded.
        pub fn poll(&mut self) -> bool {
            if !self.handle.is_alive()
                || self.win_state.close_requested.load(Ordering::Acquire)
                || self.hwnd.is_null()
                || unsafe { IsWindow(self.hwnd) } == 0
            {
                return false;
            }

            if self.win_state.resize_pending.swap(false, Ordering::AcqRel) {
                let mut cr = Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                unsafe {
                    GetClientRect(self.hwnd, &mut cr);
                }
                if let Some(EditorInner::Vst3 { view, .. }) = &self.inner {
                    let mut vr = ViewRect {
                        left: 0,
                        top: 0,
                        right: (cr.right - cr.left).max(100),
                        bottom: (cr.bottom - cr.top).max(80),
                    };
                    unsafe {
                        let _ = view.onSize(&mut vr);
                    }
                }
            }

            if let Some(EditorInner::Vst2 { effect_addr }) = &self.inner {
                unsafe {
                    let _ = crate::vst2::call_dispatcher(
                        *effect_addr as *mut c_void,
                        EFF_EDIT_IDLE,
                        0,
                        0,
                        std::ptr::null_mut(),
                        0.0,
                    );
                }
            }

            true
        }

        pub fn capture_state(&self) -> Option<Vec<u8>> {
            self.handle.capture_state()
        }
    }

    impl Drop for NativeVstEditorWindow {
        fn drop(&mut self) {
            if let Some(inner) = self.inner.take() {
                if self.handle.is_alive() {
                    match inner {
                        EditorInner::Vst3 { view, .. } => unsafe {
                            let _ = view.removed();
                            let _ = view.setFrame(std::ptr::null_mut());
                        },
                        EditorInner::Vst2 { effect_addr } => unsafe {
                            let _ = crate::vst2::call_dispatcher(
                                effect_addr as *mut c_void,
                                EFF_EDIT_CLOSE,
                                0,
                                0,
                                std::ptr::null_mut(),
                                0.0,
                            );
                        },
                    }
                }
            }
            if !self.hwnd.is_null() && unsafe { IsWindow(self.hwnd) } != 0 {
                unsafe {
                    SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                    DestroyWindow(self.hwnd);
                }
            }
        }
    }
    /// Pump pending Win32 messages on the current STA thread (keeps JUCE / Opus / Kontakt GUIs
    /// responsive when hosted on the dedicated VST STA worker thread!).
    pub fn pump_win32_messages() {
        #[repr(C)]
        struct Msg {
            hwnd: Hwnd,
            message: u32,
            wparam: Wparam,
            lparam: Lparam,
            time: u32,
            pt_x: i32,
            pt_y: i32,
            lprivate: u32,
        }
        const PM_REMOVE: u32 = 0x0001;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn PeekMessageW(
                lp_msg: *mut Msg,
                h_wnd: Hwnd,
                w_msg_filter_min: u32,
                w_msg_filter_max: u32,
                w_remove_msg: u32,
            ) -> c_int;
            fn TranslateMessage(lp_msg: *const Msg) -> c_int;
            fn DispatchMessageW(lp_msg: *const Msg) -> Lresult;
        }
        let mut msg = Msg {
            hwnd: std::ptr::null_mut(),
            message: 0,
            wparam: 0,
            lparam: 0,
            time: 0,
            pt_x: 0,
            pt_y: 0,
            lprivate: 0,
        };
        let mut processed = 0;
        unsafe {
            while processed < 64
                && PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0
            {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                processed += 1;
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use win32_editor::{NativeVstEditorWindow, pump_win32_messages};

#[cfg(not(target_os = "windows"))]
pub fn pump_win32_messages() {}

// =================================================================================================
// Linux Proton-Bridged Floating Plugin Window Proxy
// =================================================================================================

#[cfg(target_os = "linux")]
mod linux_editor {
    use super::*;

    pub struct NativeVstEditorWindow {
        handle: VstEditorHandle,
        open: bool,
    }

    impl NativeVstEditorWindow {
        pub fn open(handle: VstEditorHandle, title: &str) -> Result<Self> {
            match &handle {
                VstEditorHandle::Proton {
                    port,
                    instance_id,
                    alive,
                } => {
                    if !alive.load(Ordering::Acquire) {
                        return Err(anyhow!("Proton VST plugin is not loaded"));
                    }
                    crate::proton_bridge::proton_open_editor(*port, *instance_id, title)?;
                    Ok(Self { handle, open: true })
                }
                _ => Err(anyhow!(
                    "Native Linux X11/Wayland editor UI is only supported for Proton-bridged Windows VSTs currently"
                )),
            }
        }

        pub fn bring_to_front(&self) {}

        pub fn poll(&mut self) -> bool {
            if !self.open || !self.handle.is_alive() {
                return false;
            }
            if let VstEditorHandle::Proton {
                port, instance_id, ..
            } = &self.handle
            {
                let still_open =
                    crate::proton_bridge::proton_poll_editor(*port, *instance_id).unwrap_or(false);
                if !still_open {
                    self.open = false;
                    return false;
                }
            }
            true
        }

        pub fn capture_state(&self) -> Option<Vec<u8>> {
            self.handle.capture_state()
        }
    }

    impl Drop for NativeVstEditorWindow {
        fn drop(&mut self) {
            if self.open && self.handle.is_alive() {
                if let VstEditorHandle::Proton {
                    port, instance_id, ..
                } = &self.handle
                {
                    let _ = crate::proton_bridge::proton_close_editor(*port, *instance_id);
                }
            }
            self.open = false;
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_editor::NativeVstEditorWindow;
