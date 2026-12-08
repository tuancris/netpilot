//! The Windows interface: one window, painted entirely by NetPilot.
//!
//! Shapes go through GDI+ (anti-aliased), text through GDI (ClearType), into
//! a back buffer that is copied to the screen in one blit. There are no child
//! controls, so the window stays a single HWND and a few MB of memory.
//!
//! The view is rebuilt from the engine snapshot on every paint. Clickable
//! areas are collected while painting and hit-tested on mouse input.

#![allow(
    clippy::too_many_arguments,
    clippy::type_complexity,
    clippy::manual_dangling_ptr
)]

use std::{cell::RefCell, mem, ptr::null_mut, time::Instant};

use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*, GdiPlus as gp},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
            VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_TAB,
        },
        Shell::*,
        WindowsAndMessaging::*,
    },
};

use super::view::{language_name, tabs, Action, Controller};
use crate::{
    diagnose::Level,
    engine::{Command, Snapshot, TaskKind},
    i18n::tr,
    model::{Band, Kind, NetError},
    settings::{Language, Mode},
    store::EventKind,
    sys::wide,
    updates,
};

const TRAY: u32 = WM_APP + 1;
const OPEN: u16 = 300;
const QUIT: u16 = 301;
const POLL_TIMER: usize = 1;
const ANIM_TIMER: usize = 2;
const POLL_VISIBLE_MS: u32 = 500;
const POLL_HIDDEN_MS: u32 = 2000;
const WM_MOUSELEAVE: u32 = 0x02A3;

// ----- design tokens ---------------------------------------------------------------

const BG: u32 = 0xFF0D1016;
const SIDEBAR: u32 = 0xFF11141C;
const CARD: u32 = 0xFF161A23;
const CARD_HI: u32 = 0xFF1B202B;
const BORDER: u32 = 0xFF242A36;
const TRACK: u32 = 0xFF232836;
const TEXT: u32 = 0xFFE9ECF2;
const TEXT2: u32 = 0xFFB4BBCB;
const MUTED: u32 = 0xFF8089A0;
const DIM: u32 = 0xFF5A6276;
const ACCENT: u32 = 0xFF4F8DFF;
const ACCENT2: u32 = 0xFF22D3EE;
const GOOD: u32 = 0xFF34D399;
const WARN: u32 = 0xFFFBBF24;
const BAD: u32 = 0xFFF87171;
const VIOLET: u32 = 0xFFA78BFA;

const SIDEBAR_W: f32 = 236.0;
const HEADER_H: f32 = 92.0;
const PAD: f32 = 32.0;
const GAP: f32 = 16.0;
const MAX_CONTENT: f32 = 1240.0;

// Segoe Fluent Icons / Segoe MDL2 Assets code points.
const I_HOME: char = '\u{E80F}';
const I_WIFI: char = '\u{E701}';
const I_ETHERNET: char = '\u{E839}';
const I_HEALTH: char = '\u{E95E}';
const I_HISTORY: char = '\u{E81C}';
const I_SETTINGS: char = '\u{E713}';
const I_REFRESH: char = '\u{E72C}';
const I_BOLT: char = '\u{E945}';
const I_SPEED: char = '\u{EC4A}';
const I_DOWN: char = '\u{E896}';
const I_UP: char = '\u{E898}';
const I_GLOBE: char = '\u{E774}';
const I_ROUTER: char = '\u{E968}';
const I_PULSE: char = '\u{E9D2}';
const I_DNS: char = '\u{E71B}';
const I_LOSS: char = '\u{E9D9}';
const I_TRAFFIC: char = '\u{E8CB}';
const I_CHECK: char = '\u{E73E}';
const I_INFO: char = '\u{E946}';
const I_WARN: char = '\u{E7BA}';
const I_ERROR: char = '\u{EA39}';
const I_BULB: char = '\u{EA80}';
const I_VPN: char = '\u{E705}';
const I_TIMER: char = '\u{E916}';
const I_LOCATION: char = '\u{E81D}';
const I_LINK: char = '\u{E8A7}';
const I_SYNC: char = '\u{E895}';
const I_SHIELD: char = '\u{EA18}';

const NAV_ICONS: [char; 6] = [I_HOME, I_WIFI, I_ETHERNET, I_HEALTH, I_HISTORY, I_SETTINGS];
/// Screenshot file names (`NETPILOT_CAPTURE`), the same in every language.
const CAPTURE_NAMES: [&str; 6] = [
    "overview",
    "wifi",
    "interfaces",
    "diagnostics",
    "history",
    "settings",
];

fn subtitles() -> [&'static str; 6] {
    [
        tr!(
            "Live quality of your connection",
            "Chất lượng kết nối theo thời gian thực"
        ),
        tr!(
            "Nearby access points, ranked by predicted speed",
            "Các điểm truy cập xung quanh, xếp theo tốc độ dự đoán"
        ),
        tr!("Network adapters and addresses", "Card mạng và địa chỉ"),
        tr!(
            "What is slowing your connection down, in plain words",
            "Điều gì đang làm chậm kết nối, giải thích dễ hiểu"
        ),
        tr!(
            "Speed tests and everything NetPilot changed",
            "Các lần đo tốc độ và mọi thay đổi của NetPilot"
        ),
        tr!(
            "Switching, language, startup and updates",
            "Chuyển AP, ngôn ngữ, khởi động và cập nhật"
        ),
    ]
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

// ----- geometry and painting ---------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct R {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl R {
    fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    fn inset(&self, dx: f32, dy: f32) -> R {
        R::new(
            self.x + dx,
            self.y + dy,
            (self.w - 2.0 * dx).max(0.0),
            (self.h - 2.0 * dy).max(0.0),
        )
    }
}

fn colorref(argb: u32) -> COLORREF {
    ((argb & 0xFF) << 16) | (argb & 0xFF00) | ((argb >> 16) & 0xFF)
}

fn alpha(argb: u32, a: u8) -> u32 {
    (argb & 0x00FF_FFFF) | (u32::from(a) << 24)
}

/// Mix two opaque colors; `t` = 0 gives `a`.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| {
        let x = ((a >> shift) & 0xFF) as f32;
        let y = ((b >> shift) & 0xFF) as f32;
        ((x + (y - x) * t).round() as u32) << shift
    };
    0xFF00_0000 | ch(16) | ch(8) | ch(0)
}

#[derive(Default)]
struct Fonts {
    body: HFONT,
    body_bold: HFONT,
    small: HFONT,
    small_bold: HFONT,
    caption: HFONT,
    h2: HFONT,
    h1: HFONT,
    value: HFONT,
    hero: HFONT,
    score: HFONT,
    icon: HFONT,
    icon_small: HFONT,
    icon_big: HFONT,
}

impl Fonts {
    unsafe fn create(dpi: u32) -> Fonts {
        let text = if font_available("Segoe UI Variable Text") {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        };
        let display = if font_available("Segoe UI Variable Display") {
            "Segoe UI Variable Display"
        } else {
            "Segoe UI"
        };
        let icons = if font_available("Segoe Fluent Icons") {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        };
        let f = |size: f32, weight: i32, face: &str| make_font(size, dpi, weight, face);
        Fonts {
            body: f(14.0, 400, text),
            body_bold: f(14.0, 600, text),
            small: f(12.5, 400, text),
            small_bold: f(12.5, 600, text),
            caption: f(11.5, 600, text),
            h2: f(16.0, 600, display),
            h1: f(26.0, 600, display),
            value: f(28.0, 600, display),
            hero: f(30.0, 700, display),
            score: f(46.0, 700, display),
            icon: f(16.0, 400, icons),
            icon_small: f(12.0, 400, icons),
            icon_big: f(20.0, 400, icons),
        }
    }

    unsafe fn delete(&self) {
        for font in [
            self.body,
            self.body_bold,
            self.small,
            self.small_bold,
            self.caption,
            self.h2,
            self.h1,
            self.value,
            self.hero,
            self.score,
            self.icon,
            self.icon_small,
            self.icon_big,
        ] {
            if !font.is_null() {
                DeleteObject(font);
            }
        }
    }
}

unsafe extern "system" fn found_font(
    _: *const LOGFONTW,
    _: *const TEXTMETRICW,
    _: u32,
    l: LPARAM,
) -> i32 {
    *(l as *mut bool) = true;
    0
}

unsafe fn font_available(name: &str) -> bool {
    let dc = GetDC(null_mut());
    let mut logfont: LOGFONTW = mem::zeroed();
    logfont.lfCharSet = DEFAULT_CHARSET;
    for (slot, ch) in logfont
        .lfFaceName
        .iter_mut()
        .take(31)
        .zip(name.encode_utf16())
    {
        *slot = ch;
    }
    let mut found = false;
    EnumFontFamiliesExW(
        dc,
        &logfont,
        Some(found_font),
        &mut found as *mut bool as LPARAM,
        0,
    );
    ReleaseDC(null_mut(), dc);
    found
}

unsafe fn make_font(size: f32, dpi: u32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -(size * dpi as f32 / 96.0).round() as i32,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_TT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
}

/// One frame's drawing surface.
struct P {
    dc: HDC,
    g: *mut gp::GpGraphics,
    s: f32,
}

impl P {
    fn d(&self, v: f32) -> f32 {
        v * self.s
    }

    unsafe fn round_path(r: R, radius: f32) -> *mut gp::GpPath {
        let mut path = null_mut();
        gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.5);
        let d = radius * 2.0;
        gp::GdipAddPathArc(path, r.x, r.y, d, d, 180.0, 90.0);
        gp::GdipAddPathArc(path, r.right() - d, r.y, d, d, 270.0, 90.0);
        gp::GdipAddPathArc(path, r.right() - d, r.bottom() - d, d, d, 0.0, 90.0);
        gp::GdipAddPathArc(path, r.x, r.bottom() - d, d, d, 90.0, 90.0);
        gp::GdipClosePathFigure(path);
        path
    }

    unsafe fn fill(&self, r: R, radius: f32, color: u32) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let mut brush = null_mut();
        gp::GdipCreateSolidFill(color, &mut brush);
        if radius <= 0.0 {
            gp::GdipFillRectangle(self.g, brush.cast(), r.x, r.y, r.w, r.h);
        } else {
            let path = Self::round_path(r, radius);
            gp::GdipFillPath(self.g, brush.cast(), path);
            gp::GdipDeletePath(path);
        }
        gp::GdipDeleteBrush(brush.cast());
    }

    unsafe fn stroke(&self, r: R, radius: f32, color: u32, width: f32) {
        let half = width / 2.0;
        let path = Self::round_path(r.inset(half, half), radius - half);
        let mut pen = null_mut();
        gp::GdipCreatePen1(color, width, gp::UnitPixel, &mut pen);
        gp::GdipDrawPath(self.g, pen, path);
        gp::GdipDeletePen(pen);
        gp::GdipDeletePath(path);
    }

    unsafe fn gradient_brush(r: R, from: u32, to: u32, vertical: bool) -> *mut gp::GpLineGradient {
        let a = gp::PointF {
            X: r.x - 1.0,
            Y: r.y - 1.0,
        };
        let b = if vertical {
            gp::PointF {
                X: r.x - 1.0,
                Y: r.bottom() + 1.0,
            }
        } else {
            gp::PointF {
                X: r.right() + 1.0,
                Y: r.bottom() + 1.0,
            }
        };
        let mut brush = null_mut();
        gp::GdipCreateLineBrush(&a, &b, from, to, gp::WrapModeTileFlipXY, &mut brush);
        brush
    }

    unsafe fn fill_gradient(&self, r: R, radius: f32, from: u32, to: u32, vertical: bool) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let brush = Self::gradient_brush(r, from, to, vertical);
        let path = Self::round_path(r, radius);
        gp::GdipFillPath(self.g, brush.cast(), path);
        gp::GdipDeletePath(path);
        gp::GdipDeleteBrush(brush.cast());
    }

    unsafe fn circle(&self, cx: f32, cy: f32, radius: f32, color: u32) {
        let mut brush = null_mut();
        gp::GdipCreateSolidFill(color, &mut brush);
        gp::GdipFillEllipse(
            self.g,
            brush.cast(),
            cx - radius,
            cy - radius,
            radius * 2.0,
            radius * 2.0,
        );
        gp::GdipDeleteBrush(brush.cast());
    }

    /// Arc stroke with round caps. Angles in degrees, clockwise from 3 o'clock.
    unsafe fn arc(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        start: f32,
        sweep: f32,
        width: f32,
        from: u32,
        to: u32,
    ) {
        if sweep.abs() < 0.1 {
            return;
        }
        let mut pen = null_mut();
        let bounds = R::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0);
        let brush = Self::gradient_brush(bounds, from, to, false);
        gp::GdipCreatePen2(brush.cast(), width, gp::UnitPixel, &mut pen);
        gp::GdipSetPenStartCap(pen, gp::LineCapRound);
        gp::GdipSetPenEndCap(pen, gp::LineCapRound);
        gp::GdipDrawArc(
            self.g, pen, bounds.x, bounds.y, bounds.w, bounds.h, start, sweep,
        );
        gp::GdipDeletePen(pen);
        gp::GdipDeleteBrush(brush.cast());
    }

    unsafe fn clip(&self, r: Option<R>) {
        match r {
            Some(r) => {
                gp::GdipSetClipRect(self.g, r.x, r.y, r.w, r.h, gp::CombineModeReplace);
                SelectClipRgn(self.dc, null_mut());
                IntersectClipRect(
                    self.dc,
                    r.x as i32,
                    r.y as i32,
                    r.right().ceil() as i32,
                    r.bottom().ceil() as i32,
                );
            }
            None => {
                gp::GdipResetClip(self.g);
                SelectClipRgn(self.dc, null_mut());
            }
        }
    }

    unsafe fn text(&self, text: &str, r: R, font: HFONT, color: u32, flags: u32) {
        if text.is_empty() || r.w <= 0.0 {
            return;
        }
        let mut wtext: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT {
            left: r.x.round() as i32,
            top: r.y.round() as i32,
            right: r.right().round() as i32,
            bottom: r.bottom().round() as i32,
        };
        SelectObject(self.dc, font);
        SetTextColor(self.dc, colorref(color));
        DrawTextW(
            self.dc,
            wtext.as_mut_ptr(),
            wtext.len() as i32,
            &mut rect,
            flags | DT_NOPREFIX,
        );
    }

    /// Single line, vertically centred, cut with an ellipsis.
    unsafe fn label(&self, text: &str, r: R, font: HFONT, color: u32) {
        self.text(
            text,
            r,
            font,
            color,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    unsafe fn label_right(&self, text: &str, r: R, font: HFONT, color: u32) {
        self.text(
            text,
            r,
            font,
            color,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    unsafe fn centered(&self, text: &str, r: R, font: HFONT, color: u32) {
        self.text(text, r, font, color, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }

    unsafe fn glyph(&self, ch: char, r: R, font: HFONT, color: u32) {
        let mut buffer = [0u8; 4];
        self.centered(ch.encode_utf8(&mut buffer), r, font, color);
    }

    unsafe fn paragraph(&self, text: &str, r: R, font: HFONT, color: u32) {
        self.text(text, r, font, color, DT_LEFT | DT_WORDBREAK);
    }

    unsafe fn width(&self, text: &str, font: HFONT) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let wtext: Vec<u16> = text.encode_utf16().collect();
        SelectObject(self.dc, font);
        let mut size: SIZE = mem::zeroed();
        GetTextExtentPoint32W(self.dc, wtext.as_ptr(), wtext.len() as i32, &mut size);
        size.cx as f32
    }

    unsafe fn height(&self, text: &str, width: f32, font: HFONT) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut wtext: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width.max(1.0) as i32,
            bottom: 0,
        };
        SelectObject(self.dc, font);
        DrawTextW(
            self.dc,
            wtext.as_mut_ptr(),
            wtext.len() as i32,
            &mut rect,
            DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
        );
        rect.bottom as f32
    }
}

// ----- interaction -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Nav(usize),
    Act(Action),
    ModalOk,
    ModalCancel,
    Thumb,
}

