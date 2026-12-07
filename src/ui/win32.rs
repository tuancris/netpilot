use std::{cell::RefCell, mem, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, Shell::*, WindowsAndMessaging::*},
};

use super::view::{Action, Controller, TABS};
use crate::engine::Command;
use crate::sys::wide;

const TRAY: u32 = WM_APP + 1;
const TAB: u16 = 100;
const BUTTON: u16 = 200;
const OPEN: u16 = 300;
const QUIT: u16 = 301;
const TAB_CHANGE: u32 = (-551_i32) as u32;
const CONTROL_COUNT: usize = 7;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

struct App {
    window: HWND,
    tabs: HWND,
    title: HWND,
    body: HWND,
    buttons: [HWND; CONTROL_COUNT],
    font: HFONT,
    heading_font: HFONT,
    tray: NOTIFYICONDATAW,
    tray_ready: bool,
    actions: Vec<Action>,
    controller: Controller,
    visible: bool,
    smoke: bool,
    smoke_step: usize,
    notice_id: u64,
    taskbar_created: u32,
    body_text: String,
}

impl App {
    unsafe fn create(window: HWND, hidden: bool, smoke: bool, icon: HICON) -> Self {
        let tabs = child(window, "SysTabControl32", WS_TABSTOP | WS_CLIPSIBLINGS, TAB);
        for (index, label) in TABS.iter().enumerate() {
            let mut name = wide(label);
            let mut item: TCITEMW = mem::zeroed();
            item.mask = TCIF_TEXT;
            item.pszText = name.as_mut_ptr();
            SendMessageW(tabs, TCM_INSERTITEMW, index, &item as *const _ as isize);
        }
        let title = child(window, "STATIC", WS_CLIPSIBLINGS, 0);
        let body = child(
            window,
            "EDIT",
            WS_TABSTOP
                | WS_VSCROLL
                | WS_CLIPSIBLINGS
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_READONLY as u32,
            0,
        );
        SendMessageW(body, EM_SETMARGINS, 3, 12 | (12 << 16));
        let buttons = std::array::from_fn(|i| {
            child(
                window,
                "BUTTON",
                WS_TABSTOP | WS_CLIPSIBLINGS,
                BUTTON + i as u16,
            )
        });
        let mut tray: NOTIFYICONDATAW = mem::zeroed();
        tray.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
        tray.hWnd = window;
        tray.uID = 1;
        tray.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        tray.uCallbackMessage = TRAY;
        tray.hIcon = icon;
        copy_wide(&mut tray.szTip, "NetPilot");
        let mut app = Self {
            window,
            tabs,
            title,
            body,
            buttons,
            font: null_mut(),
            heading_font: null_mut(),
            tray,
            tray_ready: false,
            actions: Vec::new(),
            controller: Controller::new(!hidden, smoke),
            visible: !hidden,
            smoke,
            smoke_step: 0,
            notice_id: 0,
            taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            body_text: String::new(),
        };
        if !smoke {
            app.add_tray();
        }
        app.refresh_fonts();
        app.render();
        app
    }

    unsafe fn add_tray(&mut self) {
        self.tray_ready = Shell_NotifyIconW(NIM_ADD, &self.tray) != 0;
    }

    unsafe fn refresh_fonts(&mut self) {
        let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(self.window).max(96);
        let font = make_font(14, dpi, 400);
        let heading = make_font(24, dpi, 600);
        for handle in [self.tabs, self.body].into_iter().chain(self.buttons) {
            SendMessageW(handle, WM_SETFONT, font as usize, 1);
        }
        SendMessageW(self.title, WM_SETFONT, heading as usize, 1);
        for old in [self.font, self.heading_font] {
            if !old.is_null() {
                DeleteObject(old);
            }
        }
        self.font = font;
        self.heading_font = heading;
    }

    unsafe fn layout(&self) {
        let mut bounds: RECT = mem::zeroed();
        GetClientRect(self.window, &mut bounds);
        let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(self.window).max(96);
        let px = |n: i32| n * dpi as i32 / 96;
        let w = bounds.right;
        let h = bounds.bottom;
        MoveWindow(self.tabs, px(14), px(14), (w - px(28)).max(0), px(30), 1);
        MoveWindow(self.title, px(20), px(52), (w - px(40)).max(0), px(32), 1);
        MoveWindow(
            self.body,
            px(20),
            px(92),
            (w - px(40)).max(0),
            (h - px(145)).max(0),
            1,
        );
        let count = self.actions.len().max(1) as i32;
        let button_w = ((w - px(40) - px(6) * (count - 1)) / count).clamp(px(65), px(156));
        for (i, &button) in self.buttons.iter().enumerate() {
            MoveWindow(
                button,
                px(20) + (button_w + px(6)) * i as i32,
                h - px(42),
                button_w,
                px(28),
                1,
            );
        }
    }

