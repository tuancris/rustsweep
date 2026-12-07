//! The macOS interface: AppKit through objc2, no web views.
//!
//! One window: a source-list sidebar on the left, and on the right a title,
//! a summary, a row of buttons and one cell-based table that shows whatever
//! [`App::view`] describes. A single controller object is the data source and
//! delegate of both tables, the target of every control, and the window and
//! application delegate.
//!
//! Borrowing rule: `App` lives in a `RefCell`. Mutable borrows are short and
//! never held while AppKit may call back (reloading a table, running an
//! alert), so callbacks can always borrow it again.

use std::{
    cell::{Cell, OnceCell, RefCell},
    ffi::{CStr, CString},
    path::PathBuf,
};

use objc2::{
    class, define_class, msg_send,
    rc::{autoreleasepool, Allocated, Retained},
    runtime::{AnyObject, NSObject, NSObjectProtocol, Sel},
    sel, AnyThread, DefinedClass,
};

use crate::{
    app::{Action, Align, App, Effect, Screen},
    i18n::tr,
};

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

// ----- geometry ------------------------------------------------------------------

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
            objc2::Encoding::Struct("CGPoint", &[objc2::Encoding::Double, objc2::Encoding::Double]),
            objc2::Encoding::Struct("CGSize", &[objc2::Encoding::Double, objc2::Encoding::Double]),
        ],
    );
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}

unsafe impl objc2::Encode for Size {
    const ENCODING: objc2::Encoding =
        objc2::Encoding::Struct("CGSize", &[objc2::Encoding::Double, objc2::Encoding::Double]);
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        origin: [x, y],
        size: [width, height],
    }
}

// NSAutoresizingMaskOptions
const MIN_X: usize = 1;
const WIDE: usize = 2;
const MIN_Y: usize = 8;
const TALL: usize = 16;
const MAX_Y: usize = 32;

const WIDTH: f64 = 1060.0;
const HEIGHT: f64 = 680.0;
const SIDEBAR: f64 = 210.0;
const LEFT: f64 = SIDEBAR + 18.0;
const CONTENT: f64 = WIDTH - LEFT - 18.0;

// NSTextAlignment and NSLineBreakMode
const ALIGN_RIGHT: isize = 2;
const TRUNCATE_TAIL: usize = 4;
const TRUNCATE_MIDDLE: usize = 5;

// ----- Objective-C helpers ------------------------------------------------------

unsafe fn text(value: &str) -> Retained<AnyObject> {
    let value = CString::new(value.replace('\0', "")).expect("NUL removed");
    msg_send![class!(NSString), stringWithUTF8String: value.as_ptr()]
}

