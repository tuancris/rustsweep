//! Win32 interface: one window, a painted sidebar, owner-drawn buttons and a
//! virtual ListView. No web view, no UI framework; the whole window is a few
//! megabytes of memory and idles at zero CPU.
//!
//! State lives in three thread-locals that are only borrowed briefly:
//! `APP` (the model), `VIEW` (an immutable snapshot the ListView reads while
//! painting) and `WIN` (window handles and layout). Win32 calls that can send
//! messages back to us are made with no borrow held.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    mem,
    path::PathBuf,
    ptr::{null, null_mut},
    rc::Rc,
};

use windows_sys::Win32::{
    Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::{
        Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED},
        LibraryLoader::GetModuleHandleW,
    },
    UI::{
        Controls::*,
        HiDpi::{GetDpiForSystem, GetDpiForWindow},
        Input::KeyboardAndMouse::{EnableWindow, GetKeyState, IsWindowEnabled, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_F5, VK_SPACE},
        WindowsAndMessaging::*,
    },
};

use crate::{
    app::{Action, Align, App, Effect, Screen, View},
    i18n::tr,
    sys::wide,
};

// ----- look --------------------------------------------------------------------

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

const SIDEBAR: COLORREF = rgb(243, 243, 243);
const CONTENT: COLORREF = rgb(255, 255, 255);
const TEXT: COLORREF = rgb(26, 26, 26);
const MUTED: COLORREF = rgb(96, 96, 96);
const ACCENT: COLORREF = rgb(194, 65, 12);
const ACCENT_DARK: COLORREF = rgb(154, 52, 18);
const NAV_SELECTED: COLORREF = rgb(229, 229, 229);
const NAV_HOVER: COLORREF = rgb(236, 236, 236);
const BORDER: COLORREF = rgb(209, 209, 209);
const DISABLED: COLORREF = rgb(160, 160, 160);
const TRACK: COLORREF = rgb(237, 237, 237);

// Layout in device-independent pixels.
const SIDEBAR_W: i32 = 228;
const NAV_TOP: i32 = 92;
const NAV_H: i32 = 40;
const PAD: i32 = 28;
const BUTTONS_Y: i32 = 96;
const BUTTON_H: i32 = 32;
const LIST_Y: i32 = 168;
const STATUS_H: i32 = 34;

const ID_LIST: usize = 100;
const ID_BUTTON: usize = 200;
const TIMER_POLL: usize = 1;
const TIMER_TICK: usize = 2;
const TIMER_SMOKE: usize = 3;

#[derive(Clone, Copy)]
struct Dpi(u32);

impl Dpi {
    fn px(self, value: i32) -> i32 {
        ((i64::from(value) * i64::from(self.0) + 48) / 96) as i32
    }
}

struct Fonts {
    body: HFONT,
    small: HFONT,
    strong: HFONT,
    title: HFONT,
    brand: HFONT,
    icons: HFONT,
}

impl Fonts {
    unsafe fn new(dpi: Dpi) -> Fonts {
        let make = |size: i32, weight: i32, face: &str| {
            CreateFontW(-dpi.px(size), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide(face).as_ptr())
        };
        Fonts {
            body: make(14, 400, "Segoe UI"),
            small: make(13, 400, "Segoe UI"),
            strong: make(14, 600, "Segoe UI"),
            title: make(26, 600, "Segoe UI"),
            brand: make(18, 700, "Segoe UI"),
            icons: icon_font(dpi.px(16)),
        }
    }

    unsafe fn delete(&self) {
        for font in [self.body, self.small, self.strong, self.title, self.brand, self.icons] {
            DeleteObject(font);
        }
    }
}

/// Segoe Fluent Icons on Windows 11, Segoe MDL2 Assets on Windows 10.
unsafe fn icon_font(height: i32) -> HFONT {
    for face in ["Segoe Fluent Icons", "Segoe MDL2 Assets"] {
        let font = CreateFontW(-height, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide(face).as_ptr());
        let dc = GetDC(null_mut());
        let old = SelectObject(dc, font);
        let mut name = [0u16; 64];
        let len = GetTextFaceW(dc, name.len() as i32, name.as_mut_ptr());
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
        if String::from_utf16_lossy(&name[..len.max(1) as usize - 1]) == face {
            return font;
        }
        DeleteObject(font);
    }
    null_mut()
}

struct Win {
    hwnd: HWND,
    list: HWND,
    progress: HWND,
    buttons: Vec<(HWND, Action, String, bool)>,
    dpi: Dpi,
    fonts: Fonts,
    layout: u64,
    columns: Vec<(Align, bool)>,
    /// Column widths the model asked for, in pixels; the widest one stretches to fit.
    widths: Vec<i32>,
    /// The list is hidden and an empty-state message is painted instead.
    empty: bool,
    checkable: bool,
    hover: Option<usize>,
    polling: bool,
    smoke: Option<usize>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static VIEW: RefCell<Rc<View>> = RefCell::new(Rc::new(View::default()));
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
    static DISPLAY_TEXT: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
    static QUITTING: Cell<bool> = const { Cell::new(false) };
    /// True while `sync` updates controls; controls send notifications back.
    static SYNCING: Cell<bool> = const { Cell::new(false) };
    static AGAIN: Cell<bool> = const { Cell::new(false) };
}

fn view() -> Rc<View> {
    VIEW.with(|v| v.borrow().clone())
}