struct Zone {
    r: R,
    hit: Hit,
    /// Lies in the scrolling content and is only live inside the viewport.
    content: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Primary,
    Secondary,
}

struct Modal {
    title: String,
    message: String,
    confirm: String,
    action: Action,
}

struct App {
    window: HWND,
    controller: Controller,
    fonts: Fonts,
    dpi: u32,
    buffer: (HDC, HBITMAP, i32, i32),
    zones: Vec<Zone>,
    viewport: R,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    tracking: bool,
    scroll: f32,
    scroll_target: f32,
    content_h: f32,
    drag: Option<(f32, f32)>,
    score_shown: f32,
    spin: f32,
    animating: bool,
    modal: Option<Modal>,
    toast: Option<(String, Instant)>,
    autostart: bool,
    icon: HICON,
    logo: (i32, HICON),
    tray: NOTIFYICONDATAW,
    tray_ready: bool,
    visible: bool,
    smoke: bool,
    smoke_step: usize,
    capture: Option<std::path::PathBuf>,
    notice_id: u64,
    taskbar_created: u32,
    /// Poll ticks since the window was hidden (memory is trimmed on a schedule).
    hidden_ticks: u32,
}

impl App {
    unsafe fn create(
        window: HWND,
        hidden: bool,
        smoke: bool,
        icon: HICON,
        small_icon: HICON,
    ) -> Self {
        let mut tray: NOTIFYICONDATAW = mem::zeroed();
        tray.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
        tray.hWnd = window;
        tray.uID = 1;
        tray.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        tray.uCallbackMessage = TRAY;
        tray.hIcon = small_icon;
        copy_wide(&mut tray.szTip, "NetPilot");
        let dpi = GetDpiForWindow(window).max(96);
        let controller = Controller::new(!hidden, smoke);
        let mut app = Self {
            window,
            score_shown: 0.0,
            controller,
            fonts: Fonts::create(dpi),
            dpi,
            buffer: (null_mut(), null_mut(), 0, 0),
            zones: Vec::new(),
            viewport: R::default(),
            hover: None,
            pressed: None,
            tracking: false,
            scroll: 0.0,
            scroll_target: 0.0,
            content_h: 0.0,
            drag: None,
            spin: 0.0,
            animating: false,
            modal: None,
            toast: None,
            autostart: crate::sys::autostart(),
            icon,
            logo: (0, null_mut()),
            tray,
            tray_ready: false,
            visible: !hidden,
            smoke,
            smoke_step: 0,
            capture: std::env::var_os("NETPILOT_CAPTURE")
                .map(Into::into)
                .filter(|_| smoke),
            notice_id: 0,
            taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            hidden_ticks: 0,
        };
        if !smoke {
            app.add_tray();
        }
        app
    }

    fn s(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    unsafe fn add_tray(&mut self) {
        self.tray_ready = Shell_NotifyIconW(NIM_ADD, &self.tray) != 0;
    }

    unsafe fn invalidate(&self) {
        InvalidateRect(self.window, std::ptr::null(), 0);
    }

    unsafe fn set_dpi(&mut self, dpi: u32) {
        self.fonts.delete();
        self.dpi = dpi.max(96);
        self.fonts = Fonts::create(self.dpi);
        if !self.logo.1.is_null() {
            DestroyIcon(self.logo.1);
            self.logo = (0, null_mut());
        }
        self.invalidate();
    }

    fn snapshot(&self) -> &Snapshot {
        &self.controller.snapshot
    }

    fn busy(&self) -> bool {
        let s = self.snapshot();
        s.task.is_some()
            || s.scanning
            || self.controller.installing()
            || self.controller.checking_update()
    }

    fn score_target(&self) -> f32 {
        self.snapshot().score.map_or(0.0, |s| s.value as f32)
    }

    /// Start or stop the 60 fps timer depending on what is moving.
    unsafe fn update_animation(&mut self) {
        let moving = self.visible
            && ((self.scroll - self.scroll_target).abs() > 0.5
                || (self.score_shown - self.score_target()).abs() > 0.3
                || self.busy()
                || self.toast.is_some());
        if moving != self.animating {
            self.animating = moving;
            if moving {
                SetTimer(self.window, ANIM_TIMER, 16, None);
            } else {
                KillTimer(self.window, ANIM_TIMER);
            }
        }
    }

    unsafe fn animate(&mut self) {
        self.scroll += (self.scroll_target - self.scroll) * 0.28;
        if (self.scroll - self.scroll_target).abs() <= 0.5 {
            self.scroll = self.scroll_target;
        }
        let target = self.score_target();
        self.score_shown += (target - self.score_shown) * 0.12;
        if (self.score_shown - target).abs() <= 0.3 {
            self.score_shown = target;
        }
        self.spin = (self.spin + 7.0) % 360.0;
        if self
            .toast
            .as_ref()
            .is_some_and(|t| t.1.elapsed().as_secs_f32() > 3.6)
        {
            self.toast = None;
        }
        self.invalidate();
        self.update_animation();
    }

    fn max_scroll(&self) -> f32 {
        (self.content_h - self.viewport.h).max(0.0)
    }

    unsafe fn scroll_by(&mut self, delta: f32) {
        self.scroll_target = (self.scroll_target + delta).clamp(0.0, self.max_scroll());
        self.update_animation();
    }

    unsafe fn go(&mut self, tab: usize) {
        if self.controller.tab != tab {
            self.controller.tab = tab;
            self.scroll = 0.0;
            self.scroll_target = 0.0;
        }
        if tab == 5 {
            self.autostart = crate::sys::autostart();
        }
        self.invalidate();
    }

    unsafe fn toast(&mut self, text: String) {
        self.toast = Some((text, Instant::now()));
        self.update_animation();
    }

    unsafe fn run(&mut self, action: Action) {
        if let Some(message) = self.controller.confirmation(action) {
            let (title, confirm) = match action {
                Action::Speed => (
                    tr!("Run a speed test?", "Đo tốc độ?"),
                    tr!("Run test", "Bắt đầu đo"),
                ),
                Action::Find => (
                    tr!("Find the fastest access point?", "Tìm AP nhanh nhất?"),
                    tr!("Start", "Bắt đầu"),
                ),
                Action::Connect(_) => (
                    tr!("Switch access point?", "Chuyển AP?"),
                    tr!("Switch", "Chuyển"),
                ),
                Action::Install => (
                    tr!("Install the update?", "Cài đặt bản cập nhật?"),
                    tr!("Install and restart", "Cài đặt và khởi động lại"),
                ),
                _ => (
                    tr!("Turn on automatic switching?", "Bật tự động chuyển AP?"),
                    tr!("Turn on", "Bật"),
                ),
            };
            self.modal = Some(Modal {
                title: title.into(),
                message,
                confirm: confirm.into(),
                action,
            });
        } else {
            self.perform(action);
        }
        self.invalidate();
    }

    unsafe fn perform(&mut self, action: Action) {
        self.controller.act(action);
        if action == Action::Startup {
            self.autostart = crate::sys::autostart();
        }
        if let Some(message) = self.controller.message.take() {
            self.toast(message);
        }
        self.update_animation();
        self.invalidate();
    }

    unsafe fn activate(&mut self, hit: Hit) {
        match hit {
            Hit::Nav(tab) => self.go(tab),
            Hit::Act(action) => self.run(action),
            Hit::ModalOk => {
                if let Some(modal) = self.modal.take() {
                    self.perform(modal.action);
                }
            }
            Hit::ModalCancel => {
                self.modal = None;
                self.invalidate();
            }
            Hit::Thumb => {}
        }
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.zones
            .iter()
            .rev()
            .find(|z| z.r.contains(x, y) && (!z.content || self.viewport.contains(x, y)))
            .map(|z| z.hit)
    }

    fn is_hover(&self, hit: Hit) -> bool {
        self.hover == Some(hit)
    }

    unsafe fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        self.controller.engine.send(Command::Visible(visible));
        ShowWindow(self.window, if visible { SW_RESTORE } else { SW_HIDE });
        // Hidden: poll the engine less often and drop the back buffer (several
        // MB at high DPI); it is rebuilt on the next paint.
        SetTimer(
            self.window,
            POLL_TIMER,
            if visible {
                POLL_VISIBLE_MS
            } else {
                POLL_HIDDEN_MS
            },
            None,
        );
        self.hidden_ticks = 0;
        if visible {
            SetForegroundWindow(self.window);
            self.invalidate();
        } else {
            self.free_buffer();
            self.zones = Vec::new();
        }
        self.update_animation();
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
        if self.controller.quit_requested {
            self.controller.quit_requested = false;
            self.quit();
            return;
        }
        if let Some(message) = self.controller.update_notice.take() {
            self.balloon(
                tr!("NetPilot update", "Cập nhật NetPilot"),
                &format!(
                    "{message} {}",
                    tr!("Open Settings to install it.", "Mở Cài đặt để cài bản mới.")
                ),
            );
        }
        if let Some(message) = self.controller.message.take() {
            self.toast(message);
        }
        if let Some(n) = &self.controller.snapshot.notice {
            if n.id != self.notice_id {
                self.notice_id = n.id;
                if self.controller.snapshot.settings.notifications {
                    let (title, body) = (n.title.clone(), n.body.clone());
                    self.balloon(&title, &body);
                }
            }
        }
        if self.smoke {
            self.smoke_tick();
            return;
        }
        if changed && self.visible {
            self.invalidate();
        }
        if self.visible {
            self.hidden_ticks = 0;
        } else {
            // 10 s after hiding, then every 5 minutes.
            self.hidden_ticks = self.hidden_ticks.wrapping_add(1);
            if self.hidden_ticks == 5 || self.hidden_ticks % 150 == 0 {
                crate::sys::trim_memory();
            }
        }
        self.update_animation();
    }