    unsafe fn render(&mut self) {
        let view = self.controller.view();
        SetWindowTextW(self.title, wide(view.heading).as_ptr());
        if self.body_text != view.body {
            let first = SendMessageW(self.body, EM_GETFIRSTVISIBLELINE, 0, 0);
            let mut selection = (0u32, 0u32);
            SendMessageW(
                self.body,
                EM_GETSEL,
                &mut selection.0 as *mut _ as usize,
                &mut selection.1 as *mut _ as isize,
            );
            SetWindowTextW(self.body, wide(view.body.replace('\n', "\r\n")).as_ptr());
            SendMessageW(
                self.body,
                EM_SETSEL,
                selection.0 as usize,
                selection.1 as isize,
            );
            SendMessageW(self.body, EM_LINESCROLL, 0, first);
            self.body_text = view.body;
        }
        self.actions = view.buttons.iter().map(|b| b.1).collect();
        for (index, &button) in self.buttons.iter().enumerate() {
            let label = view.buttons.get(index);
            if let Some(b) = label {
                SetWindowTextW(button, wide(&b.0).as_ptr());
            }
            ShowWindow(button, if label.is_some() { SW_SHOWNA } else { SW_HIDE });
        }
        self.layout();
    }

    unsafe fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        self.controller.engine.send(Command::Visible(visible));
        ShowWindow(self.window, if visible { SW_RESTORE } else { SW_HIDE });
        if visible {
            SetForegroundWindow(self.window);
            self.layout();
            self.render();
        }
    }

    unsafe fn balloon(&self, title: &str, message: &str) {
        if !self.tray_ready {
            return;
        }
        let mut info = self.tray;
        info.uFlags = NIF_INFO;
        info.dwInfoFlags = NIIF_INFO;
        copy_wide(&mut info.szInfoTitle, title);
        copy_wide(&mut info.szInfo, message);
        Shell_NotifyIconW(NIM_MODIFY, &info);
    }

    unsafe fn timer(&mut self) {
        let changed = self.controller.poll(self.smoke);
        if let Some(message) = self.controller.update_notice.take() {
            self.balloon("NetPilot update", &message);
        }
        if let Some(n) = &self.controller.snapshot.notice {
            if n.id != self.notice_id {
                self.notice_id = n.id;
                if self.controller.snapshot.settings.notifications {
                    self.balloon(&n.title, &n.body);
                }
            }
        }
        if self.smoke {
            if self.smoke_step >= TABS.len() {
                PostMessageW(self.window, WM_CLOSE, 0, 0);
                return;
            }
            self.controller.tab = self.smoke_step;
            SendMessageW(self.tabs, TCM_SETCURSEL, self.smoke_step, 0);
            self.body_text.clear();
            self.smoke_step += 1;
            self.render();
        } else if changed && self.visible {
            self.render();
        }
    }

    unsafe fn tray_menu(&mut self) {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(
            menu,
            MF_STRING,
            OPEN as usize,
            wide("Open NetPilot").as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING,
            QUIT as usize,
            wide("Quit NetPilot").as_ptr(),
        );
        let mut point: POINT = mem::zeroed();
        GetCursorPos(&mut point);
        SetForegroundWindow(self.window);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            self.window,
            null_mut(),
        ) as u16;
        DestroyMenu(menu);
        if selected == OPEN {
            self.set_visible(true);
        }
        if selected == QUIT {
            PostMessageW(self.window, WM_COMMAND, QUIT as usize, 0);
        }
    }

    unsafe fn quit(&self) {
        if self
            .controller
            .snapshot
            .task
            .as_ref()
            .is_some_and(|task| task.kind == crate::engine::TaskKind::FindFastest)
        {
            self.controller.engine.send(Command::Cancel);
            MessageBoxW(self.window, wide("NetPilot is restoring your Wi-Fi after the test. Wait for the result, then quit.").as_ptr(),
                wide("NetPilot").as_ptr(), MB_OK | MB_ICONINFORMATION);
            return;
        }
        self.controller.engine.send(Command::Quit);
        if self.tray_ready {
            Shell_NotifyIconW(NIM_DELETE, &self.tray);
        }
        PostQuitMessage(0);
    }
}

unsafe fn child(parent: HWND, class: &str, style: u32, id: u16) -> HWND {
    CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide("").as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        0,
        0,
        0,
        0,
        parent,
        id as usize as HMENU,
        GetModuleHandleW(std::ptr::null()),
        null_mut(),
    )
}

