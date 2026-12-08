//! AppKit presentation of the shared dashboard. Only the main thread owns UI state.

use std::{
    cell::{Cell, OnceCell, RefCell},
    ptr,
};

use objc2::{
    class, define_class, msg_send,
    rc::{autoreleasepool, Allocated, Retained},
    runtime::{AnyObject, NSObject, NSObjectProtocol},
    sel, AnyThread, DefinedClass, MainThreadMarker,
};

use super::view::{tabs, Action, Controller};
use crate::{i18n::tr, sys::text};

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    origin: [f64; 2],
    size: [f64; 2],
}

unsafe impl objc2::Encode for Rect {
    const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
        "CGRect",
        &[
            objc2::Encoding::Struct(
                "CGPoint",
                &[objc2::Encoding::Double, objc2::Encoding::Double],
            ),
            objc2::Encoding::Struct(
                "CGSize",
                &[objc2::Encoding::Double, objc2::Encoding::Double],
            ),
        ],
    );
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        origin: [x, y],
        size: [width, height],
    }
}

struct Ui {
    dashboard: RefCell<Controller>,
    app: Retained<AnyObject>,
    window: Retained<AnyObject>,
    status_button: Retained<AnyObject>,
    _status_item: Retained<AnyObject>,
    heading: Retained<AnyObject>,
    body: Retained<AnyObject>,
    tab_buttons: Vec<Retained<AnyObject>>,
    menu_items: Vec<Retained<AnyObject>>,
    buttons: Vec<Retained<AnyObject>>,
    actions: RefCell<Vec<Action>>,
    last_body: RefCell<String>,
    timer: RefCell<Option<Retained<AnyObject>>>,
    location: RefCell<Option<Retained<AnyObject>>>,
    smoke: Option<Cell<usize>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = OnceCell<Ui>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    impl Delegate {
        #[unsafe(method(selectTab:))]
        fn select_tab(&self, sender: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            if let Ok(index) = usize::try_from(tag) {
                if index < tabs().len() {
                    ui.dashboard.borrow_mut().tab = index;
                    self.refresh();
                }
            }
        }

        #[unsafe(method(performAction:))]
        fn perform_action(&self, sender: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            let Some(action) = ui.actions.borrow().get(tag as usize).copied() else { return };
            let confirmation = ui.dashboard.borrow().confirmation(action);
            if confirmation.is_some_and(|message| !unsafe { confirm(&message) }) { return; }
            if matches!(action, Action::Location) {
                unsafe {
                    let manager = ui.location.borrow_mut().get_or_insert_with(|| {
                        let manager: Allocated<AnyObject> = msg_send![class!(CLLocationManager), alloc];
                        msg_send![manager, init]
                    }).clone();
                    let state: i32 = msg_send![&*manager, authorizationStatus];
                    // First request prompts. Subsequent clicks can open Settings.
                    if state == 0 {
                        let _: () = msg_send![&*manager, requestWhenInUseAuthorization];
                    } else {
                        crate::sys::open_location_settings();
                    }
                }
            } else {
                ui.dashboard.borrow_mut().act(action);
            }
            self.refresh();
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let changed = ui.dashboard.borrow_mut().poll(ui.smoke.is_some());
            if let Some(step) = &ui.smoke {
                let index = step.get();
                if index == tabs().len() {
                    self.quit();
                    return;
                }
                ui.dashboard.borrow_mut().tab = index;
                step.set(index + 1);
                self.refresh();
            } else {
                if let Some(message) = ui.dashboard.borrow_mut().update_notice.take() {
                    unsafe {
                        let _: () = msg_send![&*ui.window, setTitle: &*text(&format!("NetPilot — {message}"))];
                        let _: () = msg_send![&*ui.status_button, setTitle: &*text("NetPilot ↑")];
                    }
                }
                let visible: bool = unsafe { msg_send![&*ui.window, isVisible] };
                if changed && visible { self.refresh(); }
            }
        }

        #[unsafe(method(showWindow:))]
        fn show_window(&self, _: &AnyObject) {
            self.show();
        }

        #[unsafe(method(quitNetPilot:))]
        fn quit_selected(&self, _: &AnyObject) {
            self.quit();
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _: &AnyObject, _: bool) -> bool {
            self.show();
            true
        }

        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _: &AnyObject) -> bool {
            let Some(ui) = self.ivars().get() else { return true.into() };
            if ui.dashboard.borrow().snapshot.settings.close_to_tray {
                ui.dashboard.borrow().engine.send(crate::engine::Command::Visible(false));
                unsafe {
                    let _: () = msg_send![&*ui.window, orderOut: ptr::null::<AnyObject>()];
                    let _: bool = msg_send![&*ui.app, setActivationPolicy: 1isize];
                }
            } else {
                self.quit();
            }
            false
        }
    }
);