    /// `--smoke`: visit every page once; with NETPILOT_CAPTURE, save each frame.
    unsafe fn smoke_tick(&mut self) {
        if self.smoke_step == CAPTURE_NAMES.len() {
            // Last frame: the confirmation dialog over Overview.
            self.go(0);
            self.run(Action::Speed);
            self.paint_buffer();
            if let Some(dir) = &self.capture {
                save_bitmap(
                    self.buffer.0,
                    self.buffer.1,
                    self.buffer.2,
                    self.buffer.3,
                    &dir.join("7-dialog.bmp"),
                );
            }
            self.modal = None;
            self.smoke_step += 1;
            return;
        }
        if self.smoke_step > CAPTURE_NAMES.len() {
            PostMessageW(self.window, WM_CLOSE, 0, 0);
            return;
        }
        self.go(self.smoke_step);
        self.score_shown = self.score_target();
        self.paint_buffer();
        if let Some(dir) = self.capture.clone() {
            let name = CAPTURE_NAMES[self.smoke_step];
            let path = dir.join(format!("{}-{name}.bmp", self.smoke_step + 1));
            save_bitmap(
                self.buffer.0,
                self.buffer.1,
                self.buffer.2,
                self.buffer.3,
                &path,
            );
            // Long pages: also the end, so every row can be checked.
            if self.max_scroll() > 0.0 {
                self.scroll = self.max_scroll();
                self.scroll_target = self.scroll;
                self.paint_buffer();
                let path = dir.join(format!("{}-{name}-end.bmp", self.smoke_step + 1));
                save_bitmap(
                    self.buffer.0,
                    self.buffer.1,
                    self.buffer.2,
                    self.buffer.3,
                    &path,
                );
            }
        }
        self.smoke_step += 1;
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
            wide(tr!("Open NetPilot", "Mở NetPilot")).as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(
            menu,
            MF_STRING,
            QUIT as usize,
            wide(tr!("Quit NetPilot", "Thoát NetPilot")).as_ptr(),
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

    unsafe fn quit(&mut self) {
        if self
            .snapshot()
            .task
            .as_ref()
            .is_some_and(|task| task.kind == TaskKind::FindFastest)
        {
            self.controller.engine.send(Command::Cancel);
            self.set_visible(true);
            self.toast(
                tr!(
                    "NetPilot is restoring your Wi-Fi after the test. Quit again when it finishes.",
                    "NetPilot đang khôi phục Wi-Fi sau khi đo. Hãy thoát lại khi hoàn tất."
                )
                .into(),
            );
            return;
        }
        self.controller.engine.send(Command::Quit);
        if self.tray_ready {
            Shell_NotifyIconW(NIM_DELETE, &self.tray);
            self.tray_ready = false;
        }
        PostQuitMessage(0);
    }

    // ----- painting -------------------------------------------------------------

    unsafe fn ensure_buffer(&mut self, w: i32, h: i32) {
        if self.buffer.2 == w && self.buffer.3 == h && !self.buffer.0.is_null() {
            return;
        }
        self.free_buffer();
        let screen = GetDC(self.window);
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w.max(1), h.max(1));
        ReleaseDC(self.window, screen);
        SelectObject(dc, bitmap);
        SetBkMode(dc, TRANSPARENT as i32);
        self.buffer = (dc, bitmap, w, h);
    }

    unsafe fn free_buffer(&mut self) {
        if !self.buffer.0.is_null() {
            DeleteDC(self.buffer.0);
            DeleteObject(self.buffer.1);
            self.buffer = (null_mut(), null_mut(), 0, 0);
        }
    }

    unsafe fn paint(&mut self) {
        let mut ps: PAINTSTRUCT = mem::zeroed();
        let dc = BeginPaint(self.window, &mut ps);
        self.paint_buffer();
        BitBlt(
            dc,
            0,
            0,
            self.buffer.2,
            self.buffer.3,
            self.buffer.0,
            0,
            0,
            SRCCOPY,
        );
        EndPaint(self.window, &ps);
    }

    unsafe fn paint_buffer(&mut self) {
        let mut client: RECT = mem::zeroed();
        GetClientRect(self.window, &mut client);
        let (w, h) = (client.right.max(1), client.bottom.max(1));
        self.ensure_buffer(w, h);
        let mut g = null_mut();
        gp::GdipCreateFromHDC(self.buffer.0, &mut g);
        gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
        gp::GdipSetPixelOffsetMode(g, gp::PixelOffsetModeHalf);
        let p = P {
            dc: self.buffer.0,
            g,
            s: self.s(),
        };
        let mut zones = mem::take(&mut self.zones);
        zones.clear();
        let (wf, hf) = (w as f32, h as f32);
        p.fill(R::new(0.0, 0.0, wf, hf), 0.0, BG);

        // Scrolling content.
        let side = p.d(SIDEBAR_W);
        let header = p.d(HEADER_H);
        self.viewport = R::new(side, header, wf - side, hf - header);
        self.scroll_target = self.scroll_target.clamp(0.0, self.max_scroll());
        self.scroll = self
            .scroll
            .clamp(0.0, self.max_scroll().max(self.scroll_target));
        let pad = p.d(PAD);
        let width = (self.viewport.w - pad * 2.0)
            .min(p.d(MAX_CONTENT))
            .max(p.d(200.0));
        let area = R::new(side + pad, header + p.d(4.0) - self.scroll, width, 0.0);
        p.clip(Some(self.viewport));
        let mut used = self.task_banner(&p, &mut zones, area);
        let page = R::new(area.x, area.y + used, area.w, 0.0);
        used += match self.controller.tab {
            0 => self.overview(&p, &mut zones, page),
            1 => self.wifi(&p, &mut zones, page),
            2 => self.interfaces(&p, &mut zones, page),
            3 => self.diagnostics(&p, &mut zones, page),
            4 => self.history(&p, &mut zones, page),
            _ => self.settings(&p, &mut zones, page),
        };
        self.content_h = used + p.d(4.0) + pad;
        p.clip(None);

        self.header(
            &p,
            &mut zones,
            R::new(side, 0.0, wf - side, header),
            area.x,
            width,
        );
        self.sidebar(&p, &mut zones, R::new(0.0, 0.0, side, hf));
        self.scrollbar(&p, &mut zones);
        self.paint_toast(&p);
        if self.modal.is_some() {
            zones.clear();
            self.paint_modal(&p, &mut zones, wf, hf);
        }
        gp::GdipDeleteGraphics(g);
        self.zones = zones;
    }

    // ----- shared widgets -----------------------------------------------------------

    unsafe fn card(&self, p: &P, r: R) {
        p.fill(r, p.d(14.0), CARD);
        p.stroke(r, p.d(14.0), BORDER, p.d(1.0).max(1.0));
    }

    unsafe fn button_width(&self, p: &P, label: &str, icon: Option<char>) -> f32 {
        p.width(label, self.fonts.body_bold)
            + p.d(36.0)
            + if icon.is_some() { p.d(24.0) } else { 0.0 }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn button(
        &self,
        p: &P,
        z: &mut Vec<Zone>,
        r: R,
        label: &str,
        icon: Option<char>,
        style: Style,
        hit: Option<Hit>,
        content: bool,
    ) {
        let hover = hit.is_some_and(|h| self.is_hover(h));
        let pressed = hover && self.pressed == hit;
        let radius = p.d(10.0);
        let enabled = hit.is_some();
        let fg = match style {
            Style::Primary if enabled => 0xFFFFFFFF,
            _ if !enabled => DIM,
            _ => TEXT,
        };
        match style {
            Style::Primary if enabled => {
                let (a, b) = if pressed {
                    (
                        mix(ACCENT, 0xFF000000, 0.15),
                        mix(ACCENT2, 0xFF000000, 0.15),
                    )
                } else if hover {
                    (
                        mix(ACCENT, 0xFFFFFFFF, 0.12),
                        mix(ACCENT2, 0xFFFFFFFF, 0.12),
                    )
                } else {
                    (ACCENT, mix(ACCENT, ACCENT2, 0.55))
                };
                p.fill_gradient(r, radius, a, b, false);
            }
            _ => {
                let fill = if pressed {
                    CARD
                } else if hover {
                    mix(CARD_HI, 0xFFFFFFFF, 0.04)
                } else {
                    CARD_HI
                };
                p.fill(r, radius, fill);
                p.stroke(
                    r,
                    radius,
                    if hover {
                        mix(BORDER, 0xFFFFFFFF, 0.1)
                    } else {
                        BORDER
                    },
                    p.d(1.0).max(1.0),
                );
            }
        }
        let text_w = p.width(label, self.fonts.body_bold);
        let icon_w = if icon.is_some() { p.d(24.0) } else { 0.0 };
        let x = r.x + (r.w - text_w - icon_w) / 2.0;
        if let Some(icon) = icon {
            p.glyph(icon, R::new(x, r.y, p.d(18.0), r.h), self.fonts.icon, fg);
        }
        p.label(
            label,
            R::new(x + icon_w, r.y, text_w + p.d(4.0), r.h),
            self.fonts.body_bold,
            fg,
        );
        if let Some(hit) = hit {
            z.push(Zone { r, hit, content });
        }
    }

    /// A small pill; returns its width.
    unsafe fn chip(&self, p: &P, x: f32, y: f32, label: &str, color: u32) -> f32 {
        let w = p.width(label, self.fonts.small_bold) + p.d(18.0);
        let r = R::new(x, y, w, p.d(24.0));
        p.fill(r, r.h / 2.0, alpha(color, 0x24));
        p.centered(
            label,
            r,
            self.fonts.small_bold,
            mix(color, 0xFFFFFFFF, 0.15),
        );
        w
    }

    unsafe fn chips(&self, p: &P, x: f32, y: f32, items: &[(&str, u32)]) {
        let mut x = x;
        for (label, color) in items {
            if !label.is_empty() {
                x += self.chip(p, x, y, label, *color) + p.d(8.0);
            }
        }
    }

    unsafe fn toggle(&self, p: &P, z: &mut Vec<Zone>, x: f32, cy: f32, on: bool, action: Action) {
        let r = R::new(x, cy - p.d(12.0), p.d(44.0), p.d(24.0));
        let hit = Hit::Act(action);
        let hover = self.is_hover(hit);
        if on {
            p.fill_gradient(r, r.h / 2.0, ACCENT, mix(ACCENT, ACCENT2, 0.6), false);
        } else {
            p.fill(
                r,
                r.h / 2.0,
                if hover {
                    mix(TRACK, 0xFFFFFFFF, 0.08)
                } else {
                    TRACK
                },
            );
            p.stroke(r, r.h / 2.0, mix(BORDER, 0xFFFFFFFF, 0.08), p.d(1.0));
        }
        let knob = if on {
            r.right() - p.d(12.0)
        } else {
            r.x + p.d(12.0)
        };
        p.circle(
            knob,
            cy,
            p.d(if hover { 8.5 } else { 8.0 }),
            if on { 0xFFFFFFFF } else { MUTED },
        );
        z.push(Zone {
            r: r.inset(-p.d(4.0), -p.d(6.0)),
            hit,
            content: true,
        });
    }

    /// Mutually exclusive choices in one pill; each cell is at least as wide
    /// as its label needs. Returns the control's rectangle.
    unsafe fn segmented(
        &self,
        p: &P,
        z: &mut Vec<Zone>,
        x: f32,
        y: f32,
        max_w: f32,
        items: &[(&str, bool, Hit)],
    ) -> R {
        let n = items.len().max(1) as f32;
        let widest = items
            .iter()
            .map(|item| p.width(item.0, self.fonts.body_bold))
            .fold(0.0, f32::max);
        let w = ((widest + p.d(36.0)) * n).max(p.d(360.0)).min(max_w);
        let seg = R::new(x, y, w, p.d(40.0));
        p.fill(seg, p.d(10.0), BG);
        p.stroke(seg, p.d(10.0), BORDER, 1.0);
        let cell_w = seg.w / n;
        for (i, (label, selected, hit)) in items.iter().enumerate() {
            let cell =
                R::new(seg.x + cell_w * i as f32, seg.y, cell_w, seg.h).inset(p.d(3.0), p.d(3.0));
            if *selected {
                p.fill_gradient(cell, p.d(8.0), ACCENT, mix(ACCENT, ACCENT2, 0.55), false);
            } else if self.is_hover(*hit) {
                p.fill(cell, p.d(8.0), alpha(0xFFFFFFFF, 0x10));
            }
            p.centered(
                label,
                cell,
                self.fonts.body_bold,
                if *selected { 0xFFFFFFFF } else { TEXT2 },
            );
            if !selected {
                z.push(Zone {
                    r: cell,
                    hit: *hit,
                    content: true,
                });
            }
        }
        seg
    }

    unsafe fn icon_badge(
        &self,
        p: &P,
        cx: f32,
        cy: f32,
        radius: f32,
        icon: char,
        color: u32,
        font: HFONT,
    ) {
        p.circle(cx, cy, radius, alpha(color, 0x22));
        p.glyph(
            icon,
            R::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
            font,
            color,
        );
    }

    unsafe fn spinner(&self, p: &P, cx: f32, cy: f32, radius: f32, color: u32) {
        p.arc(
            cx,
            cy,
            radius,
            0.0,
            360.0,
            p.d(2.5),
            alpha(color, 0x30),
            alpha(color, 0x30),
        );
        p.arc(cx, cy, radius, self.spin, 100.0, p.d(2.5), color, color);
    }

    /// Four rising bars; `level` 0..=4 are lit.
    unsafe fn signal_bars(&self, p: &P, x: f32, bottom: f32, level: usize, color: u32) {
        for i in 0..4 {
            let h = p.d(5.0 + i as f32 * 4.0);
            let r = R::new(x + i as f32 * p.d(5.0), bottom - h, p.d(3.2), h);
            p.fill(r, p.d(1.5), if i < level { color } else { TRACK });
        }
    }

    unsafe fn section_title(&self, p: &P, r: R, title: &str, detail: &str) {
        p.label(
            title,
            R::new(r.x, r.y, r.w * 0.6, p.d(24.0)),
            self.fonts.h2,
            TEXT,
        );
        p.label_right(
            detail,
            R::new(r.x + r.w * 0.4, r.y, r.w * 0.6, p.d(24.0)),
            self.fonts.small,
            MUTED,
        );
    }

    unsafe fn empty_state(
        &self,
        p: &P,
        r: R,
        icon: char,
        title: &str,
        detail: &str,
        spinning: bool,
    ) -> f32 {
        let h = p.d(180.0);
        let card = R::new(r.x, r.y, r.w, h);
        self.card(p, card);
        let cx = card.x + card.w / 2.0;
        if spinning {
            self.spinner(p, cx, card.y + p.d(56.0), p.d(18.0), ACCENT);
        } else {
            self.icon_badge(
                p,
                cx,
                card.y + p.d(56.0),
                p.d(24.0),
                icon,
                ACCENT,
                self.fonts.icon_big,
            );
        }
        p.centered(
            title,
            R::new(card.x, card.y + p.d(92.0), card.w, p.d(24.0)),
            self.fonts.body_bold,
            TEXT,
        );
        p.centered(
            detail,
            R::new(
                card.x + p.d(24.0),
                card.y + p.d(118.0),
                card.w - p.d(48.0),
                p.d(40.0),
            ),
            self.fonts.small,
            MUTED,
        );
        h
    }

    // ----- frame ------------------------------------------------------------------

    unsafe fn sidebar(&mut self, p: &P, z: &mut Vec<Zone>, r: R) {
        p.fill(r, 0.0, SIDEBAR);
        p.fill(R::new(r.right() - 1.0, 0.0, 1.0, r.h), 0.0, BORDER);
        let size = p.d(30.0).round() as i32;
        if self.logo.0 != size {
            if !self.logo.1.is_null() {
                DestroyIcon(self.logo.1);
            }
            let icon = LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                1usize as *const u16,
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            );
            self.logo = (size, icon as HICON);
        }
        let top = p.d(24.0);
        let logo = if self.logo.1.is_null() {
            self.icon
        } else {
            self.logo.1
        };
        DrawIconEx(
            p.dc,
            p.d(22.0) as i32,
            top as i32,
            logo,
            size,
            size,
            0,
            null_mut(),
            DI_NORMAL,
        );
        let tx = p.d(22.0) + size as f32 + p.d(12.0);
        p.label(
            "NetPilot",
            R::new(tx, top - p.d(2.0), r.w - tx, p.d(20.0)),
            self.fonts.h2,
            TEXT,
        );
        p.label(
            &format!("v{}", updates::CURRENT),
            R::new(tx, top + p.d(17.0), r.w - tx, p.d(16.0)),
            self.fonts.small,
            MUTED,
        );

        let s = self.snapshot();
        let attention = s.findings.iter().filter(|f| f.level >= Level::Warn).count();
        let mut y = p.d(88.0);
        for (i, name) in tabs().iter().enumerate() {
            let item = R::new(p.d(12.0), y, r.w - p.d(24.0), p.d(42.0));
            let selected = self.controller.tab == i;
            let hover = self.is_hover(Hit::Nav(i));
            if selected {
                p.fill(item, p.d(10.0), alpha(ACCENT, 0x26));
                p.fill(
                    R::new(item.x, item.y + p.d(11.0), p.d(3.0), item.h - p.d(22.0)),
                    p.d(1.5),
                    ACCENT,
                );
            } else if hover {
                p.fill(item, p.d(10.0), alpha(0xFFFFFFFF, 0x0C));
            }
            let fg = if selected {
                TEXT
            } else if hover {
                TEXT2
            } else {
                MUTED
            };
            p.glyph(
                NAV_ICONS[i],
                R::new(item.x + p.d(12.0), item.y, p.d(22.0), item.h),
                self.fonts.icon,
                if selected { ACCENT2 } else { fg },
            );
            p.label(
                name,
                R::new(item.x + p.d(46.0), item.y, item.w - p.d(80.0), item.h),
                if selected {
                    self.fonts.body_bold
                } else {
                    self.fonts.body
                },
                fg,
            );
            let badge = match i {
                1 if s.suggestion.is_some() => Some(("1".to_string(), ACCENT)),
                3 if attention > 0 => Some((attention.to_string(), WARN)),
                _ => None,
            };
            if let Some((count, color)) = badge {
                let b = R::new(
                    item.right() - p.d(32.0),
                    item.y + p.d(12.0),
                    p.d(20.0),
                    p.d(18.0),
                );
                p.fill(b, b.h / 2.0, color);
                p.centered(&count, b, self.fonts.small_bold, 0xFF0B0E14);
            }
            z.push(Zone {
                r: item,
                hit: Hit::Nav(i),
                content: false,
            });
            y += p.d(46.0);
        }

        // Connection status at the bottom.
        let mut bottom = r.bottom() - p.d(16.0);
        let status = R::new(p.d(12.0), bottom - p.d(68.0), r.w - p.d(24.0), p.d(68.0));
        p.fill(status, p.d(12.0), CARD);
        p.stroke(status, p.d(12.0), BORDER, 1.0);
        let online = s.internet_ms.is_some();
        let score = s.score.map(|x| x.value);
        let color = if !online {
            BAD
        } else {
            score_color(score.unwrap_or(100.0))
        };
        p.circle(
            status.x + p.d(20.0),
            status.y + p.d(24.0),
            p.d(9.0),
            alpha(color, 0x30),
        );
        p.circle(status.x + p.d(20.0), status.y + p.d(24.0), p.d(4.5), color);
        let network = network_name(s);
        p.label(
            if online {
                tr!("Online", "Trực tuyến")
            } else {
                tr!("Offline", "Ngoại tuyến")
            },
            R::new(
                status.x + p.d(38.0),
                status.y + p.d(12.0),
                status.w - p.d(48.0),
                p.d(24.0),
            ),
            self.fonts.body_bold,
            TEXT,
        );
        let detail = match score {
            Some(v) if online => format!("{network} · {v:.0}/100"),
            _ => network,
        };
        p.label(
            &detail,
            R::new(
                status.x + p.d(16.0),
                status.y + p.d(38.0),
                status.w - p.d(28.0),
                p.d(20.0),
            ),
            self.fonts.small,
            MUTED,
        );
        bottom = status.y - p.d(10.0);

        if let Some(update) = self.controller.update() {
            let pill = R::new(p.d(12.0), bottom - p.d(40.0), r.w - p.d(24.0), p.d(40.0));
            let hover = self.is_hover(Hit::Nav(5)) && self.controller.tab != 5;
            p.fill_gradient(
                pill,
                p.d(10.0),
                alpha(ACCENT, if hover { 0x55 } else { 0x38 }),
                alpha(ACCENT2, if hover { 0x55 } else { 0x38 }),
                false,
            );
            p.glyph(
                I_SYNC,
                R::new(pill.x + p.d(10.0), pill.y, p.d(22.0), pill.h),
                self.fonts.icon,
                ACCENT2,
            );
            p.label(
                &format!("{} {}", tr!("Update to", "Cập nhật lên"), update.version),
                R::new(pill.x + p.d(40.0), pill.y, pill.w - p.d(48.0), pill.h),
                self.fonts.body_bold,
                TEXT,
            );
            z.push(Zone {
                r: pill,
                hit: Hit::Nav(5),
                content: false,
            });
        }
    }

    unsafe fn header(&self, p: &P, z: &mut Vec<Zone>, r: R, x: f32, width: f32) {
        p.fill(r, 0.0, BG);
        if self.scroll > 1.0 {
            p.fill(R::new(r.x, r.bottom() - 1.0, r.w, 1.0), 0.0, BORDER);
        }
        let tab = self.controller.tab;
        // Page actions, right-aligned.
        let s = self.snapshot();
        let mut actions: Vec<(String, char, Style, Option<Hit>)> = Vec::new();
        match tab {
            0 => {
                let running = s
                    .task
                    .as_ref()
                    .is_some_and(|t| t.kind == TaskKind::SpeedTest);
                actions.push((
                    if running {
                        tr!("Testing…", "Đang đo…").into()
                    } else {
                        tr!("Run speed test", "Đo tốc độ").into()
                    },
                    I_SPEED,
                    Style::Primary,
                    s.task.is_none().then_some(Hit::Act(Action::Speed)),
                ));
            }
            1 => {
                actions.push((
                    if s.scanning {
                        tr!("Scanning…", "Đang quét…").into()
                    } else {
                        tr!("Scan", "Quét").into()
                    },
                    I_REFRESH,
                    Style::Secondary,
                    (!s.scanning && s.task.is_none()).then_some(Hit::Act(Action::Scan)),
                ));
                if crate::sys::can_switch() {
                    actions.push((
                        tr!("Find fastest", "Tìm AP nhanh nhất").into(),
                        I_BOLT,
                        Style::Primary,
                        can_pilot(s).then_some(Hit::Act(Action::Find)),
                    ));
                }
            }
            _ => {}
        }
        let mut right = x + width;
        let h = p.d(40.0);
        for (label, icon, style, hit) in actions.iter().rev() {
            let w = self.button_width(p, label, Some(*icon));
            let b = R::new(right - w, p.d(28.0), w, h);
            self.button(p, z, b, label, Some(*icon), *style, *hit, false);
            right -= w + p.d(10.0);
        }
        // Title and subtitle use the space the actions leave.
        let text_w = (right - x - p.d(14.0)).max(p.d(160.0));
        p.label(
            tabs()[tab],
            R::new(x, p.d(20.0), text_w, p.d(36.0)),
            self.fonts.h1,
            TEXT,
        );
        p.label(
            subtitles()[tab],
            R::new(x, p.d(56.0), text_w, p.d(20.0)),
            self.fonts.body,
            MUTED,
        );
    }

    unsafe fn scrollbar(&self, p: &P, z: &mut Vec<Zone>) {
        let max = self.max_scroll();
        if max <= 0.0 {
            return;
        }
        let v = self.viewport;
        let track = R::new(
            v.right() - p.d(10.0),
            v.y + p.d(6.0),
            p.d(6.0),
            v.h - p.d(12.0),
        );
        let thumb_h = (track.h * v.h / self.content_h).max(p.d(40.0));
        let y = track.y + (track.h - thumb_h) * (self.scroll / max).clamp(0.0, 1.0);
        let thumb = R::new(track.x, y, track.w, thumb_h);
        let active = self.is_hover(Hit::Thumb) || self.drag.is_some();
        p.fill(
            thumb,
            track.w / 2.0,
            alpha(0xFFFFFFFF, if active { 0x50 } else { 0x26 }),
        );
        z.push(Zone {
            r: thumb.inset(-p.d(4.0), 0.0),
            hit: Hit::Thumb,
            content: false,
        });
    }

    unsafe fn paint_toast(&self, p: &P) {
        let Some((text, at)) = &self.toast else {
            return;
        };
        let t = at.elapsed().as_secs_f32();
        let rise = (t / 0.18).min(1.0);
        let w = (p.width(text, self.fonts.body) + p.d(56.0)).min(self.viewport.w - p.d(48.0));
        let h = p.d(44.0);
        let r = R::new(
            self.viewport.x + (self.viewport.w - w) / 2.0,
            self.viewport.bottom() - h - p.d(24.0) + (1.0 - rise) * p.d(12.0),
            w,
            h,
        );
        p.fill(
            R::new(r.x, r.y + p.d(4.0), r.w, r.h),
            h / 2.0,
            alpha(0xFF000000, 0x50),
        );
        p.fill(r, h / 2.0, 0xFF262C3A);
        p.stroke(r, h / 2.0, 0xFF343B4C, 1.0);
        p.glyph(
            I_INFO,
            R::new(r.x + p.d(14.0), r.y, p.d(20.0), h),
            self.fonts.icon,
            ACCENT2,
        );
        p.label(
            text,
            R::new(r.x + p.d(40.0), r.y, r.w - p.d(52.0), h),
            self.fonts.body,
            TEXT,
        );
    }

    unsafe fn paint_modal(&self, p: &P, z: &mut Vec<Zone>, w: f32, h: f32) {
        let Some(modal) = &self.modal else { return };
        p.fill(R::new(0.0, 0.0, w, h), 0.0, alpha(0xFF05070B, 0xB0));
        let mw = p.d(480.0).min(w - p.d(40.0));
        let text_h = p.height(&modal.message, mw - p.d(56.0), self.fonts.body);
        let mh = p.d(150.0) + text_h;
        let r = R::new((w - mw) / 2.0, (h - mh) / 2.0, mw, mh);
        p.fill(
            R::new(r.x, r.y + p.d(8.0), r.w, r.h),
            p.d(16.0),
            alpha(0xFF000000, 0x60),
        );
        p.fill(r, p.d(16.0), 0xFF1A1F2A);
        p.stroke(r, p.d(16.0), 0xFF2E3544, 1.0);
        p.label(
            &modal.title,
            R::new(r.x + p.d(28.0), r.y + p.d(24.0), r.w - p.d(56.0), p.d(28.0)),
            self.fonts.h2,
            TEXT,
        );
        p.paragraph(
            &modal.message,
            R::new(
                r.x + p.d(28.0),
                r.y + p.d(62.0),
                r.w - p.d(56.0),
                text_h + p.d(4.0),
            ),
            self.fonts.body,
            TEXT2,
        );
        let bh = p.d(40.0);
        let ok_w = self.button_width(p, &modal.confirm, None);
        let cancel_label = tr!("Cancel", "Hủy");
        let cancel_w = self.button_width(p, cancel_label, None);
        let by = r.bottom() - bh - p.d(24.0);
        let ok = R::new(r.right() - p.d(28.0) - ok_w, by, ok_w, bh);
        self.button(
            p,
            z,
            ok,
            &modal.confirm,
            None,
            Style::Primary,
            Some(Hit::ModalOk),
            false,
        );
        let cancel = R::new(ok.x - p.d(10.0) - cancel_w, by, cancel_w, bh);
        self.button(
            p,
            z,
            cancel,
            cancel_label,
            None,
            Style::Secondary,
            Some(Hit::ModalCancel),
            false,
        );
    }

    unsafe fn task_banner(&self, p: &P, z: &mut Vec<Zone>, area: R) -> f32 {
        let s = self.snapshot();
        let installing = self.controller.installing();
        let text = match (&s.task, installing) {
            (_, true) => self.controller.update_status().to_string(),
            (Some(task), _) => task.text.clone(),
            _ => return 0.0,
        };
        let r = R::new(area.x, area.y, area.w, p.d(60.0));
        p.fill_gradient(
            r,
            p.d(14.0),
            alpha(ACCENT, 0x2A),
            alpha(ACCENT2, 0x16),
            false,
        );
        p.stroke(r, p.d(14.0), alpha(ACCENT, 0x55), 1.0);
        self.spinner(p, r.x + p.d(30.0), r.y + r.h / 2.0, p.d(10.0), ACCENT2);
        let cancel = s.task.as_ref().is_some_and(|t| t.kind != TaskKind::Switch) && !installing;
        let cancel_label = tr!("Cancel", "Hủy");
        let cancel_w = self.button_width(p, cancel_label, None).max(p.d(92.0));
        let text_w = r.w - p.d(60.0) - if cancel { cancel_w + p.d(18.0) } else { 0.0 };
        p.label(
            &text.replace('\n', " "),
            R::new(r.x + p.d(54.0), r.y, text_w, r.h),
            self.fonts.body_bold,
            TEXT,
        );
        if cancel {
            let b = R::new(
                r.right() - p.d(14.0) - cancel_w,
                r.y + p.d(12.0),
                cancel_w,
                p.d(36.0),
            );
            self.button(
                p,
                z,
                b,
                cancel_label,
                None,
                Style::Secondary,
                Some(Hit::Act(Action::Cancel)),
                true,
            );
        }
        r.h + p.d(GAP)
    }

    // ----- pages ---------------------------------------------------------------------

    unsafe fn overview(&self, p: &P, z: &mut Vec<Zone>, area: R) -> f32 {
        let s = self.snapshot();
        let gap = p.d(GAP);
        let mut y = area.y;

        // Hero: score ring and the current network.
        let hero = R::new(area.x, y, area.w, p.d(212.0));
        p.fill_gradient(hero, p.d(16.0), 0xFF171C28, 0xFF141821, false);
        p.stroke(hero, p.d(16.0), BORDER, 1.0);
        let (cx, cy, radius) = (
            hero.x + p.d(118.0),
            hero.y + hero.h / 2.0 + p.d(6.0),
            p.d(74.0),
        );
        p.arc(cx, cy, radius, 135.0, 270.0, p.d(12.0), TRACK, TRACK);
        let value = s.score.map(|x| x.value as f32);
        if value.is_some() {
            let (a, b) = score_gradient(self.score_shown as f64);
            p.arc(
                cx,
                cy,
                radius,
                135.0,
                270.0 * (self.score_shown / 100.0).clamp(0.0, 1.0),
                p.d(12.0),
                a,
                b,
            );
        }
        let number = value
            .map(|_| format!("{:.0}", self.score_shown))
            .unwrap_or_else(|| "—".into());
        p.centered(
            &number,
            R::new(cx - radius, cy - p.d(38.0), radius * 2.0, p.d(56.0)),
            self.fonts.score,
            TEXT,
        );
        let verdict = value
            .map(|v| quality_word(v as f64))
            .unwrap_or(tr!("Measuring…", "Đang đo…"));
        p.centered(
            verdict,
            R::new(cx - radius, cy + p.d(18.0), radius * 2.0, p.d(20.0)),
            self.fonts.small_bold,
            value.map(|v| score_color(v as f64)).unwrap_or(MUTED),
        );
        p.centered(
            tr!("QUALITY", "CHẤT LƯỢNG"),
            R::new(cx - radius, cy + radius - p.d(8.0), radius * 2.0, p.d(18.0)),
            self.fonts.caption,
            DIM,
        );

        let tx = hero.x + p.d(236.0);
        let tw = hero.right() - tx - p.d(28.0);
        let kind = s.primary().map(|a| a.kind);
        let caption = match (kind, &s.link) {
            (Some(Kind::Wifi), _) | (None, Some(_)) => {
                tr!("CONNECTED TO WI-FI", "ĐÃ KẾT NỐI WI-FI")
            }
            (Some(Kind::Ethernet), _) => tr!("CONNECTED BY ETHERNET", "KẾT NỐI QUA ETHERNET"),
            (Some(Kind::Vpn), _) => tr!("CONNECTED THROUGH A VPN", "KẾT NỐI QUA VPN"),
            (Some(_), _) => tr!("CONNECTED", "ĐÃ KẾT NỐI"),
            (None, None) => tr!("NOT CONNECTED", "CHƯA KẾT NỐI"),
        };
        p.label(
            caption,
            R::new(tx, hero.y + p.d(30.0), tw, p.d(18.0)),
            self.fonts.caption,
            MUTED,
        );
        p.label(
            &network_name(s),
            R::new(tx, hero.y + p.d(50.0), tw, p.d(42.0)),
            self.fonts.hero,
            TEXT,
        );
        let mut chip_y = hero.y + p.d(100.0);
        if let Some(l) = &s.link {
            let channel = l
                .channel
                .map(|c| format!("{} {c}", tr!("Channel", "Kênh")))
                .unwrap_or_default();
            self.chips(
                p,
                tx,
                chip_y,
                &[
                    (l.band.label(), band_color(l.band)),
                    (l.phy.label(), VIOLET),
                    (&channel, MUTED),
                    (&l.security, MUTED),
                ],
            );
            chip_y += p.d(40.0);
            // Signal and link rate.
            let level = l.rssi.map_or(0, signal_level);
            self.signal_bars(
                p,
                tx,
                chip_y + p.d(22.0),
                level,
                score_color(level as f64 * 25.0),
            );
            let rssi = l
                .rssi
                .map(|r| format!("{r} dBm"))
                .unwrap_or_else(|| tr!("Signal hidden", "Không rõ tín hiệu").into());
            let rssi_w = p.width(&rssi, self.fonts.body_bold);
            p.label(
                &rssi,
                R::new(tx + p.d(28.0), chip_y, rssi_w + p.d(4.0), p.d(26.0)),
                self.fonts.body_bold,
                TEXT,
            );
            let rate = format!(
                "{} {} ↓  {} ↑",
                tr!("Link", "Liên kết"),
                mbps(l.rx_mbps),
                mbps(l.tx_mbps)
            );
            let rate_x = p.d(140.0).max(p.d(48.0) + rssi_w);
            p.label(
                &rate,
                R::new(tx + rate_x, chip_y, tw - rate_x, p.d(26.0)),
                self.fonts.body,
                TEXT2,
            );
        } else if let Some(a) = s.primary() {
            self.chips(
                p,
                tx,
                chip_y,
                &[
                    (a.kind.label(), ACCENT),
                    (a.ipv4.first().map(String::as_str).unwrap_or(""), MUTED),
                ],
            );
            chip_y += p.d(40.0);
        } else if let Some(e) = &s.wifi_error {
            p.label(
                &e.to_string(),
                R::new(tx, chip_y, tw, p.d(24.0)),
                self.fonts.body,
                WARN,
            );
            chip_y += p.d(40.0);
        }
        let _ = chip_y;
        if !s.pilot.is_empty() {
            let py = hero.bottom() - p.d(42.0);
            p.glyph(
                I_SHIELD,
                R::new(tx, py, p.d(18.0), p.d(24.0)),
                self.fonts.icon_small,
                ACCENT2,
            );
            let pilot = match &s.block {
                Some(b) => format!(
                    "{} · {} {}",
                    s.pilot,
                    tr!("switching paused:", "tạm dừng chuyển AP:"),
                    b.label()
                ),
                None => s.pilot.clone(),
            };
            p.label(
                &pilot,
                R::new(tx + p.d(24.0), py, tw - p.d(24.0), p.d(24.0)),
                self.fonts.small,
                MUTED,
            );
        }
        y = hero.bottom() + gap;

        // Metric tiles.
        let traffic = format!(
            "↑ {} Mbit/s {}",
            s.tx_bps
                .map(|x| fmt_num(x / 1e6))
                .unwrap_or_else(|| "—".into()),
            tr!("up", "tải lên")
        );
        let tiles: [(char, &str, String, &str, Option<u32>, String); 6] = [
            (
                I_GLOBE,
                tr!("Internet latency", "Độ trễ Internet"),
                ms_num(s.internet_ms),
                "ms",
                s.internet_ms.map(|v| grade(v, 40.0, 100.0)),
                tr!(
                    "Round trip to 1.1.1.1 and 8.8.8.8",
                    "Thời gian khứ hồi tới 1.1.1.1 và 8.8.8.8"
                )
                .into(),
            ),
            (
                I_ROUTER,
                tr!("Router latency", "Độ trễ router"),
                ms_num(s.gateway_ms),
                "ms",
                s.gateway_ms.map(|v| grade(v, 5.0, 20.0)),
                s.gateway
                    .map(|g| format!("Gateway {g}"))
                    .unwrap_or_else(|| tr!("No gateway", "Không có gateway").into()),
            ),
            (
                I_PULSE,
                tr!("Jitter", "Độ dao động"),
                ms_num(s.jitter_ms),
                "ms",
                s.jitter_ms.map(|v| grade(v, 10.0, 30.0)),
                tr!(
                    "How much latency varies",
                    "Mức dao động của độ trễ (jitter)"
                )
                .into(),
            ),
            (
                I_DNS,
                tr!("DNS lookup", "Phân giải DNS"),
                ms_num(s.dns_ms),
                "ms",
                s.dns_ms.map(|v| grade(v, 60.0, 200.0)),
                tr!("Time to resolve a name", "Thời gian phân giải tên miền").into(),
            ),
            (
                I_LOSS,
                tr!("Packet loss", "Mất gói"),
                s.loss_pct
                    .map(|v| format!("{v:.0}"))
                    .unwrap_or_else(|| "—".into()),
                "%",
                s.loss_pct.map(|v| grade(v, 0.5, 3.0)),
                tr!(
                    "Probes that got no answer",
                    "Gói thăm dò không nhận được phản hồi"
                )
                .into(),
            ),
            (
                I_TRAFFIC,
                tr!("Download now", "Tải xuống hiện tại"),
                s.rx_bps
                    .map(|x| fmt_num(x / 1e6))
                    .unwrap_or_else(|| "—".into()),
                "Mbit/s",
                None,
                traffic,
            ),
        ];
        let cols = if area.w >= p.d(860.0) { 3 } else { 2 };
        let tile_w = (area.w - gap * (cols as f32 - 1.0)) / cols as f32;
        let tile_h = p.d(120.0);
        for (i, (icon, label, value, unit, status, detail)) in tiles.iter().enumerate() {
            let r = R::new(
                area.x + (i % cols) as f32 * (tile_w + gap),
                y + (i / cols) as f32 * (tile_h + gap),
                tile_w,
                tile_h,
            );
            self.card(p, r);
            let color = status.unwrap_or(ACCENT2);
            self.icon_badge(
                p,
                r.x + p.d(36.0),
                r.y + p.d(36.0),
                p.d(16.0),
                *icon,
                color,
                self.fonts.icon,
            );
            p.label(
                label,
                R::new(r.x + p.d(62.0), r.y + p.d(24.0), r.w - p.d(90.0), p.d(24.0)),
                self.fonts.body,
                TEXT2,
            );
            if let Some(c) = status {
                p.circle(r.right() - p.d(24.0), r.y + p.d(36.0), p.d(4.0), *c);
            }
            let vw = p.width(value, self.fonts.value);
            p.label(
                value,
                R::new(r.x + p.d(20.0), r.y + p.d(56.0), vw + p.d(4.0), p.d(36.0)),
                self.fonts.value,
                TEXT,
            );
            p.label(
                unit,
                R::new(r.x + p.d(26.0) + vw, r.y + p.d(66.0), p.d(60.0), p.d(22.0)),
                self.fonts.body,
                MUTED,
            );
            p.label(
                detail,
                R::new(r.x + p.d(20.0), r.y + p.d(92.0), r.w - p.d(40.0), p.d(18.0)),
                self.fonts.small,
                DIM,
            );
        }
        y += (tile_h + gap) * (tiles.len().div_ceil(cols)) as f32;

        // Quality chart.
        let chart = R::new(area.x, y, area.w, p.d(236.0));
        self.card(p, chart);
        let points: Vec<(u64, f32)> = s
            .history
            .iter()
            .filter_map(|pt| pt.score.map(|v| (pt.at, v)))
            .collect();
        let span = points
            .first()
            .map(|f| crate::util::now().saturating_sub(f.0))
            .unwrap_or(0);
        self.section_title(
            p,
            R::new(
                chart.x + p.d(22.0),
                chart.y + p.d(18.0),
                chart.w - p.d(44.0),
                0.0,
            ),
            tr!("Connection quality", "Chất lượng kết nối"),
            &if span > 0 {
                tr!(
                    format!("Last {}", duration(span)),
                    format!("{} gần nhất", duration(span))
                )
            } else {
                String::new()
            },
        );
        let plot = R::new(
            chart.x + p.d(52.0),
            chart.y + p.d(62.0),
            chart.w - p.d(76.0),
            chart.h - p.d(88.0),
        );
        for (i, mark) in ["100", "50", "0"].iter().enumerate() {
            let gy = plot.y + plot.h * i as f32 / 2.0;
            p.fill(
                R::new(plot.x, gy, plot.w, 1.0),
                0.0,
                if i == 2 { BORDER } else { alpha(BORDER, 0x90) },
            );
            p.label_right(
                mark,
                R::new(chart.x + p.d(8.0), gy - p.d(10.0), p.d(34.0), p.d(20.0)),
                self.fonts.small,
                DIM,
            );
        }
        if points.len() >= 2 {
            let n = points.len().min(240);
            let pts = &points[points.len() - n..];
            let step = plot.w / (n - 1) as f32;
            let line: Vec<gp::PointF> = pts
                .iter()
                .enumerate()
                .map(|(i, (_, v))| gp::PointF {
                    X: plot.x + i as f32 * step,
                    Y: plot.bottom() - plot.h * v.clamp(0.0, 100.0) / 100.0,
                })
                .collect();
            let mut path = null_mut();
            gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
            gp::GdipAddPathLine2(path, line.as_ptr(), line.len() as i32);
            gp::GdipAddPathLine(path, plot.right(), plot.bottom(), plot.x, plot.bottom());
            gp::GdipClosePathFigure(path);
            let brush = P::gradient_brush(plot, alpha(ACCENT, 0x66), alpha(ACCENT2, 0x00), true);
            gp::GdipFillPath(p.g, brush.cast(), path);
            gp::GdipDeleteBrush(brush.cast());
            gp::GdipDeletePath(path);
            let stroke_brush = P::gradient_brush(plot, ACCENT, ACCENT2, false);
            let mut pen = null_mut();
            gp::GdipCreatePen2(stroke_brush.cast(), p.d(2.2), gp::UnitPixel, &mut pen);
            gp::GdipSetPenLineJoin(pen, gp::LineJoinRound);
            gp::GdipDrawLines(p.g, pen, line.as_ptr(), line.len() as i32);
            gp::GdipDeletePen(pen);
            gp::GdipDeleteBrush(stroke_brush.cast());
            if let Some(last) = line.last() {
                p.circle(last.X, last.Y, p.d(6.0), alpha(ACCENT2, 0x40));
                p.circle(last.X, last.Y, p.d(3.5), ACCENT2);
            }
        } else {
            p.centered(
                tr!("Collecting measurements…", "Đang thu thập số liệu…"),
                plot,
                self.fonts.body,
                MUTED,
            );
        }
        y = chart.bottom() + gap;

        // Last speed test.
        let card = R::new(area.x, y, area.w, p.d(170.0));
        self.card(p, card);
        let last = s.speeds.last();
        let detail = last
            .map(|t| {
                format!(
                    "{} · {}{}",
                    ago(t.at),
                    t.network,
                    if t.band.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", t.band)
                    }
                )
            })
            .unwrap_or_else(|| tr!("Not run yet", "Chưa đo lần nào").into());
        self.section_title(
            p,
            R::new(
                card.x + p.d(22.0),
                card.y + p.d(18.0),
                card.w - p.d(44.0),
                0.0,
            ),
            tr!("Speed test", "Đo tốc độ"),
            &detail,
        );
        let col_w = (card.w - p.d(44.0)) / 3.0;
        let speeds = [
            (
                I_DOWN,
                tr!("Download", "Tải xuống"),
                last.and_then(|t| t.down_mbps).map(fmt_num),
                "Mbit/s",
                ACCENT2,
            ),
            (
                I_UP,
                tr!("Upload", "Tải lên"),
                last.and_then(|t| t.up_mbps).map(fmt_num),
                "Mbit/s",
                VIOLET,
            ),
            (
                I_TIMER,
                "Ping",
                last.and_then(|t| t.ping_ms).map(|v| format!("{v:.0}")),
                "ms",
                GOOD,
            ),
        ];
        for (i, (icon, label, value, unit, color)) in speeds.iter().enumerate() {
            let x = card.x + p.d(22.0) + col_w * i as f32;
            let top = card.y + p.d(64.0);
            self.icon_badge(
                p,
                x + p.d(18.0),
                top + p.d(18.0),
                p.d(18.0),
                *icon,
                *color,
                self.fonts.icon,
            );
            p.label(
                label,
                R::new(x + p.d(48.0), top + p.d(6.0), col_w - p.d(56.0), p.d(24.0)),
                self.fonts.small,
                MUTED,
            );
            let v = value.clone().unwrap_or_else(|| "—".into());
            let vw = p.width(&v, self.fonts.value);
            p.label(
                &v,
                R::new(x + p.d(48.0), top + p.d(26.0), vw + p.d(4.0), p.d(40.0)),
                self.fonts.value,
                TEXT,
            );
            p.label(
                unit,
                R::new(x + p.d(54.0) + vw, top + p.d(38.0), p.d(70.0), p.d(24.0)),
                self.fonts.body,
                MUTED,
            );
            if i < 2 {
                p.fill(
                    R::new(x + col_w - p.d(12.0), top + p.d(4.0), 1.0, p.d(60.0)),
                    0.0,
                    BORDER,
                );
            }
        }
        if last.is_none() {
            p.label(
                tr!(
                    "Measures download and upload against Cloudflare. It uses roughly 100–500 MB.",
                    "Đo tốc độ tải xuống và tải lên với Cloudflare, dùng khoảng 100–500 MB dữ liệu."
                ),
                R::new(
                    card.x + p.d(22.0),
                    card.bottom() - p.d(34.0),
                    card.w - p.d(44.0),
                    p.d(20.0),
                ),
                self.fonts.small,
                DIM,
            );
        }
        let _ = z;
        card.bottom() - area.y
    }