unsafe fn make_font(size: i32, dpi: u32, weight: i32) -> HFONT {
    CreateFontW(
        -size * dpi as i32 / 96,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide("Segoe UI").as_ptr(),
    )
}

fn copy_wide(dest: &mut [u16], value: &str) {
    dest.fill(0);
    let max = dest.len() - 1;
    for (slot, value) in dest[..max].iter_mut().zip(value.encode_utf16()) {
        *slot = value;
    }
}

unsafe extern "system" fn procedure(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let handled = APP.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        let app = slot.as_mut()?;
        match msg {
            WM_SIZE => app.layout(),
            WM_DPICHANGED => {
                let r = &*(l as *const RECT);
                SetWindowPos(
                    window,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app.refresh_fonts();
                app.layout();
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(l as *mut MINMAXINFO);
                let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(window).max(96) as i32;
                info.ptMinTrackSize.x = 760 * dpi / 96;
                info.ptMinTrackSize.y = 455 * dpi / 96;
            }
            WM_TIMER => app.timer(),
            WM_CLOSE
                if !app.smoke
                    && app.tray_ready
                    && app.controller.snapshot.settings.close_to_tray =>
            {
                app.set_visible(false)
            }
            WM_CLOSE | WM_DESTROY => app.quit(),
            WM_ENDSESSION if w != 0 => app.quit(),
            WM_NOTIFY => {
                let n = &*(l as *const NMHDR);
                if n.idFrom != TAB as usize || n.code != TAB_CHANGE {
                    return None;
                }
                let selected = SendMessageW(app.tabs, TCM_GETCURSEL, 0, 0);
                if (0..TABS.len() as isize).contains(&selected) {
                    app.controller.tab = selected as usize;
                    app.body_text.clear();
                    app.render();
                }
            }
            WM_COMMAND if w as u16 == QUIT => app.quit(),
            WM_COMMAND
                if (BUTTON..BUTTON + CONTROL_COUNT as u16).contains(&(w as u16))
                    && w >> 16 == 0 =>
            {
                if let Some(action) = app.actions.get((w as u16 - BUTTON) as usize).copied() {
                    let approved = app.controller.confirmation(action).is_none_or(|q| {
                        MessageBoxW(
                            window,
                            wide(q).as_ptr(),
                            wide("NetPilot").as_ptr(),
                            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
                        ) == IDYES
                    });
                    if approved {
                        app.controller.act(action);
                        app.render();
                    }
                }
            }
            TRAY => match l as u32 {
                WM_LBUTTONUP | NIN_BALLOONUSERCLICK => app.set_visible(true),
                WM_RBUTTONUP | WM_CONTEXTMENU => app.tray_menu(),
                _ => {}
            },
            message if message != 0 && message == app.taskbar_created && !app.smoke => {
                app.add_tray()
            }
            _ => return None,
        }
        Some(0)
    });
    handled.unwrap_or_else(|| DefWindowProcW(window, msg, w, l))
}

pub fn run(hidden: bool, smoke: bool) -> Result<(), String> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide(if smoke {
            "NetPilotSmoke"
        } else {
            "NetPilotWindow"
        });
        if !smoke {
            let existing = FindWindowW(class.as_ptr(), std::ptr::null());
            if !existing.is_null() {
                if !hidden {
                    PostMessageW(existing, TRAY, 0, WM_LBUTTONUP as isize);
                }
                return Ok(());
            }
        }
        let controls = INITCOMMONCONTROLSEX {
            dwSize: mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_TAB_CLASSES,
        };
        InitCommonControlsEx(&controls);
        let mut icon = LoadIconW(instance, 1usize as *const u16);
        if icon.is_null() {
            icon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let wc = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
            lpszClassName: class.as_ptr(),
            ..mem::zeroed()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut area: RECT = mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        let width = 920.min(area.right - area.left).max(400);
        let height = 620.min(area.bottom - area.top).max(320);
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            wide("NetPilot").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            area.left + (area.right - area.left - width) / 2,
            area.top + (area.bottom - area.top - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        if window.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let app = App::create(window, hidden, smoke, icon);
        let visible = !hidden || !app.tray_ready;
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        if visible {
            ShowWindow(window, SW_SHOW);
        }
        SetTimer(window, 1, if smoke { 250 } else { 600 }, None);
        let mut message: MSG = mem::zeroed();
        loop {
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                -1 => return Err(std::io::Error::last_os_error().to_string()),
                0 => break,
                _ => {
                    if IsDialogMessageW(window, &message) == 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        }
        KillTimer(window, 1);
        let app = APP
            .with(|slot| slot.borrow_mut().take())
            .expect("initialized window");
        DestroyWindow(window);
        DeleteObject(app.font);
        DeleteObject(app.heading_font);
    }
    Ok(())
}