fn win<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WIN.with(|w| w.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Run `f` on the model, then refresh the window.
fn act(f: impl FnOnce(&mut App)) {
    let ran = APP.with(|a| match a.try_borrow_mut() {
        Ok(mut app) => app.as_mut().map(f).is_some(),
        Err(_) => false,
    });
    if ran {
        sync();
    }
}

// ----- entry point ----------------------------------------------------------------

pub fn run(smoke: bool) {
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let controls = INITCOMMONCONTROLSEX {
            dwSize: mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&controls);

        let instance = GetModuleHandleW(null());
        let class = wide("RustSweepWindow");
        let mut wc: WNDCLASSEXW = mem::zeroed();
        wc.cbSize = mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        wc.hIcon = LoadIconW(instance, 1 as _);
        wc.hIconSm = LoadImageW(instance, 1 as _, IMAGE_ICON, 16, 16, 0) as HICON;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        if RegisterClassExW(&wc) == 0 {
            return;
        }

        APP.with(|a| *a.borrow_mut() = Some(App::new()));

        let dpi = Dpi(GetDpiForSystem().max(96));
        let mut work = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
        let width = dpi.px(1180).min((work.right - work.left).max(800));
        let height = dpi.px(740).min((work.bottom - work.top).max(560));
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("RustSweep").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            work.left + (work.right - work.left - width) / 2,
            work.top + (work.bottom - work.top - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        // Rounded corners on Windows 11.
        let round = 2i32;
        DwmSetWindowAttribute(hwnd, 33, (&round as *const i32).cast(), 4);
        create_children(hwnd);
        if smoke {
            win(|w| w.smoke = Some(0));
            SetTimer(hwnd, TIMER_SMOKE, 400, None);
        }
        SetTimer(hwnd, TIMER_TICK, 10 * 60 * 1000, None);
        sync();
        ShowWindow(hwnd, SW_SHOWNORMAL);
        UpdateWindow(hwnd);

        let mut message: MSG = mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if message.message == WM_KEYDOWN && message.wParam == VK_F5 as usize {
                act(|app| app.trigger(Action::Scan));
                continue;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        win(|w| w.fonts.delete());
    }
}

unsafe fn create_children(hwnd: HWND) {
    let dpi = Dpi(GetDpiForWindow(hwnd).max(96));
    let instance = GetModuleHandleW(null());
    let list = CreateWindowExW(
        0,
        WC_LISTVIEWW,
        null(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS | LVS_SINGLESEL,
        0,
        0,
        0,
        0,
        hwnd,
        ID_LIST as _,
        instance,
        null(),
    );
    SetWindowTheme(list, wide("Explorer").as_ptr(), null());
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        0,
        (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_CHECKBOXES | LVS_EX_HEADERDRAGDROP) as isize,
    );
    SendMessageW(list, LVM_SETCALLBACKMASK, LVIS_STATEIMAGEMASK as usize, 0);

    let progress = CreateWindowExW(0, PROGRESS_CLASSW, null(), WS_CHILD | PBS_MARQUEE, 0, 0, 0, 0, hwnd, null_mut(), instance, null());

    let fonts = Fonts::new(dpi);
    SendMessageW(list, WM_SETFONT, fonts.body as usize, 1);
    let state = Some(Win {
        hwnd,
        list,
        progress,
        buttons: Vec::new(),
        dpi,
        fonts,
        layout: u64::MAX,
        columns: Vec::new(),
        widths: Vec::new(),
        empty: false,
        checkable: false,
        hover: None,
        polling: false,
        smoke: None,
    });
    WIN.with(|w| *w.borrow_mut() = state);
    row_height(list, dpi);
}

/// ListView rows take their height from the small image list; use a 1 px wide one.
unsafe fn row_height(list: HWND, dpi: Dpi) {
    let images = ImageList_Create(1, dpi.px(30), ILC_COLOR32, 1, 0);
    let old = SendMessageW(list, LVM_SETIMAGELIST, LVSIL_SMALL as usize, images as isize);
    if old != 0 {
        ImageList_Destroy(old as HIMAGELIST);
    }
}

// ----- syncing the window with the model -----------------------------------------------

/// Bring the window in line with the model. Notifications that controls send
/// while being updated only change the model; one more pass picks them up.
fn sync() {
    if QUITTING.with(|q| q.get()) {
        return;
    }
    if SYNCING.with(|s| s.replace(true)) {
        AGAIN.with(|a| a.set(true));
        return;
    }
    let mut effects = Vec::new();
    for _ in 0..3 {
        AGAIN.with(|a| a.set(false));
        let taken = APP.with(|a| {
            let mut app = a.try_borrow_mut().ok()?;
            let app = app.as_mut()?;
            Some((Rc::new(app.view().clone()), app.take_effect(), app.busy()))
        });
        let Some((snapshot, effect, busy)) = taken else { break };
        effects.extend(effect);
        VIEW.with(|v| *v.borrow_mut() = snapshot.clone());
        unsafe {
            apply(&snapshot, busy);
        }
        if !AGAIN.with(|a| a.get()) {
            break;
        }
    }
    SYNCING.with(|s| s.set(false));
    for effect in effects {
        handle(effect);
    }
}

unsafe fn apply(view: &View, busy: bool) {
    let Some((hwnd, list, progress, dpi, old_layout, polling)) =
        win(|w| (w.hwnd, w.list, w.progress, w.dpi, w.layout, w.polling))
    else {
        return;
    };

    // Columns change with the screen.
    let checkable = view.rows.iter().any(|r| r.checked.is_some());
    if view.layout != old_layout {
        SendMessageW(list, WM_SETREDRAW, 0, 0);
        SendMessageW(list, LVM_SETITEMCOUNT, 0, 0);
        while SendMessageW(list, LVM_DELETECOLUMN, 0, 0) != 0 {}
        for (i, column) in view.columns.iter().enumerate() {
            let title = wide(&column.title);
            let mut lv: LVCOLUMNW = mem::zeroed();
            lv.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT | LVCF_SUBITEM;
            lv.fmt = if column.align == Align::Right && i > 0 { LVCFMT_RIGHT } else { LVCFMT_LEFT };
            lv.cx = dpi.px(column.width as i32) + if i == 0 && checkable { dpi.px(24) } else { 0 };
            lv.pszText = title.as_ptr() as *mut u16;
            lv.iSubItem = i as i32;
            SendMessageW(list, LVM_INSERTCOLUMNW, i, (&lv as *const LVCOLUMNW) as isize);
        }
        SendMessageW(list, WM_SETREDRAW, 1, 0);
        win(|w| {
            w.layout = view.layout;
            w.columns = view.columns.iter().map(|c| (c.align, c.bar)).collect();
            w.widths = view
                .columns
                .iter()
                .enumerate()
                .map(|(i, c)| dpi.px(c.width as i32) + if i == 0 && checkable { dpi.px(24) } else { 0 })
                .collect();
        });
    }
    win(|w| w.checkable = checkable);
    sort_arrows(list, view);

    // Keep the selection when only the contents changed.
    let selected = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
    SendMessageW(list, LVM_SETITEMCOUNT, view.rows.len(), (LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize);
    if selected >= 0 && selected as usize >= view.rows.len() {
        act(|app| app.select(None));
    }
    InvalidateRect(list, null(), 0);

    sync_buttons(hwnd, view);

    // An empty list says why it is empty instead of showing bare column headers.
    let empty = view.rows.is_empty() && view.busy.is_none() && !view.empty.is_empty();
    ShowWindow(list, if empty { SW_HIDE } else { SW_SHOW });
    win(|w| w.empty = empty);

    ShowWindow(progress, if view.busy.is_some() { SW_SHOW } else { SW_HIDE });
    SendMessageW(progress, PBM_SETMARQUEE, view.busy.is_some() as usize, 30);
    layout(hwnd);
    InvalidateRect(hwnd, null(), 0);

    if busy && !polling {
        SetTimer(hwnd, TIMER_POLL, 100, None);
        win(|w| w.polling = true);
    } else if !busy && polling {
        KillTimer(hwnd, TIMER_POLL);
        win(|w| w.polling = false);
    }
}

unsafe fn sort_arrows(list: HWND, view: &View) {
    let header = SendMessageW(list, LVM_GETHEADER, 0, 0) as HWND;
    for i in 0..view.columns.len() {
        let mut item: HDITEMW = mem::zeroed();
        item.mask = HDI_FORMAT;
        SendMessageW(header, HDM_GETITEMW, i, (&mut item as *mut HDITEMW) as isize);
        item.fmt &= !(HDF_SORTUP | HDF_SORTDOWN);
        if let Some((column, desc)) = view.sort {
            if column == i {
                item.fmt |= if desc { HDF_SORTDOWN } else { HDF_SORTUP };
            }
        }
        SendMessageW(header, HDM_SETITEMW, i, (&item as *const HDITEMW) as isize);
    }
}

unsafe fn sync_buttons(hwnd: HWND, view: &View) {
    let Some(current) = win(|w| w.buttons.iter().map(|b| (b.1, b.2.clone(), b.3)).collect::<Vec<_>>()) else { return };
    let wanted: Vec<_> = view.buttons.iter().map(|b| (b.action, b.label.clone(), b.primary)).collect();
    if current != wanted {
        let old = win(|w| std::mem::take(&mut w.buttons)).unwrap_or_default();
        for (button, ..) in old {
            DestroyWindow(button);
        }
        let font = win(|w| w.fonts.strong).unwrap_or(null_mut());
        let mut created = Vec::new();
        for (i, b) in view.buttons.iter().enumerate() {
            let button = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(&b.label).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                0,
                0,
                0,
                hwnd,
                (ID_BUTTON + i) as _,
                GetModuleHandleW(null()),
                null(),
            );
            SendMessageW(button, WM_SETFONT, font as usize, 0);
            SetWindowLongPtrW(button, GWLP_USERDATA, b.primary as isize);
            created.push((button, b.action, b.label.clone(), b.primary));
        }
        win(|w| w.buttons = created);
    }
    let handles = win(|w| w.buttons.iter().map(|b| b.0).collect::<Vec<_>>()).unwrap_or_default();
    for (button, b) in handles.iter().zip(&view.buttons) {
        let enabled = IsWindowEnabled(*button) != 0;
        if enabled != b.enabled {
            EnableWindow(*button, b.enabled as i32);
        }
        InvalidateRect(*button, null(), 0);
    }
}

unsafe fn text_width(hwnd: HWND, font: HFONT, text: &str) -> i32 {
    let dc = GetDC(hwnd);
    let old = SelectObject(dc, font);
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
    SelectObject(dc, old);
    ReleaseDC(hwnd, dc);
    size.cx
}

unsafe fn layout(hwnd: HWND) {
    let Some((list, progress, buttons, dpi, font)) =
        win(|w| (w.list, w.progress, w.buttons.iter().map(|b| (b.0, b.2.clone())).collect::<Vec<_>>(), w.dpi, w.fonts.strong))
    else {
        return;
    };
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(hwnd, &mut client);
    let left = dpi.px(SIDEBAR_W + PAD);
    let right = client.right - dpi.px(PAD);
    let mut x = left;
    for (button, label) in &buttons {
        let width = text_width(hwnd, font, label) + dpi.px(36);
        MoveWindow(*button, x, dpi.px(BUTTONS_Y), width, dpi.px(BUTTON_H), 1);
        x += width + dpi.px(8);
    }
    MoveWindow(progress, right - dpi.px(160), dpi.px(BUTTONS_Y + 12), dpi.px(160), dpi.px(6), 1);
    let bottom = client.bottom - dpi.px(STATUS_H);
    MoveWindow(list, left, dpi.px(LIST_Y), (right - left).max(10), (bottom - dpi.px(LIST_Y)).max(10), 1);
    fit_columns(list);
}

/// Stretch or shrink the widest column so the columns exactly fill the list:
/// no horizontal scroll bar, no clipped size column.
unsafe fn fit_columns(list: HWND) {
    let Some((widths, dpi)) = win(|w| (w.widths.clone(), w.dpi)) else { return };
    let Some(flex) = (0..widths.len()).max_by_key(|&i| widths[i]) else { return };
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetWindowRect(list, &mut client);
    // Always leave room for the vertical scroll bar so widths do not jump when it appears.
    let available = (client.right - client.left) - GetSystemMetrics(SM_CXVSCROLL) - dpi.px(4);
    let others: i32 = widths.iter().enumerate().filter(|&(i, _)| i != flex).map(|(_, w)| w).sum();
    for (i, &width) in widths.iter().enumerate() {
        let width = if i == flex { (available - others).max(dpi.px(120)) } else { width };
        if SendMessageW(list, LVM_GETCOLUMNWIDTH, i, 0) as i32 != width {
            SendMessageW(list, LVM_SETCOLUMNWIDTH, i, width as isize);
        }
    }
}

// ----- effects --------------------------------------------------------------------

fn handle(effect: Effect) {
    let hwnd = win(|w| w.hwnd).unwrap_or(null_mut());
    match effect {
        Effect::Confirm { title, message, ok, action } => {
            if unsafe { confirm(hwnd, &title, &message, &ok) } {
                act(|app| app.confirmed(action));
            }
        }
        Effect::PickFolder(_) => {
            if let Some(path) = unsafe { pick_folder(hwnd) } {
                act(|app| app.folder_picked(path));
            }
        }
        Effect::Reveal(path) => crate::sys::reveal(&path),
        Effect::OpenUrl(url) => crate::sys::open_url(&url),
        Effect::Quit => {
            QUITTING.with(|q| q.set(true));
            unsafe { DestroyWindow(hwnd) };
        }
    }
}

unsafe fn confirm(hwnd: HWND, title: &str, message: &str, ok: &str) -> bool {
    let window_title = wide("RustSweep");
    let instruction = wide(title);
    let content = wide(message);
    let ok_text = wide(ok);
    let buttons = [TASKDIALOG_BUTTON { nButtonID: 100, pszButtonText: ok_text.as_ptr() }];
    let mut config: TASKDIALOGCONFIG = mem::zeroed();
    config.cbSize = mem::size_of::<TASKDIALOGCONFIG>() as u32;
    config.hwndParent = hwnd;
    config.dwFlags = TDF_POSITION_RELATIVE_TO_WINDOW | TDF_ALLOW_DIALOG_CANCELLATION;
    config.dwCommonButtons = TDCBF_CANCEL_BUTTON;
    config.pszWindowTitle = window_title.as_ptr();
    config.pszMainInstruction = instruction.as_ptr();
    config.pszContent = content.as_ptr();
    config.cButtons = 1;
    config.pButtons = buttons.as_ptr();
    config.nDefaultButton = 100;
    let mut pressed = 0i32;
    TaskDialogIndirect(&config, &mut pressed, null_mut(), null_mut()) >= 0 && pressed == 100
}

/// The modern folder picker (IFileOpenDialog), through its raw COM vtable.
unsafe fn pick_folder(hwnd: HWND) -> Option<PathBuf> {
    const CLSID_FILE_OPEN_DIALOG: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0xDC1C5A9C_E88A_4DDE_A5A1_60F82A20AEF7);
    const IID_IFILE_OPEN_DIALOG: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0xD57C7288_D4AD_4768_BE02_9D969532D960);
    type Vtbl = *const *const usize;
    let call = |object: *mut c_void, index: usize| -> *const c_void {
        let table = *(object as Vtbl);
        *table.add(index) as *const c_void
    };

    let mut dialog: *mut c_void = null_mut();
    if CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, null_mut(), CLSCTX_INPROC_SERVER, &IID_IFILE_OPEN_DIALOG, &mut dialog) < 0 {
        return None;
    }
    let release: extern "system" fn(*mut c_void) -> u32 = mem::transmute(call(dialog, 2));
    let set_options: extern "system" fn(*mut c_void, u32) -> i32 = mem::transmute(call(dialog, 9));
    let show: extern "system" fn(*mut c_void, HWND) -> i32 = mem::transmute(call(dialog, 3));
    let get_result: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = mem::transmute(call(dialog, 20));
    // FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST
    set_options(dialog, 0x20 | 0x40 | 0x800);
    let mut path = None;
    if show(dialog, hwnd) >= 0 {
        let mut item: *mut c_void = null_mut();
        if get_result(dialog, &mut item) >= 0 && !item.is_null() {
            let get_name: extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32 = mem::transmute(call(item, 5));
            let item_release: extern "system" fn(*mut c_void) -> u32 = mem::transmute(call(item, 2));
            let mut name: *mut u16 = null_mut();
            // SIGDN_FILESYSPATH
            if get_name(item, 0x8005_8000, &mut name) >= 0 && !name.is_null() {
                let len = (0..).take_while(|&i| *name.add(i) != 0).count();
                path = Some(PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(name, len))));
                CoTaskMemFree(name as *const c_void);
            }
            item_release(item);
        }
    }
    release(dialog);
    path
}