    unsafe fn wifi(&self, p: &P, z: &mut Vec<Zone>, area: R) -> f32 {
        let s = self.snapshot();
        let gap = p.d(GAP);
        let mut y = area.y;

        // Status.
        let error = s.scan_error.as_ref().or(s.wifi_error.as_ref());
        let status = R::new(area.x, y, area.w, p.d(84.0));
        self.card(p, status);
        self.icon_badge(
            p,
            status.x + p.d(42.0),
            status.y + status.h / 2.0,
            p.d(20.0),
            I_WIFI,
            ACCENT2,
            self.fonts.icon_big,
        );
        let pilot = if s.pilot.is_empty() {
            tr!("Watching your connection", "Đang theo dõi kết nối").to_string()
        } else {
            s.pilot.clone()
        };
        p.label(
            &pilot,
            R::new(
                status.x + p.d(78.0),
                status.y + p.d(16.0),
                status.w - p.d(100.0),
                p.d(26.0),
            ),
            self.fonts.body_bold,
            TEXT,
        );
        let mode = match s.settings.mode {
            Mode::Watch => tr!("Watch mode", "Chế độ Theo dõi"),
            Mode::Suggest => tr!("Suggest mode", "Chế độ Gợi ý"),
            Mode::Auto => tr!("Auto mode", "Chế độ Tự động"),
        };
        let scanned = s
            .scan_at
            .map(|t| format!("{} {}", tr!("Scanned", "Đã quét"), ago(t)))
            .unwrap_or_default();
        let block = s
            .block
            .as_ref()
            .map(|b| format!("{} {}", tr!("Paused:", "Tạm dừng:"), b.label()))
            .unwrap_or_default();
        let count = format!(
            "{} {}",
            s.ranked.len(),
            tr!("access points", "điểm truy cập")
        );
        self.chips(
            p,
            status.x + p.d(78.0),
            status.y + p.d(46.0),
            &[
                (mode, ACCENT),
                (&block, WARN),
                (&count, MUTED),
                (&scanned, MUTED),
            ],
        );
        y = status.bottom() + gap;

        if let Some(e) = error {
            let r = R::new(area.x, y, area.w, p.d(64.0));
            p.fill(r, p.d(14.0), alpha(WARN, 0x18));
            p.stroke(r, p.d(14.0), alpha(WARN, 0x50), 1.0);
            p.glyph(
                I_WARN,
                R::new(r.x + p.d(18.0), r.y, p.d(24.0), r.h),
                self.fonts.icon,
                WARN,
            );
            p.label(
                &e.to_string(),
                R::new(r.x + p.d(52.0), r.y, r.w - p.d(260.0), r.h),
                self.fonts.body_bold,
                TEXT,
            );
            if *e == NetError::Location {
                let label = tr!("Open Location settings", "Mở cài đặt Vị trí");
                let w = self.button_width(p, label, Some(I_LOCATION));
                self.button(
                    p,
                    z,
                    R::new(r.right() - w - p.d(14.0), r.y + p.d(12.0), w, p.d(40.0)),
                    label,
                    Some(I_LOCATION),
                    Style::Secondary,
                    Some(Hit::Act(Action::Location)),
                    true,
                );
            }
            y = r.bottom() + gap;
        }

        // Suggestion.
        if let Some(c) = &s.suggestion {
            let r = R::new(area.x, y, area.w, p.d(92.0));
            p.fill_gradient(
                r,
                p.d(14.0),
                alpha(ACCENT, 0x30),
                alpha(ACCENT2, 0x18),
                false,
            );
            p.stroke(r, p.d(14.0), alpha(ACCENT, 0x70), 1.0);
            self.icon_badge(
                p,
                r.x + p.d(40.0),
                r.y + r.h / 2.0,
                p.d(20.0),
                I_BOLT,
                ACCENT2,
                self.fonts.icon_big,
            );
            p.label(
                tr!(
                    "A faster access point is in range",
                    "Có AP nhanh hơn ở gần bạn"
                ),
                R::new(
                    r.x + p.d(76.0),
                    r.y + p.d(18.0),
                    r.w - p.d(240.0),
                    p.d(26.0),
                ),
                self.fonts.body_bold,
                TEXT,
            );
            let mut why = format!(
                "{} · {} · {} {:.0}/100",
                ap_name(&c.bss.ssid),
                c.bss.band.label(),
                tr!("predicted", "dự đoán"),
                c.prediction.score
            );
            if !c.reasons.is_empty() {
                why = format!("{why} · {}", c.reasons.join(", "));
            }
            p.label(
                &why,
                R::new(
                    r.x + p.d(76.0),
                    r.y + p.d(46.0),
                    r.w - p.d(240.0),
                    p.d(24.0),
                ),
                self.fonts.small,
                TEXT2,
            );
            let enabled = can_pilot(s);
            self.button(
                p,
                z,
                R::new(
                    r.right() - p.d(132.0),
                    r.y + p.d(26.0),
                    p.d(112.0),
                    p.d(40.0),
                ),
                tr!("Switch", "Chuyển"),
                None,
                Style::Primary,
                enabled.then_some(Hit::Act(Action::Connect(c.bss.bssid))),
                true,
            );
            y = r.bottom() + gap;
        }

        // Measured trials.
        if !s.trials.is_empty() {
            let rows = s.trials.len() as f32;
            let r = R::new(area.x, y, area.w, p.d(70.0) + rows * p.d(44.0));
            self.card(p, r);
            self.section_title(
                p,
                R::new(r.x + p.d(22.0), r.y + p.d(18.0), r.w - p.d(44.0), 0.0),
                tr!("Find fastest results", "Kết quả tìm AP nhanh nhất"),
                tr!("Measured download speed", "Tốc độ tải xuống đo được"),
            );
            let best = s
                .trials
                .iter()
                .filter_map(|t| t.down_mbps)
                .fold(1.0_f64, f64::max);
            for (i, t) in s.trials.iter().enumerate() {
                let ry = r.y + p.d(56.0) + i as f32 * p.d(44.0);
                let x = r.x + p.d(22.0);
                if t.winner {
                    p.glyph(
                        I_CHECK,
                        R::new(x, ry, p.d(20.0), p.d(36.0)),
                        self.fonts.icon,
                        GOOD,
                    );
                }
                p.label(
                    &format!("{} · {}", ap_name(&t.ssid), t.bssid.masked()),
                    R::new(x + p.d(30.0), ry, p.d(240.0), p.d(36.0)),
                    if t.winner {
                        self.fonts.body_bold
                    } else {
                        self.fonts.body
                    },
                    TEXT,
                );
                self.chip(
                    p,
                    x + p.d(280.0),
                    ry + p.d(6.0),
                    t.band.label(),
                    band_color(t.band),
                );
                let bar = R::new(
                    x + p.d(370.0),
                    ry + p.d(14.0),
                    (r.w - p.d(640.0)).max(p.d(60.0)),
                    p.d(8.0),
                );
                p.fill(bar, p.d(4.0), TRACK);
                if let Some(d) = t.down_mbps {
                    p.fill_gradient(
                        R::new(bar.x, bar.y, bar.w * (d / best) as f32, bar.h),
                        p.d(4.0),
                        ACCENT,
                        ACCENT2,
                        false,
                    );
                }
                let text = match (t.down_mbps, t.ping_ms) {
                    (Some(d), Some(ms)) => format!("{} Mbit/s · {ms:.0} ms", fmt_num(d)),
                    (Some(d), None) => format!("{} Mbit/s", fmt_num(d)),
                    _ => t.note.clone(),
                };
                p.label_right(
                    &text,
                    R::new(
                        bar.right() + p.d(12.0),
                        ry,
                        r.right() - bar.right() - p.d(34.0),
                        p.d(36.0),
                    ),
                    self.fonts.body,
                    TEXT2,
                );
            }
            y = r.bottom() + gap;
        }

        // Access point list.
        let row_h = p.d(60.0);
        let rows = s.ranked.len().max(1) as f32;
        let list = R::new(area.x, y, area.w, p.d(96.0) + rows * row_h);
        self.card(p, list);
        self.section_title(
            p,
            R::new(
                list.x + p.d(22.0),
                list.y + p.d(18.0),
                list.w - p.d(44.0),
                0.0,
            ),
            tr!("Nearby access points", "Điểm truy cập xung quanh"),
            tr!("Ranked by predicted speed", "Xếp theo tốc độ dự đoán"),
        );
        let inner = list.inset(p.d(22.0), 0.0);
        let joining = can_join(s);
        let cols = [0.0, 0.40, 0.52, 0.62, 0.79];
        let cx = |i: usize| inner.x + inner.w * cols[i];
        let head_y = list.y + p.d(58.0);
        let heads = tr!(
            ["NETWORK", "BAND", "SIGNAL", "PREDICTED", "STATUS"],
            ["MẠNG", "BĂNG TẦN", "TÍN HIỆU", "DỰ ĐOÁN", "TRẠNG THÁI"]
        );
        for (i, h) in heads.iter().enumerate() {
            p.label(
                h,
                R::new(cx(i), head_y, p.d(120.0), p.d(20.0)),
                self.fonts.caption,
                DIM,
            );
        }
        if s.ranked.is_empty() {
            p.centered(
                if s.scanning {
                    tr!("Scanning…", "Đang quét…")
                } else {
                    tr!(
                        "No access points yet. Select Scan.",
                        "Chưa có điểm truy cập nào. Hãy bấm Quét."
                    )
                },
                R::new(inner.x, head_y + p.d(28.0), inner.w, row_h),
                self.fonts.body,
                MUTED,
            );
        }
        for (i, c) in s.ranked.iter().enumerate() {
            let ry = head_y + p.d(28.0) + i as f32 * row_h;
            let row = R::new(list.x + p.d(8.0), ry, list.w - p.d(16.0), row_h - p.d(4.0));
            if c.current {
                p.fill(row, p.d(10.0), alpha(GOOD, 0x12));
                p.fill(
                    R::new(row.x, row.y + p.d(14.0), p.d(3.0), row.h - p.d(28.0)),
                    p.d(1.5),
                    GOOD,
                );
            } else if i > 0 {
                p.fill(
                    R::new(inner.x, ry - p.d(2.0), inner.w, 1.0),
                    0.0,
                    alpha(BORDER, 0xA0),
                );
            }
            let level = signal_level(c.bss.rssi);
            self.signal_bars(
                p,
                cx(0),
                ry + p.d(36.0),
                level,
                score_color(level as f64 * 25.0),
            );
            let name_w = inner.w * (cols[1] - cols[0]) - p.d(36.0);
            p.label(
                ap_name(&c.bss.ssid),
                R::new(cx(0) + p.d(30.0), ry + p.d(8.0), name_w, p.d(22.0)),
                self.fonts.body_bold,
                TEXT,
            );
            let mut sub = c.bss.bssid.masked();
            if let Some(ch) = c.bss.channel {
                sub = format!("{sub} · {} {ch}", tr!("Ch", "Kênh"));
            }
            if c.bss.width > 0 {
                sub = format!("{sub} · {} MHz", c.bss.width);
            }
            p.label(
                &sub,
                R::new(cx(0) + p.d(30.0), ry + p.d(30.0), name_w, p.d(18.0)),
                self.fonts.small,
                DIM,
            );
            self.chip(
                p,
                cx(1),
                ry + p.d(16.0),
                c.bss.band.label(),
                band_color(c.bss.band),
            );
            p.label(
                &format!("{} dBm", c.bss.rssi),
                R::new(cx(2), ry, p.d(80.0), row_h - p.d(4.0)),
                self.fonts.body,
                TEXT2,
            );
            let bar_w = inner.w * (cols[4] - cols[3]) - p.d(56.0);
            let bar = R::new(cx(3), ry + p.d(25.0), bar_w.max(p.d(30.0)), p.d(6.0));
            p.fill(bar, p.d(3.0), TRACK);
            let score = c.prediction.score.clamp(0.0, 100.0);
            let (a, b) = score_gradient(score);
            p.fill_gradient(
                R::new(bar.x, bar.y, bar.w * score as f32 / 100.0, bar.h),
                p.d(3.0),
                a,
                b,
                false,
            );
            p.label(
                &format!("{score:.0}"),
                R::new(bar.right() + p.d(10.0), ry, p.d(40.0), row_h - p.d(4.0)),
                self.fonts.body_bold,
                TEXT,
            );
            let show_button = joining && c.joinable;
            let view_only = tr!("View only", "Chỉ xem");
            let (state, color) = if c.current {
                (tr!("Connected", "Đang kết nối").to_string(), GOOD)
            } else if !crate::sys::can_switch() {
                (view_only.to_string(), MUTED)
            } else if c.eligible {
                (tr!("Saved", "Đã lưu").to_string(), ACCENT)
            } else {
                (c.why_not.clone().unwrap_or_else(|| view_only.into()), MUTED)
            };
            if color == MUTED {
                let w = inner.right() - cx(4) - if show_button { p.d(100.0) } else { 0.0 };
                p.label(
                    &state,
                    R::new(cx(4), ry, w, row_h - p.d(4.0)),
                    self.fonts.small,
                    MUTED,
                );
            } else {
                self.chip(p, cx(4), ry + p.d(16.0), &state, color);
            }
            if show_button {
                let label = tr!("Connect", "Kết nối");
                let bw = self.button_width(p, label, None).max(p.d(92.0));
                let b = R::new(inner.right() - bw, ry + p.d(10.0), bw, p.d(36.0));
                self.button(
                    p,
                    z,
                    b,
                    label,
                    None,
                    Style::Secondary,
                    Some(Hit::Act(Action::Connect(c.bss.bssid))),
                    true,
                );
            }
        }
        y = list.bottom();
        if !crate::sys::can_switch() {
            p.label(tr!("macOS decides which access point to join. NetPilot ranks them and monitors the connection.", "macOS tự chọn AP để kết nối. NetPilot xếp hạng các AP và theo dõi kết nối."), R::new(area.x, y + p.d(10.0), area.w, p.d(22.0)), self.fonts.small, MUTED);
            y += p.d(32.0);
        }
        y - area.y
    }