impl Delegate {
    fn show(&self) {
        let Some(ui) = self.ivars().get() else { return };
        ui.dashboard
            .borrow()
            .engine
            .send(crate::engine::Command::Visible(true));
        unsafe {
            let _: bool = msg_send![&*ui.app, setActivationPolicy: 0isize];
            let _: () = msg_send![&*ui.window, makeKeyAndOrderFront: ptr::null::<AnyObject>()];
            let _: () = msg_send![&*ui.app, activateIgnoringOtherApps: true];
        }
        self.refresh();
    }

    fn quit(&self) {
        let Some(ui) = self.ivars().get() else { return };
        if let Some(timer) = ui.timer.borrow_mut().take() {
            unsafe {
                let _: () = msg_send![&*timer, invalidate];
            }
        }
        ui.dashboard
            .borrow()
            .engine
            .send(crate::engine::Command::Quit);
        unsafe {
            let _: () = msg_send![&*ui.app, terminate: self];
        }
    }

    fn refresh(&self) {
        let Some(ui) = self.ivars().get() else { return };
        let view = ui.dashboard.borrow().view();
        unsafe {
            // Titles follow the interface language, which can change at runtime.
            for (control, name) in ui.tab_buttons.iter().zip(tabs()) {
                let _: () = msg_send![&**control, setTitle: &*text(name)];
            }
            for (item, title) in ui.menu_items.iter().zip(menu_titles()) {
                let _: () = msg_send![&**item, setTitle: &*text(title)];
            }
            let _: () = msg_send![&*ui.heading, setStringValue: &*text(&view.heading)];
            if *ui.last_body.borrow() != view.body {
                let _: () = msg_send![&*ui.body, setString: &*text(&view.body)];
                *ui.last_body.borrow_mut() = view.body;
            }
            let mut actions = ui.actions.borrow_mut();
            actions.clear();
            for (index, control) in ui.buttons.iter().enumerate() {
                let button = view.buttons.get(index);
                let _: () = msg_send![&**control, setHidden: button.is_none()];
                if let Some(button) = button {
                    let _: () = msg_send![&**control, setTitle: &*text(&button.0)];
                    actions.push(button.1);
                }
            }
        }
    }
}

fn menu_titles() -> [&'static str; 2] {
    [
        tr!("Open NetPilot", "Mở NetPilot"),
        tr!("Quit NetPilot", "Thoát NetPilot"),
    ]
}

unsafe fn confirm(message: &str) -> bool {
    let alert: Allocated<AnyObject> = msg_send![class!(NSAlert), alloc];
    let alert: Retained<AnyObject> = msg_send![alert, init];
    let _: () =
        msg_send![&*alert, setMessageText: &*text(tr!("Confirm action", "Xác nhận thao tác"))];
    let _: () = msg_send![&*alert, setInformativeText: &*text(message)];
    let _: Retained<AnyObject> =
        msg_send![&*alert, addButtonWithTitle: &*text(tr!("Cancel", "Hủy"))];
    let _: Retained<AnyObject> =
        msg_send![&*alert, addButtonWithTitle: &*text(tr!("Continue", "Tiếp tục"))];
    let response: isize = msg_send![&*alert, runModal];
    response == 1001
}

unsafe fn place(parent: &AnyObject, child: &AnyObject, frame: Rect, mask: usize) {
    let _: () = msg_send![child, setFrame: frame];
    let _: () = msg_send![child, setAutoresizingMask: mask];
    let _: () = msg_send![parent, addSubview: child];
}