// ----- painting -------------------------------------------------------------------------

unsafe fn fill(dc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, rect, brush);
    DeleteObject(brush);
}

unsafe fn round_rect(dc: HDC, rect: &RECT, radius: i32, fill_color: COLORREF, border: COLORREF) {
    let brush = CreateSolidBrush(fill_color);
    let pen = CreatePen(PS_SOLID, 1, border);
    let old_brush = SelectObject(dc, brush);
    let old_pen = SelectObject(dc, pen);
    RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, radius, radius);
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn text(dc: HDC, value: &str, rect: &RECT, font: HFONT, color: COLORREF, format: u32) {
    if value.is_empty() {
        return;
    }
    // A terminated buffer with room to spare: DrawText may touch it when it adds an ellipsis.
    let mut units: Vec<u16> = value.encode_utf16().collect();
    let len = units.len() as i32;
    units.extend([0; 8]);
    let mut rect = *rect;
    SelectObject(dc, font);
    SetTextColor(dc, color);
    DrawTextW(dc, units.as_mut_ptr(), len, &mut rect, format | DT_NOPREFIX);
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT { left, top, right, bottom }
}

fn nav_rect(dpi: Dpi, index: usize) -> RECT {
    let top = dpi.px(NAV_TOP + index as i32 * (NAV_H + 4));
    rect(dpi.px(12), top, dpi.px(SIDEBAR_W - 12), top + dpi.px(NAV_H))
}