    unsafe fn interfaces(&self, p: &P, _z: &mut Vec<Zone>, area: R) -> f32 {
        let s = self.snapshot();
        if s.adapters.is_empty() {
            return self.empty_state(
                p,
                area,
                I_ETHERNET,
                tr!("Reading network adapters…", "Đang đọc card mạng…"),
                "",
                true,
            );
        }
        let mut adapters: Vec<_> = s.adapters.iter().collect();
        adapters.sort_by_key(|a| (!a.primary, !a.up));
        let gap = p.d(GAP);
        let cols = if area.w >= p.d(760.0) { 2 } else { 1 };
        let w = (area.w - gap * (cols as f32 - 1.0)) / cols as f32;
        let mut heights = vec![0.0_f32; cols];
        for a in adapters {
            let col = heights
                .iter()
                .enumerate()
                .min_by(|x, y| x.1.total_cmp(y.1))
                .map(|x| x.0)
                .unwrap_or(0);
            let x = area.x + col as f32 * (w + gap);
            let y = area.y + heights[col];
            let mut rows: Vec<(&str, String)> = Vec::new();
            if a.up {
                rows.push((
                    "IPv4",
                    if a.ipv4.is_empty() {
                        "—".into()
                    } else {
                        a.ipv4.join(", ")
                    },
                ));
                rows.push((
                    "IPv6",
                    tr!(
                        format!("{} address{}", a.ipv6, if a.ipv6 == 1 { "" } else { "es" }),
                        format!("{} địa chỉ", a.ipv6)
                    ),
                ));
                rows.push(("Router", join(&a.gateways)));
                rows.push(("DNS", join(&a.dns)));
                if let Some(bps) = a.link_bps {
                    rows.push((
                        tr!("Link speed", "Tốc độ liên kết"),
                        format!("{} Mbit/s", fmt_num(bps as f64 / 1e6)),
                    ));
                }
                rows.push((
                    tr!("Traffic", "Lưu lượng"),
                    format!("↓ {}   ↑ {}", bytes(a.rx_bytes), bytes(a.tx_bytes)),
                ));
            }
            let h = p.d(92.0)
                + rows.len() as f32 * p.d(34.0)
                + if rows.is_empty() { 0.0 } else { p.d(12.0) };
            let r = R::new(x, y, w, h);
            self.card(p, r);
            let icon = match a.kind {
                Kind::Wifi => I_WIFI,
                Kind::Vpn => I_VPN,
                Kind::Ethernet => I_ETHERNET,
                _ => I_GLOBE,
            };
            let color = if a.up { ACCENT2 } else { DIM };
            self.icon_badge(
                p,
                r.x + p.d(42.0),
                r.y + p.d(46.0),
                p.d(20.0),
                icon,
                color,
                self.fonts.icon_big,
            );
            let mut chips: Vec<(&str, u32)> = vec![(
                if a.up {
                    tr!("Up", "Hoạt động")
                } else {
                    tr!("Down", "Ngắt")
                },
                if a.up { GOOD } else { MUTED },
            )];
            if a.primary {
                chips.insert(0, (tr!("Default route", "Tuyến mặc định"), ACCENT));
            }
            let total: f32 = chips
                .iter()
                .map(|c| p.width(c.0, self.fonts.small_bold) + p.d(26.0))
                .sum();
            p.label(
                &a.name,
                R::new(
                    r.x + p.d(76.0),
                    r.y + p.d(22.0),
                    (r.w - p.d(104.0) - total).max(p.d(80.0)),
                    p.d(26.0),
                ),
                self.fonts.body_bold,
                TEXT,
            );
            p.label(
                &a.description,
                R::new(r.x + p.d(76.0), r.y + p.d(46.0), r.w - p.d(96.0), p.d(20.0)),
                self.fonts.small,
                MUTED,
            );
            self.chips(p, r.right() - p.d(14.0) - total, r.y + p.d(22.0), &chips);
            for (i, (k, v)) in rows.iter().enumerate() {
                let ry = r.y + p.d(88.0) + i as f32 * p.d(34.0);
                p.fill(
                    R::new(r.x + p.d(22.0), ry, r.w - p.d(44.0), 1.0),
                    0.0,
                    alpha(BORDER, 0xA0),
                );
                p.label(
                    k,
                    R::new(r.x + p.d(22.0), ry, p.d(110.0), p.d(34.0)),
                    self.fonts.small,
                    MUTED,
                );
                p.label_right(
                    v,
                    R::new(r.x + p.d(130.0), ry, r.w - p.d(152.0), p.d(34.0)),
                    self.fonts.body,
                    TEXT,
                );
            }
            heights[col] += h + gap;
        }
        heights.iter().cloned().fold(0.0, f32::max) - gap
    }