unsafe fn string(value: &AnyObject) -> String {
    let ptr: *const std::ffi::c_char = msg_send![value, UTF8String];
    if ptr.is_null() {
        String::new()
    } else {
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

unsafe fn set_text(control: &AnyObject, value: &str) {
    let value = text(value);
    let _: () = msg_send![control, setStringValue: &*value];
}

unsafe fn place(parent: &AnyObject, child: &AnyObject, frame: Rect, mask: usize) {
    let _: () = msg_send![child, setFrame: frame];
    let _: () = msg_send![child, setAutoresizingMask: mask];
    let _: () = msg_send![parent, addSubview: child];
}

unsafe fn label(parent: &AnyObject, frame: Rect, mask: usize, size: f64, bold: bool, secondary: bool) -> Retained<AnyObject> {
    let empty = text("");
    let field: Retained<AnyObject> = msg_send![class!(NSTextField), labelWithString: &*empty];
    let font: Retained<AnyObject> = if bold {
        msg_send![class!(NSFont), boldSystemFontOfSize: size]
    } else {
        msg_send![class!(NSFont), systemFontOfSize: size]
    };
    let _: () = msg_send![&*field, setFont: &*font];
    let _: () = msg_send![&*field, setLineBreakMode: TRUNCATE_TAIL];
    if secondary {
        let color: Retained<AnyObject> = msg_send![class!(NSColor), secondaryLabelColor];
        let _: () = msg_send![&*field, setTextColor: &*color];
    }
    place(parent, &field, frame, mask);
    field
}

unsafe fn set_hidden(view: &AnyObject, hidden: bool) {
    let _: () = msg_send![view, setHidden: hidden];
}

unsafe fn number(value: f64) -> Retained<AnyObject> {
    msg_send![class!(NSNumber), numberWithDouble: value]
}

/// Scroll view holding a cell-based table.
unsafe fn table(parent: &AnyObject, frame: Rect, mask: usize, controller: &Controller) -> (Retained<AnyObject>, Retained<AnyObject>) {
    let scroll: Allocated<AnyObject> = msg_send![class!(NSScrollView), alloc];
    let scroll: Retained<AnyObject> = msg_send![scroll, initWithFrame: frame];
    let _: () = msg_send![&*scroll, setHasVerticalScroller: true];
    let _: () = msg_send![&*scroll, setAutohidesScrollers: true];
    let table: Allocated<AnyObject> = msg_send![class!(NSTableView), alloc];
    let table: Retained<AnyObject> = msg_send![table, initWithFrame: rect(0.0, 0.0, frame.size[0], frame.size[1])];
    let _: () = msg_send![&*table, setDataSource: controller];
    let _: () = msg_send![&*table, setDelegate: controller];
    let _: () = msg_send![&*table, setAllowsMultipleSelection: false];
    let _: () = msg_send![&*table, setAllowsEmptySelection: true];
    let _: () = msg_send![&*table, setUsesAlternatingRowBackgroundColors: false];
    let _: () = msg_send![&*scroll, setDocumentView: &*table];
    place(parent, &scroll, frame, mask);
    (scroll, table)
}

unsafe fn add_column(table: &AnyObject, id: &str, title: &str, width: f64) -> Retained<AnyObject> {
    let id = text(id);
    let column: Allocated<AnyObject> = msg_send![class!(NSTableColumn), alloc];
    let column: Retained<AnyObject> = msg_send![column, initWithIdentifier: &*id];
    let title = text(title);
    let _: () = msg_send![&*column, setTitle: &*title];
    let _: () = msg_send![&*column, setWidth: width];
    let _: () = msg_send![&*column, setMinWidth: 24.0f64];
    let _: () = msg_send![&*column, setEditable: false];
    let _: () = msg_send![table, addTableColumn: &*column];
    column
}

unsafe fn identifier(column: &AnyObject) -> String {
    let id: Retained<AnyObject> = msg_send![column, identifier];
    string(&id)
}

// ----- state ---------------------------------------------------------------------

struct Ui {
    app: RefCell<App>,
    /// Kept alive for the life of the app.
    _window: Retained<AnyObject>,
    sidebar: Retained<AnyObject>,
    update: Retained<AnyObject>,
    footer: Retained<AnyObject>,
    title: Retained<AnyObject>,
    summary: Retained<AnyObject>,
    toolbar: Retained<AnyObject>,
    spinner: Retained<AnyObject>,
    busy: Retained<AnyObject>,
    table: Retained<AnyObject>,
    empty: Retained<AnyObject>,
    status: Retained<AnyObject>,
    buttons: RefCell<Vec<(Action, String, Retained<AnyObject>)>>,
    layout: Cell<u64>,
    has_check: Cell<bool>,
    /// True while the UI updates itself; table callbacks then leave `App` alone.
    syncing: Cell<bool>,
    poller: RefCell<Option<Retained<AnyObject>>>,
    smoke: Cell<Option<usize>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = OnceCell<Ui>]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    impl Controller {
        // --- table data source ---

        #[unsafe(method(numberOfRowsInTableView:))]
        fn row_count(&self, table: &AnyObject) -> isize {
            let Some(ui) = self.ivars().get() else { return 0 };
            let Ok(app) = ui.app.try_borrow() else { return 0 };
            let view = app.view();
            if std::ptr::eq(table, &*ui.sidebar) {
                view.nav.len() as isize
            } else {
                view.rows.len() as isize
            }
        }

        #[unsafe(method_id(tableView:objectValueForTableColumn:row:))]
        fn value(&self, table: &AnyObject, column: Option<&AnyObject>, row: isize) -> Option<Retained<AnyObject>> {
            self.cell_value(table, column, row)
        }

        #[unsafe(method(tableView:setObjectValue:forTableColumn:row:))]
        fn set_value(&self, table: &AnyObject, _value: Option<&AnyObject>, column: Option<&AnyObject>, row: isize) {
            let Some(ui) = self.ivars().get() else { return };
            if std::ptr::eq(table, &*ui.sidebar) || ui.syncing.get() {
                return;
            }
            let Some(column) = column else { return };
            if unsafe { identifier(column) } != "check" {
                return;
            }
            if let Ok(row) = usize::try_from(row) {
                ui.app.borrow_mut().toggle(row);
                self.sync();
            }
        }

        // --- table delegate ---

        #[unsafe(method(tableView:didClickTableColumn:))]
        fn header_clicked(&self, table: &AnyObject, column: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            if std::ptr::eq(table, &*ui.sidebar) {
                return;
            }
            if let Ok(index) = unsafe { identifier(column) }.parse::<usize>() {
                ui.app.borrow_mut().sort(index);
                self.sync();
            }
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, notification: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            if ui.syncing.get() {
                return;
            }
            let table: Retained<AnyObject> = unsafe { msg_send![notification, object] };
            let row: isize = unsafe { msg_send![&*table, selectedRow] };
            if std::ptr::eq(&*table, &*ui.sidebar) {
                if let Some(&screen) = usize::try_from(row).ok().and_then(|i| Screen::ALL.get(i)) {
                    ui.app.borrow_mut().show(screen);
                    self.sync();
                }
            } else {
                ui.app.borrow_mut().select(usize::try_from(row).ok());
                self.refresh_buttons();
            }
        }

        // --- control actions ---

        #[unsafe(method(rowDoubleClicked:))]
        fn row_double_clicked(&self, _: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let row: isize = unsafe { msg_send![&*ui.table, clickedRow] };
            if let Ok(row) = usize::try_from(row) {
                ui.app.borrow_mut().activate(row);
                self.sync();
            }
        }

        #[unsafe(method(buttonPressed:))]
        fn button_pressed(&self, sender: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            let action = ui.buttons.borrow().get(tag as usize).map(|b| b.0);
            if let Some(action) = action {
                ui.app.borrow_mut().trigger(action);
                self.sync();
            }
        }

        #[unsafe(method(updatePressed:))]
        fn update_pressed(&self, _: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            ui.app.borrow_mut().trigger(Action::Update);
            self.sync();
        }

        /// Edit > Copy: the selected row as tab-separated text.
        #[unsafe(method(copy:))]
        fn copy(&self, _: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let row: isize = unsafe { msg_send![&*ui.table, selectedRow] };
            let line = {
                let app = ui.app.borrow();
                usize::try_from(row).ok().and_then(|r| app.view().rows.get(r)).map(|r| r.cells.join("\t"))
            };
            if let Some(line) = line {
                unsafe {
                    let board: Retained<AnyObject> = msg_send![class!(NSPasteboard), generalPasteboard];
                    let _: isize = msg_send![&*board, clearContents];
                    let value = text(&line);
                    let kind = text("public.utf8-plain-text");
                    let _: bool = msg_send![&*board, setString: &*value, forType: &*kind];
                }
            }
        }

        // --- timers ---

        #[unsafe(method(poll:))]
        fn poll(&self, _: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let changed = ui.app.borrow_mut().poll();
            if changed {
                self.sync();
            } else {
                self.manage_timer();
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            if ui.app.borrow_mut().tick() {
                self.sync();
            }
        }

        /// `--smoke-test`: visit every screen, then quit with success.
        #[unsafe(method(smokeStep:))]
        fn smoke_step(&self, timer: &AnyObject) {
            let Some(ui) = self.ivars().get() else { return };
            let step = ui.smoke.get().unwrap_or(0);
            if let Some(&screen) = Screen::ALL.get(step) {
                ui.app.borrow_mut().show(screen);
                self.sync();
            } else if step >= Screen::ALL.len() + 6 {
                unsafe {
                    let _: () = msg_send![timer, invalidate];
                }
                println!("smoke test passed");
                std::process::exit(0);
            }
            ui.smoke.set(Some(step + 1));
        }

        // --- application and window delegate ---

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn quit_after_close(&self, _: &AnyObject) -> bool {
            true
        }
    }
);

impl Controller {
    /// The object a table cell shows.
    fn cell_value(&self, table: &AnyObject, column: Option<&AnyObject>, row: isize) -> Option<Retained<AnyObject>> {
        let ui = self.ivars().get()?;
        let app = ui.app.try_borrow().ok()?;
        let view = app.view();
        let row = usize::try_from(row).ok()?;
        unsafe {
            let id = identifier(column?);
            if std::ptr::eq(table, &*ui.sidebar) {
                let item = view.nav.get(row)?;
                return Some(text(if id == "badge" { &item.badge } else { &item.title }));
            }
            let data = view.rows.get(row)?;
            if id == "check" {
                let on = data.checked.unwrap_or(false);
                return Some(msg_send![class!(NSNumber), numberWithInteger: isize::from(on)]);
            }
            let index: usize = id.parse().ok()?;
            if view.columns.get(index)?.bar {
                return Some(number(f64::from(data.bar.clamp(0.0, 1.0))));
            }
            Some(text(data.cells.get(index).map_or("", String::as_str)))
        }
    }

    fn ui(&self) -> &Ui {
        self.ivars().get().expect("controller initialized")
    }

    /// Start the 0.1 s poll timer while work runs; stop it when idle.
    fn manage_timer(&self) {
        let ui = self.ui();
        let busy = ui.app.borrow().busy();
        let mut poller = ui.poller.borrow_mut();
        unsafe {
            match (busy, poller.is_some()) {
                (true, false) => {
                    let timer: Retained<AnyObject> = msg_send![
                        class!(NSTimer), scheduledTimerWithTimeInterval: 0.1f64,
                        target: self, selector: sel!(poll:),
                        userInfo: std::ptr::null::<AnyObject>(), repeats: true
                    ];
                    *poller = Some(timer);
                }
                (false, true) => {
                    if let Some(timer) = poller.take() {
                        let _: () = msg_send![&*timer, invalidate];
                    }
                }
                _ => {}
            }
        }
    }

    /// Bring every control in line with `app.view()`, then handle effects.
    fn sync(&self) {
        let ui = self.ui();
        ui.syncing.set(true);
        autoreleasepool(|_| unsafe { self.render() });
        ui.syncing.set(false);
        self.manage_timer();
        let effect = ui.app.borrow_mut().take_effect();
        if let Some(effect) = effect {
            self.handle(effect);
        }
    }

    unsafe fn render(&self) {
        let ui = self.ui();
        let app = ui.app.borrow();
        let view = app.view();

        set_text(&ui.title, &view.title);
        set_text(&ui.summary, &view.summary);
        set_text(&ui.status, &view.status);
        set_text(&ui.footer, &view.footer);
        match &view.update {
            Some(update) => {
                let title = text(update);
                let _: () = msg_send![&*ui.update, setTitle: &*title];
                set_hidden(&ui.update, false);
            }
            None => set_hidden(&ui.update, true),
        }
        match &view.busy {
            Some(busy) => {
                set_text(&ui.busy, busy);
                set_hidden(&ui.spinner, false);
                let _: () = msg_send![&*ui.spinner, startAnimation: std::ptr::null::<AnyObject>()];
            }
            None => {
                set_text(&ui.busy, "");
                let _: () = msg_send![&*ui.spinner, stopAnimation: std::ptr::null::<AnyObject>()];
                set_hidden(&ui.spinner, true);
            }
        }

        // Table columns change only when the screen's layout does.
        let checkable = view.rows.iter().any(|r| r.checked.is_some());
        if view.layout != ui.layout.get() || checkable != ui.has_check.get() {
            ui.layout.set(view.layout);
            ui.has_check.set(checkable);
            let columns: Retained<AnyObject> = msg_send![&*ui.table, tableColumns];
            let existing: Retained<AnyObject> = msg_send![class!(NSArray), arrayWithArray: &*columns];
            let count: usize = msg_send![&*existing, count];
            for i in 0..count {
                let column: Retained<AnyObject> = msg_send![&*existing, objectAtIndex: i];
                let _: () = msg_send![&*ui.table, removeTableColumn: &*column];
            }
            if checkable {
                let column = add_column(&ui.table, "check", "", 26.0);
                let _: () = msg_send![&*column, setMinWidth: 26.0f64];
                let _: () = msg_send![&*column, setMaxWidth: 26.0f64];
                let _: () = msg_send![&*column, setEditable: true];
                let cell: Retained<AnyObject> = msg_send![class!(NSButtonCell), new];
                let _: () = msg_send![&*cell, setButtonType: 3usize]; // NSButtonTypeSwitch
                let empty = text("");
                let _: () = msg_send![&*cell, setTitle: &*empty];
                let _: () = msg_send![&*column, setDataCell: &*cell];
            }
            for (index, spec) in view.columns.iter().enumerate() {
                let column = add_column(&ui.table, &index.to_string(), &spec.title, f64::from(spec.width));
                if spec.bar {
                    let cell: Allocated<AnyObject> = msg_send![class!(NSLevelIndicatorCell), alloc];
                    // NSLevelIndicatorStyleContinuousCapacity
                    let cell: Retained<AnyObject> = msg_send![cell, initWithLevelIndicatorStyle: 1usize];
                    let _: () = msg_send![&*cell, setMinValue: 0.0f64];
                    let _: () = msg_send![&*cell, setMaxValue: 1.0f64];
                    let _: () = msg_send![&*cell, setEditable: false];
                    let _: () = msg_send![&*column, setDataCell: &*cell];
                } else {
                    let cell: Retained<AnyObject> = msg_send![&*column, dataCell];
                    let wrap = if spec.title.is_empty() || index == 0 { TRUNCATE_TAIL } else { TRUNCATE_MIDDLE };
                    let _: () = msg_send![&*cell, setLineBreakMode: wrap];
                    if spec.align == Align::Right {
                        let _: () = msg_send![&*cell, setAlignment: ALIGN_RIGHT];
                        let header: Retained<AnyObject> = msg_send![&*column, headerCell];
                        let _: () = msg_send![&*header, setAlignment: ALIGN_RIGHT];
                    }
                }
            }
        }

        // Buttons: rebuild when the set changes, otherwise only enable or disable.
        let wanted: Vec<(Action, String)> = view.buttons.iter().map(|b| (b.action, b.label.clone())).collect();
        let current: Vec<(Action, String)> = ui.buttons.borrow().iter().map(|b| (b.0, b.1.clone())).collect();
        if wanted != current {
            for (_, _, button) in ui.buttons.borrow_mut().drain(..) {
                let _: () = msg_send![&*button, removeFromSuperview];
            }
            let mut x = 0.0;
            let mut list = Vec::new();
            for (tag, spec) in view.buttons.iter().enumerate() {
                let title = text(&spec.label);
                let button: Retained<AnyObject> = msg_send![
                    class!(NSButton), buttonWithTitle: &*title,
                    target: self, action: sel!(buttonPressed:)
                ];
                let _: () = msg_send![&*button, setTag: tag as isize];
                if spec.primary {
                    let enter = text("\r");
                    let _: () = msg_send![&*button, setKeyEquivalent: &*enter];
                }
                let _: () = msg_send![&*button, sizeToFit];
                let frame: Rect = msg_send![&*button, frame];
                let width = frame.size[0].max(84.0) + 8.0;
                place(&ui.toolbar, &button, rect(x, 0.0, width, 32.0), 0);
                x += width + 6.0;
                list.push((spec.action, spec.label.clone(), button));
            }
            *ui.buttons.borrow_mut() = list;
        }
        for (spec, (_, _, button)) in view.buttons.iter().zip(ui.buttons.borrow().iter()) {
            let _: () = msg_send![&**button, setEnabled: spec.enabled];
        }

        let show_empty = view.rows.is_empty() && view.busy.is_none() && !view.empty.is_empty();
        set_text(&ui.empty, &view.empty);
        set_hidden(&ui.empty, !show_empty);

        // Reload while `app` is borrowed immutably: data source calls borrow it too.
        let _: () = msg_send![&*ui.table, reloadData];
        let _: () = msg_send![&*ui.sidebar, reloadData];
        let index = Screen::ALL.iter().position(|&s| s == app.screen()).unwrap_or(0);
        let indexes: Retained<AnyObject> = msg_send![class!(NSIndexSet), indexSetWithIndex: index];
        let _: () = msg_send![&*ui.sidebar, selectRowIndexes: &*indexes, byExtendingSelection: false];
        drop(app);

        // Keep the model's selection in step with what the table still shows.
        let row: isize = msg_send![&*ui.table, selectedRow];
        ui.app.borrow_mut().select(usize::try_from(row).ok());
        self.refresh_buttons();
    }

    /// Enable or disable buttons after a selection change, without reloading.
    fn refresh_buttons(&self) {
        let ui = self.ui();
        let app = ui.app.borrow();
        let buttons = ui.buttons.borrow();
        for (spec, (_, _, button)) in app.view().buttons.iter().zip(buttons.iter()) {
            unsafe {
                let _: () = msg_send![&**button, setEnabled: spec.enabled];
            }
        }
    }

    fn handle(&self, effect: Effect) {
        let ui = self.ui();
        match effect {
            Effect::Confirm { title, message, ok, action } => {
                let confirmed = unsafe {
                    let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
                    let title = text(&title);
                    let message = text(&message);
                    let _: () = msg_send![&*alert, setMessageText: &*title];
                    let _: () = msg_send![&*alert, setInformativeText: &*message];
                    let ok = text(&ok);
                    let _: Retained<AnyObject> = msg_send![&*alert, addButtonWithTitle: &*ok];
                    let cancel = text(tr!("Cancel", "Hủy"));
                    let _: Retained<AnyObject> = msg_send![&*alert, addButtonWithTitle: &*cancel];
                    let response: isize = msg_send![&*alert, runModal];
                    response == 1000 // NSAlertFirstButtonReturn
                };
                if confirmed {
                    ui.app.borrow_mut().confirmed(action);
                    self.sync();
                }
            }
            Effect::PickFolder(_) => {
                let picked = unsafe {
                    let panel: Retained<AnyObject> = msg_send![class!(NSOpenPanel), openPanel];
                    let _: () = msg_send![&*panel, setCanChooseFiles: false];
                    let _: () = msg_send![&*panel, setCanChooseDirectories: true];
                    let _: () = msg_send![&*panel, setAllowsMultipleSelection: false];
                    let prompt = text(tr!("Scan", "Quét"));
                    let _: () = msg_send![&*panel, setPrompt: &*prompt];
                    let response: isize = msg_send![&*panel, runModal];
                    if response == 1 {
                        let url: Option<Retained<AnyObject>> = msg_send![&*panel, URL];
                        url.map(|url| {
                            let path: Retained<AnyObject> = msg_send![&*url, path];
                            PathBuf::from(string(&path))
                        })
                    } else {
                        None
                    }
                };
                if let Some(path) = picked {
                    ui.app.borrow_mut().folder_picked(path);
                    self.sync();
                }
            }
            Effect::Reveal(path) => crate::sys::reveal(&path),
            Effect::OpenUrl(url) => crate::sys::open_url(&url),
            Effect::Quit => unsafe {
                let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![&*app, terminate: std::ptr::null::<AnyObject>()];
            },
        }
    }
}

// ----- setup ---------------------------------------------------------------------

/// Menu title, then (item title, action, key equivalent) rows.
type MenuSection<'a> = (&'a str, Vec<(&'a str, Sel, &'a str)>);

unsafe fn install_menu(app: &AnyObject) {
    let menu: Retained<AnyObject> = msg_send![class!(NSMenu), new];
    let sections: [MenuSection; 2] = [
        (
            "RustSweep",
            vec![
                (tr!("About RustSweep", "Giới thiệu RustSweep"), sel!(orderFrontStandardAboutPanel:), ""),
                (tr!("Hide RustSweep", "Ẩn RustSweep"), sel!(hide:), "h"),
                (tr!("Quit RustSweep", "Thoát RustSweep"), sel!(terminate:), "q"),
            ],
        ),
        (
            tr!("Edit", "Sửa"),
            vec![
                (tr!("Copy", "Sao chép"), sel!(copy:), "c"),
                (tr!("Select All", "Chọn tất cả"), sel!(selectAll:), "a"),
            ],
        ),
    ];
    for (name, items) in sections {
        let name = text(name);
        let submenu: Retained<AnyObject> = msg_send![class!(NSMenu), new];
        let _: () = msg_send![&*submenu, setTitle: &*name];
        for (title, selector, key) in items {
            let title = text(title);
            let key = text(key);
            let _: Retained<AnyObject> = msg_send![&*submenu, addItemWithTitle: &*title, action: selector, keyEquivalent: &*key];
        }
        let item: Retained<AnyObject> = msg_send![class!(NSMenuItem), new];
        let _: () = msg_send![&*item, setSubmenu: &*submenu];
        let _: () = msg_send![&*menu, addItem: &*item];
    }
    let _: () = msg_send![app, setMainMenu: &*menu];
}

pub fn run(smoke: bool) {
    let (app, controller) = autoreleasepool(|_| unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let _: bool = msg_send![&*app, setActivationPolicy: 0isize]; // regular app
        install_menu(&app);

        let window: Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
        // Titled | closable | miniaturizable | resizable
        let window: Retained<AnyObject> = msg_send![
            window, initWithContentRect: rect(0.0, 0.0, WIDTH, HEIGHT),
            styleMask: 15usize, backing: 2usize, defer: false
        ];
        let _: () = msg_send![&*window, setReleasedWhenClosed: false];
        let _: () = msg_send![&*window, setContentMinSize: Size { width: 820.0, height: 480.0 }];
        let title = text("RustSweep");
        let _: () = msg_send![&*window, setTitle: &*title];
        let content: Retained<AnyObject> = msg_send![&*window, contentView];

        let controller = Controller::alloc().set_ivars(OnceCell::new());
        let controller: Retained<Controller> = msg_send![super(controller), init];

        // Sidebar: a source list with a name column and a badge column.
        let (_, sidebar) = table(&content, rect(0.0, 64.0, SIDEBAR, HEIGHT - 64.0), TALL, &controller);
        let _: () = msg_send![&*sidebar, setSelectionHighlightStyle: 1isize]; // source list
        let _: () = msg_send![&*sidebar, setHeaderView: std::ptr::null::<AnyObject>()];
        let _: () = msg_send![&*sidebar, setRowHeight: 26.0f64];
        let _: () = msg_send![&*sidebar, setFocusRingType: 1usize]; // none
        add_column(&sidebar, "nav", "", SIDEBAR - 84.0);
        let badge = add_column(&sidebar, "badge", "", 64.0);
        let badge_cell: Retained<AnyObject> = msg_send![&*badge, dataCell];
        let _: () = msg_send![&*badge_cell, setAlignment: ALIGN_RIGHT];
        let gray: Retained<AnyObject> = msg_send![class!(NSColor), secondaryLabelColor];
        let _: () = msg_send![&*badge_cell, setTextColor: &*gray];

        let empty = text("");
        let update: Retained<AnyObject> = msg_send![
            class!(NSButton), buttonWithTitle: &*empty,
            target: &*controller, action: sel!(updatePressed:)
        ];
        place(&content, &update, rect(10.0, 30.0, SIDEBAR - 20.0, 30.0), 0);
        set_hidden(&update, true);
        let footer = label(&content, rect(14.0, 8.0, SIDEBAR - 24.0, 18.0), 0, 11.0, false, true);

        // Right side, top to bottom.
        let title = label(&content, rect(LEFT, HEIGHT - 50.0, CONTENT, 30.0), WIDE | MIN_Y, 22.0, true, false);
        let summary = label(&content, rect(LEFT, HEIGHT - 74.0, CONTENT, 20.0), WIDE | MIN_Y, 13.0, false, true);
        let toolbar: Allocated<AnyObject> = msg_send![class!(NSView), alloc];
        let toolbar: Retained<AnyObject> = msg_send![toolbar, initWithFrame: rect(0.0, 0.0, CONTENT - 270.0, 32.0)];
        place(&content, &toolbar, rect(LEFT, HEIGHT - 116.0, CONTENT - 270.0, 32.0), WIDE | MIN_Y);
        let spinner: Retained<AnyObject> = msg_send![class!(NSProgressIndicator), new];
        let _: () = msg_send![&*spinner, setStyle: 1usize]; // spinning
        let _: () = msg_send![&*spinner, setControlSize: 1usize]; // small
        let _: () = msg_send![&*spinner, setDisplayedWhenStopped: false];
        place(&content, &spinner, rect(LEFT + CONTENT - 262.0, HEIGHT - 108.0, 16.0, 16.0), MIN_X | MIN_Y);
        let busy = label(&content, rect(LEFT + CONTENT - 240.0, HEIGHT - 110.0, 240.0, 18.0), MIN_X | MIN_Y, 12.0, false, true);

        let table_height = HEIGHT - 116.0 - 12.0 - 36.0;
        let (_, list) = table(&content, rect(LEFT, 36.0, CONTENT, table_height), WIDE | TALL, &controller);
        let _: () = msg_send![&*list, setTarget: &*controller];
        let _: () = msg_send![&*list, setDoubleAction: sel!(rowDoubleClicked:)];
        let _: () = msg_send![&*list, setRowHeight: 22.0f64];
        let _: () = msg_send![&*list, setUsesAlternatingRowBackgroundColors: true];
        let _: () = msg_send![&*list, setColumnAutoresizingStyle: 5usize]; // first column only
        let empty_label = label(&content, rect(LEFT, 36.0 + table_height / 2.0, CONTENT, 22.0), WIDE | MIN_Y | MAX_Y, 14.0, false, true);
        let _: () = msg_send![&*empty_label, setAlignment: 1isize]; // centered
        let status = label(&content, rect(LEFT, 10.0, CONTENT, 18.0), WIDE, 12.0, false, true);

        let _ = controller.ivars().set(Ui {
            app: RefCell::new(App::new()),
            _window: window.clone(),
            sidebar,
            update,
            footer,
            title,
            summary,
            toolbar,
            spinner,
            busy,
            table: list,
            empty: empty_label,
            status,
            buttons: RefCell::new(Vec::new()),
            layout: Cell::new(u64::MAX),
            has_check: Cell::new(false),
            syncing: Cell::new(false),
            poller: RefCell::new(None),
            smoke: Cell::new(None),
        });
        let _: () = msg_send![&*app, setDelegate: &*controller];
        controller.sync();

        let _: Retained<AnyObject> = msg_send![
            class!(NSTimer), scheduledTimerWithTimeInterval: 600.0f64,
            target: &*controller, selector: sel!(tick:),
            userInfo: std::ptr::null::<AnyObject>(), repeats: true
        ];
        if smoke {
            let _: Retained<AnyObject> = msg_send![
                class!(NSTimer), scheduledTimerWithTimeInterval: 0.4f64,
                target: &*controller, selector: sel!(smokeStep:),
                userInfo: std::ptr::null::<AnyObject>(), repeats: true
            ];
        }

        let _: () = msg_send![&*window, center];
        let _: () = msg_send![&*window, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
        let _: () = msg_send![&*app, activateIgnoringOtherApps: true];
        (app, controller)
    });
    unsafe {
        let _: () = msg_send![&*app, run];
    }
    drop(controller);
}