fn update_rect(dpi: Dpi, client: &RECT) -> RECT {
    let bottom = client.bottom - dpi.px(52);
    rect(dpi.px(14), bottom - dpi.px(62), dpi.px(SIDEBAR_W - 14), bottom)
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = mem::zeroed();
    let screen_dc = BeginPaint(hwnd, &mut ps);
    let mut client = rect(0, 0, 0, 0);
    GetClientRect(hwnd, &mut client);
    // Paint off-screen, then copy once: no flicker.
    let dc = CreateCompatibleDC(screen_dc);
    let bitmap = CreateCompatibleBitmap(screen_dc, client.right.max(1), client.bottom.max(1));
    let old_bitmap = SelectObject(dc, bitmap);
    SetBkMode(dc, TRANSPARENT as i32);

    let view = view();
    let Some((dpi, hover, screen, fonts)) = win(|w| {
        let f = &w.fonts;
        (w.dpi, w.hover, current_screen(), [f.body, f.small, f.strong, f.title, f.brand, f.icons])
    }) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let [body, small, strong, title, brand, icons] = fonts;

    // Sidebar.
    let sidebar = rect(0, 0, dpi.px(SIDEBAR_W), client.bottom);
    fill(dc, &sidebar, SIDEBAR);
    fill(dc, &rect(0, 0, client.right, client.bottom), CONTENT);
    fill(dc, &sidebar, SIDEBAR);
    let icon = LoadImageW(GetModuleHandleW(null()), 1 as _, IMAGE_ICON, dpi.px(32), dpi.px(32), 0) as HICON;
    if !icon.is_null() {
        DrawIconEx(dc, dpi.px(22), dpi.px(26), icon, dpi.px(32), dpi.px(32), 0, null_mut(), DI_NORMAL);
        DestroyIcon(icon);
    }
    text(dc, "RustSweep", &rect(dpi.px(64), dpi.px(24), sidebar.right, dpi.px(48)), brand, TEXT, DT_SINGLELINE | DT_VCENTER);
    text(
        dc,
        concat!("v", env!("CARGO_PKG_VERSION")),
        &rect(dpi.px(64), dpi.px(46), sidebar.right, dpi.px(64)),
        small,
        MUTED,
        DT_SINGLELINE | DT_VCENTER,
    );

    for (i, item) in view.nav.iter().enumerate() {
        let r = nav_rect(dpi, i);
        let selected = item.screen == screen;
        if selected {
            round_rect(dc, &r, dpi.px(8), NAV_SELECTED, NAV_SELECTED);
            let bar = rect(r.left + dpi.px(2), r.top + dpi.px(11), r.left + dpi.px(5), r.bottom - dpi.px(11));
            round_rect(dc, &bar, dpi.px(3), ACCENT, ACCENT);
        } else if hover == Some(i) {
            round_rect(dc, &r, dpi.px(8), NAV_HOVER, NAV_HOVER);
        }
        if !icons.is_null() {
            let glyph = item.screen.glyph().to_string();
            text(dc, &glyph, &rect(r.left + dpi.px(14), r.top, r.left + dpi.px(40), r.bottom), icons, if selected { ACCENT } else { TEXT }, DT_SINGLELINE | DT_VCENTER);
        }
        let label = rect(r.left + dpi.px(44), r.top, r.right - dpi.px(8), r.bottom);
        text(dc, &item.title, &label, if selected { strong } else { body }, TEXT, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        if !item.badge.is_empty() {
            text(dc, &item.badge, &label, small, MUTED, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
        }
    }

    if let Some(update) = &view.update {
        let r = update_rect(dpi, &client);
        round_rect(dc, &r, dpi.px(10), ACCENT, ACCENT);
        let inner = rect(r.left + dpi.px(14), r.top + dpi.px(8), r.right - dpi.px(10), r.top + dpi.px(32));
        text(dc, update, &inner, strong, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        let hint = rect(r.left + dpi.px(14), r.top + dpi.px(30), r.right - dpi.px(10), r.bottom - dpi.px(6));
        let label = if cfg!(windows) { tr!("Click to install", "Nhấp để cài đặt") } else { tr!("Click to download", "Nhấp để tải") };
        text(dc, label, &hint, small, rgb(255, 237, 213), DT_SINGLELINE | DT_VCENTER);
    }
    if !view.footer.is_empty() {
        let r = rect(dpi.px(24), client.bottom - dpi.px(44), sidebar.right - dpi.px(12), client.bottom - dpi.px(16));
        text(dc, &view.footer, &r, small, MUTED, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    }

    // Content header.
    let left = dpi.px(SIDEBAR_W + PAD);
    let right = client.right - dpi.px(PAD);
    text(dc, &view.title, &rect(left, dpi.px(20), right, dpi.px(58)), title, TEXT, DT_SINGLELINE | DT_VCENTER);
    text(dc, &view.summary, &rect(left, dpi.px(58), right, dpi.px(84)), body, MUTED, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    if let Some(busy) = &view.busy {
        let r = rect(left, dpi.px(BUTTONS_Y + BUTTON_H + 8), right, dpi.px(LIST_Y - 6));
        text(dc, busy, &r, small, ACCENT_DARK, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
    }
    if win(|w| w.empty).unwrap_or(false) {
        let area = rect(left, dpi.px(LIST_Y + 40), right, dpi.px(LIST_Y + 80));
        text(dc, &view.empty, &area, body, MUTED, DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_END_ELLIPSIS);
    }
    let status = rect(left, client.bottom - dpi.px(STATUS_H), right, client.bottom);
    text(dc, &view.status, &status, small, MUTED, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);

    BitBlt(screen_dc, 0, 0, client.right, client.bottom, dc, 0, 0, SRCCOPY);
    SelectObject(dc, old_bitmap);
    DeleteObject(bitmap);
    DeleteDC(dc);
    EndPaint(hwnd, &ps);
}

fn current_screen() -> Screen {
    APP.with(|a| a.try_borrow().ok().and_then(|app| app.as_ref().map(App::screen)))
        .unwrap_or(Screen::Clean)
}

unsafe fn draw_button(item: &DRAWITEMSTRUCT) {
    let dc = item.hDC;
    let r = item.rcItem;
    let primary = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) != 0;
    let disabled = item.itemState & ODS_DISABLED != 0;
    let pressed = item.itemState & ODS_SELECTED != 0;
    let dpi = win(|w| w.dpi).unwrap_or(Dpi(96));
    fill(dc, &r, CONTENT);
    let (background, border, color) = match (primary, disabled) {
        (true, false) => (if pressed { ACCENT_DARK } else { ACCENT }, ACCENT_DARK, rgb(255, 255, 255)),
        (true, true) => (rgb(232, 196, 178), rgb(232, 196, 178), rgb(255, 255, 255)),
        (false, false) => (if pressed { rgb(235, 235, 235) } else { rgb(251, 251, 251) }, BORDER, TEXT),
        (false, true) => (rgb(250, 250, 250), rgb(229, 229, 229), DISABLED),
    };
    round_rect(dc, &r, dpi.px(8), background, border);
    let mut label = [0u16; 128];
    let len = GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32);
    SetBkMode(dc, TRANSPARENT as i32);
    let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
    text(dc, &String::from_utf16_lossy(&label[..len as usize]), &r, font, color, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
}

// ----- the ListView ---------------------------------------------------------------------

unsafe fn list_notify(header: *const NMHDR) -> Option<LRESULT> {
    let code = (*header).code;
    match code {
        LVN_GETDISPINFOW => {
            let info = &mut *(header as *mut NMLVDISPINFOW);
            let item = &mut info.item;
            let view = view();
            let Some(row) = view.rows.get(item.iItem as usize) else { return Some(0) };
            if item.mask & LVIF_TEXT != 0 {
                let cell = row.cells.get(item.iSubItem as usize).map(String::as_str).unwrap_or("");
                let max = item.cchTextMax.max(1) as usize;
                let units: Vec<u16> = cell.encode_utf16().take(max - 1).collect();
                std::ptr::copy_nonoverlapping(units.as_ptr(), item.pszText, units.len());
                *item.pszText.add(units.len()) = 0;
            }
            if item.mask & LVIF_STATE != 0 {
                item.state = match row.checked {
                    Some(true) => 2 << 12,
                    Some(false) => 1 << 12,
                    None => 0,
                };
                item.stateMask = LVIS_STATEIMAGEMASK;
            }
            Some(0)
        }
        LVN_GETEMPTYMARKUP => {
            let view = view();
            let message = if view.busy.is_some() { String::new() } else { view.empty.clone() };
            if message.is_empty() {
                return Some(0);
            }
            let markup = &mut *(header as *mut NMLVEMPTYMARKUP);
            markup.dwFlags = EMF_CENTERED;
            let units: Vec<u16> = message.encode_utf16().take(markup.szMarkup.len() - 1).collect();
            markup.szMarkup[..units.len()].copy_from_slice(&units);
            markup.szMarkup[units.len()] = 0;
            Some(1)
        }
        NM_CLICK => {
            let activate = &*(header as *const NMITEMACTIVATE);
            let list = (*header).hwndFrom;
            let mut hit: LVHITTESTINFO = mem::zeroed();
            hit.pt = activate.ptAction;
            SendMessageW(list, LVM_SUBITEMHITTEST, 0, (&mut hit as *mut LVHITTESTINFO) as isize);
            if hit.iItem >= 0 && hit.flags & LVHT_ONITEMSTATEICON != 0 {
                let row = hit.iItem as usize;
                act(|app| app.toggle(row));
            }
            Some(0)
        }
        NM_DBLCLK | NM_RETURN => {
            let list = (*header).hwndFrom;
            let row = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
            if row >= 0 {
                let checkbox_click = code == NM_DBLCLK && {
                    let activate = &*(header as *const NMITEMACTIVATE);
                    let mut hit: LVHITTESTINFO = mem::zeroed();
                    hit.pt = activate.ptAction;
                    SendMessageW(list, LVM_SUBITEMHITTEST, 0, (&mut hit as *mut LVHITTESTINFO) as isize);
                    hit.flags & LVHT_ONITEMSTATEICON != 0
                };
                if !checkbox_click {
                    act(|app| app.activate(row as usize));
                }
            }
            Some(0)
        }
        LVN_KEYDOWN => {
            let key = &*(header as *const NMLVKEYDOWN);
            let list = (*header).hwndFrom;
            if key.wVKey == VK_SPACE {
                let row = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
                if row >= 0 {
                    act(|app| app.toggle(row as usize));
                }
            } else if key.wVKey == b'A' as u16 && GetKeyState(VK_CONTROL as i32) < 0 {
                act(|app| app.trigger(Action::SelectAll));
            }
            Some(0)
        }
        LVN_ITEMCHANGED => {
            let change = &*(header as *const NMLISTVIEW);
            if (change.uChanged & LVIF_STATE) != 0 && ((change.uNewState ^ change.uOldState) & LVIS_SELECTED) != 0 {
                let list = (*header).hwndFrom;
                let row = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
                act(|app| app.select((row >= 0).then_some(row as usize)));
            }
            Some(0)
        }
        LVN_ODSTATECHANGED => {
            let list = (*header).hwndFrom;
            let row = SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
            act(|app| app.select((row >= 0).then_some(row as usize)));
            Some(0)
        }
        LVN_COLUMNCLICK => {
            let change = &*(header as *const NMLISTVIEW);
            let column = change.iSubItem as usize;
            act(|app| app.sort(column));
            Some(0)
        }
        NM_CUSTOMDRAW => Some(custom_draw(header as *mut NMLVCUSTOMDRAW)),
        _ => None,
    }
}

/// Draw size bars in bar columns after the ListView painted the row.
unsafe fn custom_draw(draw: *mut NMLVCUSTOMDRAW) -> LRESULT {
    let draw = &mut *draw;
    let stage = draw.nmcd.dwDrawStage;
    if stage == CDDS_PREPAINT {
        return CDRF_NOTIFYITEMDRAW as LRESULT;
    }
    if stage == CDDS_ITEMPREPAINT {
        return CDRF_NOTIFYSUBITEMDRAW as LRESULT;
    }
    if stage == (CDDS_ITEMPREPAINT | CDDS_SUBITEM) {
        let bar = win(|w| w.columns.get(draw.iSubItem as usize).is_some_and(|c| c.1)).unwrap_or(false);
        return if bar { CDRF_NOTIFYPOSTPAINT } else { CDRF_DODEFAULT } as LRESULT;
    }
    if stage == (CDDS_ITEMPOSTPAINT | CDDS_SUBITEM) {
        let view = view();
        let Some(row) = view.rows.get(draw.nmcd.dwItemSpec) else { return CDRF_DODEFAULT as LRESULT };
        let Some(dpi) = win(|w| w.dpi) else { return CDRF_DODEFAULT as LRESULT };
        let mut cell = rect(LVIR_BOUNDS as i32, draw.iSubItem, 0, 0);
        SendMessageW(draw.nmcd.hdr.hwndFrom, LVM_GETSUBITEMRECT, draw.nmcd.dwItemSpec, (&mut cell as *mut RECT) as isize);
        let height = dpi.px(8);
        let middle = (cell.top + cell.bottom) / 2;
        // When the cell also has text (e.g. "239 GB"), the bar starts after it.
        let label = row.cells.get(draw.iSubItem as usize).map(String::as_str).unwrap_or("");
        let start = if label.is_empty() {
            cell.left + dpi.px(6)
        } else {
            let units: Vec<u16> = label.encode_utf16().collect();
            let mut size = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(draw.nmcd.hdc, units.as_ptr(), units.len() as i32, &mut size);
            cell.left + size.cx + dpi.px(18)
        };
        let track = rect(start, middle - height / 2, cell.right - dpi.px(8), middle + height / 2);
        if track.right > track.left {
            round_rect(draw.nmcd.hdc, &track, height, TRACK, TRACK);
            let width = ((track.right - track.left) as f32 * row.bar.clamp(0.0, 1.0)) as i32;
            if width > 1 {
                let filled = rect(track.left, track.top, track.left + width.max(height), track.bottom);
                let color = if row.bar > 0.9 { rgb(220, 38, 38) } else { ACCENT };
                round_rect(draw.nmcd.hdc, &filled, height, color, color);
            }
        }
        return CDRF_DODEFAULT as LRESULT;
    }
    CDRF_DODEFAULT as LRESULT
}

// ----- window procedure -------------------------------------------------------------------

fn nav_hit(x: i32, y: i32) -> Option<usize> {
    let dpi = win(|w| w.dpi)?;
    let count = view().nav.len();
    (0..count).find(|&i| {
        let r = nav_rect(dpi, i);
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    })
}

unsafe fn update_hit(hwnd: HWND, x: i32, y: i32) -> bool {
    if view().update.is_none() {
        return false;
    }
    let Some(dpi) = win(|w| w.dpi) else { return false };
    let mut client = rect(0, 0, 0, 0);
    GetClientRect(hwnd, &mut client);
    let r = update_rect(dpi, &client);
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            layout(hwnd);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam as *mut MINMAXINFO);
            let dpi = Dpi(GetDpiForWindow(hwnd).max(96));
            info.ptMinTrackSize = POINT { x: dpi.px(860), y: dpi.px(520) };
            0
        }
        WM_DPICHANGED => {
            let dpi = Dpi((wparam & 0xFFFF) as u32);
            let suggested = &*(lparam as *const RECT);
            let list = win(|w| {
                w.fonts.delete();
                w.fonts = Fonts::new(dpi);
                w.dpi = dpi;
                w.layout = u64::MAX;
                w.buttons.iter().for_each(|b| {
                    SendMessageW(b.0, WM_SETFONT, w.fonts.strong as usize, 0);
                });
                SendMessageW(w.list, WM_SETFONT, w.fonts.body as usize, 1);
                w.list
            });
            if let Some(list) = list {
                row_height(list, dpi);
            }
            SetWindowPos(
                hwnd,
                null_mut(),
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            sync();
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = ((lparam & 0xFFFF) as i16 as i32, ((lparam >> 16) & 0xFFFF) as i16 as i32);
            let hover = nav_hit(x, y);
            let changed = win(|w| {
                let changed = w.hover != hover;
                w.hover = hover;
                changed
            })
            .unwrap_or(false);
            let mut track = TRACKMOUSEEVENT {
                cbSize: mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
            let hand = hover.is_some() || update_hit(hwnd, x, y);
            SetCursor(LoadCursorW(null_mut(), if hand { IDC_HAND } else { IDC_ARROW }));
            if changed {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            if win(|w| w.hover.take().is_some()).unwrap_or(false) {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_SETCURSOR => {
            if (lparam & 0xFFFF) as u32 == HTCLIENT {
                let mut point = POINT { x: 0, y: 0 };
                GetCursorPos(&mut point);
                ScreenToClient(hwnd, &mut point);
                if nav_hit(point.x, point.y).is_some() || update_hit(hwnd, point.x, point.y) {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                    return 1;
                }
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = ((lparam & 0xFFFF) as i16 as i32, ((lparam >> 16) & 0xFFFF) as i16 as i32);
            if let Some(i) = nav_hit(x, y) {
                let screen = Screen::ALL[i];
                let list = win(|w| w.list);
                act(|app| app.show(screen));
                if let Some(list) = list {
                    SendMessageW(list, LVM_ENSUREVISIBLE, 0, 0);
                    SetFocus(list);
                }
            } else if update_hit(hwnd, x, y) {
                act(|app| app.trigger(Action::Update));
            }
            0
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            let notification = (wparam >> 16) as u32;
            if notification == BN_CLICKED && id >= ID_BUTTON {
                let action = win(|w| w.buttons.get(id - ID_BUTTON).map(|b| b.1)).flatten();
                if let Some(action) = action {
                    act(|app| app.trigger(action));
                }
            }
            0
        }
        WM_DRAWITEM => {
            draw_button(&*(lparam as *const DRAWITEMSTRUCT));
            1
        }
        WM_NOTIFY => {
            let header = lparam as *const NMHDR;
            if (*header).idFrom == ID_LIST {
                if let Some(result) = list_notify(header) {
                    return result;
                }
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_TIMER => {
            match wparam {
                TIMER_POLL => {
                    let changed = APP.with(|a| a.try_borrow_mut().ok().and_then(|mut app| app.as_mut().map(App::poll))).unwrap_or(false);
                    let busy = APP.with(|a| a.try_borrow().ok().and_then(|app| app.as_ref().map(App::busy))).unwrap_or(false);
                    if changed || !busy {
                        sync();
                    }
                }
                TIMER_TICK => {
                    act(|app| {
                        app.tick();
                    });
                }
                TIMER_SMOKE => smoke_step(hwnd),
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            QUITTING.with(|q| q.set(true));
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

thread_local! {
    static SHOT: std::cell::Cell<(usize, u32)> = const { std::cell::Cell::new((0, 0)) };
}

/// `--smoke-test` with `RUSTSWEEP_SHOTS=<dir>`: show each screen, wait for its
/// background work, then save a screenshot. Used to produce README images.
unsafe fn shot_step(hwnd: HWND, dir: &std::path::Path) {
    const NAMES: [&str; 6] = ["clean", "projects", "apps", "leftovers", "disk", "restore"];
    let (index, wait) = SHOT.with(|s| s.get());
    if index >= Screen::ALL.len() {
        KillTimer(hwnd, TIMER_SMOKE);
        DestroyWindow(hwnd);
        return;
    }
    if wait == 0 {
        act(|app| app.show(Screen::ALL[index]));
        SHOT.with(|s| s.set((index, 1)));
        return;
    }
    let busy = APP.with(|a| a.try_borrow().ok().and_then(|app| app.as_ref().map(App::busy))).unwrap_or(false);
    if wait < 3 || (busy && wait < 300) {
        SHOT.with(|s| s.set((index, wait + 1)));
        return;
    }
    if IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
        SHOT.with(|s| s.set((index, 1)));
        return;
    }
    SetForegroundWindow(hwnd);
    RedrawWindow(hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW);
    save_window(hwnd, &dir.join(format!("{}-{}.bmp", index + 1, NAMES[index])));
    SHOT.with(|s| s.set((index + 1, 0)));
}

/// Copy the window's on-screen pixels (without the invisible resize border) to a BMP.
unsafe fn save_window(hwnd: HWND, path: &std::path::Path) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute(hwnd, 9, (&mut r as *mut RECT).cast(), mem::size_of::<RECT>() as u32) != 0 {
        GetWindowRect(hwnd, &mut r);
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let screen = GetDC(null_mut());
    let mem_dc = CreateCompatibleDC(screen);
    let bmp = CreateCompatibleBitmap(screen, w, h);
    let old = SelectObject(mem_dc, bmp as _);
    BitBlt(mem_dc, 0, 0, w, h, screen, r.left, r.top, SRCCOPY);
    SelectObject(mem_dc, old);
    let mut info: BITMAPINFO = mem::zeroed();
    info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = w;
    info.bmiHeader.biHeight = h;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    GetDIBits(mem_dc, bmp, 0, h as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
    DeleteObject(bmp as _);
    DeleteDC(mem_dc);
    ReleaseDC(null_mut(), screen);
    let mut file = Vec::with_capacity(54 + pixels.len());
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&(54 + pixels.len() as u32).to_le_bytes());
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(&54u32.to_le_bytes());
    let header = std::slice::from_raw_parts((&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(), 40);
    file.extend_from_slice(header);
    file.extend_from_slice(&pixels);
    let _ = std::fs::write(path, file);
}

/// `--smoke-test`: visit every screen, wait for background work, then quit.
unsafe fn smoke_step(hwnd: HWND) {
    let Some(step) = win(|w| {
        let step = w.smoke.unwrap_or(0);
        w.smoke = Some(step + 1);
        step
    }) else {
        return;
    };
    if let Some(dir) = std::env::var_os("RUSTSWEEP_SHOTS") {
        shot_step(hwnd, std::path::Path::new(&dir));
        return;
    }
    if step < Screen::ALL.len() {
        let screen = Screen::ALL[step];
        act(|app| app.show(screen));
        return;
    }
    let busy = APP.with(|a| a.try_borrow().ok().and_then(|app| app.as_ref().map(App::busy))).unwrap_or(false);
    // Give background scans up to ~60 s, then quit cleanly.
    if !busy || step > 150 {
        KillTimer(hwnd, TIMER_SMOKE);
        DestroyWindow(hwnd);
    }
}