    unsafe fn diagnostics(&self, p: &P, _z: &mut Vec<Zone>, area: R) -> f32 {
        let s = self.snapshot();
        if s.findings.is_empty() {
            return self.empty_state(
                p,
                area,
                I_HEALTH,
                tr!("Collecting evidence…", "Đang thu thập dữ liệu…"),
                tr!(
                    "NetPilot needs a minute of measurements before it draws conclusions.",
                    "NetPilot cần khoảng một phút đo đạc trước khi đưa ra kết luận."
                ),
                true,
            );
        }
        let gap = p.d(GAP);
        let mut y = area.y;
        let text_w = area.w - p.d(110.0);
        for f in &s.findings {
            let (icon, color) = match f.level {
                Level::Good => (I_CHECK, GOOD),
                Level::Info => (I_INFO, ACCENT2),
                Level::Warn => (I_WARN, WARN),
                Level::Bad => (I_ERROR, BAD),
            };
            let evidence_h = p.height(&f.evidence, text_w, self.fonts.body);
            // Findings such as "looks healthy" carry no advice: no bulb, no space.
            let advice = f.advice.trim();
            let advice_h = if advice.is_empty() {
                0.0
            } else {
                p.height(advice, text_w - p.d(28.0), self.fonts.body) + p.d(8.0)
            };
            let h = p.d(70.0) + evidence_h + advice_h;
            let r = R::new(area.x, y, area.w, h);
            self.card(p, r);
            p.fill(
                R::new(r.x, r.y + p.d(18.0), p.d(3.0), r.h - p.d(36.0)),
                p.d(1.5),
                color,
            );
            self.icon_badge(
                p,
                r.x + p.d(44.0),
                r.y + p.d(38.0),
                p.d(18.0),
                icon,
                color,
                self.fonts.icon,
            );
            let tx = r.x + p.d(80.0);
            let conf = tr!(
                format!("{}% confident", f.confidence),
                format!("Tin cậy {}%", f.confidence)
            );
            let conf_w = p.width(&conf, self.fonts.small_bold) + p.d(18.0);
            let level_w = p.width(f.level.label(), self.fonts.small_bold) + p.d(18.0);
            p.label(
                &f.title,
                R::new(
                    tx,
                    r.y + p.d(24.0),
                    r.right() - tx - p.d(22.0) - conf_w - level_w - p.d(24.0),
                    p.d(26.0),
                ),
                self.fonts.body_bold,
                TEXT,
            );
            self.chip(
                p,
                r.right() - p.d(22.0) - conf_w - level_w - p.d(8.0),
                r.y + p.d(25.0),
                f.level.label(),
                color,
            );
            self.chip(
                p,
                r.right() - p.d(22.0) - conf_w,
                r.y + p.d(25.0),
                &conf,
                MUTED,
            );
            p.paragraph(
                &f.evidence,
                R::new(tx, r.y + p.d(56.0), text_w, evidence_h + p.d(4.0)),
                self.fonts.body,
                TEXT2,
            );
            if !advice.is_empty() {
                let ay = r.y + p.d(64.0) + evidence_h;
                p.glyph(
                    I_BULB,
                    R::new(tx, ay, p.d(18.0), p.d(20.0)),
                    self.fonts.icon_small,
                    WARN,
                );
                p.paragraph(
                    advice,
                    R::new(tx + p.d(28.0), ay, text_w - p.d(28.0), advice_h),
                    self.fonts.body,
                    TEXT,
                );
            }
            y = r.bottom() + gap;
        }
        y - gap - area.y
    }

