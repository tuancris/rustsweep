//! The application model shared by the Windows and macOS interfaces.
//!
//! Each screen is a table with optional checkboxes plus a row of buttons. The
//! native layer draws [`View`], forwards clicks to [`App`], and calls
//! [`App::poll`] on a short timer while [`App::busy`] is true. All disk work
//! runs on background threads; the UI thread never waits for the disk.

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

use crate::{
    apps::{self, Uninstall},
    disk, i18n::tr, junk, leftovers, projects, quarantine, updates, util, walk,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Clean,
    Projects,
    Apps,
    Leftovers,
    Disk,
    Restore,
}

impl Screen {
    pub const ALL: [Screen; 6] = [
        Screen::Clean,
        Screen::Projects,
        Screen::Apps,
        Screen::Leftovers,
        Screen::Disk,
        Screen::Restore,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Screen::Clean => tr!("Clean up", "Dọn rác"),
            Screen::Projects => tr!("Dev projects", "Dự án code"),
            Screen::Apps => tr!("Apps", "Ứng dụng"),
            Screen::Leftovers => tr!("Leftovers", "File thừa"),
            Screen::Disk => tr!("Disk space", "Dung lượng ổ"),
            Screen::Restore => tr!("Restore bin", "Thùng khôi phục"),
        }
    }

    /// Glyph in the Segoe Fluent Icons / Segoe MDL2 Assets font (Windows).
    pub fn glyph(self) -> char {
        match self {
            Screen::Clean => '\u{E74D}',
            Screen::Projects => '\u{E943}',
            Screen::Apps => '\u{E71D}',
            Screen::Leftovers => '\u{E8B7}',
            Screen::Disk => '\u{EDA2}',
            Screen::Restore => '\u{E777}',
        }
    }

    /// SF Symbols name (macOS 11+).
    pub fn symbol(self) -> &'static str {
        match self {
            Screen::Clean => "sparkles",
            Screen::Projects => "chevron.left.forwardslash.chevron.right",
            Screen::Apps => "square.grid.2x2",
            Screen::Leftovers => "folder.badge.questionmark",
            Screen::Disk => "internaldrive",
            Screen::Restore => "arrow.uturn.backward.circle",
        }
    }

    fn index(self) -> usize {
        Screen::ALL.iter().position(|&s| s == self).unwrap()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub title: String,
    pub width: u16,
    pub align: Align,
    /// Draw a proportional bar from [`Row::bar`] instead of text.
    pub bar: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub cells: Vec<String>,
    pub checked: Option<bool>,
    /// 0..=1, for bar columns.
    pub bar: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Scan,
    Clean,
    SelectAll,
    SelectNone,
    ChooseFolder,
    Reveal,
    Uninstall,
    MoveToBin,
    Up,
    LargestFiles,
    Locations,
    Restore,
    DeleteNow,
    EmptyBin,
    Cancel,
    Update,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub action: Action,
    pub label: String,
    pub primary: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NavItem {
    pub screen: Screen,
    pub title: String,
    pub badge: String,
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub title: String,
    pub summary: String,
    pub status: String,
    pub busy: Option<String>,
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub buttons: Vec<Button>,
    pub empty: String,
    pub nav: Vec<NavItem>,
    pub update: Option<String>,
    pub footer: String,
    /// Sorted column and whether it is descending, for header arrows.
    pub sort: Option<(usize, bool)>,
    /// Changes whenever `columns` change, so the UI rebuilds its table header.
    pub layout: u64,
}

pub enum Effect {
    Confirm {
        title: String,
        message: String,
        ok: String,
        action: Action,
    },
    PickFolder(Action),
    Reveal(PathBuf),
    OpenUrl(String),
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Junk,
    Clean,
    Projects,
    ProjectsClean,
    Apps,
    Leftovers,
    Disk,
    Purge,
    Update,
    Install,
    Uninstall,
}

enum Done {
    Junk(Vec<junk::Category>, Duration),
    Cleaned(walk::Removed, Job),
    Projects(Vec<projects::Artifact>, Duration),
    Apps(Vec<apps::App>),
    Leftovers(Vec<leftovers::Leftover>),
    Disk(disk::Tree),
    Purged(walk::Removed),
    Update(Result<Option<updates::Update>, String>),
    Installed(Result<(), String>),
    Uninstalled(Result<String, String>),
}

struct Running {
    job: Job,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    started: Instant,
}

#[derive(Default)]
struct List {
    /// Display order: row -> item index.
    order: Vec<usize>,
    checked: Vec<bool>,
    sort: (usize, bool),
}

impl List {
    fn reset(&mut self, checked: Vec<bool>, sort_desc_col: usize) {
        self.order = (0..checked.len()).collect();
        self.checked = checked;
        self.sort = (sort_desc_col, true);
    }
}

enum DiskRow {
    Dir(u32),
    File(String, u64),
    Top(usize),
    Location(usize),
}

pub struct App {
    screen: Screen,
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    running: Vec<Running>,
    status: [String; 6],
    lists: [List; 6],
    selected: Option<usize>,

    junk: Vec<junk::Category>,
    junk_time: Option<Duration>,
    artifacts: Vec<projects::Artifact>,
    project_roots: Vec<PathBuf>,
    project_time: Option<Duration>,
    apps: Option<Vec<apps::App>>,
    leftovers: Option<Vec<leftovers::Leftover>>,
    bin: quarantine::Bin,
    tree: Option<disk::Tree>,
    disk_at: u32,
    disk_top: bool,
    disk_rows: Vec<DiskRow>,
    locations: Vec<crate::sys::Location>,

    update: Option<updates::Update>,
    last_check: u64,
    view: View,
    layout_key: Vec<Column>,
    effect: Option<Effect>,
}

impl App {
    pub fn new() -> App {
        let (tx, rx) = mpsc::channel();
        let mut app = App {
            screen: Screen::Clean,
            tx,
            rx,
            running: Vec::new(),
            status: Default::default(),
            lists: Default::default(),
            selected: None,
            junk: Vec::new(),
            junk_time: None,
            artifacts: Vec::new(),
            project_roots: projects::default_roots(),
            project_time: None,
            apps: None,
            leftovers: None,
            bin: quarantine::Bin::load(),
            tree: None,
            disk_at: 0,
            disk_top: false,
            disk_rows: Vec::new(),
            locations: Vec::new(),
            update: None,
            last_check: 0,
            view: View::default(),
            layout_key: Vec::new(),
            effect: None,
        };
        crate::sys::cleanup_after_update();
        app.start_junk();
        app.check_updates();
        let mut stale = quarantine::leftover_purges();
        stale.extend(app.bin.take(&app.bin.expired()));
        if !stale.is_empty() {
            app.spawn(Job::Purge, move |_, _| Done::Purged(quarantine::delete_all(&stale)));
        }
        app.rebuild();
        app
    }

    // ----- what the UI reads -------------------------------------------------

    pub fn view(&self) -> &View {
        &self.view
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    /// True while background work runs; the UI should call [`App::poll`] about every 100 ms.
    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    pub fn take_effect(&mut self) -> Option<Effect> {
        self.effect.take()
    }

    // ----- what the UI calls ------------------------------------------------

    /// Collect finished background work. Returns true when the view changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(done) = self.rx.try_recv() {
            self.finish(done);
            changed = true;
        }
        let previous_busy = self.view.busy.clone();
        if changed || self.busy() {
            self.rebuild();
        }
        changed || previous_busy != self.view.busy
    }

    /// Call every few minutes; checks GitHub for updates now and then.
    pub fn tick(&mut self) -> bool {
        if util::now().saturating_sub(self.last_check) >= updates::CHECK_EVERY_SECS {
            self.check_updates();
            return true;
        }
        false
    }

    pub fn show(&mut self, screen: Screen) {
        if self.screen == screen {
            return;
        }
        self.screen = screen;
        self.selected = None;
        match screen {
            Screen::Projects if self.artifacts.is_empty() && self.project_time.is_none() => self.start_projects(),
            Screen::Apps if self.apps.is_none() => self.start_apps(),
            Screen::Leftovers if self.leftovers.is_none() => self.start_leftovers(),
            Screen::Disk if self.locations.is_empty() => self.locations = crate::sys::locations(),
            Screen::Restore => self.bin = quarantine::Bin::load(),
            _ => {}
        }
        self.rebuild();
    }

    pub fn select(&mut self, row: Option<usize>) {
        if self.selected != row {
            self.selected = row;
            self.rebuild_buttons();
        }
    }

    pub fn toggle(&mut self, row: usize) {
        let list = &mut self.lists[self.screen.index()];
        if let Some(&item) = list.order.get(row) {
            if let Some(flag) = list.checked.get_mut(item) {
                *flag = !*flag;
            }
        }
        self.rebuild();
    }

    pub fn sort(&mut self, column: usize) {
        let list = &mut self.lists[self.screen.index()];
        list.sort = if list.sort.0 == column {
            (column, !list.sort.1)
        } else {
            (column, self.view.columns.get(column).is_some_and(|c| c.align == Align::Right))
        };
        self.apply_sort();
        self.rebuild();
    }

    /// Double-click or Enter on a row.
    pub fn activate(&mut self, row: usize) {
        self.selected = Some(row);
        match self.screen {
            Screen::Disk => match self.disk_rows.get(row) {
                Some(DiskRow::Location(i)) => {
                    let path = self.locations[*i].path.clone();
                    self.start_disk(path);
                }
                Some(DiskRow::Dir(id)) => {
                    self.disk_at = *id;
                    self.disk_top = false;
                    self.selected = None;
                    self.load_disk_rows();
                }
                _ => self.effect = self.selected_path().map(Effect::Reveal),
            },
            Screen::Clean => self.toggle(row),
            _ => self.effect = self.selected_path().map(Effect::Reveal),
        }
        self.rebuild();
    }

    pub fn trigger(&mut self, action: Action) {
        match action {
            Action::Scan => match self.screen {
                Screen::Clean => self.start_junk(),
                Screen::Projects => self.start_projects(),
                Screen::Apps => self.start_apps(),
                Screen::Leftovers => self.start_leftovers(),
                Screen::Disk => {
                    if let Some(root) = self.tree.as_ref().map(|t| t.root.clone()) {
                        self.start_disk(root);
                    } else {
                        self.locations = crate::sys::locations();
                    }
                }
                Screen::Restore => self.bin = quarantine::Bin::load(),
            },
            Action::SelectAll | Action::SelectNone => {
                let on = action == Action::SelectAll;
                for flag in &mut self.lists[self.screen.index()].checked {
                    *flag = on;
                }
            }
            Action::ChooseFolder => self.effect = Some(Effect::PickFolder(Action::ChooseFolder)),
            Action::Reveal => self.effect = self.selected_path().map(Effect::Reveal),
            Action::Up => {
                if let Some(tree) = &self.tree {
                    if self.disk_top {
                        self.disk_top = false;
                    } else if self.disk_at != 0 {
                        self.disk_at = tree.nodes[self.disk_at as usize].parent;
                    } else {
                        self.tree = None;
                        self.locations = crate::sys::locations();
                    }
                    self.selected = None;
                    self.load_disk_rows();
                }
            }
            Action::LargestFiles => {
                self.disk_top = !self.disk_top;
                self.selected = None;
                self.load_disk_rows();
            }
            Action::Locations => {
                self.tree = None;
                self.locations = crate::sys::locations();
                self.load_disk_rows();
            }
            Action::Cancel => {
                for job in &self.running {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::Update => self.ask_update(),
            Action::Clean | Action::Uninstall | Action::MoveToBin | Action::Restore | Action::DeleteNow | Action::EmptyBin => {
                self.ask(action)
            }
        }
        self.rebuild();
    }

    /// The user confirmed a dialog from [`Effect::Confirm`].
    pub fn confirmed(&mut self, action: Action) {
        match action {
            Action::Clean if self.screen == Screen::Clean => self.clean_junk(),
            Action::Clean => self.clean_projects(),
            Action::Uninstall => self.uninstall(),
            Action::MoveToBin => self.move_to_bin(),
            Action::Restore => self.restore(),
            Action::DeleteNow => self.delete_from_bin(false),
            Action::EmptyBin => self.delete_from_bin(true),
            Action::Update => self.install_update(),
            _ => {}
        }
        self.rebuild();
    }

    pub fn folder_picked(&mut self, path: PathBuf) {
        match self.screen {
            Screen::Projects => {
                self.project_roots = vec![path];
                self.start_projects();
            }
            Screen::Disk => self.start_disk(path),
            _ => {}
        }
        self.rebuild();
    }

    // ----- background work --------------------------------------------------

    fn is_running(&self, job: Job) -> bool {
        self.running.iter().any(|r| r.job == job)
    }

    fn spawn<F>(&mut self, job: Job, work: F)
    where
        F: FnOnce(&AtomicBool, &AtomicU64) -> Done + Send + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let (c, p, tx) = (cancel.clone(), progress.clone(), self.tx.clone());
        self.running.push(Running {
            job,
            cancel,
            progress,
            started: Instant::now(),
        });
        std::thread::Builder::new()
            .name(format!("{job:?}"))
            .spawn(move || {
                let _ = tx.send(work(&c, &p));
            })
            .expect("spawn worker thread");
    }

    fn finished(&mut self, job: Job) -> Option<Running> {
        let index = self.running.iter().position(|r| r.job == job)?;
        Some(self.running.remove(index))
    }

    fn start_junk(&mut self) {
        if self.is_running(Job::Junk) || self.is_running(Job::Clean) {
            return;
        }
        self.spawn(Job::Junk, |cancel, _| {
            let started = Instant::now();
            let found = junk::scan(cancel);
            Done::Junk(found, started.elapsed())
        });
    }

    fn start_projects(&mut self) {
        if self.is_running(Job::Projects) || self.is_running(Job::ProjectsClean) {
            return;
        }
        let roots = self.project_roots.clone();
        self.spawn(Job::Projects, move |cancel, progress| {
            let started = Instant::now();
            let found = projects::scan(&roots, cancel, progress);
            Done::Projects(found, started.elapsed())
        });
    }

    fn start_apps(&mut self) {
        if self.is_running(Job::Apps) {
            return;
        }
        self.spawn(Job::Apps, |cancel, _| Done::Apps(apps::list(cancel)));
    }

    fn start_leftovers(&mut self) {
        if self.is_running(Job::Leftovers) {
            return;
        }
        let known = self.apps.clone();
        self.spawn(Job::Leftovers, move |cancel, _| {
            let apps = known.unwrap_or_else(crate::sys::installed_apps);
            Done::Leftovers(leftovers::find(&apps, cancel))
        });
    }

    fn start_disk(&mut self, root: PathBuf) {
        if let Some(job) = self.running.iter().find(|r| r.job == Job::Disk) {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.status[Screen::Disk.index()] = root.display().to_string();
        self.spawn(Job::Disk, move |cancel, progress| Done::Disk(disk::scan(&root, cancel, progress)));
    }

    fn check_updates(&mut self) {
        if self.is_running(Job::Update) || std::env::var_os("RUSTSWEEP_NO_UPDATE_CHECK").is_some() {
            return;
        }
        self.last_check = util::now();
        self.spawn(Job::Update, |_, _| Done::Update(updates::check()));
    }

    fn finish(&mut self, done: Done) {
        let index = self.screen.index();
        match done {
            Done::Junk(found, elapsed) => {
                self.finished(Job::Junk);
                let checked = found.iter().map(|c| c.default_on).collect();
                self.junk = found;
                self.junk_time = Some(elapsed);
                self.lists[Screen::Clean.index()].reset(checked, 3);
                self.sort_screen(Screen::Clean);
            }
            Done::Cleaned(removed, job) => {
                self.finished(job);
                let mut message = format!("{} {}.", tr!("Freed", "Đã giải phóng"), util::bytes(removed.bytes));
                if removed.failed > 0 {
                    message.push_str(&format!(
                        " {} {}",
                        util::count(removed.failed),
                        tr!("items were in use and were skipped.", "mục đang được dùng nên đã bỏ qua.")
                    ));
                }
                if job == Job::Clean {
                    self.status[Screen::Clean.index()] = message;
                    self.start_junk();
                } else {
                    self.status[Screen::Projects.index()] = message;
                }
            }
            Done::Projects(found, elapsed) => {
                self.finished(Job::Projects);
                let month_ago = util::now().saturating_sub(30 * util::DAY);
                let checked = found.iter().map(|a| a.newest < month_ago).collect();
                self.artifacts = found;
                self.project_time = Some(elapsed);
                self.lists[Screen::Projects.index()].reset(checked, 4);
                self.sort_screen(Screen::Projects);
            }
            Done::Apps(found) => {
                self.finished(Job::Apps);
                self.lists[Screen::Apps.index()].reset(vec![false; found.len()], 5);
                self.apps = Some(found);
                self.sort_screen(Screen::Apps);
            }
            Done::Leftovers(found) => {
                self.finished(Job::Leftovers);
                self.lists[Screen::Leftovers.index()].reset(vec![false; found.len()], 4);
                self.leftovers = Some(found);
                self.sort_screen(Screen::Leftovers);
            }
            Done::Disk(tree) => {
                let run = self.finished(Job::Disk);
                if run.is_some_and(|r| r.cancel.load(Ordering::Relaxed)) {
                    self.status[Screen::Disk.index()] = tr!("Scan canceled.", "Đã hủy quét.").into();
                    return;
                }
                self.status[Screen::Disk.index()].clear();
                self.tree = Some(tree);
                self.disk_at = 0;
                self.disk_top = false;
                self.load_disk_rows();
            }
            Done::Purged(removed) => {
                self.finished(Job::Purge);
                if removed.bytes > 0 && self.screen == Screen::Restore {
                    self.status[index] = format!("{} {}.", tr!("Deleted", "Đã xóa"), util::bytes(removed.bytes));
                }
            }
            Done::Update(result) => {
                self.finished(Job::Update);
                if let Ok(found) = result {
                    self.update = found;
                }
            }
            Done::Installed(result) => {
                self.finished(Job::Install);
                match result {
                    Ok(()) => self.effect = Some(Effect::Quit),
                    Err(error) => {
                        self.status[index] = format!("{} {error}", tr!("Update failed:", "Cập nhật thất bại:"));
                        if let Some(update) = &self.update {
                            self.effect = Some(Effect::OpenUrl(update.page.clone()));
                        }
                    }
                }
            }
            Done::Uninstalled(result) => {
                self.finished(Job::Uninstall);
                self.status[Screen::Apps.index()] = match result {
                    Ok(message) => message,
                    Err(error) => error,
                };
                self.apps = None;
                self.leftovers = None;
                self.start_apps();
            }
        }
    }

    // ----- actions ----------------------------------------------------------

    fn checked_items(&self, screen: Screen) -> Vec<usize> {
        let list = &self.lists[screen.index()];
        (0..list.checked.len()).filter(|&i| list.checked[i]).collect()
    }

    fn selected_item(&self) -> Option<usize> {
        let row = self.selected?;
        self.lists[self.screen.index()].order.get(row).copied()
    }

    fn selected_path(&self) -> Option<PathBuf> {
        match self.screen {
            Screen::Clean => None,
            Screen::Projects => self.selected_item().map(|i| self.artifacts[i].path.clone()),
            Screen::Apps => self.apps.as_ref()?.get(self.selected_item()?)?.location.clone(),
            Screen::Leftovers => Some(self.leftovers.as_ref()?.get(self.selected_item()?)?.path.clone()),
            Screen::Restore => Some(self.bin.entries.get(self.selected_item()?)?.stored()),
            Screen::Disk => {
                let tree = self.tree.as_ref();
                match self.disk_rows.get(self.selected?)? {
                    DiskRow::Dir(id) => Some(tree?.path(*id)),
                    DiskRow::File(name, _) => Some(tree?.path(self.disk_at).join(name)),
                    DiskRow::Top(i) => Some(tree?.top_files[*i].1.clone()),
                    DiskRow::Location(i) => Some(self.locations[*i].path.clone()),
                }
            }
        }
    }

    fn ask(&mut self, action: Action) {
        let screen = self.screen;
        let picked = self.checked_items(screen);
        let (title, message, ok) = match (screen, action) {
            (Screen::Clean, Action::Clean) => {
                let bytes: u64 = picked.iter().map(|&i| self.junk[i].bytes).sum();
                let trash = picked.iter().any(|&i| self.junk[i].kind == junk::Kind::Trash);
                let mut message = tr!(
                    "Caches are rebuilt by apps when needed. Files in use are skipped.",
                    "Ứng dụng sẽ tự tạo lại bộ nhớ đệm khi cần. Tệp đang dùng sẽ được bỏ qua."
                )
                .to_string();
                if trash {
                    message.push_str(tr!(
                        "\n\nThe Recycle Bin will be emptied permanently.",
                        "\n\nThùng rác sẽ bị xóa vĩnh viễn."
                    ));
                }
                (format!("{} {}?", tr!("Clean", "Dọn"), util::bytes(bytes)), message, tr!("Clean", "Dọn"))
            }
            (Screen::Projects, Action::Clean) => {
                let bytes: u64 = picked.iter().map(|&i| self.artifacts[i].bytes).sum();
                (
                    format!("{} {} {} ({})?", tr!("Delete", "Xóa"), picked.len(), tr!("build folders", "thư mục build"), util::bytes(bytes)),
                    tr!(
                        "They are deleted permanently. Rebuild them with your project's tools, for example npm install or cargo build.",
                        "Các thư mục sẽ bị xóa vĩnh viễn. Tạo lại bằng công cụ của dự án, ví dụ npm install hoặc cargo build."
                    )
                    .into(),
                    tr!("Delete", "Xóa"),
                )
            }
            (Screen::Apps, Action::Uninstall) => {
                let Some(app) = self.selected_item().and_then(|i| self.apps.as_ref()?.get(i).cloned()) else { return };
                let message = if cfg!(target_os = "macos") {
                    tr!("The app will be moved to the Trash. Check Leftovers afterwards for files it left behind.", "Ứng dụng sẽ được chuyển vào Thùng rác. Sau đó hãy xem mục File thừa.")
                } else {
                    tr!("The app's own uninstaller will open. Check Leftovers afterwards for files it left behind.", "Trình gỡ cài đặt của ứng dụng sẽ mở ra. Sau đó hãy xem mục File thừa.")
                };
                (format!("{} {}?", tr!("Uninstall", "Gỡ"), app.name), message.into(), tr!("Uninstall", "Gỡ cài đặt"))
            }
            (_, Action::MoveToBin) => {
                let (count, bytes) = self.bin_candidates().iter().fold((0, 0), |(c, b), (_, size, _)| (c + 1, b + size));
                if count == 0 {
                    return;
                }
                (
                    format!("{} {count} {} ({})?", tr!("Move", "Chuyển"), tr!("items to the restore bin", "mục vào thùng khôi phục"), util::bytes(bytes)),
                    format!(
                        "{} {} {}",
                        tr!("You can restore them for", "Bạn có thể khôi phục trong"),
                        quarantine::RETENTION_DAYS,
                        tr!("days. After that RustSweep deletes them.", "ngày. Sau đó RustSweep sẽ xóa hẳn.")
                    ),
                    tr!("Move", "Chuyển"),
                )
            }
            (Screen::Restore, Action::Restore) => {
                if picked.is_empty() {
                    return;
                }
                self.confirmed(Action::Restore);
                return;
            }
            (Screen::Restore, Action::DeleteNow) | (Screen::Restore, Action::EmptyBin) => {
                let ids: Vec<usize> = if action == Action::EmptyBin { (0..self.bin.entries.len()).collect() } else { picked };
                let bytes: u64 = ids.iter().map(|&i| self.bin.entries[i].bytes).sum();
                (
                    format!("{} {}?", tr!("Permanently delete", "Xóa vĩnh viễn"), util::bytes(bytes)),
                    tr!("This cannot be undone.", "Không thể hoàn tác.").into(),
                    tr!("Delete", "Xóa"),
                )
            }
            _ => return,
        };
        self.effect = Some(Effect::Confirm {
            title,
            message,
            ok: ok.into(),
            action,
        });
    }

    fn clean_junk(&mut self) {
        let mut items = Vec::new();
        let mut trash = false;
        for i in self.checked_items(Screen::Clean) {
            if self.junk[i].kind == junk::Kind::Trash {
                trash = true;
            } else {
                items.extend(self.junk[i].items.iter().cloned());
            }
        }
        let trash_bytes = if trash { crate::sys::trash_size().map(|t| t.0).unwrap_or(0) } else { 0 };
        self.status[Screen::Clean.index()].clear();
        self.spawn(Job::Clean, move |_, _| {
            let mut removed = purge(&items);
            if trash {
                if crate::sys::empty_trash().is_ok() {
                    removed.bytes += trash_bytes;
                } else {
                    removed.failed += 1;
                }
            }
            Done::Cleaned(removed, Job::Clean)
        });
    }

    fn clean_projects(&mut self) {
        let picked = self.checked_items(Screen::Projects);
        let paths: Vec<PathBuf> = picked.iter().map(|&i| self.artifacts[i].path.clone()).collect();
        // Drop them from the list now; the disk work continues in the background.
        let mut keep = Vec::new();
        let mut checked = Vec::new();
        for (i, artifact) in std::mem::take(&mut self.artifacts).into_iter().enumerate() {
            if !picked.contains(&i) {
                keep.push(artifact);
                checked.push(false);
            }
        }
        self.artifacts = keep;
        let sort = self.lists[Screen::Projects.index()].sort;
        self.lists[Screen::Projects.index()].reset(checked, sort.0);
        self.lists[Screen::Projects.index()].sort = sort;
        self.sort_screen(Screen::Projects);
        self.spawn(Job::ProjectsClean, move |_, _| Done::Cleaned(purge(&paths), Job::ProjectsClean));
    }

    fn uninstall(&mut self) {
        let Some(app) = self.selected_item().and_then(|i| self.apps.as_ref()?.get(i).cloned()) else { return };
        if matches!(app.uninstall, Uninstall::None) {
            self.status[Screen::Apps.index()] = tr!("This app has no uninstaller.", "Ứng dụng này không có trình gỡ cài đặt.").into();
            return;
        }
        self.status[Screen::Apps.index()] = format!("{} {}…", tr!("Uninstalling", "Đang gỡ"), app.name);
        self.spawn(Job::Uninstall, move |_, _| Done::Uninstalled(crate::sys::uninstall(&app)));
    }

    /// (item index, bytes, path) for the current screen's checked items.
    fn bin_candidates(&self) -> Vec<(usize, u64, PathBuf)> {
        match self.screen {
            Screen::Leftovers => {
                let Some(found) = &self.leftovers else { return Vec::new() };
                self.checked_items(Screen::Leftovers)
                    .into_iter()
                    .map(|i| (i, found[i].bytes, found[i].path.clone()))
                    .collect()
            }
            Screen::Disk => {
                let Some(tree) = &self.tree else { return Vec::new() };
                let list = &self.lists[Screen::Disk.index()];
                let base = tree.path(self.disk_at);
                (0..self.disk_rows.len())
                    .filter(|&row| list.checked.get(row).copied().unwrap_or(false))
                    .filter_map(|row| match &self.disk_rows[row] {
                        DiskRow::Dir(id) => Some((row, tree.nodes[*id as usize].bytes, tree.path(*id))),
                        DiskRow::File(name, size) => Some((row, *size, base.join(name))),
                        DiskRow::Top(i) => Some((row, tree.top_files[*i].0, tree.top_files[*i].1.clone())),
                        DiskRow::Location(_) => None,
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn move_to_bin(&mut self) {
        let candidates = self.bin_candidates();
        let reason = self.screen.title();
        let (mut moved, mut bytes, mut errors) = (Vec::new(), 0u64, Vec::new());
        for (index, size, path) in candidates {
            match self.bin.put(&path, size, reason) {
                Ok(()) => {
                    moved.push(index);
                    bytes += size;
                }
                Err(error) => errors.push(format!("{}: {error}", path.display())),
            }
        }
        let mut message = format!(
            "{} {} ({}) {}",
            tr!("Moved", "Đã chuyển"),
            moved.len(),
            util::bytes(bytes),
            tr!("to the restore bin.", "vào thùng khôi phục.")
        );
        if let Some(first) = errors.first() {
            message.push_str(&format!(" {} {} — {first}", errors.len(), tr!("failed", "lỗi")));
        }
        self.status[self.screen.index()] = message;
        match self.screen {
            Screen::Leftovers => {
                if let Some(found) = &mut self.leftovers {
                    let mut i = 0;
                    found.retain(|_| {
                        let keep = !moved.contains(&i);
                        i += 1;
                        keep
                    });
                    let count = found.len();
                    self.lists[Screen::Leftovers.index()].reset(vec![false; count], 4);
                    self.sort_screen(Screen::Leftovers);
                }
            }
            Screen::Disk => {
                if let Some(tree) = &mut self.tree {
                    for &row in &moved {
                        match &self.disk_rows[row] {
                            DiskRow::Dir(id) => tree.forget(*id),
                            DiskRow::File(_, size) => tree.forget_file(self.disk_at, *size),
                            DiskRow::Top(i) => tree.top_files[*i].0 = 0,
                            DiskRow::Location(_) => {}
                        }
                    }
                    tree.top_files.retain(|f| f.0 > 0);
                }
                self.load_disk_rows();
            }
            _ => {}
        }
    }

    fn restore(&mut self) {
        let ids: Vec<u64> = self.checked_items(Screen::Restore).iter().map(|&i| self.bin.entries[i].id).collect();
        let (mut ok, mut errors) = (0, Vec::new());
        for id in ids {
            match self.bin.restore(id) {
                Ok(()) => ok += 1,
                Err(error) => errors.push(error),
            }
        }
        let mut message = format!("{} {ok} {}", tr!("Restored", "Đã khôi phục"), tr!("items.", "mục."));
        if let Some(first) = errors.first() {
            message.push_str(&format!(" {first}"));
        }
        self.status[Screen::Restore.index()] = message;
        // Cached results may now be stale.
        self.leftovers = None;
        self.reset_bin_list();
    }

    fn delete_from_bin(&mut self, all: bool) {
        let ids: Vec<u64> = if all {
            self.bin.entries.iter().map(|e| e.id).collect()
        } else {
            self.checked_items(Screen::Restore).iter().map(|&i| self.bin.entries[i].id).collect()
        };
        let holders = self.bin.take(&ids);
        self.reset_bin_list();
        self.status[Screen::Restore.index()] = tr!("Deleting…", "Đang xóa…").into();
        self.spawn(Job::Purge, move |_, _| Done::Purged(quarantine::delete_all(&holders)));
    }

    fn reset_bin_list(&mut self) {
        let count = self.bin.entries.len();
        self.lists[Screen::Restore.index()].reset(vec![false; count], 2);
        self.sort_screen(Screen::Restore);
    }

    fn ask_update(&mut self) {
        let Some(update) = &self.update else { return };
        let automatic = cfg!(windows) && update.download.is_some() && update.sha256.is_some();
        if !automatic {
            self.effect = Some(Effect::OpenUrl(update.download.clone().unwrap_or_else(|| update.page.clone())));
            return;
        }
        self.effect = Some(Effect::Confirm {
            title: format!("{} RustSweep {}?", tr!("Install", "Cài đặt"), update.version),
            message: format!(
                "{} {}. {}",
                tr!("RustSweep downloads", "RustSweep sẽ tải"),
                util::bytes(update.size),
                tr!(
                    "verifies it against the checksum GitHub publishes, then restarts.",
                    "kiểm tra mã băm do GitHub công bố, rồi khởi động lại."
                )
            ),
            ok: tr!("Install and restart", "Cài và khởi động lại").into(),
            action: Action::Update,
        });
    }

    fn install_update(&mut self) {
        let Some(update) = self.update.clone() else { return };
        if self.is_running(Job::Install) {
            return;
        }
        self.spawn(Job::Install, move |_, _| Done::Installed(crate::sys::install_update(&update)));
    }

    // ----- view building ----------------------------------------------------

    fn sort_screen(&mut self, screen: Screen) {
        let saved = self.screen;
        self.screen = screen;
        self.apply_sort();
        self.screen = saved;
    }

    fn apply_sort(&mut self) {
        let index = self.screen.index();
        let (column, desc) = self.lists[index].sort;
        let mut order = std::mem::take(&mut self.lists[index].order);
        let text = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase());
        match self.screen {
            Screen::Clean => order.sort_by(|&a, &b| {
                let (x, y) = (&self.junk[a], &self.junk[b]);
                match column {
                    0 => text(x.name, y.name),
                    1 => text(x.detail, y.detail),
                    2 => x.files.cmp(&y.files),
                    _ => x.bytes.cmp(&y.bytes),
                }
            }),
            Screen::Projects => order.sort_by(|&a, &b| {
                let (x, y) = (&self.artifacts[a], &self.artifacts[b]);
                match column {
                    0 => text(&project_name(x), &project_name(y)),
                    1 => text(x.kind, y.kind),
                    2 => x.path.cmp(&y.path),
                    3 => x.newest.cmp(&y.newest),
                    _ => x.bytes.cmp(&y.bytes),
                }
            }),
            Screen::Apps => {
                if let Some(apps) = &self.apps {
                    order.sort_by(|&a, &b| {
                        let (x, y) = (&apps[a], &apps[b]);
                        match column {
                            0 => text(&x.name, &y.name),
                            1 => text(&x.publisher, &y.publisher),
                            2 => x.last_used.cmp(&y.last_used),
                            3 => x.installed.cmp(&y.installed),
                            _ => x.bytes.cmp(&y.bytes),
                        }
                    })
                }
            }
            Screen::Leftovers => {
                if let Some(found) = &self.leftovers {
                    order.sort_by(|&a, &b| {
                        let (x, y) = (&found[a], &found[b]);
                        match column {
                            0 => text(&file_name(&x.path), &file_name(&y.path)),
                            1 => x.path.cmp(&y.path),
                            2 => x.newest.cmp(&y.newest),
                            3 => x.confidence.cmp(&y.confidence),
                            _ => x.bytes.cmp(&y.bytes),
                        }
                    })
                }
            }
            Screen::Restore => order.sort_by(|&a, &b| {
                let (x, y) = (&self.bin.entries[a], &self.bin.entries[b]);
                match column {
                    0 => text(&x.name, &y.name),
                    1 => x.original.cmp(&y.original),
                    2 => x.removed_at.cmp(&y.removed_at),
                    3 => x.expires_in().cmp(&y.expires_in()),
                    _ => x.bytes.cmp(&y.bytes),
                }
            }),
            Screen::Disk => {}
        }
        if desc && self.screen != Screen::Disk {
            order.reverse();
        }
        self.lists[index].order = order;
    }

    fn load_disk_rows(&mut self) {
        let mut rows = Vec::new();
        match &self.tree {
            None => rows.extend((0..self.locations.len()).map(DiskRow::Location)),
            Some(tree) if self.disk_top => rows.extend((0..tree.top_files.len()).map(DiskRow::Top)),
            Some(tree) => {
                let node = &tree.nodes[self.disk_at as usize];
                rows.extend(node.children.iter().map(|&c| DiskRow::Dir(c)));
                let mut files = disk::files_in(&tree.path(self.disk_at));
                files.truncate(500);
                let mut merged: Vec<DiskRow> = Vec::with_capacity(rows.len() + files.len());
                let mut dirs = rows.into_iter().peekable();
                let mut files = files.into_iter().peekable();
                // Interleave folders and files by size, largest first.
                loop {
                    let dir_size = dirs.peek().map(|r| match r {
                        DiskRow::Dir(id) => tree.nodes[*id as usize].bytes,
                        _ => 0,
                    });
                    let file_size = files.peek().map(|f| f.1);
                    match (dir_size, file_size) {
                        (Some(d), Some(f)) if f > d => {
                            let (name, size, _) = files.next().unwrap();
                            merged.push(DiskRow::File(name, size));
                        }
                        (Some(_), _) => merged.push(dirs.next().unwrap()),
                        (None, Some(_)) => {
                            let (name, size, _) = files.next().unwrap();
                            merged.push(DiskRow::File(name, size));
                        }
                        (None, None) => break,
                    }
                }
                rows = merged;
            }
        }
        let list = &mut self.lists[Screen::Disk.index()];
        list.order = (0..rows.len()).collect();
        list.checked = vec![false; rows.len()];
        self.disk_rows = rows;
    }

    fn busy_text(&self, screen: Screen) -> Option<String> {
        let jobs: &[Job] = match screen {
            Screen::Clean => &[Job::Junk, Job::Clean],
            Screen::Projects => &[Job::Projects, Job::ProjectsClean],
            Screen::Apps => &[Job::Apps, Job::Uninstall],
            Screen::Leftovers => &[Job::Leftovers],
            Screen::Disk => &[Job::Disk],
            Screen::Restore => &[Job::Purge],
        };
        let run = self.running.iter().find(|r| jobs.contains(&r.job))?;
        let folders = run.progress.load(Ordering::Relaxed);
        let elapsed = util::seconds(run.started.elapsed());
        Some(match run.job {
            Job::Junk => tr!("Looking for junk…", "Đang tìm rác…").to_string(),
            Job::Clean => tr!("Cleaning…", "Đang dọn…").to_string(),
            Job::ProjectsClean => tr!("Deleting build folders…", "Đang xóa thư mục build…").to_string(),
            Job::Projects | Job::Disk if folders > 0 => format!(
                "{} {} {} · {elapsed}",
                tr!("Scanning", "Đang quét"),
                util::count(folders),
                tr!("folders", "thư mục")
            ),
            Job::Projects | Job::Disk => tr!("Scanning…", "Đang quét…").to_string(),
            Job::Apps => tr!("Reading installed apps…", "Đang đọc danh sách ứng dụng…").to_string(),
            Job::Uninstall => tr!("Waiting for the uninstaller…", "Đang chờ trình gỡ cài đặt…").to_string(),
            Job::Leftovers => tr!("Comparing folders with installed apps…", "Đang so sánh thư mục với ứng dụng đã cài…").to_string(),
            Job::Purge => tr!("Deleting…", "Đang xóa…").to_string(),
            Job::Update | Job::Install => tr!("Updating…", "Đang cập nhật…").to_string(),
        })
    }

    fn rebuild_buttons(&mut self) {
        self.view.buttons = self.buttons();
    }

    fn buttons(&self) -> Vec<Button> {
        let busy = self.busy_text(self.screen).is_some();
        let any_checked = self.lists[self.screen.index()].checked.iter().any(|&c| c);
        let selected = self.selected.is_some();
        let b = |action, label: &str, primary, enabled| Button {
            action,
            label: label.to_string(),
            primary,
            enabled,
        };
        let scan = b(Action::Scan, tr!("Rescan", "Quét lại"), false, !busy);
        let cancel = b(Action::Cancel, tr!("Stop", "Dừng"), false, true);
        let mut list = match self.screen {
            Screen::Clean => vec![b(Action::Clean, tr!("Clean", "Dọn ngay"), true, any_checked && !busy), scan],
            Screen::Projects => vec![
                b(Action::Clean, tr!("Delete selected", "Xóa mục đã chọn"), true, any_checked && !busy),
                b(Action::ChooseFolder, tr!("Choose folder…", "Chọn thư mục…"), false, !busy),
                b(Action::Reveal, tr!("Show in folder", "Mở thư mục"), false, selected),
                if busy { cancel } else { scan },
            ],
            Screen::Apps => {
                let can_uninstall = self
                    .selected_item()
                    .and_then(|i| self.apps.as_ref()?.get(i))
                    .is_some_and(|a| !matches!(a.uninstall, Uninstall::None));
                vec![
                    b(Action::Uninstall, tr!("Uninstall", "Gỡ cài đặt"), true, can_uninstall && !busy),
                    b(Action::Reveal, tr!("Show in folder", "Mở thư mục"), false, self.selected_path().is_some()),
                    scan,
                ]
            }
            Screen::Leftovers => vec![
                b(Action::MoveToBin, tr!("Move to restore bin", "Chuyển vào thùng khôi phục"), true, any_checked && !busy),
                b(Action::Reveal, tr!("Show in folder", "Mở thư mục"), false, selected),
                scan,
            ],
            Screen::Disk => {
                if self.tree.is_none() {
                    vec![
                        b(Action::ChooseFolder, tr!("Choose folder…", "Chọn thư mục…"), true, true),
                        if busy { cancel } else { b(Action::Scan, tr!("Refresh", "Làm mới"), false, true) },
                    ]
                } else {
                    vec![
                        b(Action::Up, tr!("Up", "Lên"), false, !busy),
                        b(
                            Action::LargestFiles,
                            if self.disk_top { tr!("Folders", "Thư mục") } else { tr!("Largest files", "Tệp lớn nhất") },
                            false,
                            !busy,
                        ),
                        b(Action::MoveToBin, tr!("Move to restore bin", "Chuyển vào thùng khôi phục"), true, any_checked && !busy),
                        b(Action::Reveal, tr!("Show in folder", "Mở thư mục"), false, selected),
                        if busy { cancel } else { scan },
                    ]
                }
            }
            Screen::Restore => vec![
                b(Action::Restore, tr!("Restore", "Khôi phục"), true, any_checked),
                b(Action::DeleteNow, tr!("Delete now", "Xóa ngay"), false, any_checked && !busy),
                b(Action::EmptyBin, tr!("Empty bin", "Dọn sạch thùng"), false, !self.bin.entries.is_empty() && !busy),
            ],
        };
        if matches!(self.screen, Screen::Projects | Screen::Leftovers | Screen::Restore | Screen::Clean) {
            let has_rows = !self.lists[self.screen.index()].checked.is_empty();
            list.push(if any_checked {
                b(Action::SelectNone, tr!("Select none", "Bỏ chọn"), false, has_rows)
            } else {
                b(Action::SelectAll, tr!("Select all", "Chọn tất cả"), false, has_rows)
            });
        }
        list
    }

    fn rebuild(&mut self) {
        let screen = self.screen;
        let index = screen.index();
        let col = |title: &str, width: u16, align: Align| Column {
            title: title.to_string(),
            width,
            align,
            bar: false,
        };
        let size_col = || col(tr!("Size", "Dung lượng"), 96, Align::Right);
        let list = &self.lists[index];
        let check = |item: usize| Some(list.checked.get(item).copied().unwrap_or(false));
        let mut view = View {
            title: screen.title().to_string(),
            status: self.status[index].clone(),
            busy: self.busy_text(screen),
            ..View::default()
        };

        match screen {
            Screen::Clean => {
                view.columns = vec![
                    col(tr!("Category", "Danh mục"), 230, Align::Left),
                    col(tr!("What is removed", "Nội dung bị xóa"), 400, Align::Left),
                    col(tr!("Files", "Số tệp"), 80, Align::Right),
                    size_col(),
                ];
                for &i in &list.order {
                    let c = &self.junk[i];
                    view.rows.push(Row {
                        cells: vec![c.name.into(), c.detail.into(), util::count(c.files), util::bytes(c.bytes)],
                        checked: check(i),
                        bar: 0.0,
                    });
                }
                let total: u64 = self.junk.iter().map(|c| c.bytes).sum();
                let picked: u64 = self.checked_items(Screen::Clean).iter().map(|&i| self.junk[i].bytes).sum();
                view.summary = match self.junk_time {
                    Some(time) => format!(
                        "{} {} · {} {} · {} {}",
                        util::bytes(picked),
                        tr!("selected", "đã chọn"),
                        util::bytes(total),
                        tr!("found", "tìm thấy"),
                        tr!("scanned in", "quét trong"),
                        util::seconds(time)
                    ),
                    None => String::new(),
                };
                view.empty = tr!("Nothing to clean. Your caches are already empty.", "Không có gì để dọn.").into();
            }
            Screen::Projects => {
                view.columns = vec![
                    col(tr!("Project", "Dự án"), 190, Align::Left),
                    col(tr!("Type", "Loại"), 110, Align::Left),
                    col(tr!("Folder", "Thư mục"), 380, Align::Left),
                    col(tr!("Last built", "Build lần cuối"), 120, Align::Left),
                    size_col(),
                ];
                for &i in &list.order {
                    let a = &self.artifacts[i];
                    view.rows.push(Row {
                        cells: vec![
                            project_name(a),
                            a.kind.into(),
                            a.path.display().to_string(),
                            util::age(a.newest),
                            util::bytes(a.bytes),
                        ],
                        checked: check(i),
                        bar: 0.0,
                    });
                }
                let total: u64 = self.artifacts.iter().map(|a| a.bytes).sum();
                let roots: Vec<String> = self.project_roots.iter().map(|r| r.display().to_string()).collect();
                if let Some(time) = self.project_time {
                    view.summary = format!(
                        "{} {} · {} · {} {} · {}",
                        self.artifacts.len(),
                        tr!("build folders", "thư mục build"),
                        util::bytes(total),
                        tr!("in", "trong"),
                        roots.join(", "),
                        util::seconds(time)
                    );
                }
                view.empty = tr!(
                    "No build folders found. Choose another folder to scan.",
                    "Không tìm thấy thư mục build. Hãy chọn thư mục khác để quét."
                )
                .into();
                if view.status.is_empty() {
                    view.status = tr!(
                        "Folders not built in 30 days are selected. node_modules, target, .venv, build and others are recreated by your tools.",
                        "Đã chọn sẵn thư mục không build trong 30 ngày. node_modules, target, .venv, build… sẽ được công cụ tạo lại."
                    )
                    .into();
                }
            }
            Screen::Apps => {
                view.columns = vec![
                    col(tr!("Name", "Tên"), 260, Align::Left),
                    col(if cfg!(target_os = "macos") { tr!("Identifier", "Mã định danh") } else { tr!("Publisher", "Nhà phát hành") }, 190, Align::Left),
                    col(tr!("Last used", "Dùng lần cuối"), 120, Align::Left),
                    col(tr!("Installed", "Cài đặt"), 120, Align::Left),
                    size_col(),
                ];
                if let Some(apps) = &self.apps {
                    for &i in &list.order {
                        let a = &apps[i];
                        view.rows.push(Row {
                            cells: vec![
                                a.name.clone(),
                                a.publisher.clone(),
                                util::age(a.last_used),
                                util::age(a.installed),
                                if a.bytes > 0 { util::bytes(a.bytes) } else { "—".into() },
                            ],
                            checked: None,
                            bar: 0.0,
                        });
                    }
                    let total: u64 = apps.iter().map(|a| a.bytes).sum();
                    let unused = apps
                        .iter()
                        .filter(|a| a.last_used > 0 && util::now().saturating_sub(a.last_used) > 90 * util::DAY)
                        .count();
                    view.summary = format!(
                        "{} {} · {} · {} {}",
                        apps.len(),
                        tr!("apps", "ứng dụng"),
                        util::bytes(total),
                        unused,
                        tr!("not opened in 90 days", "không mở trong 90 ngày")
                    );
                }
                if view.status.is_empty() {
                    view.status = if cfg!(windows) {
                        tr!(
                            "Last used comes from Windows' Start menu launch history. — means Windows has no record.",
                            "Thời điểm dùng lần cuối lấy từ lịch sử mở ứng dụng của Windows. — nghĩa là Windows không có dữ liệu."
                        )
                    } else {
                        tr!("Last used comes from Spotlight.", "Thời điểm dùng lần cuối lấy từ Spotlight.")
                    }
                    .into();
                }
                view.empty = String::new();
            }
            Screen::Leftovers => {
                view.columns = vec![
                    col(tr!("Folder", "Thư mục"), 220, Align::Left),
                    col(tr!("Location", "Vị trí"), 400, Align::Left),
                    col(tr!("Last changed", "Thay đổi lần cuối"), 130, Align::Left),
                    col(tr!("Confidence", "Độ tin cậy"), 90, Align::Left),
                    size_col(),
                ];
                if let Some(found) = &self.leftovers {
                    for &i in &list.order {
                        let l = &found[i];
                        view.rows.push(Row {
                            cells: vec![
                                file_name(&l.path),
                                l.path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
                                util::age(l.newest),
                                match l.confidence {
                                    leftovers::Confidence::High => tr!("High", "Cao").into(),
                                    leftovers::Confidence::Medium => tr!("Medium", "Trung bình").into(),
                                },
                                util::bytes(l.bytes),
                            ],
                            checked: check(i),
                            bar: 0.0,
                        });
                    }
                    let total: u64 = found.iter().map(|l| l.bytes).sum();
                    view.summary = format!("{} {} · {}", found.len(), tr!("folders", "thư mục"), util::bytes(total));
                }
                if view.status.is_empty() {
                    view.status = format!(
                        "{} {} {}",
                        tr!(
                            "Folders that match no installed app and were not changed for",
                            "Thư mục không khớp ứng dụng nào đang cài và không thay đổi trong"
                        ),
                        leftovers::MIN_IDLE_DAYS,
                        tr!(
                            "days. Nothing is selected for you: review each one. Removal can be undone.",
                            "ngày. Không có mục nào được chọn sẵn: hãy xem từng mục. Có thể hoàn tác."
                        )
                    );
                }
                view.empty = tr!("No leftovers found.", "Không tìm thấy file thừa.").into();
            }
            Screen::Disk => self.disk_view(&mut view),
            Screen::Restore => {
                view.columns = vec![
                    col(tr!("Name", "Tên"), 220, Align::Left),
                    col(tr!("Original location", "Vị trí ban đầu"), 380, Align::Left),
                    col(tr!("Removed", "Đã xóa"), 120, Align::Left),
                    col(tr!("Deleted for good", "Xóa hẳn"), 120, Align::Left),
                    size_col(),
                ];
                for &i in &list.order {
                    let e = &self.bin.entries[i];
                    view.rows.push(Row {
                        cells: vec![
                            e.name.clone(),
                            e.original.parent().map(|p| p.display().to_string()).unwrap_or_default(),
                            util::age(e.removed_at),
                            util::remaining(e.expires_in()),
                            util::bytes(e.bytes),
                        ],
                        checked: check(i),
                        bar: 0.0,
                    });
                }
                view.summary = format!(
                    "{} {} · {}",
                    self.bin.entries.len(),
                    tr!("items", "mục"),
                    util::bytes(self.bin.bytes())
                );
                if view.status.is_empty() {
                    view.status = format!(
                        "{} {} {}",
                        tr!("Items you remove stay here for", "Mục bạn xóa được giữ ở đây"),
                        quarantine::RETENTION_DAYS,
                        tr!("days, then RustSweep deletes them.", "ngày, sau đó RustSweep xóa hẳn.")
                    );
                }
                view.empty = tr!("The restore bin is empty.", "Thùng khôi phục đang trống.").into();
            }
        }

        view.buttons = self.buttons();
        if screen != Screen::Disk {
            view.sort = Some(self.lists[index].sort);
        }
        view.nav = Screen::ALL
            .iter()
            .map(|&s| NavItem {
                screen: s,
                title: s.title().into(),
                badge: self.badge(s),
            })
            .collect();
        view.update = self.update.as_ref().map(|u| {
            format!("{} {} {}", tr!("RustSweep", "Đã có RustSweep"), u.version, tr!("is available", "mới"))
        });
        view.footer = crate::sys::space(&crate::sys::home())
            .map(|(total, free)| format!("{} {} {}", util::bytes(free), tr!("free of", "trống /"), util::bytes(total)))
            .unwrap_or_default();
        if view.columns != self.layout_key {
            self.layout_key = view.columns.clone();
            view.layout = self.view.layout + 1;
        } else {
            view.layout = self.view.layout;
        }
        self.view = view;
    }

    fn badge(&self, screen: Screen) -> String {
        match screen {
            Screen::Clean => {
                let total: u64 = self.junk.iter().map(|c| c.bytes).sum();
                if total > 0 { util::bytes(total) } else { String::new() }
            }
            Screen::Projects => {
                let total: u64 = self.artifacts.iter().map(|a| a.bytes).sum();
                if total > 0 { util::bytes(total) } else { String::new() }
            }
            Screen::Leftovers => self
                .leftovers
                .as_ref()
                .filter(|l| !l.is_empty())
                .map(|l| l.len().to_string())
                .unwrap_or_default(),
            Screen::Restore if !self.bin.entries.is_empty() => util::bytes(self.bin.bytes()),
            _ => String::new(),
        }
    }

    fn disk_view(&self, view: &mut View) {
        let list = &self.lists[Screen::Disk.index()];
        let checked = |row: usize| Some(list.checked.get(row).copied().unwrap_or(false));
        match &self.tree {
            None => {
                view.columns = vec![
                    Column { title: tr!("Location", "Vị trí").into(), width: 260, align: Align::Left, bar: false },
                    Column { title: tr!("Used", "Đã dùng").into(), width: 240, align: Align::Left, bar: true },
                    Column { title: tr!("Free", "Còn trống").into(), width: 110, align: Align::Right, bar: false },
                    Column { title: tr!("Total", "Tổng").into(), width: 110, align: Align::Right, bar: false },
                ];
                for location in &self.locations {
                    let used = location.total.saturating_sub(location.free);
                    view.rows.push(Row {
                        cells: vec![
                            location.label.clone(),
                            util::bytes(used),
                            util::bytes(location.free),
                            util::bytes(location.total),
                        ],
                        checked: None,
                        bar: if location.total > 0 { used as f32 / location.total as f32 } else { 0.0 },
                    });
                }
                view.summary = tr!(
                    "Double-click a drive or folder to see what takes up space.",
                    "Nhấp đúp vào ổ đĩa hoặc thư mục để xem cái gì chiếm dung lượng."
                )
                .into();
            }
            Some(tree) if self.disk_top => {
                view.columns = vec![
                    Column { title: tr!("File", "Tệp").into(), width: 260, align: Align::Left, bar: false },
                    Column { title: tr!("Folder", "Thư mục").into(), width: 420, align: Align::Left, bar: false },
                    Column { title: tr!("Size", "Dung lượng").into(), width: 96, align: Align::Right, bar: false },
                ];
                for (row, (size, path)) in tree.top_files.iter().enumerate() {
                    view.rows.push(Row {
                        cells: vec![
                            file_name(path),
                            path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
                            util::bytes(*size),
                        ],
                        checked: checked(row),
                        bar: 0.0,
                    });
                }
                view.summary = format!(
                    "{} {} · {}",
                    tree.top_files.len(),
                    tr!("largest files in", "tệp lớn nhất trong"),
                    tree.root.display()
                );
            }
            Some(tree) => {
                let here = &tree.nodes[self.disk_at as usize];
                let scale = here.bytes.max(1) as f32;
                view.columns = vec![
                    Column { title: tr!("Name", "Tên").into(), width: 300, align: Align::Left, bar: false },
                    Column { title: String::new(), width: 140, align: Align::Left, bar: true },
                    Column { title: tr!("Size", "Dung lượng").into(), width: 96, align: Align::Right, bar: false },
                    Column { title: tr!("Files", "Số tệp").into(), width: 96, align: Align::Right, bar: false },
                ];
                for (row, item) in self.disk_rows.iter().enumerate() {
                    let (name, bytes, files) = match item {
                        DiskRow::Dir(id) => {
                            let node = &tree.nodes[*id as usize];
                            (format!("{}{}", node.name, std::path::MAIN_SEPARATOR), node.bytes, util::count(node.files))
                        }
                        DiskRow::File(name, size) => (name.clone(), *size, String::new()),
                        _ => continue,
                    };
                    view.rows.push(Row {
                        cells: vec![name, String::new(), util::bytes(bytes), files],
                        checked: checked(row),
                        bar: bytes as f32 / scale,
                    });
                }
                view.summary = format!(
                    "{} · {} {} {} · {} {}",
                    tree.path(self.disk_at).display(),
                    util::bytes(here.bytes),
                    tr!("in", "trong"),
                    format_args!("{} {}", util::count(here.files), tr!("files", "tệp")),
                    tr!("scanned in", "quét trong"),
                    util::seconds(tree.elapsed)
                );
            }
        }
        view.empty = String::new();
    }
}

impl Default for App {
    fn default() -> Self {
        App::new()
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn project_name(artifact: &projects::Artifact) -> String {
    file_name(artifact.project())
}

/// Remove regenerable items: rename each folder aside, then delete everything.
fn purge(items: &[PathBuf]) -> walk::Removed {
    let mut staged = Vec::with_capacity(items.len());
    let mut removed = walk::Removed::default();
    for item in items {
        match quarantine::stage(item) {
            Ok(Some(path)) => staged.push(path),
            Ok(None) => {}
            Err(_) => removed.failed += 1,
        }
    }
    removed.add(quarantine::delete_all(&staged));
    removed
}