pub fn run(hidden: bool, smoke: bool) -> Result<(), String> {
    let _main = MainThreadMarker::new().ok_or("AppKit requires the main thread.")?;
    autoreleasepool(|_| unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let _: bool = msg_send![&*app, setActivationPolicy: if hidden { 1isize } else { 0isize }];
        let delegate = Delegate::alloc().set_ivars(OnceCell::new());
        let delegate: Retained<Delegate> = msg_send![super(delegate), init];
        let window: Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
        let window: Retained<AnyObject> = msg_send![
            window, initWithContentRect: rect(0., 0., 760., 550.), styleMask: 7usize,
            backing: 2usize, defer: false
        ];
        let _: () = msg_send![&*window, setTitle: &*text("NetPilot")];
        let _: () = msg_send![&*window, setReleasedWhenClosed: false];
        let _: () = msg_send![&*window, setDelegate: &*delegate];
        let _: () = msg_send![&*window, center];
        let content: Retained<AnyObject> = msg_send![&*window, contentView];
        let mut tab_buttons = Vec::new();
        for (index, name) in tabs().iter().enumerate() {
            let button: Retained<AnyObject> = msg_send![class!(NSButton), buttonWithTitle: &*text(name), target: &*delegate, action: sel!(selectTab:)];
            let _: () = msg_send![&*button, setTag: index as isize];
            place(
                &content,
                &button,
                rect(16. + index as f64 * 122., 506., 118., 30.),
                0,
            );
            tab_buttons.push(button);
        }
        let heading: Retained<AnyObject> =
            msg_send![class!(NSTextField), labelWithString: &*text(tabs()[0])];
        let font: Retained<AnyObject> = msg_send![class!(NSFont), boldSystemFontOfSize: 23.0f64];
        let _: () = msg_send![&*heading, setFont: &*font];
        place(&content, &heading, rect(18., 464., 724., 32.), 0);

        let scroll: Allocated<AnyObject> = msg_send![class!(NSScrollView), alloc];
        let scroll: Retained<AnyObject> =
            msg_send![scroll, initWithFrame: rect(18., 89., 724., 367.)];
        let _: () = msg_send![&*scroll, setHasVerticalScroller: true];
        let _: () = msg_send![&*scroll, setAutohidesScrollers: true];
        let _: () = msg_send![&*scroll, setBorderType: 1usize];
        let body: Allocated<AnyObject> = msg_send![class!(NSTextView), alloc];
        let body: Retained<AnyObject> = msg_send![body, initWithFrame: rect(0., 0., 710., 367.)];
        let _: () = msg_send![&*body, setEditable: false];
        let _: () = msg_send![&*body, setRichText: false];
        let _: () = msg_send![&*body, setVerticallyResizable: true];
        let font: Retained<AnyObject> =
            msg_send![class!(NSFont), monospacedSystemFontOfSize: 13.0f64, weight: 0.0f64];
        let _: () = msg_send![&*body, setFont: &*font];
        let _: () = msg_send![&*scroll, setDocumentView: &*body];
        place(&content, &scroll, rect(18., 89., 724., 367.), 0);

        let buttons = (0..8).map(|index| {
            let button: Retained<AnyObject> = msg_send![class!(NSButton), buttonWithTitle: &*text(""), target: &*delegate, action: sel!(performAction:)];
            let _: () = msg_send![&*button, setTag: index as isize];
            place(&content, &button, rect(18. + (index % 4) as f64 * 182., 49. - (index / 4) as f64 * 33., 174., 28.), 0);
            button
        }).collect();

        let bar: Retained<AnyObject> = msg_send![class!(NSStatusBar), systemStatusBar];
        let status: Retained<AnyObject> = msg_send![&*bar, statusItemWithLength: -1.0f64];
        let status_button: Retained<AnyObject> = msg_send![&*status, button];
        let _: () = msg_send![&*status_button, setTitle: &*text("NetPilot")];
        let menu: Allocated<AnyObject> = msg_send![class!(NSMenu), alloc];
        let menu: Retained<AnyObject> = msg_send![menu, init];
        let mut menu_items = Vec::new();
        for (title, action, key) in menu_titles()
            .into_iter()
            .zip([sel!(showWindow:), sel!(quitNetPilot:)])
            .zip(["", "q"])
            .map(|((title, action), key)| (title, action, key))
        {
            let item: Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
            let item: Retained<AnyObject> = msg_send![item, initWithTitle: &*text(title), action: action, keyEquivalent: &*text(key)];
            let _: () = msg_send![&*item, setTarget: &*delegate];
            let _: () = msg_send![&*menu, addItem: &*item];
            menu_items.push(item);
        }
        let _: () = msg_send![&*status, setMenu: &*menu];
        let ui = Ui {
            dashboard: RefCell::new(Controller::new(!hidden, smoke)),
            app: app.clone(),
            window,
            status_button,
            _status_item: status,
            heading,
            body,
            tab_buttons,
            menu_items,
            buttons,
            actions: RefCell::new(Vec::new()),
            last_body: RefCell::new(String::new()),
            timer: RefCell::new(None),
            location: RefCell::new(None),
            smoke: smoke.then(|| Cell::new(0)),
        };
        let _ = delegate.ivars().set(ui);
        let _: () = msg_send![&*app, setDelegate: &*delegate];
        let timer: Retained<AnyObject> = msg_send![
            class!(NSTimer), scheduledTimerWithTimeInterval: if smoke { 0.25f64 } else { 0.6f64 },
            target: &*delegate, selector: sel!(tick:), userInfo: ptr::null::<AnyObject>(), repeats: true
        ];
        delegate
            .ivars()
            .get()
            .expect("initialized UI")
            .timer
            .replace(Some(timer));
        if !hidden {
            delegate.show();
        }
        let _: () = msg_send![&*app, run];
    });
    Ok(())
}