    unsafe fn history(&self, p: &P, _z: &mut Vec<Zone>, area: R) -> f32 {
        let s = self.snapshot();
        let gap = p.d(GAP);
        let mut y = area.y;
        // Speed tests.
        let row_h = p.d(48.0);
        let rows = s.speeds.len().max(1) as f32;
        let r = R::new(area.x, y, area.w, p.d(92.0) + rows * row_h);
        self.card(p, r);
        self.section_title(
            p,
            R::new(r.x + p.d(22.0), r.y + p.d(18.0), r.w - p.d(44.0), 0.0),
            tr!("Speed tests", "Các lần đo tốc độ"),
            &tr!(
                format!("{} saved", s.speeds.len()),
                format!("Đã lưu {}", s.speeds.len())
            ),
        );
        let inner = r.inset(p.d(22.0), 0.0);
        let cols = [0.0, 0.20, 0.42, 0.56, 0.72, 0.88];
        let cx = |i: usize| inner.x + inner.w * cols[i];
        let head = r.y + p.d(56.0);
        let heads = tr!(
            ["WHEN", "NETWORK", "BAND", "DOWNLOAD", "UPLOAD", "PING"],
            [
                "THỜI GIAN",
                "MẠNG",
                "BĂNG TẦN",
                "TẢI XUỐNG",
                "TẢI LÊN",
                "PING"
            ]
        );
        for (i, h) in heads.iter().enumerate() {
            p.label(
                h,
                R::new(cx(i), head, p.d(120.0), p.d(20.0)),
                self.fonts.caption,
                DIM,
            );
        }
        if s.speeds.is_empty() {
            p.label(
                tr!(
                    "No speed tests yet. Run one from Overview.",
                    "Chưa có lần đo nào. Hãy đo tại trang Tổng quan."
                ),
                R::new(inner.x, head + p.d(26.0), inner.w, row_h),
                self.fonts.body,
                MUTED,
            );
        }
        for (i, t) in s.speeds.iter().rev().enumerate() {
            let ry = head + p.d(26.0) + i as f32 * row_h;
            p.fill(R::new(inner.x, ry, inner.w, 1.0), 0.0, alpha(BORDER, 0xA0));
            let cell = |c: usize| R::new(cx(c), ry, inner.w * 0.2, row_h);
            p.label(&ago(t.at), cell(0), self.fonts.body, TEXT2);
            p.label(ap_name(&t.network), cell(1), self.fonts.body_bold, TEXT);
            if !t.band.is_empty() {
                let band = match t.band.as_str() {
                    "5 GHz" => Band::G5,
                    "6 GHz" => Band::G6,
                    "2.4 GHz" => Band::G2,
                    _ => Band::Unknown,
                };
                self.chip(p, cx(2), ry + p.d(12.0), &t.band, band_color(band));
            }
            p.label(&mbps(t.down_mbps), cell(3), self.fonts.body_bold, ACCENT2);
            p.label(&mbps(t.up_mbps), cell(4), self.fonts.body_bold, VIOLET);
            p.label(
                &t.ping_ms
                    .map(|v| format!("{v:.0} ms"))
                    .unwrap_or_else(|| "—".into()),
                cell(5),
                self.fonts.body,
                TEXT2,
            );
        }
        y = r.bottom() + gap;

        // Activity timeline.
        let text_w = area.w - p.d(200.0);
        let heights: Vec<f32> = s
            .events
            .iter()
            .rev()
            .map(|e| {
                p.height(&e.text.replace('\n', " "), text_w, self.fonts.body)
                    .max(p.d(20.0))
                    + p.d(26.0)
            })
            .collect();
        let body: f32 = if heights.is_empty() {
            p.d(44.0)
        } else {
            heights.iter().sum()
        };
        let r = R::new(area.x, y, area.w, p.d(70.0) + body);
        self.card(p, r);
        self.section_title(
            p,
            R::new(r.x + p.d(22.0), r.y + p.d(18.0), r.w - p.d(44.0), 0.0),
            tr!("Activity", "Hoạt động"),
            "",
        );
        if s.events.is_empty() {
            p.label(
                tr!(
                    "Speed tests, suggestions and Wi-Fi changes will appear here.",
                    "Các lần đo tốc độ, gợi ý và thay đổi Wi-Fi sẽ hiện ở đây."
                ),
                R::new(r.x + p.d(22.0), r.y + p.d(56.0), r.w - p.d(44.0), p.d(24.0)),
                self.fonts.body,
                MUTED,
            );
        }
        let mut ey = r.y + p.d(60.0);
        let count = heights.len();
        for (i, (e, h)) in s.events.iter().rev().zip(heights).enumerate() {
            let color = match e.kind {
                EventKind::Switched => GOOD,
                EventKind::RolledBack | EventKind::Failed => BAD,
                EventKind::Suggested => ACCENT,
                EventKind::SpeedTest => ACCENT2,
                EventKind::FindFastest => VIOLET,
                EventKind::Note => MUTED,
            };
            let dot_x = r.x + p.d(32.0);
            if i + 1 < count {
                p.fill(R::new(dot_x - 0.5, ey + p.d(16.0), 1.0, h), 0.0, BORDER);
            }
            p.circle(dot_x, ey + p.d(10.0), p.d(7.0), alpha(color, 0x30));
            p.circle(dot_x, ey + p.d(10.0), p.d(3.5), color);
            p.paragraph(
                &e.text.replace('\n', " "),
                R::new(r.x + p.d(56.0), ey, text_w, h),
                self.fonts.body,
                TEXT,
            );
            p.label_right(
                &ago(e.at),
                R::new(r.right() - p.d(160.0), ey, p.d(138.0), p.d(20.0)),
                self.fonts.small,
                MUTED,
            );
            ey += h;
        }
        r.bottom() - area.y
    }

    unsafe fn settings(&self, p: &P, z: &mut Vec<Zone>, area: R) -> f32 {
        let s = self.snapshot();
        let gap = p.d(GAP);
        let mut y = area.y;
        let row_h = p.d(68.0);

        let toggle_rows =
            |this: &Self, z: &mut Vec<Zone>, top: f32, rows: &[(&str, &str, bool, Action)]| {
                for (i, (title, detail, on, action)) in rows.iter().enumerate() {
                    let ry = top + i as f32 * row_h;
                    if i > 0 {
                        p.fill(
                            R::new(area.x + p.d(22.0), ry, area.w - p.d(44.0), 1.0),
                            0.0,
                            alpha(BORDER, 0xA0),
                        );
                    }
                    p.label(
                        title,
                        R::new(
                            area.x + p.d(22.0),
                            ry + p.d(12.0),
                            area.w - p.d(120.0),
                            p.d(24.0),
                        ),
                        this.fonts.body_bold,
                        TEXT,
                    );
                    p.label(
                        detail,
                        R::new(
                            area.x + p.d(22.0),
                            ry + p.d(36.0),
                            area.w - p.d(120.0),
                            p.d(20.0),
                        ),
                        this.fonts.small,
                        MUTED,
                    );
                    this.toggle(
                        p,
                        z,
                        area.right() - p.d(66.0),
                        ry + row_h / 2.0,
                        *on,
                        *action,
                    );
                }
            };

        // Language.
        let r = R::new(area.x, y, area.w, p.d(150.0));
        self.card(p, r);
        self.section_title(
            p,
            R::new(r.x + p.d(22.0), r.y + p.d(18.0), r.w - p.d(44.0), 0.0),
            tr!("Language", "Ngôn ngữ"),
            // The other language's word, for anyone who cannot read this one.
            tr!("Ngôn ngữ", "Language"),
        );
        let languages: Vec<(&str, bool, Hit)> =
            [Language::System, Language::English, Language::Vietnamese]
                .into_iter()
                .map(|language| {
                    (
                        language_name(language),
                        s.settings.language == language,
                        Hit::Act(Action::Language(language)),
                    )
                })
                .collect();
        self.segmented(
            p,
            z,
            r.x + p.d(22.0),
            r.y + p.d(56.0),
            r.w - p.d(44.0),
            &languages,
        );
        p.label(
            if cfg!(windows) {
                tr!(
                    "System follows the Windows display language.",
                    "Hệ thống: dùng theo ngôn ngữ hiển thị của Windows."
                )
            } else {
                tr!(
                    "System follows the language of your computer.",
                    "Hệ thống: dùng theo ngôn ngữ của máy tính."
                )
            },
            R::new(
                r.x + p.d(22.0),
                r.y + p.d(108.0),
                r.w - p.d(44.0),
                p.d(22.0),
            ),
            self.fonts.small,
            MUTED,
        );
        y = r.bottom() + gap;

        if crate::sys::can_switch() {
            let r = R::new(area.x, y, area.w, p.d(178.0) + row_h * 3.0);
            self.card(p, r);
            self.section_title(
                p,
                R::new(r.x + p.d(22.0), r.y + p.d(18.0), r.w - p.d(44.0), 0.0),
                tr!("Wi-Fi switching", "Chuyển đổi Wi-Fi"),
                "",
            );
            let modes: Vec<(&str, bool, Hit)> = [
                (Mode::Watch, tr!("Watch", "Theo dõi")),
                (Mode::Suggest, tr!("Suggest", "Gợi ý")),
                (Mode::Auto, tr!("Auto", "Tự động")),
            ]
            .into_iter()
            .map(|(mode, label)| {
                (
                    label,
                    s.settings.mode == mode,
                    Hit::Act(Action::SetMode(mode)),
                )
            })
            .collect();
            self.segmented(
                p,
                z,
                r.x + p.d(22.0),
                r.y + p.d(56.0),
                r.w - p.d(44.0),
                &modes,
            );
            let explain = match s.settings.mode {
                Mode::Watch => tr!(
                    "Only measure. NetPilot never suggests or changes access points.",
                    "Chỉ đo đạc. NetPilot không bao giờ gợi ý hay đổi AP."
                ),
                Mode::Suggest => tr!(
                    "Notify you when a clearly faster access point is in range. You decide whether to switch.",
                    "Báo cho bạn khi có AP nhanh hơn rõ rệt ở gần. Bạn quyết định có chuyển hay không."
                ),
                Mode::Auto => tr!(
                    "Always stay on the fastest access point and saved network in range. Every switch is measured and rolled back if it is not faster.",
                    "Luôn dùng AP và mạng đã lưu nhanh nhất trong vùng phủ sóng. Mỗi lần chuyển đều được đo và hoàn tác nếu không nhanh hơn."
                ),
            };
            p.paragraph(
                explain,
                R::new(
                    r.x + p.d(22.0),
                    r.y + p.d(108.0),
                    r.w - p.d(44.0),
                    p.d(44.0),
                ),
                self.fonts.small,
                MUTED,
            );
            let top = r.y + p.d(160.0);
            p.fill(
                R::new(r.x + p.d(22.0), top, r.w - p.d(44.0), 1.0),
                0.0,
                alpha(BORDER, 0xA0),
            );
            toggle_rows(
                self,
                z,
                top,
                &[
                    (
                        tr!("Switch between saved networks", "Chuyển giữa các mạng đã lưu"),
                        tr!(
                            "Also move to other saved Wi-Fi names, such as a second router. Phone hotspots are skipped.",
                            "Chuyển cả sang Wi-Fi đã lưu có tên khác, như router thứ hai. Bỏ qua điểm phát từ điện thoại."
                        ),
                        s.settings.other_networks,
                        Action::Other,
                    ),
                    (
                        tr!(
                            "Pause while a VPN carries all traffic",
                            "Tạm dừng khi VPN chuyển toàn bộ lưu lượng"
                        ),
                        tr!(
                            "Only full-tunnel VPNs pause switching. Tailscale, ZeroTier and split tunnels do not.",
                            "Chỉ VPN full-tunnel mới tạm dừng việc chuyển. Tailscale, ZeroTier và split tunnel thì không."
                        ),
                        s.settings.respect_vpn,
                        Action::RespectVpn,
                    ),
                    (
                        tr!(
                            "Pause during calls and uploads",
                            "Tạm dừng khi đang gọi hoặc tải lên"
                        ),
                        tr!(
                            "Wait while sustained two-way traffic is flowing.",
                            "Chờ khi đang có lưu lượng hai chiều kéo dài."
                        ),
                        s.settings.respect_calls,
                        Action::RespectCalls,
                    ),
                ],
            );
            y = r.bottom() + gap;
        }

        let r = R::new(area.x, y, area.w, p.d(64.0) + row_h * 3.0);
        self.card(p, r);
        self.section_title(
            p,
            R::new(r.x + p.d(22.0), r.y + p.d(18.0), r.w - p.d(44.0), 0.0),
            tr!("General", "Chung"),
            "",
        );
        let start = if cfg!(windows) {
            tr!("Start with Windows", "Khởi động cùng Windows")
        } else {
            tr!("Open at login", "Mở khi đăng nhập")
        };
        toggle_rows(
            self,
            z,
            r.y + p.d(56.0),
            &[
                (
                    start,
                    tr!(
                        "Start quietly in the notification area when you sign in.",
                        "Chạy ngầm trong khay hệ thống khi bạn đăng nhập."
                    ),
                    self.autostart,
                    Action::Startup,
                ),
                (
                    tr!("Keep running when closed", "Tiếp tục chạy khi đóng cửa sổ"),
                    tr!(
                        "Closing the window leaves NetPilot monitoring in the tray.",
                        "Khi đóng cửa sổ, NetPilot vẫn theo dõi từ khay hệ thống."
                    ),
                    s.settings.close_to_tray,
                    Action::Tray,
                ),
                (
                    tr!("Notifications", "Thông báo"),
                    tr!(
                        "Tell me about faster access points, problems and updates.",
                        "Báo cho tôi về AP nhanh hơn, sự cố và bản cập nhật."
                    ),
                    s.settings.notifications,
                    Action::Notifications,
                ),
            ],
        );
        y = r.bottom() + gap;

        // Updates.
        let r = R::new(area.x, y, area.w, p.d(104.0));
        self.card(p, r);
        DrawIconEx(
            p.dc,
            (r.x + p.d(22.0)) as i32,
            (r.y + p.d(28.0)) as i32,
            if self.logo.1.is_null() {
                self.icon
            } else {
                self.logo.1
            },
            self.logo.0.max(32),
            self.logo.0.max(32),
            0,
            null_mut(),
            DI_NORMAL,
        );
        let bh = p.d(40.0);
        let by = r.y + (r.h - bh) / 2.0;
        let mut right = r.right() - p.d(22.0);
        if self.controller.installing() {
            let label = tr!("Installing…", "Đang cài đặt…");
            let w = self.button_width(p, label, None);
            self.button(
                p,
                z,
                R::new(right - w, by, w, bh),
                label,
                None,
                Style::Primary,
                None,
                true,
            );
            right -= w;
        } else if let Some(u) = self.controller.update() {
            let label = format!("{} {}", tr!("Install", "Cài đặt"), u.version);
            let w = self.button_width(p, &label, Some(I_DOWN));
            self.button(
                p,
                z,
                R::new(right - w, by, w, bh),
                &label,
                Some(I_DOWN),
                Style::Primary,
                Some(Hit::Act(Action::Install)),
                true,
            );
            right -= w + p.d(10.0);
            let label = tr!("What's new", "Có gì mới");
            let w = self.button_width(p, label, None);
            self.button(
                p,
                z,
                R::new(right - w, by, w, bh),
                label,
                None,
                Style::Secondary,
                Some(Hit::Act(Action::Release)),
                true,
            );
            right -= w;
        } else {
            let checking = self.controller.checking_update();
            let label = if checking {
                tr!("Checking…", "Đang kiểm tra…")
            } else {
                tr!("Check for updates", "Kiểm tra cập nhật")
            };
            let w = self.button_width(p, label, Some(I_SYNC));
            self.button(
                p,
                z,
                R::new(right - w, by, w, bh),
                label,
                Some(I_SYNC),
                Style::Secondary,
                (!checking).then_some(Hit::Act(Action::Update)),
                true,
            );
            right -= w;
        }
        let text_w = (right - r.x - p.d(86.0)).max(p.d(120.0));
        p.label(
            &format!("NetPilot {}", updates::CURRENT),
            R::new(r.x + p.d(70.0), r.y + p.d(26.0), text_w, p.d(26.0)),
            self.fonts.body_bold,
            TEXT,
        );
        let status = self.controller.update_status();
        let status = if status.is_empty() {
            tr!(
                "Checks GitHub Releases every few hours.",
                "Kiểm tra GitHub Releases vài giờ một lần."
            )
        } else {
            status
        };
        p.label(
            status,
            R::new(r.x + p.d(70.0), r.y + p.d(52.0), text_w, p.d(22.0)),
            self.fonts.small,
            MUTED,
        );
        y = r.bottom() + gap;

        // About.
        let r = R::new(area.x, y, area.w, p.d(84.0));
        self.card(p, r);
        p.label(
            tr!(
                "Open source under the MIT license",
                "Mã nguồn mở theo giấy phép MIT"
            ),
            R::new(
                r.x + p.d(22.0),
                r.y + p.d(18.0),
                r.w - p.d(200.0),
                p.d(24.0),
            ),
            self.fonts.body_bold,
            TEXT,
        );
        p.label(
            tr!(
                "No account, no telemetry. Settings and history stay on this computer.",
                "Không cần tài khoản, không thu thập dữ liệu. Cài đặt và lịch sử chỉ lưu trên máy này."
            ),
            R::new(
                r.x + p.d(22.0),
                r.y + p.d(44.0),
                r.w - p.d(200.0),
                p.d(20.0),
            ),
            self.fonts.small,
            MUTED,
        );
        let w = self.button_width(p, "GitHub", Some(I_LINK));
        self.button(
            p,
            z,
            R::new(r.right() - p.d(22.0) - w, r.y + p.d(22.0), w, p.d(40.0)),
            "GitHub",
            Some(I_LINK),
            Style::Secondary,
            Some(Hit::Act(Action::Website)),
            true,
        );
        r.bottom() - area.y
    }
}

// ----- formatting ---------------------------------------------------------------------

fn can_pilot(s: &Snapshot) -> bool {
    crate::sys::can_switch()
        && s.task.is_none()
        && !s.scanning
        && s.block.is_none()
        && s.primary().is_some_and(|a| a.kind == Kind::Wifi)
        && s.link.as_ref().is_some_and(|l| !l.profile.is_empty())
        && (s.suggestion.is_some() || s.ranked.iter().any(|c| c.eligible))
}

/// A hand-picked switch only needs a Wi-Fi link and no other task running.
fn can_join(s: &Snapshot) -> bool {
    crate::sys::can_switch() && s.task.is_none() && s.link.is_some()
}

fn network_name(s: &Snapshot) -> String {
    s.link
        .as_ref()
        .map(|l| ap_name(&l.ssid).to_string())
        .or_else(|| s.primary().map(|a| a.name.clone()))
        .unwrap_or_else(|| tr!("No connection", "Không có kết nối").into())
}

fn ap_name(ssid: &str) -> &str {
    if ssid.is_empty() {
        tr!("Hidden network", "Mạng ẩn")
    } else {
        ssid
    }
}

fn signal_level(rssi: i32) -> usize {
    match rssi {
        r if r >= -55 => 4,
        r if r >= -65 => 3,
        r if r >= -75 => 2,
        r if r >= -85 => 1,
        _ => 0,
    }
}

fn score_color(v: f64) -> u32 {
    if v >= 75.0 {
        GOOD
    } else if v >= 50.0 {
        WARN
    } else {
        BAD
    }
}

fn score_gradient(v: f64) -> (u32, u32) {
    if v >= 75.0 {
        (ACCENT2, GOOD)
    } else if v >= 50.0 {
        (0xFFFDE047, WARN)
    } else {
        (0xFFFB7185, BAD)
    }
}

fn quality_word(v: f64) -> &'static str {
    match v {
        v if v >= 85.0 => tr!("Excellent", "Rất tốt"),
        v if v >= 70.0 => tr!("Good", "Tốt"),
        v if v >= 50.0 => tr!("Fair", "Khá"),
        _ => tr!("Poor", "Kém"),
    }
}

fn grade(v: f64, good: f64, fair: f64) -> u32 {
    if v <= good {
        GOOD
    } else if v <= fair {
        WARN
    } else {
        BAD
    }
}

fn band_color(b: Band) -> u32 {
    match b {
        Band::G2 => WARN,
        Band::G5 => ACCENT,
        Band::G6 => VIOLET,
        Band::Unknown => MUTED,
    }
}

fn fmt_num(v: f64) -> String {
    if v >= 100.0 {
        format!("{v:.0}")
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

fn ms_num(v: Option<f64>) -> String {
    match v {
        Some(m) if m < 10.0 => format!("{m:.1}"),
        Some(m) => format!("{m:.0}"),
        None => "—".into(),
    }
}

fn mbps(v: Option<f64>) -> String {
    v.map(|m| format!("{} Mbit/s", fmt_num(m)))
        .unwrap_or_else(|| "—".into())
}

fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.0} MB", n / 1e6)
    } else {
        format!("{:.0} KB", n / 1e3)
    }
}

fn join(list: &[std::net::IpAddr]) -> String {
    if list.is_empty() {
        "—".into()
    } else {
        list.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..=89 => format!("{seconds} {}", tr!("s", "giây")),
        90..=5399 => format!("{} {}", (seconds + 30) / 60, tr!("min", "phút")),
        _ => format!("{} {}", (seconds + 1800) / 3600, tr!("h", "giờ")),
    }
}

fn ago(at: u64) -> String {
    if at == 0 {
        return "—".into();
    }
    let seconds = crate::util::now().saturating_sub(at);
    match seconds {
        0..=44 => tr!("just now", "vừa xong").into(),
        45..=3599 => format!("{} {}", (seconds + 30) / 60, tr!("min ago", "phút trước")),
        3600..=86_399 => format!("{} {}", seconds / 3600, tr!("h ago", "giờ trước")),
        86_400..=172_799 => tr!("yesterday", "hôm qua").into(),
        _ => format!("{} {}", seconds / 86_400, tr!("days ago", "ngày trước")),
    }
}

fn copy_wide(dest: &mut [u16], value: &str) {
    dest.fill(0);
    let max = dest.len() - 1;
    for (slot, value) in dest[..max].iter_mut().zip(value.encode_utf16()) {
        *slot = value;
    }
}

/// Write the back buffer as a 32-bit BMP (screenshots for the README).
unsafe fn save_bitmap(dc: HDC, bitmap: HBITMAP, w: i32, h: i32, path: &std::path::Path) {
    let mut info: BITMAPINFO = mem::zeroed();
    info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = w;
    info.bmiHeader.biHeight = h;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    GetDIBits(
        dc,
        bitmap,
        0,
        h as u32,
        pixels.as_mut_ptr().cast(),
        &mut info,
        DIB_RGB_COLORS,
    );
    for px in pixels.chunks_exact_mut(4) {
        px[3] = 255;
    }
    let mut file = Vec::with_capacity(54 + pixels.len());
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&(54 + pixels.len() as u32).to_le_bytes());
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(&54u32.to_le_bytes());
    let header = std::slice::from_raw_parts(
        (&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(),
        40,
    );
    file.extend_from_slice(header);
    file.extend_from_slice(&pixels);
    let _ = std::fs::write(path, file);
}

// ----- window procedure ------------------------------------------------------------------

fn mouse(l: LPARAM) -> (f32, f32) {
    (
        (l & 0xFFFF) as i16 as f32,
        ((l >> 16) & 0xFFFF) as i16 as f32,
    )
}

unsafe extern "system" fn procedure(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let handled = APP.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        let app = slot.as_mut()?;
        match msg {
            WM_PAINT => app.paint(),
            WM_ERASEBKGND => return Some(1),
            WM_SIZE => {
                app.invalidate();
            }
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
                app.set_dpi((w & 0xFFFF) as u32);
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(l as *mut MINMAXINFO);
                let dpi = GetDpiForWindow(window).max(96) as i32;
                info.ptMinTrackSize.x = 1000 * dpi / 96;
                info.ptMinTrackSize.y = 640 * dpi / 96;
            }
            WM_TIMER if w == POLL_TIMER => app.timer(),
            WM_TIMER if w == ANIM_TIMER => app.animate(),
            WM_MOUSEMOVE => {
                let (x, y) = mouse(l);
                if !app.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking = true;
                }
                if let Some((start_y, start_scroll)) = app.drag {
                    let track = app.viewport.h - 12.0 * app.s();
                    let thumb = (track * app.viewport.h / app.content_h).max(40.0 * app.s());
                    let ratio = app.max_scroll() / (track - thumb).max(1.0);
                    let target =
                        (start_scroll + (y - start_y) * ratio).clamp(0.0, app.max_scroll());
                    app.scroll = target;
                    app.scroll_target = target;
                    app.invalidate();
                } else {
                    let hit = app.hit_at(x, y);
                    if hit != app.hover {
                        app.hover = hit;
                        app.invalidate();
                    }
                }
            }
            WM_MOUSELEAVE => {
                app.tracking = false;
                if app.hover.is_some() && app.drag.is_none() {
                    app.hover = None;
                    app.invalidate();
                }
            }
            WM_SETCURSOR if (l & 0xFFFF) as u32 == HTCLIENT => {
                let cursor = if app.hover.is_some_and(|h| h != Hit::Thumb) {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                SetCursor(LoadCursorW(null_mut(), cursor));
                return Some(1);
            }
            WM_LBUTTONDOWN => {
                let (x, y) = mouse(l);
                let hit = app.hit_at(x, y);
                app.pressed = hit;
                if hit == Some(Hit::Thumb) {
                    app.drag = Some((y, app.scroll));
                } else if hit.is_none() && app.modal.is_some() {
                    // Clicking outside the dialog does nothing.
                }
                SetCapture(window);
                app.invalidate();
            }
            WM_LBUTTONUP => {
                ReleaseCapture();
                let (x, y) = mouse(l);
                let pressed = app.pressed.take();
                app.drag = None;
                let hit = app.hit_at(x, y);
                if let Some(hit) = hit.filter(|h| Some(*h) == pressed) {
                    app.activate(hit);
                }
                app.hover = app.hit_at(x, y);
                app.invalidate();
            }
            WM_MOUSEWHEEL => {
                if app.modal.is_none() {
                    let delta = ((w >> 16) & 0xFFFF) as i16 as f32 / 120.0;
                    app.scroll_by(-delta * 96.0 * app.s());
                }
            }
            WM_KEYDOWN => {
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                match w as u16 {
                    VK_ESCAPE if app.modal.is_some() => app.activate(Hit::ModalCancel),
                    VK_RETURN if app.modal.is_some() => app.activate(Hit::ModalOk),
                    VK_TAB if ctrl => {
                        let shift = GetKeyState(0x10) < 0;
                        let n = CAPTURE_NAMES.len();
                        app.go((app.controller.tab + if shift { n - 1 } else { 1 }) % n);
                    }
                    k @ 0x31..=0x36 if ctrl => app.go((k - 0x31) as usize),
                    0x21 => app.scroll_by(-app.viewport.h * 0.85),
                    0x22 => app.scroll_by(app.viewport.h * 0.85),
                    0x26 => app.scroll_by(-60.0 * app.s()),
                    0x28 => app.scroll_by(60.0 * app.s()),
                    _ => return None,
                }
            }
            WM_CLOSE
                if !app.smoke
                    && app.tray_ready
                    && app.controller.snapshot.settings.close_to_tray =>
            {
                app.set_visible(false)
            }
            WM_CLOSE | WM_DESTROY => app.quit(),
            WM_ENDSESSION if w != 0 => app.quit(),
            WM_COMMAND if w as u16 == QUIT => app.quit(),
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

unsafe fn dark_frame(window: HWND) {
    let on: i32 = 1;
    DwmSetWindowAttribute(window, 20, (&on as *const i32).cast(), 4);
    let caption = colorref(BG);
    DwmSetWindowAttribute(window, 35, (&caption as *const u32).cast(), 4);
    let text = colorref(TEXT);
    DwmSetWindowAttribute(window, 36, (&text as *const u32).cast(), 4);
    let border = colorref(BORDER);
    DwmSetWindowAttribute(window, 34, (&border as *const u32).cast(), 4);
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
        let mut token = 0usize;
        let input = gp::GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        if gp::GdiplusStartup(&mut token, &input, null_mut()) != 0 {
            return Err("GDI+ is not available".into());
        }
        let mut icon = LoadIconW(instance, 1usize as *const u16);
        if icon.is_null() {
            icon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let small = LoadImageW(
            instance,
            1usize as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        ) as HICON;
        let small = if small.is_null() { icon } else { small };
        let background = CreateSolidBrush(colorref(BG));
        let wc = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: background,
            lpszClassName: class.as_ptr(),
            ..mem::zeroed()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut area: RECT = mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        let dpi = {
            let dc = GetDC(null_mut());
            let d = GetDeviceCaps(dc, LOGPIXELSX as i32);
            ReleaseDC(null_mut(), dc);
            d.max(96)
        };
        let width = (1180 * dpi / 96).min(area.right - area.left).max(400);
        let height = (780 * dpi / 96).min(area.bottom - area.top).max(320);
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("NetPilot").as_ptr(),
            WS_OVERLAPPEDWINDOW,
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
        dark_frame(window);
        let app = App::create(window, hidden, smoke, icon, small);
        let visible = !hidden || !app.tray_ready;
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        if visible {
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
        }
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                app.score_shown = 0.0;
                app.update_animation();
            }
        });
        SetTimer(
            window,
            POLL_TIMER,
            if smoke {
                300
            } else if visible {
                POLL_VISIBLE_MS
            } else {
                POLL_HIDDEN_MS
            },
            None,
        );
        let mut message: MSG = mem::zeroed();
        loop {
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                -1 => return Err(std::io::Error::last_os_error().to_string()),
                0 => break,
                _ => {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
        KillTimer(window, POLL_TIMER);
        KillTimer(window, ANIM_TIMER);
        let mut app = APP
            .with(|slot| slot.borrow_mut().take())
            .expect("initialized window");
        DestroyWindow(window);
        app.free_buffer();
        app.fonts.delete();
        if !app.logo.1.is_null() {
            DestroyIcon(app.logo.1);
        }
        DeleteObject(background);
        gp::GdiplusShutdown(token);
    }
    Ok(())
}
