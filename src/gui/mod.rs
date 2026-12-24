mod drives;
mod state;
pub mod theme;
mod treemap;
pub mod vibrancy;

use dasypus::ai_leftovers::{QuitSignal, QUIT_WAIT};
use dasypus::drives::mounted_drives;
use dasypus::homebrew::{BrewRunner, Group};
use dasypus::model::{format_bytes, CleanCategory, CleanItem, DiskNested};
use dasypus::system::StoragePart;
use dasypus::terminal_chats::{ChatState, ChatTool, DATABASE_REASON};
use dasypus::trash::related_app_data;
use drives::{drive_facts, drive_list, folder_text, has_enclosing_folder, on_place};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Key, Layout, Margin, Modifiers, Pos2, Rect,
    RichText, Role, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2, WidgetInfo,
};
use egui_extras::{Column, TableBuilder};
use state::{age, drive_root, local_date, plural, tilde_path, Section, SortKey, State, Third};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::SystemTime;
use theme::{
    condensed, medium, Surface, BEDROCK, CHALK, DIVIDER, EDGE, FLARE, HEADLAMP, ORE, RIDGE, SEAM,
    SHALE, SILT, STRATA, TITLE_STRIP, WELL, WINDOW_CORNER,
};

const SCANNING: &str = "Scanning…";

fn silt(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

pub struct Dasypus {
    state: State,
    focus_cancel: bool,
    arrow_row: Option<usize>,
    was_typing: bool,
    in_sidebar: bool,
    sidebar_shown: Option<(Section, f32)>,
    initialized: bool,
    order: Vec<usize>,
    storage_focus: Option<Part>,
    surface: Surface,
}

impl Dasypus {
    pub fn new(home: PathBuf, surface: Surface, brew: Option<Arc<dyn BrewRunner>>) -> Self {
        Self {
            state: State::new(home, brew),
            focus_cancel: false,
            arrow_row: None,
            was_typing: false,
            in_sidebar: false,
            sidebar_shown: None,
            initialized: false,
            order: Vec::new(),
            storage_focus: None,
            surface,
        }
    }

    pub fn show_full_disk_banner_if_refused(&mut self) {
        self.state.show_full_disk_banner_if_refused();
    }

    pub fn watch_drives(&mut self) {
        self.state.watch_drives(Arc::new(mounted_drives));
    }

    // ADR-0013: Quitting waits for a running job
    pub fn answer_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) && !self.state.can_quit() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.state.close_after_job();
        }
        self.state.poll_worker();
        if self.state.take_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    // ADR-0013: Quitting waits for a running job
    pub fn quit_check(&self, ctx: &egui::Context) -> impl Fn() -> bool + Send + Sync + 'static {
        let ctx = ctx.clone();
        let mutating = self.state.mutating();
        move || {
            let may_quit = !mutating.load(Ordering::SeqCst);
            if !may_quit {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            }
            may_quit
        }
    }

    /// Draws one frame. Separate from `eframe::App` so tests can drive it.
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if !self.initialized {
            theme::install(&ctx, self.surface);
            let waker = ctx.clone();
            self.state
                .set_waker(Arc::new(move || waker.request_repaint()));
            self.initialized = true;
        }
        if let Some(delay) = self.state.update() {
            ctx.request_repaint_after(delay);
        }
        self.shortcuts(&ctx);

        let fills = self.surface.fills();
        let divider = Stroke::new(1.0, DIVIDER);
        let mut title_strip = ctx.content_rect();
        title_strip.set_height(TITLE_STRIP);
        let strip = ui.interact(
            title_strip,
            Id::unique("title_strip"),
            Sense::CLICK | Sense::DRAG,
        );
        if strip.double_clicked() {
            let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if strip.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let sidebar = egui::Panel::left("navigation")
            .exact_size(214.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(fills.sidebar).inner_margin(Margin {
                left: 14,
                right: 14,
                top: 18 + TITLE_STRIP as i8,
                bottom: 18,
            }))
            .show(ui, |ui| self.navigation(ui))
            .response
            .rect;
        let status = egui::Panel::bottom("status_bar")
            .exact_size(34.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(fills.content)
                    .inner_margin(Margin::symmetric(18, 6)),
            )
            .show(ui, |ui| self.status_bar(ui))
            .response
            .rect;
        self.order = self.visible_order();
        let inspector = self.state.section.spec().inspector.then(|| {
            egui::Panel::right("inspector")
                .exact_size(214.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(fills.sidebar)
                        .inner_margin(Margin::symmetric(18, 22)),
                )
                .show(ui, |ui| self.inspector(ui))
                .response
                .rect
        });
        egui::CentralPanel::no_frame()
            .frame(
                egui::Frame::new()
                    .fill(fills.content)
                    .inner_margin(Margin::symmetric(28, 22)),
            )
            .show(ui, |ui| match self.state.section {
                Section::Overview => {
                    egui::ScrollArea::vertical().show(ui, |ui| self.overview(ui));
                }
                Section::Storage => self.storage_page(ui),
                Section::Disk => self.disk_page(ui),
                Section::Status => {
                    egui::ScrollArea::vertical().show(ui, |ui| self.status_page(ui));
                }
                Section::Activity => self.activity_page(ui),
                Section::Homebrew => self.homebrew_page(ui),
                Section::TerminalChats => self.chats_page(ui),
                Section::Duplicates => self.duplicates_page(ui),
                _ => self.list_page(ui),
            });

        let painter = ui.painter();
        painter.vline(sidebar.right() - 0.5, sidebar.y_range(), divider);
        painter.hline(status.x_range(), status.top() + 0.5, divider);
        if let Some(inspector) = inspector {
            painter.vline(inspector.left() + 0.5, inspector.y_range(), divider);
        }
        painter.rect_stroke(
            ctx.content_rect(),
            CornerRadius::same(WINDOW_CORNER),
            Stroke::new(1.0, EDGE),
            StrokeKind::Inside,
        );

        self.dialogs(&ctx);
        self.was_typing = ctx.text_edit_focused();
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        self.arrow_row = None;
        if self.state.confirmation.is_some() || self.state.notice.is_some() {
            return;
        }
        let typing = ctx.text_edit_focused();
        let popup_open = egui::Popup::is_any_open(ctx);
        ctx.input_mut(|input| {
            for (index, key) in [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
                Key::Num0,
            ]
            .into_iter()
            .enumerate()
            {
                if input.consume_key(Modifiers::COMMAND, key) {
                    self.state.select_section(Section::ALL[index]);
                }
            }
            if input.consume_key(Modifiers::COMMAND, Key::R) {
                self.state.scan(self.state.section);
            }
            let escape_is_free = !popup_open && !self.was_typing;
            if escape_is_free && input.consume_key(Modifiers::NONE, Key::Escape) {
                let storage_open = self.storage_focus.is_some()
                    && matches!(self.state.section, Section::Overview | Section::Storage);
                if storage_open {
                    self.storage_focus = None;
                } else {
                    self.state.cancel_scan();
                }
            }
        });
        let order = match self.state.section {
            _ if typing || self.in_sidebar => return,
            Section::Disk => (0..self.state.disk_items.len()).collect(),
            section if section.spec().list => self.visible_order(),
            _ => return,
        };
        if order.is_empty() {
            return;
        }
        let position = self
            .state
            .focus_index()
            .and_then(|focus| order.iter().position(|&index| index == focus));
        let control = ctx.memory(|memory| memory.focused());
        let (down, up, space) = ctx.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                control.is_none() && input.consume_key(Modifiers::NONE, Key::Space),
            )
        });
        if let Some(control) = control.filter(|_| down || up) {
            ctx.memory_mut(|memory| memory.surrender_focus(control));
        }
        if down {
            let next = position.map_or(0, |position| (position + 1).min(order.len() - 1));
            self.state.set_focus(order[next]);
            self.arrow_row = Some(next);
        }
        if up {
            let next = position.map_or(0, |position| position.saturating_sub(1));
            self.state.set_focus(order[next]);
            self.arrow_row = Some(next);
        }
        if space {
            if let Some(focus) = self
                .state
                .focus_index()
                .filter(|index| order.contains(index))
            {
                self.state.toggle(focus);
            }
        }
    }

    fn navigation(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Dasypus").font(condensed(24.0)).color(CHALK));
        ui.label(
            RichText::new(concat!("Version ", env!("CARGO_PKG_VERSION")))
                .small()
                .color(silt(ui)),
        );
        ui.add_space(14.0);
        let height = ui.available_height() - NAVIGATION_FOOTER;
        let shown = Some((self.state.section, height));
        let moved = self.sidebar_shown != shown;
        self.sidebar_shown = shown;
        egui::ScrollArea::vertical()
            .id_salt("navigation_rows")
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                self.in_sidebar = false;
                for section in Section::ALL {
                    if section == Section::Status {
                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(6.0);
                    }
                    let hint = self.nav_hint(section);
                    let active = self.state.section == section;
                    let row = nav_row(ui, section.spec().title, &hint, active);
                    if (active && moved) || row.gained_focus() {
                        row.scroll_to_me(None);
                    }
                    self.in_sidebar |= row.has_focus();
                    if row.clicked() {
                        self.state.select_section(section);
                    }
                }
            });
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.label(
                RichText::new(
                    "Items move to Trash, or Homebrew items uninstall, only after you review them.",
                )
                .small()
                .color(silt(ui)),
            );
        });
    }

    fn nav_hint(&self, section: Section) -> String {
        let state = &self.state;
        if state.is_first_scan(section) {
            return String::new();
        }
        let total = |items: &[CleanItem]| format_bytes(items.iter().map(|item| item.bytes).sum());
        match section {
            Section::Duplicates | Section::VirtualMachines if state.is_loaded(section) => {
                format_bytes(
                    state
                        .items(section)
                        .into_iter()
                        .flatten()
                        .filter(|item| item.category.can_move())
                        .map(|item| item.bytes)
                        .sum(),
                )
            }
            section if section.spec().clean_items && state.is_loaded(section) => state
                .items(section)
                .map(|items| total(items))
                .unwrap_or_default(),
            Section::Applications if state.is_loaded(section) => state.app_items.len().to_string(),
            Section::Homebrew if state.is_loaded(section) => format_bytes(
                state
                    .homebrew
                    .iter()
                    .filter(|item| item.protected.is_none())
                    .map(|item| item.bytes)
                    .sum(),
            ),
            Section::TerminalChats if state.is_loaded(section) => format_bytes(
                state
                    .chats
                    .iter()
                    .filter(|chat| chat.can_move())
                    .map(|chat| chat.bytes)
                    .sum(),
            ),
            Section::Activity if !state.activity.is_empty() => state.activity.len().to_string(),
            _ => String::new(),
        }
    }

    fn full_disk_banner(&mut self, ui: &mut Ui) {
        let mut open = false;
        let mut check = false;
        let mut close = false;
        egui::Frame::new()
            .fill(SEAM)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("Dasypus does not have Full Disk Access.")
                        .font(medium(15.0))
                        .color(ORE),
                );
                ui.label("macOS keeps Mail, Messages, device backups, the Trash and some Library folders from Dasypus, so their sizes are left out. Turn on Dasypus under Full Disk Access in System Settings, Privacy & Security. Only you can turn it on there.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    open = ui.button("Open Full Disk Access settings").clicked();
                    check = ui.button("Check again").clicked();
                    close = ui.button("Not now").clicked();
                });
            });
        ui.add_space(12.0);
        if open {
            if let Err(error) = run_open(
                Path::new(OPEN),
                &[std::ffi::OsStr::new(FULL_DISK_ACCESS_SETTINGS)],
            ) {
                self.state.set_message(
                    state::MessageKind::Error,
                    format!("System Settings did not open: {error}. Open it from the Apple menu."),
                );
            }
        }
        if check {
            self.state.check_full_disk_access();
        }
        if close {
            self.state.full_disk_banner = false;
        }
    }

    fn overview(&mut self, ui: &mut Ui) {
        page_heading(ui, Section::Overview);
        if self.state.full_disk_banner {
            self.full_disk_banner(ui);
        }
        let state = &self.state;
        let clean: u64 = state.clean_items.iter().map(|item| item.bytes).sum();
        let installers: u64 = state.installer_items.iter().map(|item| item.bytes).sum();
        let apps: u64 = state.app_items.iter().map(|item| item.bytes).sum();
        let mut measure = false;
        let mut explore = None;

        if let Some(disk) = state.status.as_ref().and_then(|status| status.disk) {
            let used = disk.used();
            let strata = storage_strata(state, used, disk.available);

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format_bytes(disk.available))
                        .font(condensed(44.0))
                        .color(CHALK),
                );
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new("free on your startup disk").color(silt(ui)));
                    ui.label(
                        RichText::new(format!(
                            "{} used of {}{}",
                            format_bytes(used),
                            format_bytes(disk.total),
                            in_items(disk.items)
                        ))
                        .small()
                        .color(silt(ui)),
                    );
                });
            });
            ui.add_space(10.0);
            explore = self.storage_explorer(ui, &strata, true);
            let state = &self.state;
            if let Some(breakdown) = &state.breakdown {
                let mut unread = Vec::new();
                if breakdown.backups.is_none() {
                    unread.push("iPhone and iPad backups");
                }
                if breakdown.mail.is_none() {
                    unread.push("Mail and Messages");
                }
                if state
                    .extras
                    .as_ref()
                    .is_some_and(|extras| extras.trash.is_none())
                {
                    unread.push("the Trash");
                }
                if !unread.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "macOS did not let Dasypus read {}, or they are not on this Mac. To include them, add Dasypus under Full Disk Access in System Settings, Privacy & Security.",
                            unread.join(", ")
                        ))
                        .small()
                        .color(silt(ui)),
                    );
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if state.breakdown.is_some() {
                    "Measure again"
                } else {
                    "Measure your files and more"
                };
                if ui
                    .add_enabled(state.can_start(), egui::Button::new(label))
                    .on_hover_text("Measures Desktop, Documents, Downloads, Movies, Music, Pictures, developer tools, device backups, Mail and Messages, and the Trash. macOS may ask for access to some folders.")
                    .clicked()
                {
                    measure = true;
                }
                if state.is_scanning(Section::Overview) {
                    scan_bar(ui, state.progress, 320.0);
                }
            });
        }

        let state = &self.state;
        ui.add_space(26.0);
        if !state.drives.is_empty() {
            drive_list(ui, state);
            ui.add_space(26.0);
        }
        ui.label(
            RichText::new("Ready to review")
                .font(condensed(20.0))
                .color(CHALK),
        );
        ui.add_space(4.0);
        let rows = [
            (
                Section::Clean,
                if state.is_first_scan(Section::Clean) {
                    SCANNING.to_string()
                } else if state.is_loaded(Section::Clean) {
                    format!(
                        "{} using {}{}. Clearing some caches can break AI agents.",
                        plural(state.clean_items.len(), "item", "items"),
                        format_bytes(clean),
                        in_items(listed_items(
                            state.clean_items.iter().map(|item| item.items)
                        ))
                    )
                } else {
                    "Check for tools installed in caches before clearing them.".to_string()
                },
                "Review caches",
            ),
            (
                Section::Installers,
                if state.is_first_scan(Section::Installers) {
                    SCANNING.to_string()
                } else if state.is_loaded(Section::Installers) {
                    format!(
                        "{} found{}, {}{}",
                        plural(state.installer_items.len(), "file", "files"),
                        on_place(state, Section::Installers),
                        format_bytes(installers),
                        in_items(listed_items(
                            state.installer_items.iter().map(|item| item.items)
                        ))
                    )
                } else {
                    "Reads Downloads, Desktop, and Documents. macOS may ask for access.".to_string()
                },
                if state.is_loaded(Section::Installers) {
                    "Review installers"
                } else {
                    "Find installers"
                },
            ),
            (
                Section::Applications,
                if state.is_first_scan(Section::Applications) {
                    SCANNING.to_string()
                } else if state.is_loaded(Section::Applications) {
                    format!(
                        "{} installed, {}{}",
                        plural(state.app_items.len(), "app", "apps"),
                        format_bytes(apps),
                        in_items(listed_items(state.app_items.iter().map(|app| app.items)))
                    )
                } else {
                    "Not measured yet".to_string()
                },
                "Review apps",
            ),
            search_row(
                state,
                Section::LargeFiles,
                "Files of 1 GB or more you have not changed in 6 months.",
                "Find large files",
                "Review large files",
            ),
            search_row(
                state,
                Section::BuildFolders,
                "Cargo and npm build output in your projects.",
                "Find build folders",
                "Review build folders",
            ),
            search_row(
                state,
                Section::Leftovers,
                "Startup items and app data that no installed app uses.",
                "Find leftovers",
                "Review leftovers",
            ),
            (
                Section::Disk,
                "See which folders in your home folder are largest.".to_string(),
                "Open disk map",
            ),
        ];
        let mut go = None;
        for (section, detail, action) in rows {
            ui.separator();
            ui.horizontal(|ui| {
                ui.set_min_height(44.0);
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new(section.spec().title).font(medium(15.0)));
                    ui.label(RichText::new(detail).small().color(silt(ui)));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(action).clicked() {
                        go = Some(section);
                    }
                });
            });
        }
        if let Some(section) = go {
            self.state.select_section(section);
            let is_home = self.state.place(section).is_none();
            if section.spec().clean_items && is_home && !self.state.is_loaded(section) {
                self.state.scan(section);
            }
        }
        if measure {
            self.state.measure_storage();
        }
        if let Some(act) = explore {
            self.run_storage_act(act);
        }
    }

    fn visible_order(&self) -> Vec<usize> {
        let state = &self.state;
        let section = state.section;
        let filter = state.filter[section.index()].to_lowercase();
        let sort = state.sort[section.index()];
        let mut rows: Vec<(usize, String, u64, Option<SystemTime>, String)> = match section {
            Section::Applications => state
                .app_items
                .iter()
                .enumerate()
                .map(|(index, app)| {
                    (
                        index,
                        app.name.clone(),
                        app.bytes,
                        app.modified,
                        app.bundle_id.clone().unwrap_or_default(),
                    )
                })
                .collect(),
            section => state
                .items(section)
                .map(|items| clean_rows(items, &state.app_names, &state.home))
                .unwrap_or_default(),
        };
        rows.retain(|(_, name, _, _, extra)| {
            filter.is_empty()
                || name.to_lowercase().contains(&filter)
                || extra.to_lowercase().contains(&filter)
        });
        if section == Section::Duplicates {
            return rows.into_iter().map(|row| row.0).collect();
        }
        match sort {
            SortKey::Size => rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1))),
            SortKey::Name => rows.sort_by_cached_key(|row| row.1.to_lowercase()),
            SortKey::Modified => rows.sort_by_key(|row| std::cmp::Reverse(row.3)),
        }
        if let Some(items) = state
            .items(section)
            .filter(|_| section == Section::Leftovers)
        {
            rows.sort_by_key(|row| items[row.0].category != CleanCategory::LaunchItem);
        }
        rows.into_iter().map(|row| row.0).collect()
    }

    fn list_page(&mut self, ui: &mut Ui) {
        let section = self.state.section;
        heading(ui, section, self.state.description(section));
        if section.spec().on_drive.is_some() {
            self.look_in_menu(ui, section);
        }
        if section == Section::Clean {
            cache_explainer(ui);
        } else if section == Section::AiLeftovers {
            ui.label(
                RichText::new("Removing these folders can break AI agents or hide saved work.")
                    .font(medium(15.0))
                    .color(ORE),
            );
            ui.add_space(10.0);
        }
        let loaded = self.state.is_loaded(section);
        let busy = !self.state.can_start();

        ui.horizontal(|ui| {
            let filter = &mut self.state.filter[section.index()];
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text("Filter by name")
                    .desired_width(220.0),
            )
            .on_hover_text("Filter by name");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (count, bytes) = self.state.selected_total(section);
                let action = selection_action(section, count);
                let trash = egui::Button::new(RichText::new(action).color(if count > 0 {
                    BEDROCK
                } else {
                    silt(ui)
                }))
                .fill(if count > 0 { ORE } else { SHALE });
                if ui.add_enabled(count > 0 && !busy, trash).clicked() {
                    self.state.review();
                    self.focus_cancel = true;
                }
                if count > 0 {
                    ui.label(RichText::new(format_bytes(bytes)).color(silt(ui)));
                }
                let scan_label = if loaded { "Scan again" } else { "Scan" };
                if ui
                    .add_enabled(!busy, egui::Button::new(scan_label))
                    .clicked()
                {
                    self.state.scan(section);
                }
            });
        });
        ui.add_space(10.0);
        if self.state.is_scanning(section) {
            scan_bar(ui, self.state.progress, ui.available_width());
            ui.add_space(10.0);
        }

        if self.show_pending_scan(ui, section) {
            return;
        }
        if !loaded {
            let on_drive = self.state.drive_not_scanned(section);
            empty_state(
                ui,
                "Not scanned yet",
                match (&on_drive, section.spec().not_scanned) {
                    (Some(text), _) => text,
                    (None, Some(text)) => text,
                    (None, None) if self.state.is_stopped(section) => {
                        "The scan was stopped. Scan to see what is here."
                    }
                    (None, None) => "Scan to see what is here.",
                },
            );
            return;
        }
        let order = self.order.clone();
        if order.is_empty() {
            if self.show_incomplete_scan(ui, section) {
                return;
            }
            let empty = if self.state.filter[section.index()].is_empty() {
                self.state.nothing_found(section)
            } else {
                "No items match the filter. Clear it to see everything."
            };
            empty_state(ui, "Nothing to show", empty);
            return;
        }

        let mut toggle = None;
        let mut focus = None;
        let mut toggle_all = false;
        let mut sort = None;
        let focused = self.state.focus_index();
        let bulk = self.state.bulk_indices(&order);
        let selected = bulk
            .iter()
            .filter(|&&index| self.is_selected(index))
            .count();
        let all_selected = !bulk.is_empty() && selected == bulk.len();
        let third = section.spec().third.header();
        let lock_text = self.state.lock_text(section);
        let row_height = 30.0;
        let rows = self.surface.fills().rows;
        let [name_width, third_width, size_width, changed_width] = if ui.available_width() < 560.0 {
            [96.0, 140.0, 70.0, 96.0]
        } else {
            [160.0, 150.0, 86.0, 104.0]
        };
        egui::Frame::new().fill(rows).show(ui, |ui| {
            following(TableBuilder::new(ui), self.arrow_row)
                .id_salt(section.index())
                .striped(false)
                .sense(Sense::CLICK)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(28.0))
                .column(Column::remainder().at_least(name_width).clip(true))
                .column(Column::exact(third_width).clip(true))
                .column(Column::exact(size_width))
                .column(Column::exact(changed_width))
                .header(28.0, |mut header| {
                    header.col(|ui| {
                        if section == Section::AiLeftovers {
                            return;
                        }
                        let mut all = all_selected;
                        if tick_box(
                            ui,
                            !bulk.is_empty(),
                            egui::Checkbox::without_text(&mut all)
                                .indeterminate(selected > 0 && !all_selected),
                        )
                        .on_hover_text(if section == Section::Clean {
                            "Select or clear items without warnings"
                        } else {
                            "Select or clear all shown"
                        })
                        .on_disabled_hover_text("No items available for Select all")
                        .clicked()
                        {
                            toggle_all = true;
                        }
                    });
                    for (label, key) in [
                        ("Name", Some(SortKey::Name)),
                        (third, None),
                        ("Size", Some(SortKey::Size)),
                        ("Changed", Some(SortKey::Modified)),
                    ] {
                        header.col(|ui| match key {
                            Some(key) => {
                                let active = self.state.sort[section.index()] == key;
                                let text = RichText::new(label)
                                    .font(medium(12.5))
                                    .color(if active { HEADLAMP } else { silt(ui) });
                                if ui
                                    .add(egui::Button::new(text).frame(false))
                                    .on_hover_text(format!("Sort by {}", label.to_lowercase()))
                                    .clicked()
                                {
                                    sort = Some(key);
                                }
                            }
                            None => {
                                ui.label(RichText::new(label).font(medium(12.5)).color(silt(ui)));
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(row_height, order.len(), |mut row| {
                        let index = order[row.index()];
                        row.set_selected(focused == Some(index));
                        let (name, third_text, bytes, modified, complete) = self.row_text(index);
                        let reason = self.row_reason(index);
                        let tickable = self.state.can_tick(index);
                        let item = self.state.items(section).and_then(|items| items.get(index));
                        let in_use =
                            item.is_some_and(|item| item.category == CleanCategory::AiCacheInUse);
                        let warning = item.and_then(CleanItem::removal_warning);
                        let mut selected = self.is_selected(index);
                        row.col(|ui| {
                            if tick_box(ui, tickable, egui::Checkbox::without_text(&mut selected))
                                .on_hover_text(format!("Select {name}"))
                                .on_disabled_hover_text(if in_use {
                                    "In use".to_string()
                                } else if let Some(reason) = &lock_text {
                                    reason.clone()
                                } else {
                                    format!("Dasypus never moves {name}")
                                })
                                .clicked()
                            {
                                toggle = Some(index);
                            }
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(&name).color(if in_use {
                                silt(ui)
                            } else {
                                CHALK
                            }));
                            if in_use {
                                ui.add_space(8.0);
                                ui.label(RichText::new("In use").color(ORE));
                            }
                            if let Some(reason) = reason {
                                ui.add_space(8.0);
                                ui.add(
                                    egui::Label::new(RichText::new(reason).small().color(silt(ui)))
                                        .truncate(),
                                );
                            }
                        });
                        row.col(|ui| {
                            if let Some(warning) = warning {
                                let label = match item.map(|item| item.category) {
                                    Some(CleanCategory::AiAppData) => "Check app data",
                                    Some(CleanCategory::ToolCache | CleanCategory::AiCache) => {
                                        "May break tools"
                                    }
                                    _ => "Check contents",
                                };
                                let chip = ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(label)
                                                .font(medium(13.0))
                                                .color(ORE)
                                                .underline(),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text("Click to see why");
                                if chip.clicked() {
                                    focus = Some(index);
                                }
                                egui::Popup::from_toggle_button_response(&chip)
                                    .width(280.0)
                                    .show(|ui| {
                                        ui.label(warning);
                                        ui.add_space(6.0);
                                        ui.label("Leave the folder unchecked to keep it.");
                                    });
                            } else {
                                ui.label(RichText::new(third_text).color(silt(ui)));
                            }
                        });
                        row.col(|ui| {
                            let unavailable = !complete && bytes == 0;
                            let text = RichText::new(if unavailable {
                                "Unavailable".to_string()
                            } else {
                                format_bytes(bytes)
                            })
                            .font(medium(13.0))
                            .color(if complete { CHALK } else { ORE });
                            ui.label(text).on_hover_text(if complete {
                                "Measured in full"
                            } else if unavailable {
                                "macOS did not let Dasypus read the size"
                            } else {
                                "Some files could not be read, so the size may be larger"
                            });
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(age(modified)).color(silt(ui)));
                        });
                        if row.response().clicked() {
                            focus = Some(index);
                        }
                    });
                });
        });

        if let Some(index) = toggle {
            self.state.toggle(index);
            self.state.set_focus(index);
        }
        if let Some(index) = focus {
            self.state.set_focus(index);
        }
        if toggle_all {
            self.state.toggle_all(&order);
        }
        if let Some(key) = sort {
            self.state.sort[section.index()] = key;
        }
    }

    fn show_pending_scan(&self, ui: &mut Ui, section: Section) -> bool {
        let (title, text) = if self.state.is_waiting(section) && !self.state.is_loaded(section) {
            (
                "Waiting for the current scan",
                "This scan starts when the current one ends.",
            )
        } else if self.state.is_first_scan(section) {
            (SCANNING, "Results appear here when the scan ends.")
        } else {
            return false;
        };
        empty_state(ui, title, text);
        true
    }

    fn show_incomplete_scan(&self, ui: &mut Ui, section: Section) -> bool {
        if self.state.is_scanning(section) || self.state.scan_errors[section.index()].is_empty() {
            return false;
        }
        empty_state(
            ui,
            "Scan incomplete",
            "Open the unreadable locations in the status bar for details, then scan again.",
        );
        true
    }

    fn is_selected(&self, index: usize) -> bool {
        self.state.is_selected(index)
    }

    fn row_text(&self, index: usize) -> (String, String, u64, Option<SystemTime>, bool) {
        let state = &self.state;
        if state.section == Section::Applications {
            let app = &state.app_items[index];
            return (
                app.name.clone(),
                app.version.clone().unwrap_or_else(|| "Unknown".to_string()),
                app.bytes,
                app.modified,
                app.complete,
            );
        }
        let item = &state.items(state.section).expect("list section")[index];
        let name = if state.section == Section::Clean {
            friendly_name(&item.name, &state.app_names)
        } else {
            item.name.clone()
        };
        let third = if state.section.spec().third == Third::Category {
            item.category.label().to_string()
        } else {
            item.path
                .parent()
                .map(|parent| folder_text(state, parent))
                .unwrap_or_default()
        };
        (name, third, item.bytes, item.modified, item.complete)
    }

    fn row_reason(&self, index: usize) -> Option<String> {
        let state = &self.state;
        if !state.section.spec().row_note {
            return None;
        }
        state
            .items(state.section)
            .and_then(|items| items.get(index))
            .and_then(|item| item.note.clone())
    }

    fn disk_page(&mut self, ui: &mut Ui) {
        page_heading(ui, Section::Disk);
        let busy = !self.state.can_start();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !busy && has_enclosing_folder(&self.state),
                    egui::Button::new("Up"),
                )
                .on_hover_text("Open the enclosing folder")
                .clicked()
            {
                self.state.open_parent();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Home"))
                .on_hover_text("Open your home folder")
                .clicked()
            {
                self.state.open_home();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Startup disk"))
                .on_hover_text("Measure the whole startup disk. This takes a while, and macOS may ask for access to protected folders.")
                .clicked()
            {
                self.state.open_startup_disk();
            }
            if let Some(drive) = self.drive_buttons(ui, !busy) {
                self.state.open_folder(drive.root);
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.state.path_draft)
                    .hint_text("Folder path, for example ~/Downloads")
                    .desired_width(ui.available_width() - 190.0),
            );
            let field = field.on_hover_text("Folder to measure");
            let submitted = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if ui.add_enabled(!busy, egui::Button::new("Open")).clicked() || (submitted && !busy) {
                self.state.open_typed_folder();
            }
            let label = if self.state.is_loaded(Section::Disk) {
                "Measure again"
            } else {
                "Measure"
            };
            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                self.state.scan(Section::Disk);
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (count, bytes) = self.state.selected_total(Section::Disk);
                let action = selection_action(Section::Disk, count);
                let trash = egui::Button::new(RichText::new(action).color(if count > 0 {
                    BEDROCK
                } else {
                    silt(ui)
                }))
                .fill(if count > 0 { ORE } else { SHALE });
                if ui
                    .add_enabled(count > 0 && !busy, trash)
                    .on_disabled_hover_text(
                        "Tick items in the list, or Command-click them on the map",
                    )
                    .clicked()
                {
                    self.state.review();
                    self.focus_cancel = true;
                }
                if count > 0 {
                    ui.label(RichText::new(format_bytes(bytes)).color(silt(ui)));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.breadcrumbs(ui);
                });
            });
        });
        ui.add_space(10.0);

        if let Some(facts) = drive_facts(&self.state, Section::Disk) {
            ui.label(RichText::new(facts).small().color(silt(ui)));
            if let Some(reason) = self.state.lock_text(Section::Disk) {
                ui.label(RichText::new(reason).color(ORE));
            }
            ui.add_space(6.0);
        }
        if !self.state.is_loaded(Section::Disk) {
            empty_state(
                ui,
                "Not measured yet",
                "Measure sizes every item in this folder. Large folders take a while, and macOS may ask for access to protected folders.",
            );
            return;
        }
        if self.state.disk_items.is_empty() {
            let (title, text) = if busy {
                (
                    "Measuring",
                    "Large folders take a while; press Esc to stop.",
                )
            } else {
                (
                    "No items to show",
                    "This folder is empty, or it could not be read.",
                )
            };
            empty_state(ui, title, text);
            if self.state.is_scanning(Section::Disk) {
                ui.add_space(12.0);
                scan_bar(ui, self.state.progress, ui.available_width().min(520.0));
            }
            return;
        }

        let (bar_clicked, bar_opened) = self.usage_bar(ui);
        ui.add_space(8.0);
        let map_height = (ui.available_height() * 0.52).max(180.0);
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), map_height), Sense::CLICK);
        let items = &self.state.disk_items;
        let weights: Vec<u64> = items.iter().map(|item| item.bytes).collect();
        let tiles = treemap::layout(&weights, rect.shrink(1.0));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(6), SEAM);
        let focused = self.state.focus_index();
        let pointer = response.hover_pos();
        let hovered = pointer.and_then(|pos| tiles.iter().position(|tile| tile.contains(pos)));
        let mut hovered_inside = None;
        for (index, (tile, item)) in tiles.iter().zip(items).enumerate() {
            if !tile.is_positive() || tile.width() < 2.0 || tile.height() < 2.0 {
                continue;
            }
            let base = STRATA[index % STRATA.len()];
            let fill = if hovered == Some(index) {
                base.gamma_multiply(1.25)
            } else {
                base
            };
            let inner = tile.shrink(1.0);
            painter.rect_filled(inner, CornerRadius::same(3), fill);
            let labelled = tile.width() > 64.0 && tile.height() > 34.0;
            if labelled && !item.nested.is_empty() {
                let inside = Rect::from_min_max(
                    inner.min + Vec2::new(3.0, 40.0),
                    inner.max - Vec2::splat(3.0),
                );
                let found =
                    draw_nested(&painter, &item.nested, item.bytes, inside, base, 1, pointer);
                hovered_inside = hovered_inside.or(found);
            }
            if item.selected {
                painter.rect_stroke(
                    inner,
                    CornerRadius::same(3),
                    Stroke::new(2.0, HEADLAMP),
                    StrokeKind::Inside,
                );
                if tile.width() > 28.0 && tile.height() > 28.0 {
                    let center = inner.right_top() + Vec2::new(-13.0, 13.0);
                    painter.circle_filled(center, 8.0, HEADLAMP);
                    let tick = Stroke::new(2.0, BEDROCK);
                    painter.line_segment(
                        [center + Vec2::new(-4.0, 0.0), center + Vec2::new(-1.0, 3.0)],
                        tick,
                    );
                    painter.line_segment(
                        [center + Vec2::new(-1.0, 3.0), center + Vec2::new(4.0, -3.0)],
                        tick,
                    );
                }
            }
            if labelled {
                let label_rect = inner.shrink2(Vec2::new(8.0, 6.0));
                let name_galley = painter.layout_no_wrap(
                    elide(&item.name, label_rect.width(), 8.0),
                    medium(13.0),
                    CHALK,
                );
                painter.galley(label_rect.min, name_galley, CHALK);
                painter.text(
                    label_rect.min + Vec2::new(0.0, 17.0),
                    Align2::LEFT_TOP,
                    format_bytes(item.bytes),
                    egui::FontId::proportional(12.0),
                    CHALK.gamma_multiply(0.75),
                );
            }
        }
        if let Some(index) = focused {
            if let Some(tile) = tiles.get(index).filter(|tile| tile.is_positive()) {
                painter.rect_stroke(
                    tile.shrink(1.0),
                    CornerRadius::same(3),
                    Stroke::new(2.0, CHALK),
                    StrokeKind::Outside,
                );
            }
        }
        if let Some(inside) = hovered_inside {
            response.clone().on_hover_text(format!(
                "{}\n{}\nDouble-click to open {}",
                tilde_path(&inside.path, &self.state.home),
                format_bytes(inside.bytes),
                if inside.is_directory {
                    "it"
                } else {
                    "its folder"
                }
            ));
        } else if let Some(index) = hovered {
            let item = &items[index];
            response.clone().on_hover_text(format!(
                "{}\n{}{}{}",
                item.name,
                format_bytes(item.bytes),
                if item.is_directory {
                    "\nDouble-click to open"
                } else {
                    ""
                },
                if item.protected {
                    "\nProtected"
                } else {
                    "\nCommand-click to select"
                }
            ));
        }
        let mut open = None;
        let mut focus = bar_clicked;
        let mut toggle = None;
        if let Some(index) = hovered {
            if response.clicked() {
                if ui.input(|input| input.modifiers.command) {
                    toggle = Some(index);
                } else {
                    focus = Some(index);
                }
            }
            if response.double_clicked() {
                open = match hovered_inside {
                    Some(inside) if inside.is_directory => Some(inside.path.clone()),
                    Some(inside) => inside.path.parent().map(Path::to_path_buf),
                    None => items[index].is_directory.then(|| items[index].path.clone()),
                };
            }
        }
        if let Some(index) = bar_clicked.filter(|_| bar_opened) {
            open = items[index].is_directory.then(|| items[index].path.clone());
        }
        if let Some(index) = focus {
            self.state.set_focus(index);
        }
        if let Some(index) = toggle {
            self.state.toggle(index);
        }
        if let Some(path) = open.filter(|_| !busy) {
            self.state.open_folder(path);
            return;
        }

        ui.add_space(12.0);
        let total: u64 = self.state.disk_items.iter().map(|item| item.bytes).sum();
        let focused = self.state.focus_index();
        let selectable = self
            .state
            .bulk_indices(&(0..self.state.disk_items.len()).collect::<Vec<_>>());
        let all_selected = self.state.all_ticked(&selectable);
        let mut clicked = None;
        let mut opened = None;
        let mut toggled = None;
        let mut toggle_all = false;
        let rows = self.surface.fills().rows;
        egui::Frame::new().fill(rows).show(ui, |ui| {
            following(TableBuilder::new(ui), self.arrow_row)
                .id_salt("disk")
                .sense(Sense::CLICK)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(28.0))
                .column(Column::exact(14.0))
                .column(Column::remainder().at_least(160.0).clip(true))
                .column(Column::exact(86.0))
                .column(Column::exact(64.0))
                .column(Column::exact(104.0))
                .header(26.0, |mut header| {
                    header.col(|ui| {
                        let mut all = all_selected;
                        let tick_all = egui::Checkbox::new(&mut all, "");
                        if tick_box(ui, !selectable.is_empty(), tick_all)
                            .on_hover_text("Select or clear every item Dasypus may move")
                            .clicked()
                        {
                            toggle_all = true;
                        }
                    });
                    for label in ["", "Name", "Size", "Share", "Changed"] {
                        header.col(|ui| {
                            ui.label(RichText::new(label).font(medium(12.5)).color(silt(ui)));
                        });
                    }
                })
                .body(|body| {
                    body.rows(28.0, self.state.disk_items.len(), |mut row| {
                        let index = row.index();
                        let item = &self.state.disk_items[index];
                        row.set_selected(focused == Some(index));
                        let tickable = self.state.can_tick(index);
                        row.col(|ui| {
                            let mut selected = item.selected;
                            let hint = if tickable {
                                format!("Select {}", item.name)
                            } else {
                                format!("{} is protected", item.name)
                            };
                            if tick_box(ui, tickable, egui::Checkbox::new(&mut selected, ""))
                                .on_hover_text(hint.clone())
                                .on_disabled_hover_text(hint)
                                .clicked()
                            {
                                toggled = Some(index);
                            }
                        });
                        row.col(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(2),
                                STRATA[index % STRATA.len()],
                            );
                        });
                        row.col(|ui| {
                            let name = if item.is_directory {
                                format!("{}/", item.name)
                            } else {
                                item.name.clone()
                            };
                            ui.label(RichText::new(name).color(CHALK));
                        });
                        row.col(|ui| {
                            ui.label(
                                RichText::new(if item.bytes == 0 && !item.complete {
                                    "Unavailable".to_string()
                                } else {
                                    format_bytes(item.bytes)
                                })
                                .font(medium(13.0))
                                .color(if item.complete {
                                    CHALK
                                } else {
                                    ORE
                                }),
                            );
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(percent(item.bytes, total)).color(silt(ui)));
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(age(item.modified)).color(silt(ui)));
                        });
                        let response = row.response();
                        if response.clicked() {
                            clicked = Some(index);
                        }
                        if response.double_clicked() && item.is_directory {
                            opened = Some(item.path.clone());
                        }
                    });
                });
        });
        if let Some(index) = clicked {
            self.state.set_focus(index);
        }
        if let Some(index) = toggled {
            self.state.toggle(index);
        }
        if toggle_all {
            self.state.toggle_all(&selectable);
        }
        if let Some(path) = opened.filter(|_| !busy) {
            self.state.open_folder(path);
        }
    }

    fn usage_bar(&self, ui: &mut Ui) -> (Option<usize>, bool) {
        const NAMED: usize = 9;
        let items = &self.state.disk_items;
        let root = &self.state.disk_root;
        let free = if root == Path::new("/") {
            let disk = self.state.status.as_ref().and_then(|status| status.disk);
            disk.map_or(0, |disk| disk.available)
        } else {
            let drive = self.state.drives.iter().find(|drive| drive.root == *root);
            drive.map_or(0, |drive| drive.available)
        };
        let rest: u64 = items.iter().skip(NAMED).map(|item| item.bytes).sum();
        let mut segments: Vec<(Option<usize>, String, u64, Color32)> = items
            .iter()
            .enumerate()
            .take(NAMED)
            .map(|(index, item)| {
                (
                    Some(index),
                    item.name.clone(),
                    item.bytes,
                    STRATA[index % STRATA.len()],
                )
            })
            .collect();
        if rest > 0 {
            let label = plural(items.len() - NAMED, "smaller item", "smaller items");
            segments.push((None, label, rest, RIDGE));
        }
        if free > 0 {
            segments.push((None, "Free".to_string(), free, WELL));
        }
        let total = segments
            .iter()
            .fold(0_u64, |total, segment| total.saturating_add(segment.2));

        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::CLICK);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(6), SEAM);
        let mut x = rect.left();
        let mut hovered = None;
        for (item, label, bytes, color) in &segments {
            let width = rect.width() * ratio(*bytes, total);
            let segment = Rect::from_min_max(
                Pos2::new(x, rect.top()),
                Pos2::new(x + width, rect.bottom()),
            );
            painter.rect_filled(segment, CornerRadius::ZERO, *color);
            if width > 1.0 {
                painter.line_segment(
                    [segment.right_top(), segment.right_bottom()],
                    Stroke::new(1.0, BEDROCK),
                );
            }
            if width > 72.0 {
                painter.text(
                    segment.left_center() + Vec2::new(8.0, 0.0),
                    Align2::LEFT_CENTER,
                    elide(label, width - 16.0, 7.5),
                    medium(12.5),
                    CHALK,
                );
            }
            if response
                .hover_pos()
                .is_some_and(|pos| segment.contains(pos))
            {
                hovered = Some((*item, label.clone(), *bytes));
            }
            x += width;
        }
        painter.rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0, SHALE),
            StrokeKind::Inside,
        );
        let clicked = response.clicked();
        let opened = response.double_clicked();
        let Some((item, label, bytes)) = hovered else {
            return (None, false);
        };
        response.on_hover_text(format!(
            "{label}: {} ({})",
            format_bytes(bytes),
            percent(bytes, total)
        ));
        (item.filter(|_| clicked || opened), opened)
    }

    fn breadcrumbs(&mut self, ui: &mut Ui) {
        let root = self.state.disk_root.clone();
        let drive = drive_root(&root);
        let mut target = None;
        let mut path = PathBuf::new();
        let crumbs: Vec<(String, PathBuf)> = root
            .components()
            .map(|component| {
                path.push(component);
                let label = if path == self.state.home {
                    "Home".to_string()
                } else {
                    match component {
                        std::path::Component::RootDir => "Startup disk".to_string(),
                        other => other.as_os_str().to_string_lossy().into_owned(),
                    }
                };
                (label, path.clone())
            })
            .filter(|(_, path)| drive.as_ref().is_none_or(|drive| path.starts_with(drive)))
            .collect();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let font = TextStyle::Small.resolve(ui.style());
            let measure = |text: &str| {
                ui.painter()
                    .layout_no_wrap(text.to_string(), font.clone(), CHALK)
                    .size()
                    .x
            };
            let label_widths: Vec<f32> = crumbs.iter().map(|(label, _)| measure(label)).collect();
            let ellipsis_width = measure("…");
            let row_left = ui.cursor().left();
            let mut hidden = 0..0;
            for (index, (label, path)) in crumbs.iter().enumerate() {
                if hidden.contains(&index) {
                    if index == hidden.start {
                        ui.add(
                            egui::Button::new(RichText::new("…").small().color(silt(ui)))
                                .frame(false),
                        )
                        .on_hover_text(root.display().to_string());
                        ui.label(RichText::new("/").small().color(SHALE));
                    }
                    continue;
                }
                let last = index + 1 == crumbs.len();
                let text = RichText::new(label)
                    .small()
                    .color(if last { CHALK } else { silt(ui) });
                let crumb = ui
                    .add(egui::Button::new(text).frame(false))
                    .on_hover_text(format!("Open {}", path.display()));
                if crumb.clicked() && !last {
                    target = Some(path.clone());
                }
                if last {
                    continue;
                }
                let separator = ui.label(RichText::new("/").small().color(SHALE));
                if index == 0 {
                    let padding = crumb.rect.width() - label_widths[0];
                    let separator = separator.rect.width() + ui.spacing().item_spacing.x * 2.0;
                    let first = ui.cursor().left() - row_left;
                    let widths: Vec<f32> = std::iter::once(first)
                        .chain(
                            label_widths[1..]
                                .iter()
                                .map(|width| width + padding + separator),
                        )
                        .collect();
                    let ellipsis = ellipsis_width + padding + separator;
                    hidden = hidden_crumbs(&widths, ellipsis, first + ui.available_width());
                }
            }
        });
        if let Some(path) = target.filter(|_| self.state.can_start()) {
            self.state.open_folder(path);
        }
    }

    fn status_page(&mut self, ui: &mut Ui) {
        page_heading(ui, Section::Status);
        let Some(status) = self.state.status.clone() else {
            empty_state(ui, "Reading metrics", "System metrics appear in a moment.");
            return;
        };
        ui.label(RichText::new(&status.processor).font(medium(16.0)));
        ui.label(
            RichText::new(format!(
                "{}, {} logical CPUs",
                status.os_version, status.logical_cpus
            ))
            .color(silt(ui)),
        );
        ui.add_space(20.0);
        if let Some(memory) = status.memory {
            metric(
                ui,
                "Memory in use",
                &format_bytes(memory.used),
                &format!("of {}", format_bytes(memory.total)),
                ratio(memory.used, memory.total),
                STRATA[0],
            );
        }
        if let Some(disk) = status.disk {
            let used = disk.used();
            metric(
                ui,
                "Startup disk in use",
                &format_bytes(used),
                &format!(
                    "{} free of {}",
                    format_bytes(disk.available),
                    format_bytes(disk.total)
                ),
                ratio(used, disk.total),
                STRATA[3],
            );
        }
        if !self.state.drives.is_empty() {
            drive_list(ui, &self.state);
            ui.add_space(20.0);
        }
        ui.add_space(8.0);
        ui.columns(2, |columns| {
            let load = status
                .load_average
                .map(|load| format!("{:.2}", load[0]))
                .unwrap_or_else(|| "Unavailable".to_string());
            let detail = status
                .load_average
                .map(|load| {
                    format!(
                        "Over the last minute. 5-minute average {:.2}, 15-minute {:.2}.",
                        load[1], load[2]
                    )
                })
                .unwrap_or_default();
            figure(&mut columns[0], "Load average", &load, &detail);
            let uptime = status
                .uptime_seconds
                .map(duration)
                .unwrap_or_else(|| "Unavailable".to_string());
            figure(
                &mut columns[1],
                "Up for",
                &uptime,
                "Since the last restart.",
            );
        });
        ui.add_space(8.0);
        let extras = self.state.extras.as_ref();
        let pending = if self.state.is_stopped(Section::Status) {
            "Stopped. Press Cmd-R to read it."
        } else {
            "Reading…"
        };
        ui.columns(2, |columns| {
            let (trash, detail) = match extras.map(|extras| extras.trash) {
                None => (pending.to_string(), String::new()),
                Some(None) => (
                    "Unavailable".to_string(),
                    "macOS does not let Dasypus read the Trash. Open the Trash in Finder to see it.".to_string(),
                ),
                Some(Some(size)) => (
                    size_text(size.bytes, size.complete),
                    "Space comes back only when you empty the Trash. Dasypus never empties it.".to_string(),
                ),
            };
            figure(&mut columns[0], "In the Trash", &trash, &detail);
            let snapshots = match extras.map(|extras| extras.snapshots.as_ref()) {
                None => pending.to_string(),
                Some(None) => "Unavailable".to_string(),
                Some(Some(names)) => names.len().to_string(),
            };
            figure(
                &mut columns[1],
                "Time Machine local snapshots",
                &snapshots,
                "Copies of the startup disk that macOS keeps between backups. macOS removes them by itself when it needs the space.",
            );
        });
        ui.add_space(14.0);
        self.performance_check(ui);
    }

    fn performance_check(&self, ui: &mut Ui) {
        ui.label(
            RichText::new("Performance check")
                .font(condensed(20.0))
                .color(CHALK),
        );
        ui.add_space(4.0);
        let Some((busy, window)) = self.state.cpu_check() else {
            let unreadable = self
                .state
                .cpu_samples
                .back()
                .is_some_and(|sample| sample.processes.is_empty());
            let text = if unreadable {
                "Dasypus could not read the process list with /bin/ps, so the CPU check is not available. Activity Monitor shows CPU use."
            } else {
                "Watching CPU use. A result appears after 20 seconds on this page."
            };
            ui.label(RichText::new(text).color(silt(ui)));
            return;
        };
        let seconds = window.as_secs();
        if busy.is_empty() {
            ui.label(
                RichText::new(format!(
                    "No app used more than {:.0}% of a processor core for the last {seconds} seconds.",
                    state::CPU_BUSY_PERCENT
                ))
                .color(silt(ui)),
            );
            return;
        }
        ui.label(
            RichText::new(format!(
                "These kept the processor busy for the last {seconds} seconds:"
            ))
            .color(silt(ui)),
        );
        ui.add_space(4.0);
        for high in busy.iter().take(8) {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&high.name).color(CHALK));
                ui.label(
                    RichText::new(format!("process {}", high.pid))
                        .small()
                        .color(silt(ui)),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.0}% of a core", high.percent))
                            .font(medium(13.0))
                            .color(ORE),
                    );
                });
            });
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new("This check only looks. If an app should not be this busy, quit it from the app itself or from Activity Monitor.")
                .small()
                .color(silt(ui)),
        );
    }

    fn activity_page(&mut self, ui: &mut Ui) {
        page_heading(ui, Section::Activity);
        if self.state.activity.is_empty() {
            empty_state(
                ui,
                "Nothing moved yet",
                "When you move items to Trash, each step is listed here with every path, so you can find them in the Trash later.",
            );
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for entry in &self.state.activity {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(clock(entry.when))
                            .font(medium(13.0))
                            .color(silt(ui)),
                    );
                    ui.label(
                        RichText::new(&entry.summary)
                            .font(medium(15.0))
                            .color(if entry.failed { FLARE } else { CHALK }),
                    );
                });
                for line in &entry.details {
                    ui.label(RichText::new(line).small().color(silt(ui)));
                }
                ui.add_space(6.0);
            }
        });
    }

    fn homebrew_page(&mut self, ui: &mut Ui) {
        let section = Section::Homebrew;
        page_heading(ui, section);
        if self.state.brew.is_none() {
            let reason = dasypus::homebrew::find_brew().err().unwrap_or_else(|| {
                "Dasypus looks for brew in /opt/homebrew/bin and /usr/local/bin.".to_string()
            });
            empty_state(ui, "Homebrew is not installed on this Mac.", &reason);
            return;
        }
        let loaded = self.state.is_loaded(section);
        let busy = !self.state.can_start();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (count, bytes) = self.state.selected_total(section);
                let action = egui::Button::new(
                    RichText::new(selection_action(section, count)).color(if count > 0 {
                        BEDROCK
                    } else {
                        silt(ui)
                    }),
                )
                .fill(if count > 0 { FLARE } else { SHALE });
                if ui.add_enabled(count > 0 && !busy, action).clicked() {
                    self.state.review();
                    self.focus_cancel = true;
                }
                if count > 0 {
                    ui.label(RichText::new(format_bytes(bytes)).color(silt(ui)));
                }
                let scan_label = if loaded { "Scan again" } else { "Scan" };
                if ui
                    .add_enabled(!busy, egui::Button::new(scan_label))
                    .clicked()
                {
                    self.state.scan(section);
                }
            });
        });
        ui.add_space(10.0);
        if self.state.is_scanning(section) {
            scan_bar(ui, self.state.progress, ui.available_width());
            ui.add_space(10.0);
        }
        if self.show_pending_scan(ui, section) {
            return;
        }
        if !loaded {
            empty_state(
                ui,
                "Not scanned yet",
                "Scan runs brew info, brew leaves, brew tap and brew cleanup --dry-run. They only read; nothing changes until you review an uninstall.",
            );
            return;
        }
        let errors = &self.state.scan_errors[section.index()];
        if self.state.homebrew.is_empty() && !errors.is_empty() {
            empty_state(
                ui,
                "Homebrew could not be read",
                &format!(
                    "{}\nNothing is offered for removal. Fix the problem, then click Scan again.",
                    errors.join("\n")
                ),
            );
            return;
        }
        if self.state.homebrew.is_empty() && !self.state.is_scanning(section) {
            empty_state(
                ui,
                "Nothing to show",
                "brew cleanup has nothing to remove, every tap is in use, every cask's app is in place, and no large formula stands alone.",
            );
            return;
        }

        let mut toggle = None;
        let mut focus = None;
        let focused = self.state.focus_index();
        let rows = self.surface.fills().rows;
        let kind_width = if ui.available_width() < 600.0 {
            180.0
        } else {
            300.0
        };
        let items = &self.state.homebrew;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for group in Group::ALL {
                let indices: Vec<usize> = (0..items.len())
                    .filter(|&index| items[index].group == group)
                    .collect();
                if indices.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{}  {}", group.title(), indices.len()))
                        .font(medium(14.0))
                        .color(CHALK),
                );
                ui.add_space(4.0);
                egui::Frame::new().fill(rows).show(ui, |ui| {
                    TableBuilder::new(ui)
                        .id_salt(("homebrew", group))
                        .vscroll(false)
                        .sense(Sense::CLICK)
                        .cell_layout(Layout::left_to_right(Align::Center))
                        .column(Column::exact(28.0))
                        .column(Column::remainder().at_least(160.0).clip(true))
                        .column(Column::exact(kind_width).clip(true))
                        .column(Column::exact(86.0))
                        .body(|body| {
                            body.rows(30.0, indices.len(), |mut row| {
                                let index = indices[row.index()];
                                let item = &items[index];
                                row.set_selected(focused == Some(index));
                                let tickable = self.state.can_tick(index);
                                row.col(|ui| {
                                    let mut selected = item.selected;
                                    let check = tick_box(
                                        ui,
                                        tickable,
                                        egui::Checkbox::new(&mut selected, ""),
                                    )
                                    .on_hover_text(format!("Select {}", item.name))
                                    .on_disabled_hover_text(
                                        item.protected.clone().unwrap_or_default(),
                                    );
                                    if check.clicked() {
                                        toggle = Some(index);
                                    }
                                });
                                row.col(|ui| {
                                    let color = if tickable { CHALK } else { silt(ui) };
                                    let name = RichText::new(&item.name).color(color);
                                    if row_name(ui, name).clicked() {
                                        focus = Some(index);
                                    }
                                });
                                row.col(|ui| {
                                    let text = match &item.protected {
                                        Some(reason) => format!("Protected. {reason}"),
                                        None => item.kind.label().to_string(),
                                    };
                                    ui.label(RichText::new(text).color(silt(ui)));
                                });
                                row.col(|ui| {
                                    if item.bytes > 0 {
                                        ui.label(
                                            RichText::new(format_bytes(item.bytes))
                                                .font(medium(13.0))
                                                .color(if tickable { CHALK } else { silt(ui) }),
                                        );
                                    }
                                });
                                if row.response().clicked() {
                                    focus = Some(index);
                                }
                            });
                        });
                });
            }
        });
        if let Some(index) = toggle {
            self.state.toggle(index);
            self.state.set_focus(index);
        }
        if let Some(index) = focus {
            self.state.set_focus(index);
        }
    }

    fn chats_page(&mut self, ui: &mut Ui) {
        let section = Section::TerminalChats;
        page_heading(ui, section);
        let loaded = self.state.is_loaded(section);
        let busy = !self.state.can_start();
        let age_label = |age: Option<u64>| match age {
            None => "All".to_string(),
            Some(days) => format!("{days} days"),
        };
        ui.horizontal(|ui| {
            let filter = &mut self.state.filter[section.index()];
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text("Filter by tool, project or title")
                    .desired_width(220.0),
            )
            .on_hover_text("Filter by tool, project or title");
            let older_than = ui.label(RichText::new("Older than").color(silt(ui)));
            egui::ComboBox::from_id_salt("chat-age")
                .selected_text(age_label(self.state.chat_age))
                .show_ui(ui, |ui| {
                    for age in [None, Some(7), Some(30), Some(90)] {
                        ui.selectable_value(&mut self.state.chat_age, age, age_label(age));
                    }
                })
                .response
                .labelled_by(older_than.id);
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (count, bytes) = self.state.selected_total(section);
                let action = egui::Button::new(
                    RichText::new(selection_action(section, count)).color(if count > 0 {
                        BEDROCK
                    } else {
                        silt(ui)
                    }),
                )
                .fill(if count > 0 { ORE } else { SHALE });
                if ui.add_enabled(count > 0 && !busy, action).clicked() {
                    self.state.review();
                    self.focus_cancel = true;
                }
                if count > 0 {
                    ui.label(RichText::new(format_bytes(bytes)).color(silt(ui)));
                }
                let scan_label = if loaded { "Scan again" } else { "Scan" };
                if ui
                    .add_enabled(!busy, egui::Button::new(scan_label))
                    .clicked()
                {
                    self.state.scan(section);
                }
            });
        });
        ui.add_space(10.0);
        if self.state.is_scanning(section) {
            scan_bar(ui, self.state.progress, ui.available_width());
            ui.add_space(10.0);
        }
        if self.show_pending_scan(ui, section) {
            return;
        }
        if !loaded {
            empty_state(ui, "Not scanned yet", &chat_scan_text());
            return;
        }
        let visible = self.state.visible_chats();
        if visible.is_empty() {
            let text = if self.state.chats.is_empty() {
                "No saved conversations of command-line AI assistants were found."
            } else {
                "No conversations match the filter. Clear it, or choose All, to see everything."
            };
            empty_state(ui, "Nothing to show", text);
            return;
        }

        let chats = &self.state.chats;
        let movable = |indices: &[usize]| self.state.bulk_indices(indices);
        let ticked = |indices: &[usize]| self.state.all_ticked(indices);
        let mut toggle = None;
        let mut toggle_group: Option<Vec<usize>> = None;
        let mut focus = None;
        let mut reveal = None;
        let focused = self.state.focus_index();
        let rows = self.surface.fills().rows;
        let shows_project = ui.available_width() >= 620.0;
        let mut all = ticked(&visible);
        if tick_box(
            ui,
            !movable(&visible).is_empty(),
            egui::Checkbox::new(&mut all, "Select all"),
        )
        .on_hover_text("Select all conversations")
        .clicked()
        {
            toggle_group = Some(visible.clone());
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for tool in ChatTool::ALL {
                let indices: Vec<usize> = visible
                    .iter()
                    .copied()
                    .filter(|&index| chats[index].tool == tool)
                    .collect();
                if indices.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let mut group = ticked(&indices);
                    if tick_box(
                        ui,
                        !movable(&indices).is_empty(),
                        egui::Checkbox::without_text(&mut group),
                    )
                    .on_hover_text(format!("Select all {}", tool.name()))
                    .clicked()
                    {
                        toggle_group = Some(indices.clone());
                    }
                    ui.label(
                        RichText::new(format!("{}  {}", tool.name(), indices.len()))
                            .font(medium(14.0))
                            .color(CHALK),
                    );
                });
                ui.add_space(4.0);
                egui::Frame::new().fill(rows).show(ui, |ui| {
                    let mut table = TableBuilder::new(ui)
                        .id_salt(("chats", tool))
                        .vscroll(false)
                        .sense(Sense::CLICK)
                        .cell_layout(Layout::left_to_right(Align::Center))
                        .column(Column::exact(28.0))
                        .column(Column::remainder().at_least(120.0).clip(true));
                    if shows_project {
                        table = table.column(Column::exact(130.0).clip(true));
                    }
                    table
                        .column(Column::exact(96.0))
                        .column(Column::exact(58.0))
                        .column(Column::exact(120.0))
                        .body(|body| {
                            body.rows(30.0, indices.len(), |mut row| {
                                let index = indices[row.index()];
                                let chat = &chats[index];
                                row.set_selected(focused == Some(index));
                                let tickable = self.state.can_tick(index);
                                let name = chat.name();
                                let shade = |ui: &Ui| if tickable { CHALK } else { silt(ui) };
                                row.col(|ui| {
                                    let mut selected = chat.selected;
                                    let reason = match chat.state {
                                        ChatState::InUse => "In use".to_string(),
                                        _ => chat.note.clone().unwrap_or_default(),
                                    };
                                    if tick_box(
                                        ui,
                                        tickable,
                                        egui::Checkbox::without_text(&mut selected),
                                    )
                                    .on_hover_text(format!("Select {name}"))
                                    .on_disabled_hover_text(reason)
                                    .clicked()
                                    {
                                        toggle = Some(index);
                                    }
                                });
                                row.col(|ui| {
                                    let title = RichText::new(&name).color(shade(ui));
                                    if row_name(ui, title).clicked() {
                                        focus = Some(index);
                                    }
                                    if let Some(note) = &chat.note {
                                        ui.add_space(8.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(note).small().color(silt(ui)),
                                            )
                                            .truncate(),
                                        );
                                    }
                                });
                                if shows_project {
                                    row.col(|ui| {
                                        ui.label(RichText::new(&chat.project).color(silt(ui)));
                                    });
                                }
                                row.col(|ui| {
                                    ui.label(RichText::new(age(chat.changed)).color(silt(ui)));
                                });
                                row.col(|ui| {
                                    ui.label(
                                        RichText::new(format_bytes(chat.bytes))
                                            .font(medium(13.0))
                                            .color(shade(ui)),
                                    );
                                });
                                row.col(|ui| match chat.state {
                                    ChatState::Movable => {}
                                    ChatState::InUse => {
                                        ui.label(RichText::new("In use").color(ORE));
                                    }
                                    ChatState::Database => {
                                        if ui.small_button("Show in Finder").clicked() {
                                            reveal = Some(chat.main.clone());
                                        }
                                    }
                                });
                                if row.response().clicked() {
                                    focus = Some(index);
                                }
                            });
                        });
                });
            }
        });
        if let Some(index) = toggle {
            self.state.toggle(index);
            self.state.set_focus(index);
        }
        if let Some(index) = focus {
            self.state.set_focus(index);
        }
        if let Some(indices) = toggle_group {
            self.state.toggle_all(&indices);
        }
        if let Some(path) = reveal {
            if let Err(error) = reveal_in_finder(&path) {
                self.state.finder_failed(&path, &error);
            }
        }
    }

    fn duplicates_page(&mut self, ui: &mut Ui) {
        let section = Section::Duplicates;
        heading(ui, section, self.state.description(section));
        self.look_in_menu(ui, section);
        let loaded = self.state.is_loaded(section);
        let busy = !self.state.can_start();
        ui.horizontal(|ui| {
            let filter = &mut self.state.filter[section.index()];
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text("Filter by name or folder")
                    .desired_width(220.0),
            )
            .on_hover_text("Filter by name or folder");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (count, bytes) = self.state.selected_total(section);
                let action = egui::Button::new(
                    RichText::new(selection_action(section, count)).color(if count > 0 {
                        BEDROCK
                    } else {
                        silt(ui)
                    }),
                )
                .fill(if count > 0 { ORE } else { SHALE });
                if ui.add_enabled(count > 0 && !busy, action).clicked() {
                    self.state.review();
                    self.focus_cancel = true;
                }
                if count > 0 {
                    ui.label(RichText::new(format_bytes(bytes)).color(silt(ui)));
                }
                let scan_label = if loaded { "Scan again" } else { "Scan" };
                if ui
                    .add_enabled(!busy, egui::Button::new(scan_label))
                    .clicked()
                {
                    self.state.scan(section);
                }
            });
        });
        ui.add_space(10.0);
        if self.state.is_scanning(section) {
            scan_bar(ui, self.state.progress, ui.available_width());
            ui.add_space(10.0);
        }
        if self.show_pending_scan(ui, section) {
            return;
        }
        if !loaded {
            let on_drive = self.state.drive_not_scanned(section);
            let text = if self.state.is_stopped(section) {
                "The scan was stopped. Scan to see what is here."
            } else if let Some(text) = &on_drive {
                text
            } else {
                "Scan reads every file of 1 MB or more in Desktop, Documents, and Downloads, outside app bundles and Photos libraries, and compares the contents of files of the same size. Files kept only in iCloud are skipped, so nothing downloads. macOS may ask Dasypus for access to those folders the first time."
            };
            empty_state(ui, "Not scanned yet", text);
            return;
        }
        let order = self.order.clone();
        if order.is_empty() {
            if self.show_incomplete_scan(ui, section) {
                return;
            }
            let text = if self.state.filter[section.index()].is_empty() {
                self.state.nothing_found(section)
            } else {
                "No files match the filter. Clear it to see everything."
            };
            empty_state(ui, "Nothing to show", text);
            return;
        }

        let items = &self.state.duplicate_items;
        let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
        for (index, item) in items.iter().enumerate() {
            match groups.last_mut() {
                Some(group) if items[group.start].id == item.id => group.end = index + 1,
                _ => groups.push(index..index + 1),
            }
        }
        let movable = self.state.bulk_indices(&order);
        let mut all = self.state.all_ticked(&movable);
        let mut toggle = None;
        let mut toggle_all = false;
        let mut focus = None;
        let focused = self.state.focus_index();
        let home = &self.state.home;
        let rows = self.surface.fills().rows;
        if tick_box(
            ui,
            !movable.is_empty(),
            egui::Checkbox::new(&mut all, "Select all"),
        )
        .on_hover_text("Select every copy except the kept ones")
        .clicked()
        {
            toggle_all = true;
        }
        const ROW_HEIGHT: f32 = 30.0;
        let gap = ui.spacing().item_spacing.y;
        let lock_text = self.state.lock_text(section);
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut rest = order.as_slice();
            for group in groups {
                let first_row = order.len() - rest.len();
                let shown = rest.partition_point(|&index| index < group.end);
                let (indices, after) = rest.split_at(shown);
                rest = after;
                if indices.is_empty() {
                    continue;
                }
                let first = &items[group.start];
                let copies = group.len() as u64;
                let heading = ui.painter().layout(
                    format!(
                        "{} · {} each · {} copies · {} reclaimable",
                        first.name,
                        format_bytes(first.bytes),
                        copies,
                        format_bytes(first.bytes * (copies - 1))
                    ),
                    medium(14.0),
                    CHALK,
                    ui.available_width(),
                );
                let rows_top = 6.0 + heading.size().y + gap + 4.0;
                let height = rows_top + shown as f32 * (ROW_HEIGHT + gap) - gap;
                let size = Vec2::new(ui.available_width(), height);
                let (area, _) = ui.allocate_exact_size(size, Sense::hover());
                let arrow_row = self.arrow_row.and_then(|row| row.checked_sub(first_row));
                if let Some(row) = arrow_row.filter(|&row| row < shown) {
                    let row_top = area.top() + rows_top + row as f32 * (ROW_HEIGHT + gap);
                    let top = if row == 0 { area.top() } else { row_top };
                    ui.scroll_to_rect_animation(
                        Rect::from_x_y_ranges(area.x_range(), top..=row_top + ROW_HEIGHT),
                        None,
                        egui::style::ScrollAnimation::none(),
                    );
                }
                if !ui.is_rect_visible(area) {
                    continue;
                }
                let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(area));
                ui.add_space(6.0);
                ui.label(heading);
                ui.add_space(4.0);
                egui::Frame::new().fill(rows).show(ui, |ui| {
                    TableBuilder::new(ui)
                        .id_salt(("duplicates", group.start))
                        .vscroll(false)
                        .sense(Sense::CLICK)
                        .cell_layout(Layout::left_to_right(Align::Center))
                        .column(Column::exact(28.0))
                        .column(Column::remainder().at_least(200.0).clip(true))
                        .column(Column::exact(120.0))
                        .column(Column::exact(60.0))
                        .body(|body| {
                            body.rows(ROW_HEIGHT, indices.len(), |mut row| {
                                let index = indices[row.index()];
                                let item = &items[index];
                                row.set_selected(focused == Some(index));
                                let tickable = self.state.can_tick(index);
                                let is_kept = item.category == CleanCategory::KeptCopy;
                                let path = tilde_path(&item.path, home);
                                row.col(|ui| {
                                    let mut selected = item.selected;
                                    if tick_box(
                                        ui,
                                        tickable,
                                        egui::Checkbox::without_text(&mut selected),
                                    )
                                    .on_hover_text(format!("Select {path}"))
                                    .on_disabled_hover_text(if is_kept {
                                        "The kept copy never moves"
                                    } else {
                                        lock_text.as_deref().unwrap_or_default()
                                    })
                                    .clicked()
                                    {
                                        toggle = Some(index);
                                    }
                                });
                                row.col(|ui| {
                                    ui.label(RichText::new(&path).color(if tickable {
                                        CHALK
                                    } else {
                                        silt(ui)
                                    }));
                                });
                                row.col(|ui| {
                                    ui.label(
                                        RichText::new(local_date(item.modified)).color(silt(ui)),
                                    );
                                });
                                row.col(|ui| {
                                    if is_kept {
                                        ui.label(RichText::new("Kept").color(HEADLAMP));
                                    }
                                });
                                if row.response().clicked() {
                                    focus = Some(index);
                                }
                            });
                        });
                });
            }
        });
        if let Some(index) = toggle {
            self.state.toggle(index);
            self.state.set_focus(index);
        }
        if let Some(index) = focus {
            self.state.set_focus(index);
        }
        if toggle_all {
            self.state.toggle_all(&order);
        }
    }

    fn storage_page(&mut self, ui: &mut Ui) {
        page_heading(ui, Section::Storage);
        let mut measure = false;
        ui.horizontal(|ui| {
            let label = if self.state.breakdown.is_some() {
                "Measure again"
            } else {
                "Measure your files and more"
            };
            if ui
                .add_enabled(self.state.can_start(), egui::Button::new(label))
                .on_hover_text("Measures Desktop, Documents, Downloads, Movies, Music, Pictures, developer tools, device backups, Mail and Messages, and the Trash. macOS may ask for access to some folders.")
                .clicked()
            {
                measure = true;
            }
            if self.state.is_scanning(Section::Overview) {
                scan_bar(ui, self.state.progress, ui.available_width());
            }
        });
        ui.add_space(10.0);
        let Some(disk) = self.state.status.as_ref().and_then(|status| status.disk) else {
            empty_state(ui, "Reading the startup disk", "Sizes appear in a moment.");
            return;
        };
        let used = disk.total.saturating_sub(disk.available);
        let strata = storage_strata(&self.state, used, disk.available);
        let fills = self.surface.fills();
        let mut act = None;
        let mut toggle = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            act = self.storage_explorer(ui, &strata, false);
            ui.add_space(12.0);
            let focused = self.storage_focus;
            egui::Frame::new().fill(fills.rows).show(ui, |ui| {
                TableBuilder::new(ui)
                    .id_salt("storage")
                    .vscroll(false)
                    .sense(Sense::CLICK)
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::exact(14.0))
                    .column(Column::remainder().at_least(200.0).clip(true))
                    .column(Column::exact(96.0))
                    .column(Column::exact(64.0))
                    .header(26.0, |mut header| {
                        for label in ["", "Part", "Size", "Share"] {
                            header.col(|ui| {
                                ui.label(RichText::new(label).font(medium(12.5)).color(silt(ui)));
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(30.0, strata.len(), |mut row| {
                            let stratum = &strata[row.index()];
                            row.set_selected(focused == Some(stratum.part));
                            row.col(|ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(2),
                                    stratum.color,
                                );
                            });
                            row.col(|ui| {
                                ui.label(RichText::new(&stratum.label).color(CHALK));
                            });
                            row.col(|ui| {
                                ui.label(
                                    RichText::new(format_bytes(stratum.bytes)).font(medium(13.0)),
                                );
                            });
                            row.col(|ui| {
                                ui.label(
                                    RichText::new(percent(stratum.bytes, disk.total))
                                        .color(silt(ui)),
                                );
                            });
                            if row.response().clicked() {
                                toggle = Some(stratum.part);
                            }
                        });
                    });
            });
        });
        if let Some(part) = toggle {
            self.toggle_storage(part);
        }
        if let Some(act) = act {
            self.run_storage_act(act);
        }
        if measure {
            self.state.measure_storage();
        }
    }

    fn toggle_storage(&mut self, part: Part) {
        self.storage_focus = if self.storage_focus == Some(part) {
            None
        } else {
            Some(part)
        };
    }

    fn storage_explorer(
        &mut self,
        ui: &mut Ui,
        strata: &[Stratum],
        on_overview: bool,
    ) -> Option<StorageAct> {
        let open = self.storage_focus;
        let mut clicked = strata_bar(ui, strata, open);
        ui.add_space(8.0);
        clicked = strata_legend(ui, strata, open).or(clicked);
        if let Some(part) = clicked {
            self.toggle_storage(part);
        }
        let part = self.storage_focus?;
        ui.add_space(10.0);
        let act = egui::Frame::new()
            .fill(SEAM)
            .stroke(Stroke::new(1.0, SHALE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut act = self.storage_details(ui, part);
                if on_overview {
                    ui.add_space(8.0);
                    if ui.link("Open in Storage").clicked() {
                        act = Some(StorageAct::Go(Section::Storage));
                    }
                }
                act
            })
            .inner;
        ui.add_space(8.0);
        act
    }

    fn run_storage_act(&mut self, act: StorageAct) {
        match act {
            StorageAct::Disk(path) if self.state.can_start() => {
                self.state.select_section(Section::Disk);
                self.state.open_folder(path);
            }
            StorageAct::Disk(_) => {}
            StorageAct::Reveal(path) => {
                if let Err(error) = reveal_in_finder(&path) {
                    self.state.finder_failed(&path, &error);
                }
            }
            StorageAct::Open(path) => {
                if let Err(error) = open_in_finder(&path) {
                    self.state.finder_failed(&path, &error);
                }
            }
            StorageAct::Go(section) => self.state.select_section(section),
            StorageAct::Measure => self.state.measure_storage(),
        }
    }

    fn storage_details(&self, ui: &mut Ui, part: Part) -> Option<StorageAct> {
        use StorageAct as Act;
        let state = &self.state;
        let home = state.home.clone();
        let mut act = None;
        let entries = |wanted: StoragePart| -> Vec<(PathBuf, u64)> {
            state
                .breakdown
                .iter()
                .flat_map(|breakdown| &breakdown.entries)
                .chain(state.extras.iter().flat_map(|extras| &extras.trash_entries))
                .filter(|entry| entry.part == wanted)
                .take(15)
                .map(|entry| (entry.path.clone(), entry.size.bytes))
                .collect()
        };
        let path_rows = |ui: &mut Ui, rows: &[(PathBuf, u64)], reveal: bool| -> Option<Act> {
            let mut clicked = None;
            for (path, bytes) in rows {
                ui.horizontal(|ui| {
                    let link = ui
                        .add(
                            egui::Label::new(RichText::new(tilde_path(path, &home)).color(CHALK))
                                .truncate()
                                .sense(Sense::click()),
                        )
                        .on_hover_text(if reveal {
                            "Show in Finder"
                        } else {
                            "Open in the disk map"
                        });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format_bytes(*bytes)).small().color(silt(ui)));
                    });
                    if link.clicked() {
                        clicked = Some(if reveal || !path.is_dir() {
                            Act::Reveal(path.clone())
                        } else {
                            Act::Disk(path.clone())
                        });
                    }
                });
            }
            clicked
        };
        let names = |items: Vec<(String, u64)>, ui: &mut Ui| {
            for (name, bytes) in items {
                fact_row(ui, &name, bytes);
            }
        };
        match part {
            Part::MacOs => {
                inspector_title(ui, "macOS", "System volumes");
                ui.label("macOS keeps itself on separate volumes that are sealed and read-only. Nothing here can go to the Trash; updates replace it as a whole.");
                ui.add_space(10.0);
                if let Some(volumes) = &state.volumes {
                    names(volumes.macos_volumes.clone(), ui);
                }
            }
            Part::Applications => {
                inspector_title(ui, "Applications", "Largest first");
                let mut apps: Vec<_> = state
                    .app_items
                    .iter()
                    .map(|app| (app.name.clone(), app.bytes))
                    .collect();
                apps.sort_by_key(|app| std::cmp::Reverse(app.1));
                apps.truncate(12);
                names(apps, ui);
                ui.add_space(10.0);
                if ui.button("Review apps").clicked() {
                    act = Some(Act::Go(Section::Applications));
                }
            }
            Part::Files => {
                inspector_title(ui, "Your files", "Largest folders first");
                ui.label("Your own folders. The Photos library is left out, because reading it raises a privacy prompt; its size counts under System Data and other files.");
                ui.add_space(10.0);
                act = path_rows(ui, &entries(StoragePart::Files), false);
            }
            Part::Developer => {
                inspector_title(ui, "Developer tools", "Toolchains and Xcode data");
                if let Some(breakdown) = &state.breakdown {
                    let listed = developer_caches(state, &breakdown.developer_roots);
                    ui.label(format!(
                        "Xcode data, Rust and npm toolchains, and Homebrew. {} of caches inside these folders count under Caches and logs instead.",
                        format_bytes(listed)
                    ));
                }
                ui.add_space(10.0);
                act = path_rows(ui, &entries(StoragePart::Developer), false);
            }
            Part::Backups => {
                inspector_title(ui, "iPhone and iPad backups", "One folder per device");
                ui.label("To remove a backup, select the device in a Finder window's sidebar, then click Manage Backups.");
                ui.add_space(10.0);
                act = path_rows(ui, &entries(StoragePart::Backups), true);
            }
            Part::Mail => {
                inspector_title(ui, "Mail and Messages", "Messages and attachments");
                ui.label("Remove large attachments from inside Mail and Messages. Moving these folders breaks the apps.");
                ui.add_space(10.0);
                act = path_rows(ui, &entries(StoragePart::Mail), true);
            }
            Part::Installers => {
                inspector_title(ui, "Installer files", "Disk images and packages");
                if ui.button("Review installers").clicked() {
                    act = Some(Act::Go(Section::Installers));
                }
            }
            Part::Caches => {
                inspector_title(ui, "Caches and logs", "Largest first");
                let mut caches: Vec<_> = state
                    .clean_items
                    .iter()
                    .map(|item| (friendly_name(&item.name, &state.app_names), item.bytes))
                    .collect();
                caches.sort_by_key(|cache| std::cmp::Reverse(cache.1));
                caches.truncate(12);
                names(caches, ui);
                ui.add_space(10.0);
                if ui.button("Review caches").clicked() {
                    act = Some(Act::Go(Section::Clean));
                }
            }
            Part::Trash => {
                inspector_title(ui, "Trash", "Largest items first");
                ui.label("Items in the Trash still use space until you empty it. Dasypus never empties the Trash.");
                ui.add_space(10.0);
                act = path_rows(ui, &entries(StoragePart::Trash), true);
                ui.add_space(8.0);
                if ui.button("Open the Trash").clicked() {
                    act = Some(Act::Open(home.join(".Trash")));
                }
            }
            Part::Swap => {
                inspector_title(ui, "Swap and sleep image", "The VM volume");
                ui.label("macOS moves memory it is not using into swap files here, and keeps the sleep image here. It manages this space by itself.");
                if let Some(swap) = state.status.as_ref().and_then(|status| status.swap) {
                    ui.add_space(10.0);
                    fact(
                        ui,
                        "Swap in use",
                        &format!(
                            "{} of {}",
                            format_bytes(swap.used),
                            format_bytes(swap.total)
                        ),
                    );
                }
            }
            Part::Purgeable => {
                inspector_title(ui, "Purgeable", "macOS frees this by itself");
                ui.label("Space macOS gives back when it needs room. Most of it is Time Machine local snapshots: copies of the startup disk that macOS keeps between backups. Dasypus does not delete them.");
                ui.add_space(10.0);
                match state
                    .extras
                    .as_ref()
                    .and_then(|extras| extras.snapshots.as_ref())
                {
                    Some(names) if names.is_empty() => {
                        ui.label(RichText::new("No local snapshots right now.").color(silt(ui)));
                    }
                    Some(names) => {
                        ui.label(
                            RichText::new("Local snapshots")
                                .font(medium(13.0))
                                .color(silt(ui)),
                        );
                        for name in names {
                            ui.label(snapshot_label(name));
                        }
                    }
                    None => {
                        ui.label(
                            RichText::new("The snapshot list could not be read.").color(silt(ui)),
                        );
                    }
                }
            }
            Part::Rest => {
                if state.breakdown.is_none() {
                    inspector_title(ui, "Not measured yet", "Your files and the rest");
                    ui.label("This holds your own files and everything else Dasypus has not measured yet.");
                    ui.add_space(10.0);
                    if ui
                        .add_enabled(
                            state.can_start(),
                            egui::Button::new("Measure your files and more"),
                        )
                        .clicked()
                    {
                        act = Some(Act::Measure);
                    }
                } else {
                    inspector_title(ui, "System Data and other files", "What is left");
                    ui.label("Mostly app data and containers in your Library, the Photos library, iCloud files kept on this Mac, and logs and caches not in the list. Dasypus cannot read all of it without Full Disk Access.");
                    ui.add_space(10.0);
                    if ui.button("Open your Library in the disk map").clicked() {
                        act = Some(Act::Disk(home.join("Library")));
                    }
                }
            }
            Part::Free => {
                inspector_title(ui, "Free", "Ready to use");
                ui.label(
                    "Space free right now. When it runs low, macOS also frees the Purgeable space.",
                );
            }
        }
        act
    }

    fn inspector(&mut self, ui: &mut Ui) {
        let visible = !self.state.section.spec().list
            || self
                .state
                .focus_index()
                .is_some_and(|focus| self.order.contains(&focus));
        let state = &self.state;
        let Some(index) = state.focus_index().filter(|_| visible) else {
            ui.label(RichText::new("Details").font(condensed(20.0)));
            ui.add_space(6.0);
            ui.label(
                RichText::new("Click an item to see where it lives, how large it is, and what happens when it moves to Trash.")
                    .color(silt(ui)),
            );
            return;
        };
        let home = state.home.clone();
        let mut reveal: Option<PathBuf> = None;
        let mut toggle_data = false;
        let mut prune = false;
        let mut quit: Option<(Vec<i32>, QuitSignal)> = None;
        let buttons = if state.section == Section::Disk {
            DISK_BUTTONS
        } else {
            0.0
        };
        let facts = egui::ScrollArea::vertical().max_height(ui.available_height() - buttons);
        facts.show(ui, |ui| match state.section {
            section if section.spec().clean_items => {
                let item = &state.items(section).expect("list section")[index];
                let shown = if section == Section::Clean {
                    friendly_name(&item.name, &state.app_names)
                } else {
                    item.name.clone()
                };
                inspector_title(ui, &shown, item.category.label());
                if let Some(warning) = item.removal_warning() {
                    ui.label(RichText::new("What can stop working").font(medium(14.0)).color(ORE));
                    ui.label(warning);
                    ui.add_space(6.0);
                    ui.label("Leave this unchecked if you use these tools.");
                } else {
                    ui.label(RichText::new("What it is").font(medium(13.0)).color(silt(ui)));
                    ui.label(item.category.explanation());
                    if let Some(note) = &item.note {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Why it is listed").font(medium(13.0)).color(silt(ui)));
                        ui.label(note);
                    }
                }
                if item.category == CleanCategory::AiCacheInUse {
                    ui.add_space(8.0);
                    ui.label(RichText::new("In use").font(medium(13.0)).color(ORE));
                    ui.label("A program may be using this cache. Leave it in place or close the tool and scan again.");
                    let holders = if section == Section::AiLeftovers {
                        state.holders_for(index)
                    } else {
                        &[]
                    };
                    if !holders.is_empty() {
                        ui.add_space(4.0);
                    }
                    for holder in holders.iter().take(state::HOLDER_LINES) {
                        let (button, signal) = if state.is_still_running(holder) {
                            ("Force quit…", QuitSignal::Kill)
                        } else {
                            ("Quit…", QuitSignal::Term)
                        };
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled(state.can_start(), egui::Button::new(RichText::new(button).small()))
                                    .clicked()
                                {
                                    quit = Some((vec![holder.pid], signal));
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("{}  {}", holder.pid, holder.short))
                                                .small(),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                    }
                    if holders.len() > state::HOLDER_LINES {
                        ui.label(
                            RichText::new(format!("and {} more", holders.len() - state::HOLDER_LINES))
                                .small()
                                .color(silt(ui)),
                        );
                    }
                    if holders.len() > 1
                        && ui
                            .add_enabled(state.can_start(), egui::Button::new("Quit all…"))
                            .clicked()
                    {
                        quit = Some((
                            holders.iter().map(|holder| holder.pid).collect(),
                            QuitSignal::Term,
                        ));
                    }
                }
                if section == Section::AiLeftovers {
                    match state.prune_for(index) {
                        None => {}
                        Some(Ok(command)) => {
                            ui.add_space(8.0);
                            ui.label(RichText::new("Prune runs").font(medium(13.0)).color(silt(ui)));
                            ui.label(RichText::new(command.command_line()).monospace());
                            ui.label(
                                RichText::new(format!("{} removes only the entries it no longer needs. They do not go to the Trash.", command.tool))
                                    .color(silt(ui)),
                            );
                            if ui
                                .add_enabled(state.can_start(), egui::Button::new("Prune…"))
                                .clicked()
                            {
                                prune = true;
                            }
                        }
                        Some(Err(reason)) => {
                            ui.add_space(8.0);
                            ui.label(RichText::new("Prune").font(medium(13.0)).color(silt(ui)));
                            ui.label(RichText::new(format!("Not offered. {reason}")).color(silt(ui)));
                        }
                    }
                }
                ui.add_space(12.0);
                let size = if !item.complete && item.bytes == 0 {
                    "Unavailable: macOS did not let Dasypus read it".to_string()
                } else {
                    size_text(item.bytes, item.complete)
                };
                fact(ui, "Size", &size);
                fact(ui, "Changed", &age(item.modified));
                if shown != item.name {
                    fact(ui, "Folder name", &item.name);
                }
                fact(ui, "Location", &tilde_path(&item.path, &home));
                ui.add_space(10.0);
                if ui.button("Show in Finder").clicked() {
                    reveal = Some(item.path.clone());
                }
            }
            Section::Applications => {
                let app = &state.app_items[index];
                inspector_title(
                    ui,
                    &app.name,
                    &app
                        .version
                        .as_ref()
                        .map(|version| format!("Version {version}"))
                        .unwrap_or_else(|| "Version unknown".to_string()),
                );
                fact(ui, "Size", &size_text(app.bytes, app.complete));
                fact(ui, "Changed", &age(app.modified));
                fact(
                    ui,
                    "Bundle ID",
                    app.bundle_id.as_deref().unwrap_or("None found"),
                );
                fact(ui, "Location", &tilde_path(&app.path, &home));
                ui.add_space(12.0);
                ui.label(RichText::new("Uninstall moves").font(medium(13.0)).color(silt(ui)));
                ui.label(format!("{}  {}", app.name, format_bytes(app.bytes)));
                let related = related_app_data(&state.app_items, app);
                for entry in &related.paths {
                    ui.label(format!(
                        "{}  {}",
                        tilde_path(&entry.path, &home),
                        format_bytes(entry.bytes)
                    ));
                }
                if related.kept_shared {
                    ui.label(
                        RichText::new("Its caches and app data stay, because another installed copy uses them.")
                            .color(silt(ui)),
                    );
                } else if related.paths.is_empty() {
                    ui.label(RichText::new("No caches or logs were found for this app.").color(silt(ui)));
                }
                if !app.data.is_empty() && !related.kept_shared {
                    ui.add_space(10.0);
                    let total: u64 = app.data.iter().map(|data| data.bytes).sum();
                    let mut include = app.include_data;
                    let text = format!("Also move settings and app data ({})", format_bytes(total));
                    if tick_box(ui, true, egui::Checkbox::new(&mut include, text)).clicked() {
                        toggle_data = true;
                    }
                    if !app.include_data {
                        for data in &app.data {
                            ui.label(
                                RichText::new(tilde_path(&data.path, &home))
                                    .small()
                                    .color(silt(ui)),
                            );
                        }
                    }
                }
                ui.add_space(10.0);
                ui.label(RichText::new("Stays on your Mac").font(medium(13.0)).color(silt(ui)));
                ui.label(if app.include_data {
                    "Documents, app containers, and folders not named after this app's bundle ID."
                } else {
                    "Settings, documents, app containers, and other personal data."
                });
                ui.add_space(10.0);
                if ui.button("Show in Finder").clicked() {
                    reveal = Some(app.path.clone());
                }
            }
            Section::Disk => {
                let item = &state.disk_items[index];
                let total: u64 = state.disk_items.iter().map(|item| item.bytes).sum();
                inspector_title(
                    ui,
                    &item.name,
                    if item.is_directory { "Folder" } else { "File" },
                );
                fact(ui, "Size", &size_text(item.bytes, item.complete));
                fact(ui, "Share of folder", &percent(item.bytes, total));
                fact(ui, "Changed", &age(item.modified));
                fact(ui, "Location", &tilde_path(&item.path, &home));
                ui.add_space(12.0);
                if item.protected {
                    let reason = state.lock_text(Section::Disk).unwrap_or_else(|| {
                        "Protected. Dasypus does not move this item, because macOS or your own files depend on it.".to_string()
                    });
                    ui.label(RichText::new(reason).color(silt(ui)));
                }
                if ui.button("Show in Finder").clicked() {
                    reveal = Some(item.path.clone());
                }
            }
            Section::Homebrew => {
                let item = &state.homebrew[index];
                inspector_title(ui, &item.name, item.kind.label());
                ui.label(RichText::new("Why it is listed").font(medium(13.0)).color(silt(ui)));
                ui.label(&item.detail);
                ui.add_space(8.0);
                if let Some(reason) = &item.protected {
                    ui.label(RichText::new("Protected").font(medium(13.0)).color(silt(ui)));
                    ui.label(reason);
                    ui.label(
                        RichText::new("Dasypus never uninstalls this item.").color(silt(ui)),
                    );
                } else {
                    ui.label(RichText::new("Removal runs").font(medium(13.0)).color(silt(ui)));
                    ui.label(
                        RichText::new(dasypus::homebrew::command_line(&item.command()))
                            .monospace(),
                    );
                    ui.label(
                        RichText::new("An uninstall, not a move to the Trash. Install the item again with brew install to get it back.")
                            .color(silt(ui)),
                    );
                }
                ui.add_space(12.0);
                if item.bytes > 0 {
                    fact(ui, "Size", &format_bytes(item.bytes));
                }
                match item.paths.as_slice() {
                    [] => {}
                    [path] => fact(ui, "Location", &tilde_path(path, &home)),
                    paths => {
                        ui.label(
                            RichText::new(format!("{} paths", paths.len()))
                                .font(medium(13.0))
                                .color(silt(ui)),
                        );
                        for path in paths {
                            ui.label(RichText::new(tilde_path(path, &home)).small());
                        }
                    }
                }
            }
            Section::TerminalChats => {
                let chat = &state.chats[index];
                inspector_title(ui, &chat.name(), chat.tool.name());
                ui.label(RichText::new("What it is").font(medium(13.0)).color(silt(ui)));
                ui.label(match chat.state {
                    ChatState::Database => DATABASE_REASON,
                    _ => CleanCategory::TerminalChat.explanation(),
                });
                if chat.state == ChatState::InUse {
                    ui.add_space(8.0);
                    ui.label(RichText::new("In use").font(medium(13.0)).color(ORE));
                    ui.label("A file of this conversation changed in the last 10 minutes, or the tool still holds it open. It cannot be ticked.");
                }
                if let Some(note) = chat
                    .note
                    .as_deref()
                    .filter(|_| chat.state != ChatState::Database)
                {
                    ui.add_space(8.0);
                    ui.label(RichText::new(note).color(silt(ui)));
                }
                ui.add_space(12.0);
                if !chat.project.is_empty() {
                    fact(ui, "Project", &chat.project);
                }
                fact(ui, "Started", &state::local_date(chat.started));
                fact(
                    ui,
                    "Last changed",
                    &format!("{} ({})", state::local_date(chat.changed), age(chat.changed)),
                );
                fact(ui, "Size", &size_text(chat.bytes, chat.complete));
                if chat.paths.is_empty() {
                    fact(ui, "Location", &tilde_path(&chat.main, &home));
                } else {
                    ui.label(RichText::new("Moves to Trash").font(medium(13.0)).color(silt(ui)));
                    for item in &chat.paths {
                        ui.label(
                            RichText::new(format!(
                                "{}  {}",
                                tilde_path(&item.path, &home),
                                format_bytes(item.bytes)
                            ))
                            .small(),
                        );
                    }
                }
                ui.add_space(10.0);
                if ui.button("Show in Finder").clicked() {
                    reveal = Some(chat.main.clone());
                }
            }
            _ => {}
        });
        if toggle_data {
            self.state.toggle_app_data(index);
        }
        if prune {
            self.state.review_prune();
            self.focus_cancel = true;
        }
        if let Some((pids, signal)) = quit {
            self.state.review_quit(&pids, signal);
            self.focus_cancel = true;
        }
        if self.state.section == Section::Disk {
            if let Some(index) = self.state.focus_index() {
                let item = &self.state.disk_items[index];
                let (path, is_directory, protected) =
                    (item.path.clone(), item.is_directory, item.protected);
                ui.add_space(8.0);
                if is_directory
                    && ui
                        .add_enabled(self.state.can_start(), egui::Button::new("Open folder"))
                        .clicked()
                {
                    self.state.open_folder(path);
                }
                let trash =
                    egui::Button::new(RichText::new("Move this item to Trash…").color(BEDROCK))
                        .fill(ORE);
                if ui
                    .add_enabled(!protected && self.state.can_start(), trash)
                    .clicked()
                {
                    self.state.review_focused_disk_item();
                    self.focus_cancel = true;
                }
            }
        }
        if let Some(path) = reveal {
            if let Err(error) = reveal_in_finder(&path) {
                self.state.finder_failed(&path, &error);
            }
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let errors = &self.state.scan_errors[self.state.section.index()];
                if !errors.is_empty()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new(plural(
                                    errors.len(),
                                    "unreadable location",
                                    "unreadable locations",
                                ))
                                .small(),
                            )
                            .frame(false),
                        )
                        .on_hover_text("Show the locations the last scan could not read")
                        .clicked()
                {
                    self.state.notice = Some(state::Notice {
                        title: "Locations that could not be read".to_string(),
                        lines: errors.clone(),
                    });
                }
                if let Some(busy) = self.state.busy.clone() {
                    if !busy.mutating
                        && ui
                            .small_button("Stop")
                            .on_hover_text("Stop this scan (Esc)")
                            .clicked()
                    {
                        self.state.cancel_scan();
                    }
                    if !busy.mutating {
                        scan_bar(ui, self.state.progress, 200.0);
                    }
                    ui.label(RichText::new(&busy.label).color(if busy.mutating {
                        ORE
                    } else {
                        HEADLAMP
                    }));
                    if busy.mutating {
                        ui.add(egui::Spinner::new().size(14.0).color(HEADLAMP));
                    }
                }
                let message = &self.state.message;
                let color = if message.is_error() { FLARE } else { silt(ui) };
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(message.text()).color(color)).truncate());
                });
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(confirmation) = self.state.confirmation.clone() {
            let mut cancel = false;
            let mut accept = false;
            let warning = match &confirmation.action {
                state::PendingAction::Homebrew(_) => Some(state::HOMEBREW_WARNING.to_string()),
                state::PendingAction::Prune(command) => Some(command.warning()),
                state::PendingAction::Quit(state::QuitStep::Warning, _) => {
                    Some(state::QUIT_WARNING.to_string())
                }
                state::PendingAction::Quit(state::QuitStep::Confirm, _) => Some(format!(
                    "Dasypus sends SIGTERM to each one and waits up to {} seconds for it to end.",
                    QUIT_WAIT.as_secs()
                )),
                state::PendingAction::Quit(state::QuitStep::Force, _) => {
                    Some(state::FORCE_QUIT_WARNING.to_string())
                }
                _ => None,
            };
            let quit = match &confirmation.action {
                state::PendingAction::Quit(step, _) => Some(*step),
                _ => None,
            };
            let cache_warnings = match &confirmation.action {
                state::PendingAction::Items(_, warnings) if !warnings.is_empty() => Some(warnings),
                _ => None,
            };
            let uninstall = warning.is_some() && quit != Some(state::QuitStep::Warning);
            let accent = if uninstall || cache_warnings.is_some() {
                FLARE
            } else {
                ORE
            };
            let modal = egui::Modal::new(Id::unique("confirm"))
                .backdrop_color(Color32::from_black_alpha(150))
                .frame(
                    egui::Frame::new()
                        .fill(SEAM)
                        .stroke(Stroke::new(1.0, accent.gamma_multiply(0.6)))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(24)),
                )
                .show(ctx, |ui| {
                    ui.set_width(520.0);
                    ui.label(RichText::new(&confirmation.title).font(condensed(26.0)));
                    if cache_warnings.is_some() {
                        ui.label(
                            RichText::new("Moving these files can break your AI tools.")
                                .font(medium(16.0))
                                .color(ORE),
                        );
                        ui.label("Cancel to keep them. If a tool stops working, use Put Back in the Trash before you empty it.");
                        ui.add_space(6.0);
                    }
                    let total: u64 = confirmation.moves.iter().map(|(_, bytes)| bytes).sum();
                    if let Some(warning) = &warning {
                        ui.label(RichText::new(warning).font(medium(14.0)).color(CHALK));
                        ui.add_space(6.0);
                        let lead = if let Some(step) = quit {
                            match step {
                                state::QuitStep::Warning => "Dasypus asks these processes to quit:",
                                state::QuitStep::Confirm => "These processes get SIGTERM:",
                                state::QuitStep::Force => "This process gets SIGKILL:",
                            }
                            .to_string()
                        } else if matches!(confirmation.action, state::PendingAction::Prune(_)) {
                            format!(
                                "The cache holds {} now. This command runs:",
                                format_bytes(total)
                            )
                        } else {
                            format!(
                                "{} in total. These commands run, in this order:",
                                format_bytes(total)
                            )
                        };
                        ui.label(RichText::new(lead).color(silt(ui)));
                    } else {
                        let (one, many) = match confirmation.action {
                            state::PendingAction::Chats(_) => ("conversation", "conversations"),
                            _ => ("location", "locations"),
                        };
                        let count = confirmation.moves.len();
                        let mut summary =
                            format!("{} in {}.", format_bytes(total), plural(count, one, many));
                        if cache_warnings.is_none() {
                            let them = if count == 1 { "it" } else { "them" };
                            summary.push_str(&format!(
                                " You can put {them} back from the Trash until you empty it."
                            ));
                        }
                        ui.label(RichText::new(summary).color(silt(ui)));
                    }
                    ui.add_space(12.0);
                    egui::Frame::new()
                        .fill(BEDROCK)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for (path, bytes) in &confirmation.moves {
                                        let steps: &[String] = match &confirmation.action {
                                            state::PendingAction::Homebrew(items) => items
                                                .iter()
                                                .find(|item| {
                                                    dasypus::homebrew::command_line(&item.command())
                                                        == *path
                                                })
                                                .map_or(&[], |item| item.uninstall_steps.as_slice()),
                                            state::PendingAction::Prune(_)
                                            | state::PendingAction::Quit(..) => {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(path).small().monospace(),
                                                    )
                                                    .wrap(),
                                                );
                                                continue;
                                            }
                                            _ => &[],
                                        };
                                        ui.horizontal(|ui| {
                                            ui.with_layout(
                                                Layout::right_to_left(Align::TOP),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format_bytes(*bytes))
                                                            .small()
                                                            .color(silt(ui)),
                                                    );
                                                    ui.with_layout(
                                                        Layout::left_to_right(Align::TOP),
                                                        |ui| {
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(path).small(),
                                                                )
                                                                .wrap(),
                                                            );
                                                        },
                                                    );
                                                },
                                            );
                                        });
                                        if let Some(reason) = cache_warnings.and_then(|warnings| warnings.get(path)) {
                                            ui.label(RichText::new(reason).color(ORE));
                                            ui.add_space(6.0);
                                        }
                                        for step in steps {
                                            ui.label(
                                                RichText::new(format!("also {step}"))
                                                    .small()
                                                    .color(silt(ui)),
                                            );
                                        }
                                    }
                                });
                        });
                    ui.add_space(10.0);
                    for note in &confirmation.notes {
                        ui.label(RichText::new(note).small().color(silt(ui)));
                    }
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let trash = egui::Button::new(
                                RichText::new(&confirmation.button).color(BEDROCK),
                            )
                            .fill(accent);
                            if ui.add(trash).clicked() {
                                accept = true;
                            }
                            let cancel_button = ui.button("Cancel");
                            if self.focus_cancel {
                                cancel_button.request_focus();
                                self.focus_cancel = false;
                            }
                            if cancel_button.clicked() {
                                cancel = true;
                            }
                        });
                    });
                });
            let keyed =
                ctx.input(|input| input.key_pressed(Key::Escape) || input.key_pressed(Key::Enter));
            if cancel || keyed || modal.should_close() {
                self.state.cancel_confirmation();
            } else if accept {
                self.state.accept_confirmation();
                if self.state.confirmation.is_some() {
                    self.focus_cancel = true;
                }
            }
        }

        if let Some(notice) = self.state.notice.clone() {
            let modal = egui::Modal::new(Id::unique("notice"))
                .backdrop_color(Color32::from_black_alpha(150))
                .frame(
                    egui::Frame::new()
                        .fill(SEAM)
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(24)),
                )
                .show(ctx, |ui| {
                    ui.set_width(520.0);
                    ui.label(RichText::new(&notice.title).font(condensed(24.0)));
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for line in &notice.lines {
                                ui.label(RichText::new(line).small());
                            }
                        });
                    ui.add_space(14.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.button("Close").clicked()
                    })
                    .inner
                });
            if modal.inner || modal.should_close() {
                self.state.notice = None;
            }
        }
    }
}

impl eframe::App for Dasypus {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.answer_close_request(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Part {
    MacOs,
    Applications,
    Files,
    Developer,
    Backups,
    Mail,
    Installers,
    Caches,
    Trash,
    Swap,
    Purgeable,
    Rest,
    Free,
}

enum StorageAct {
    Disk(PathBuf),
    Reveal(PathBuf),
    Open(PathBuf),
    Go(Section),
    Measure,
}

struct Stratum {
    part: Part,
    label: String,
    bytes: u64,
    items: Option<u64>,
    color: Color32,
}

fn developer_caches(state: &State, roots: &[PathBuf]) -> u64 {
    state
        .clean_items
        .iter()
        .filter(|item| roots.iter().any(|root| item.path.starts_with(root)))
        .map(|item| item.bytes)
        .sum()
}

fn storage_strata(state: &State, used: u64, available: u64) -> Vec<Stratum> {
    let total = |items: &[CleanItem]| items.iter().map(|item| item.bytes).sum::<u64>();
    let counted = |items: &[CleanItem]| listed_items(items.iter().map(|item| item.items));
    let mut parts: Vec<(Part, &str, u64, Option<u64>, usize)> = Vec::new();
    if let Some(volumes) = &state.volumes {
        parts.push((Part::MacOs, "macOS", volumes.macos, None, 8));
    }
    if state.is_loaded(Section::Applications) {
        let apps = state.app_items.iter().map(|app| app.bytes).sum();
        let items = listed_items(state.app_items.iter().map(|app| app.items));
        parts.push((Part::Applications, "Applications", apps, items, 0));
    }
    match &state.breakdown {
        Some(breakdown) => {
            let files = breakdown.files;
            parts.push((Part::Files, "Your files", files.bytes, files.items, 2));
            let listed = developer_caches(state, &breakdown.developer_roots);
            parts.push((
                Part::Developer,
                "Developer tools",
                breakdown.developer.bytes.saturating_sub(listed),
                None,
                3,
            ));
            if let Some(backups) = breakdown.backups {
                parts.push((
                    Part::Backups,
                    "iPhone and iPad backups",
                    backups.bytes,
                    backups.items,
                    4,
                ));
            }
            if let Some(mail) = breakdown.mail {
                parts.push((Part::Mail, "Mail and Messages", mail.bytes, mail.items, 5));
            }
        }
        None if state.is_loaded(Section::Installers)
            && state.place(Section::Installers).is_none() =>
        {
            let installers = total(&state.installer_items);
            let items = counted(&state.installer_items);
            parts.push((Part::Installers, "Installer files", installers, items, 2));
        }
        None => {}
    }
    if state.is_loaded(Section::Clean) {
        parts.push((
            Part::Caches,
            "Caches and logs",
            total(&state.clean_items),
            counted(&state.clean_items),
            1,
        ));
    }
    if let Some(trash) = state.extras.as_ref().and_then(|extras| extras.trash) {
        parts.push((Part::Trash, "Trash", trash.bytes, trash.items, 6));
    }
    if let Some(volumes) = &state.volumes {
        parts.push((Part::Swap, "Swap and sleep image", volumes.vm, None, 9));
        if let Some(purgeable) = volumes.purgeable {
            parts.push((
                Part::Purgeable,
                "Purgeable: Time Machine snapshots and other space macOS frees by itself",
                purgeable,
                None,
                7,
            ));
        }
    }
    let measured: u64 = parts.iter().map(|(_, _, bytes, _, _)| bytes).sum();
    let mut strata: Vec<Stratum> = parts
        .into_iter()
        .filter(|(_, _, bytes, _, _)| *bytes > 0)
        .map(|(part, label, bytes, items, color)| Stratum {
            part,
            label: label.to_string(),
            bytes,
            items,
            color: STRATA[color],
        })
        .collect();
    let rest = if state.breakdown.is_some() {
        "System Data and other files"
    } else {
        "Your files, System Data and everything else (not measured yet)"
    };
    strata.push(Stratum {
        part: Part::Rest,
        label: rest.to_string(),
        bytes: used.saturating_sub(measured),
        items: None,
        color: RIDGE,
    });
    strata.push(Stratum {
        part: Part::Free,
        label: "Free".to_string(),
        bytes: available,
        items: None,
        color: SHALE.gamma_multiply(0.6),
    });
    strata
}

fn search_row(
    state: &State,
    section: Section,
    detail: &str,
    find: &'static str,
    review: &'static str,
) -> (Section, String, &'static str) {
    if state.is_first_scan(section) {
        return (section, SCANNING.to_string(), review);
    }
    match state.items(section).filter(|_| state.is_loaded(section)) {
        Some(items) => (
            section,
            format!(
                "{} found{}, {}{}",
                plural(items.len(), "item", "items"),
                on_place(state, section),
                format_bytes(items.iter().map(|item| item.bytes).sum()),
                in_items(listed_items(items.iter().map(|item| item.items)))
            ),
            review,
        ),
        None => (section, format!("{detail} Not scanned yet."), find),
    }
}

fn clean_rows(
    items: &[CleanItem],
    app_names: &HashMap<String, String>,
    home: &Path,
) -> Vec<(usize, String, u64, Option<SystemTime>, String)> {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            (
                index,
                friendly_name(&item.name, app_names),
                item.bytes,
                item.modified,
                tilde_path(&item.path, home),
            )
        })
        .collect()
}

fn friendly_name(folder: &str, app_names: &HashMap<String, String>) -> String {
    if let Some(name) = app_names.get(&folder.to_lowercase()) {
        return name.clone();
    }
    let parts: Vec<&str> = folder.split('.').collect();
    let reverse_dns = parts.len() >= 3
        && ["com", "org", "io", "net", "app", "dev", "co", "us"]
            .contains(&parts[0].to_ascii_lowercase().as_str())
        && parts
            .iter()
            .all(|part| !part.is_empty() && !part.contains(' '));
    if !reverse_dns {
        return folder.to_string();
    }
    let capital = |word: &str| {
        let mut chars = word.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect::<String>())
            .unwrap_or_default()
    };
    let vendor = parts[1];
    let product = parts[parts.len() - 1];
    if vendor.eq_ignore_ascii_case("apple") || vendor.eq_ignore_ascii_case(product) {
        capital(product)
    } else {
        format!("{} {}", capital(vendor), capital(product))
    }
}

fn cache_warning_banner(ui: &mut Ui) {
    ui.label(
        RichText::new("Clearing some caches can break AI agents.")
            .font(medium(15.0))
            .color(ORE),
    );
    ui.label("Select all skips flagged folders. Click “May break tools” or “Check contents” to see why. Leave the folder unchecked to keep it.");
}

fn cache_explainer(ui: &mut Ui) {
    egui::Frame::new()
        .fill(SEAM)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            cache_warning_banner(ui);
            ui.add_space(8.0);
            ui.columns(2, |columns| {
                for (ui, (question, answer)) in columns.iter_mut().zip([
                    (
                        "What is a cache?",
                        "Apps keep files here for reuse. Some install browsers, tools or AI models here.",
                    ),
                    (
                        "What is a log?",
                        "A record of what an app did. Keep logs you need for troubleshooting.",
                    ),
                ]) {
                    // Columns justify text by default; keep it ragged-right.
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.label(RichText::new(question).font(medium(14.5)).color(CHALK));
                        ui.label(RichText::new(answer).color(silt(ui)));
                    });
                }
            });
        });
    ui.add_space(14.0);
}

fn page_heading(ui: &mut Ui, section: Section) {
    heading(ui, section, section.spec().description);
}

fn heading(ui: &mut Ui, section: Section, description: &str) {
    ui.label(
        RichText::new(section.spec().title)
            .font(condensed(32.0))
            .color(CHALK),
    );
    ui.label(RichText::new(description).color(silt(ui)));
    ui.add_space(14.0);
}

fn tick_box(ui: &mut Ui, enabled: bool, tick_box: egui::Checkbox<'_>) -> egui::Response {
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, SILT);
        ui.add_enabled(enabled, tick_box)
    })
    .inner
}

fn row_name(ui: &mut Ui, name: RichText) -> egui::Response {
    ui.add(egui::Label::new(name).sense(Sense::click()))
}

fn following(table: TableBuilder<'_>, row: Option<usize>) -> TableBuilder<'_> {
    match row {
        Some(row) => table.animate_scrolling(false).scroll_to_row(row, None),
        None => table,
    }
}

fn nav_row(ui: &mut Ui, title: &str, hint: &str, active: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
    let painter = ui.painter();
    if active {
        painter.rect_filled(rect, CornerRadius::same(5), BEDROCK);
        painter.rect_filled(
            Rect::from_min_size(rect.min + Vec2::new(0.0, 5.0), Vec2::new(3.0, 18.0)),
            CornerRadius::same(2),
            HEADLAMP,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, CornerRadius::same(5), SHALE.gamma_multiply(0.6));
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(5),
            Stroke::new(1.0, HEADLAMP),
            StrokeKind::Inside,
        );
    }
    painter.text(
        Pos2::new(rect.left() + 14.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        if active {
            medium(14.5)
        } else {
            egui::FontId::proportional(14.5)
        },
        if active { CHALK } else { silt(ui) },
    );
    if !hint.is_empty() {
        painter.text(
            Pos2::new(rect.right() - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            hint,
            egui::FontId::proportional(12.0),
            silt(ui),
        );
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    response
}

fn draw_nested<'a>(
    painter: &egui::Painter,
    nested: &'a [DiskNested],
    folder_bytes: u64,
    area: Rect,
    base: Color32,
    depth: u8,
    pointer: Option<Pos2>,
) -> Option<&'a DiskNested> {
    if area.width() < 24.0 || area.height() < 18.0 {
        return None;
    }
    let weights: Vec<u64> = nested.iter().map(|item| item.bytes).collect();
    let shown = weights
        .iter()
        .fold(0_u64, |total, bytes| total.saturating_add(*bytes));
    let covered = Rect::from_min_size(
        area.min,
        Vec2::new(area.width(), area.height() * ratio(shown, folder_bytes)),
    );
    let mut hovered = None;
    for (tile, item) in treemap::layout(&weights, covered).iter().zip(nested) {
        if !tile.is_positive() || tile.width() < 3.0 || tile.height() < 3.0 {
            continue;
        }
        let inner = tile.shrink(0.5);
        let under_pointer = pointer.is_some_and(|pos| inner.contains(pos));
        let fill = base.lerp_to_gamma(BEDROCK, 0.22 * f32::from(depth));
        painter.rect_filled(
            inner,
            CornerRadius::same(2),
            if under_pointer {
                fill.lerp_to_gamma(CHALK, 0.18)
            } else {
                fill
            },
        );
        painter.rect_stroke(
            inner,
            CornerRadius::same(2),
            Stroke::new(1.0, BEDROCK.gamma_multiply(0.55)),
            StrokeKind::Inside,
        );
        if under_pointer {
            hovered = Some(item);
        }
        let labelled = tile.width() > 58.0 && tile.height() > 20.0;
        if labelled {
            painter.text(
                inner.min + Vec2::new(5.0, 3.0),
                Align2::LEFT_TOP,
                elide(&item.name, inner.width() - 10.0, 7.0),
                egui::FontId::proportional(11.5),
                CHALK,
            );
        }
        if depth < 2 && !item.nested.is_empty() {
            let inside = Rect::from_min_max(
                inner.min + Vec2::new(2.0, if labelled { 19.0 } else { 2.0 }),
                inner.max - Vec2::splat(2.0),
            );
            let found = draw_nested(
                painter,
                &item.nested,
                item.bytes,
                inside,
                base,
                depth + 1,
                pointer,
            );
            hovered = found.or(hovered);
        }
    }
    hovered
}

const NAVIGATION_FOOTER: f32 = 56.0;
const DISK_BUTTONS: f32 = 98.0;
const BAR_HEIGHT: f32 = 24.0;
const BAR_GAP: f32 = 2.0;

fn strata_bar(ui: &mut Ui, strata: &[Stratum], open: Option<Part>) -> Option<Part> {
    let shown: Vec<&Stratum> = strata.iter().filter(|stratum| stratum.bytes > 0).collect();
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), BAR_HEIGHT), Sense::hover());
    let sum: u64 = shown.iter().map(|stratum| stratum.bytes).sum();
    let gaps = BAR_GAP * shown.len().saturating_sub(1) as f32;
    let room = (rect.width() - gaps).max(0.0);
    let round = (BAR_HEIGHT / 2.0) as u8;
    let last = shown.len().saturating_sub(1);
    let mut x = rect.left();
    let mut clicked = None;
    for (index, stratum) in shown.iter().enumerate() {
        let width = room * ratio(stratum.bytes, sum);
        let segment = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(width, BAR_HEIGHT));
        x += width + BAR_GAP;
        let selected = open == Some(stratum.part);
        let size = format_bytes(stratum.bytes);
        let response = ui
            .interact(
                segment,
                ui.scope_id().with(("storage-segment", stratum.part)),
                Sense::click(),
            )
            .on_hover_text(format!("{}\n{size}", stratum.label));
        response.widget_info(|| {
            WidgetInfo::selected(
                Role::DisclosureTriangle,
                true,
                selected,
                format!("{}: {size}", stratum.label),
            )
        });
        let left = if index == 0 { round } else { 0 };
        let right = if index == last { round } else { 0 };
        let corners = CornerRadius {
            nw: left,
            sw: left,
            ne: right,
            se: right,
        };
        let color = if response.hovered() || response.has_focus() {
            stratum.color.lerp_to_gamma(Color32::WHITE, 0.22)
        } else {
            stratum.color
        };
        let painter = ui.painter();
        painter.rect_filled(segment, corners, color);
        if selected {
            painter.rect_stroke(
                segment,
                corners,
                Stroke::new(2.0, HEADLAMP),
                StrokeKind::Inside,
            );
        }
        if response.has_focus() {
            painter.rect_stroke(
                segment.expand(1.0),
                corners,
                Stroke::new(1.0, CHALK),
                StrokeKind::Outside,
            );
        }
        if response.clicked() {
            clicked = Some(stratum.part);
        }
    }
    clicked
}

fn strata_legend(ui: &mut Ui, strata: &[Stratum], open: Option<Part>) -> Option<Part> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
        let body = TextStyle::Body.resolve(ui.style());
        let small = TextStyle::Small.resolve(ui.style());
        for stratum in strata.iter().filter(|stratum| stratum.bytes > 0) {
            let selected = open == Some(stratum.part);
            let name = ui
                .painter()
                .layout_no_wrap(stratum.label.clone(), body.clone(), CHALK);
            let size =
                ui.painter()
                    .layout_no_wrap(format_bytes(stratum.bytes), medium(13.0), silt(ui));
            let items = stratum.items.map(|items| {
                ui.painter()
                    .layout_no_wrap(items_text(items), small.clone(), silt(ui))
            });
            let dot = 10.0;
            let pad = 8.0;
            let items_width = items.as_ref().map_or(0.0, |items| 7.0 + items.size().x);
            let width = pad + dot + 7.0 + name.size().x + 7.0 + size.size().x + items_width + pad;
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click());
            response.widget_info(|| {
                let mut info =
                    WidgetInfo::selected(Role::DisclosureTriangle, true, selected, &stratum.label);
                info.current_text_value = Some(match stratum.items {
                    Some(items) => {
                        format!("{}, {}", format_bytes(stratum.bytes), items_text(items))
                    }
                    None => format_bytes(stratum.bytes),
                });
                info
            });
            let painter = ui.painter();
            let corners = CornerRadius::same(6);
            if selected {
                painter.rect(
                    rect,
                    corners,
                    HEADLAMP.gamma_multiply(0.18),
                    Stroke::new(1.0, HEADLAMP),
                    StrokeKind::Inside,
                );
            } else if response.hovered() {
                painter.rect_filled(rect, corners, RIDGE.gamma_multiply(0.6));
            }
            if response.has_focus() {
                painter.rect_stroke(rect, corners, Stroke::new(1.0, CHALK), StrokeKind::Inside);
            }
            let center_y = rect.center().y;
            let dot_center = Pos2::new(rect.left() + pad + dot / 2.0, center_y);
            painter.circle_filled(dot_center, dot / 2.0, stratum.color);
            if stratum.part == Part::Free {
                painter.circle_stroke(dot_center, dot / 2.0 - 0.5, Stroke::new(1.0, silt(ui)));
            }
            let name_x = rect.left() + pad + dot + 7.0;
            let name_height = name.size().y;
            let size_height = size.size().y;
            let size_x = name_x + name.size().x + 7.0;
            painter.galley(Pos2::new(name_x, center_y - name_height / 2.0), name, CHALK);
            let items_x = size_x + size.size().x + 7.0;
            painter.galley(
                Pos2::new(size_x, center_y - size_height / 2.0),
                size,
                silt(ui),
            );
            if let Some(items) = items {
                let items_height = items.size().y;
                painter.galley(
                    Pos2::new(items_x, center_y - items_height / 2.0),
                    items,
                    silt(ui),
                );
            }
            if response.clicked() {
                clicked = Some(stratum.part);
            }
        }
    });
    clicked
}

fn metric(ui: &mut Ui, label: &str, value: &str, detail: &str, share: f32, color: Color32) {
    ui.label(RichText::new(label).color(silt(ui)));
    ui.horizontal(|ui| {
        ui.label(RichText::new(value).font(condensed(38.0)));
        ui.label(RichText::new(detail).color(silt(ui)));
    });
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(5), SEAM);
    ui.painter().rect_filled(
        Rect::from_min_size(
            rect.min,
            Vec2::new(rect.width() * share.clamp(0.0, 1.0), rect.height()),
        ),
        CornerRadius::same(5),
        color,
    );
    ui.label(
        RichText::new(format!("{:.0}%", share * 100.0))
            .small()
            .color(silt(ui)),
    );
    ui.add_space(16.0);
}

fn figure(ui: &mut Ui, label: &str, value: &str, detail: &str) {
    ui.label(RichText::new(label).color(silt(ui)));
    ui.label(RichText::new(value).font(condensed(38.0)));
    ui.label(RichText::new(detail).small().color(silt(ui)));
}

fn chat_scan_text() -> String {
    let names: Vec<&str> = ChatTool::ALL
        .into_iter()
        .filter(|tool| tool.is_movable())
        .map(ChatTool::name)
        .collect();
    let list = match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    };
    format!("Scan reads the conversation folders of {list} in your home folder. It reads names, dates, sizes and titles, never what was said.")
}

fn empty_state(ui: &mut Ui, title: &str, text: &str) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.set_max_width(440.0);
        ui.label(RichText::new(title).font(condensed(22.0)).color(CHALK));
        ui.add_space(4.0);
        ui.label(RichText::new(text).color(silt(ui)));
    });
}

fn inspector_title(ui: &mut Ui, name: &str, kind: &str) {
    ui.add(egui::Label::new(RichText::new(name).font(condensed(22.0))).wrap());
    ui.label(RichText::new(kind).color(HEADLAMP));
    ui.add_space(12.0);
}

fn fact(ui: &mut Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).small().color(silt(ui)));
    ui.add(egui::Label::new(value).wrap());
    ui.add_space(6.0);
}

fn scan_bar(ui: &mut Ui, progress: state::ScanProgress, width: f32) {
    let checked = format!("{} checked", grouped(progress.checked));
    let text = match progress.fraction {
        Some(fraction) => format!("{:.0}%   {checked}", fraction * 100.0),
        None if progress.checked == 0 => "Starting…".to_string(),
        None => checked,
    };
    ui.add(
        egui::ProgressBar::new(progress.fraction.unwrap_or(0.0))
            .desired_width(width)
            .fill(HEADLAMP.gamma_multiply(0.55))
            .animate(progress.fraction.is_none())
            .text(RichText::new(text).small().color(CHALK)),
    );
}

fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn items_text(count: u64) -> String {
    if count == 1 {
        return "1 file or folder".to_string();
    }
    let number = if count >= 1_000_000 {
        let tenths = (count + 50_000) / 100_000;
        match tenths % 10 {
            0 => format!("{} million", grouped(tenths / 10)),
            tenth => format!("{}.{tenth} million", grouped(tenths / 10)),
        }
    } else {
        grouped(count)
    };
    format!("{number} files and folders")
}

fn listed_items(counts: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    counts
        .into_iter()
        .sum::<Option<u64>>()
        .filter(|&count| count > 0)
}

fn in_items(count: Option<u64>) -> String {
    count.map_or_else(String::new, |count| format!(" in {}", items_text(count)))
}

fn size_text(bytes: u64, complete: bool) -> String {
    if complete {
        format_bytes(bytes)
    } else {
        format!(
            "At least {} (some files could not be read)",
            format_bytes(bytes)
        )
    }
}

fn ratio(part: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (part as f64 / total as f64) as f32
    }
}

fn percent(part: u64, total: u64) -> String {
    let share = ratio(part, total) * 100.0;
    if part > 0 && share < 1.0 {
        "<1%".to_string()
    } else {
        format!("{share:.0}%")
    }
}

fn elide(text: &str, width: f32, char_width: f32) -> String {
    let max = (width / char_width).floor() as usize;
    if text.chars().count() <= max || max < 2 {
        return text.to_string();
    }
    let kept: String = text.chars().take(max - 1).collect();
    format!("{kept}…")
}

fn duration(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else {
        format!("{hours}h {minutes}m")
    }
}

fn clock(when: SystemTime) -> String {
    let seconds = when
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut parts = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: localtime_r writes a complete tm into the provided buffer.
    let ok = unsafe { !libc::localtime_r(&seconds, parts.as_mut_ptr()).is_null() };
    if !ok {
        return String::new();
    }
    let parts = unsafe { parts.assume_init() };
    format!("{:02}:{:02}", parts.tm_hour, parts.tm_min)
}

fn snapshot_label(name: &str) -> String {
    let labelled = name
        .strip_prefix("com.apple.TimeMachine.")
        .and_then(|rest| rest.split(".local").next())
        .filter(|stamp| stamp.len() == 17 && stamp.as_bytes()[10] == b'-')
        .and_then(|stamp| {
            Some(format!(
                "{} {}:{}:{}",
                stamp.get(..10)?,
                stamp.get(11..13)?,
                stamp.get(13..15)?,
                stamp.get(15..17)?
            ))
        });
    labelled.unwrap_or_else(|| name.to_string())
}

fn fact_row(ui: &mut Ui, name: &str, bytes: u64) {
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(name).color(CHALK)).truncate());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(format_bytes(bytes)).small().color(silt(ui)));
        });
    });
}

fn hidden_crumbs(widths: &[f32], ellipsis: f32, available: f32) -> std::ops::Range<usize> {
    let (Some(first), Some(last)) = (widths.first(), widths.last()) else {
        return 0..0;
    };
    if widths.len() <= 2 || widths.iter().sum::<f32>() <= available {
        return 0..0;
    }
    let mut start = widths.len() - 1;
    let mut used = first + ellipsis + last;
    while start > 1 && used + widths[start - 1] <= available {
        start -= 1;
        used += widths[start];
    }
    1..start
}

fn selection_action(section: Section, count: usize) -> String {
    match (section, count) {
        (Section::Applications | Section::Homebrew, 0) => "Uninstall…".to_string(),
        (Section::Applications, count) => format!("Uninstall {}…", plural(count, "app", "apps")),
        (Section::Homebrew, count) => format!("Uninstall {}…", plural(count, "item", "items")),
        (Section::TerminalChats, count) if count > 0 => format!(
            "Move {} to Trash…",
            plural(count, "conversation", "conversations")
        ),
        (_, 0) => "Move to Trash…".to_string(),
        (_, count) => format!("Move {} to Trash…", plural(count, "item", "items")),
    }
}

const OPEN: &str = "/usr/bin/open";
const FULL_DISK_ACCESS_SETTINGS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

fn open_in_finder(path: &Path) -> std::io::Result<()> {
    run_open(Path::new(OPEN), &[path.as_os_str()])
}

fn reveal_in_finder(path: &Path) -> std::io::Result<()> {
    run_open(
        Path::new(OPEN),
        &[std::ffi::OsStr::new("-R"), path.as_os_str()],
    )
}

fn run_open(program: &Path, args: &[&std::ffi::OsStr]) -> std::io::Result<()> {
    let mut child = std::process::Command::new(program).args(args).spawn()?;
    // Collect the exit status so no finished process lingers.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use egui_kittest::kittest::{NodeT, Queryable};
    use egui_kittest::Harness;
    use std::time::Duration;
    use theme::tests::{contrast, rgb};

    pub(super) fn fixture_home() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home")
    }

    pub(super) fn harness(home: PathBuf) -> Harness<'static, Dasypus> {
        let mut app = Dasypus::new(home, Surface::Frosted, None);
        app.state.ai_processes = Arc::new(|| Some(Vec::new()));
        app.state.process_control = Arc::new(state::fake_processes::FakeProcesses::new(&[], &[]));
        app.state.skip_app_scan();
        Harness::builder()
            .with_size(Vec2::new(1240.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut Dasypus| {
                    let frame = &mut eframe::Frame::_new_kittest();
                    eframe::App::logic(app, &ui.ctx().clone(), frame);
                    eframe::App::ui(app, ui, frame);
                },
                app,
            )
    }

    pub(super) fn settle(harness: &mut Harness<'static, Dasypus>) {
        for _ in 0..4_000 {
            harness.step();
            if harness.state().state.busy.is_none() {
                harness.run_steps(3);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("background job did not finish");
    }

    pub(super) fn nav(harness: &mut Harness<'static, Dasypus>, title: &str) {
        harness
            .get_by_role_and_label(egui::Role::Button, title)
            .click();
        harness.run_steps(2);
    }

    pub(super) fn shot(harness: &mut Harness<'static, Dasypus>, name: &str) {
        let Some(folder) = std::env::var_os("DASYPUS_SHOTS") else {
            return;
        };
        // Without this the last click leaves a pointer and a hover highlight.
        harness.remove_cursor();
        harness.run_steps(2);
        let image = harness.render().expect("render frame");
        image
            .save(PathBuf::from(folder).join(format!("{name}.png")))
            .expect("save png");
    }

    #[test]
    fn overview_shows_storage_strata_and_review_rows() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        settle(&mut harness);
        harness.get_by_label("Ready to review");
        harness.get_by_label_contains("free on your startup disk");
        harness.get_by_label("Find installers");
        harness.get_by_label("Review caches");
        assert!(!harness.state().state.is_loaded(Section::Installers));
        assert!(harness
            .query_by_label_contains("does not have Full Disk Access")
            .is_none());
        shot(&mut harness, "overview");
    }

    #[test]
    fn the_full_disk_banner_offers_settings_and_not_now_closes_it() {
        let mut harness = harness(fixture_home());
        harness.state_mut().state.full_disk_banner = true;
        settle(&mut harness);
        harness.get_by_label("Dasypus does not have Full Disk Access.");
        harness.get_by_label("Open Full Disk Access settings");
        harness.get_by_label("Check again");
        shot(&mut harness, "full-disk-banner");
        harness.get_by_label("Not now").click();
        harness.run_steps(2);
        assert!(!harness.state().state.full_disk_banner);
        assert!(harness
            .query_by_label("Dasypus does not have Full Disk Access.")
            .is_none());
    }

    #[test]
    fn caches_list_inspector_and_cancel_first_dialog() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        settle(&mut harness);
        let beta = harness
            .state()
            .state
            .clean_items
            .iter()
            .position(|item| item.name == "com.example.beta")
            .unwrap();
        harness.state_mut().state.set_focus(beta);
        harness.run_steps(2);
        harness.get_by_label("What is a cache?");
        harness.get_by_label("What is a log?");
        harness.get_by_label("Clearing some caches can break AI agents.");
        harness.get_by_label_contains("A cache is a set of files");
        harness.get_by_label("Show in Finder");
        shot(&mut harness, "caches");

        harness.get_by_label("Select Example Beta").click();
        harness.run_steps(2);
        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(2);
        harness.get_by_label("Move 1 item to Trash?");
        assert!(harness
            .query_by_label("Moving these files can break your AI tools.")
            .is_none());
        harness.get_by_label("Cancel");
        shot(&mut harness, "confirm");

        harness.key_press(Key::Enter);
        harness.run_steps(2);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.busy.is_none());

        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert!(harness.state().state.confirmation.is_none());

        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(2);
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.busy.is_none());
        assert!(fixture_home()
            .join("Library/Caches/com.example.beta")
            .exists());
    }

    #[test]
    fn space_skips_hidden_focus_and_selects_a_visible_row_after_navigation() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        let state = &mut harness.state_mut().state;
        let beta = state
            .clean_items
            .iter()
            .position(|item| item.name == "com.example.beta")
            .unwrap();
        state.set_focus(beta);
        state.filter[Section::Clean.index()] = "alpha".into();
        harness.run_steps(2);
        let visible = harness.state().visible_order();
        assert_eq!(visible.len(), 1);
        assert_ne!(visible[0], beta);
        harness.key_press(Key::Space);
        harness.run_steps(2);
        assert_eq!(harness.state().state.selected_total(Section::Clean).0, 0);
        harness.key_press(Key::ArrowDown);
        harness.run_steps(2);
        harness.key_press(Key::Space);
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(visible[0]));
        assert!(!harness.state().state.is_selected(beta));
    }

    #[test]
    fn overview_refresh_reloads_caches_and_applications() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        let state = &mut harness.state_mut().state;
        assert_eq!(state.section, Section::Overview);
        state.clean_items.clear();
        state.app_items.clear();
        harness.key_press_modifiers(Modifiers::COMMAND, Key::R);
        harness.run_steps(2);
        settle(&mut harness);
        assert!(!harness.state().state.clean_items.is_empty());
        assert!(!harness.state().state.app_items.is_empty());
    }

    #[test]
    fn an_incomplete_scan_does_not_claim_there_are_no_matches() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        for section in [
            Section::Duplicates,
            Section::BuildFolders,
            Section::LargeFiles,
        ] {
            let state = &mut harness.state_mut().state;
            state.select_section(section);
            state.scan(section);
            settle(&mut harness);
            let state = &mut harness.state_mut().state;
            state.duplicate_items.clear();
            state.build_items.clear();
            state.large_items.clear();
            state.scan_errors[section.index()] = vec!["Documents: cannot be read".into()];
            harness.run_steps(2);
            harness.get_by_label("Scan incomplete");
            assert!(harness.query_by_label("Nothing to show").is_none());
        }
    }

    #[test]
    fn filter_and_sort_change_the_visible_rows() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        settle(&mut harness);
        harness.state_mut().state.filter[Section::Clean.index()] = "alpha".to_string();
        harness.run_steps(2);
        assert_eq!(harness.state().visible_order().len(), 1);
        assert!(harness.query_by_label("com.example.beta").is_none());
        harness.state_mut().state.filter[Section::Clean.index()] = "nothing-matches".to_string();
        harness.run_steps(2);
        harness.get_by_label("Nothing to show");
        harness.state_mut().state.filter[Section::Clean.index()].clear();
        harness.run_steps(2);
        harness.get_by_label("Name").click();
        harness.run_steps(2);
        assert_eq!(
            harness.state().state.sort[Section::Clean.index()],
            SortKey::Name
        );
    }

    #[test]
    fn escape_in_the_filter_leaves_the_field_and_the_scan_goes_on() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        let state = &mut harness.state_mut().state;
        let rows = state.clean_items.len();
        state.busy = Some(state::Busy {
            label: "Checking caches".to_string(),
            mutating: false,
            sections: vec![Section::Clean],
        });
        harness.run_steps(1);
        harness.get_by_role(egui::Role::TextInput).focus();
        harness.run_steps(2);
        harness
            .get_by_role(egui::Role::TextInput)
            .type_text("alpha");
        harness.run_steps(2);
        assert_eq!(harness.state().visible_order().len(), 1);

        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert!(harness.state().state.busy.is_some());
        assert_eq!(harness.state().state.clean_items.len(), rows);
        assert_eq!(harness.state().visible_order().len(), 1);
        assert!(!harness.get_by_role(egui::Role::TextInput).is_focused());

        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert!(harness.state().state.busy.is_none());
    }

    #[test]
    fn installers_wait_for_a_scan_then_list_folders() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Installer files");
        harness.run_steps(2);
        harness.get_by_label("Not scanned yet");
        harness.get_by_label("Scan").click();
        settle(&mut harness);
        assert!(harness.query_all_by_label("Setup.dmg").count() >= 1);
        harness.get_by_label("~/Downloads/sub");
        shot(&mut harness, "installers");
    }

    #[test]
    fn applications_inspector_previews_what_uninstall_moves() {
        let home = fixture_home();
        let mut harness = harness(home.clone());
        settle(&mut harness);
        settle(&mut harness);
        nav(&mut harness, "Applications");
        harness.run_steps(2);
        {
            let app = &mut harness.state_mut().state;
            let related = |path: &str, bytes| dasypus::model::RelatedPath {
                path: home.join(path),
                bytes,
                identity: None,
            };
            app.app_items = vec![dasypus::model::AppItem {
                name: "Example".to_string(),
                bundle_id: Some("com.example.alpha".to_string()),
                version: Some("2.4".to_string()),
                path: home.join("Applications/Example.app"),
                bytes: 2_000_000,
                complete: true,
                related: vec![related("Library/Caches/com.example.alpha", 4_096)],
                data: vec![related(
                    "Library/Preferences/com.example.alpha.plist",
                    4_096,
                )],
                ..Default::default()
            }];
            app.set_focus(0);
        }
        harness.run_steps(2);
        harness.get_by_label("Version 2.4");
        harness.get_by_label("Uninstall moves");
        harness.get_by_label_contains("Library/Caches/com.example.alpha");
        harness.get_by_label_contains("Preferences/com.example.alpha.plist");
        shot(&mut harness, "applications");

        assert!(!harness.state().state.app_items[0].include_data);
        assert_empty_tick_boxes_stand_out(
            &mut harness,
            &["Also move settings and app data (4.10 KB)"],
        );
        harness
            .get_by_label_contains("Also move settings and app data")
            .click();
        harness.run_steps(2);
        assert!(harness.state().state.app_items[0].include_data);
    }

    #[test]
    fn storage_bar_names_each_part_and_counts_developer_caches_once() {
        use dasypus::model::CleanCategory;
        use dasypus::scanner::Size;
        use dasypus::system::{Breakdown, VolumeUsage};
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        let before = storage_strata(&state, 1_000, 500);
        assert_eq!(before.len(), 2, "nothing measured yet: remainder and free");
        assert!(before[0].label.contains("not measured yet"));
        assert_eq!(before[0].part, Part::Rest);

        state.volumes = Some(VolumeUsage {
            macos: 100,
            data: 800,
            vm: 50,
            purgeable: Some(25),
            ..Default::default()
        });
        let developer = home.join("Library/Developer");
        state.scan(Section::Clean);
        while state.busy.is_some() {
            state.poll_worker();
            std::thread::sleep(Duration::from_millis(5));
        }
        state.clean_items = vec![CleanItem {
            id: "derived".to_string(),
            category: CleanCategory::Developer,
            name: "DerivedData".to_string(),
            path: developer.join("Xcode/DerivedData/App"),
            bytes: 40,
            selected: false,
            complete: true,
            items: None,
            identity: None,
            modified: None,
            note: None,
        }];
        state.breakdown = Some(Breakdown {
            files: Size {
                bytes: 300,
                complete: true,
                items: None,
            },
            developer: Size {
                bytes: 140,
                complete: true,
                items: None,
            },
            developer_roots: vec![developer],
            backups: Some(Size {
                bytes: 60,
                complete: true,
                items: None,
            }),
            mail: None,
            ..Default::default()
        });
        state.extras = Some(dasypus::system::StorageExtras {
            trash: Some(Size {
                bytes: 10,
                complete: true,
                items: None,
            }),
            ..Default::default()
        });
        let strata = storage_strata(&state, 1_000, 500);
        let part = |label: &str| {
            strata
                .iter()
                .find(|stratum| stratum.label.starts_with(label))
                .map(|stratum| stratum.bytes)
        };
        assert_eq!(part("macOS"), Some(100));
        assert_eq!(part("Your files"), Some(300));
        assert_eq!(
            part("Developer tools"),
            Some(100),
            "DerivedData counted under caches"
        );
        assert_eq!(part("Caches and logs"), Some(40));
        assert_eq!(part("iPhone and iPad backups"), Some(60));
        assert_eq!(
            part("Mail and Messages"),
            None,
            "unreadable parts are left out"
        );
        assert_eq!(part("Trash"), Some(10));
        assert_eq!(part("Swap and sleep image"), Some(50));
        assert_eq!(part("Purgeable"), Some(25));
        assert_eq!(part("System Data and other files"), Some(315));
        assert_eq!(part("Free"), Some(500));
    }

    fn fill_storage_fixture(state: &mut State) {
        use dasypus::scanner::Size;
        use dasypus::system::{Breakdown, VolumeUsage};
        state.hold_status_refresh();
        let disk = state.status.as_mut().unwrap().disk.as_mut().unwrap();
        let total = disk.total;
        let share = |percent: u64| total / 100 * percent;
        disk.available = share(5);
        state.volumes = Some(VolumeUsage {
            macos: share(5),
            macos_volumes: vec![
                ("Macintosh HD".to_string(), share(3)),
                ("Preboot".to_string(), share(2)),
            ],
            data: share(85),
            vm: share(2),
            purgeable: Some(share(1)),
        });
        let documents = state.home.join("Documents");
        state.breakdown = Some(Breakdown {
            files: Size {
                bytes: share(40),
                complete: true,
                items: None,
            },
            developer: Size {
                bytes: share(20),
                complete: true,
                items: None,
            },
            developer_roots: Vec::new(),
            backups: Some(Size {
                bytes: share(6),
                complete: true,
                items: None,
            }),
            mail: None,
            entries: vec![dasypus::system::StorageEntry {
                part: StoragePart::Files,
                path: documents,
                size: Size {
                    bytes: share(40),
                    complete: true,
                    items: None,
                },
            }],
        });
        state.extras = Some(dasypus::system::StorageExtras {
            trash: Some(Size {
                bytes: share(1),
                complete: true,
                items: None,
            }),
            trash_entries: Vec::new(),
            snapshots: Some(vec![
                "com.apple.TimeMachine.2026-11-23-092637.local".to_string()
            ]),
        });
    }

    #[test]
    fn overview_storage_bar_opens_a_part_in_place() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        settle(&mut harness);
        fill_storage_fixture(&mut harness.state_mut().state);
        harness.run_steps(3);
        assert!(harness.query_by_label("Largest folders first").is_none());
        shot(&mut harness, "overview-bar");

        harness.get_by_label("Your files").click();
        harness.run_steps(3);
        assert_eq!(harness.state().state.section, Section::Overview);
        assert_eq!(harness.state().storage_focus, Some(Part::Files));
        harness.get_by_label("Largest folders first");
        harness.get_by_label("~/Documents");
        harness.get_by_label("Open in Storage");
        let legend = harness.get_by_role_and_label(Role::DisclosureTriangle, "Your files");
        assert_eq!(
            legend.accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True)
        );
        shot(&mut harness, "overview-bar-open");

        harness
            .get_by_role_and_label(Role::DisclosureTriangle, "Your files")
            .click();
        harness.run_steps(3);
        assert_eq!(harness.state().storage_focus, None);
        assert!(harness.query_by_label("Largest folders first").is_none());

        harness
            .get_by_label_contains("Swap and sleep image:")
            .click();
        harness.run_steps(3);
        assert_eq!(harness.state().storage_focus, Some(Part::Swap));
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert_eq!(harness.state().storage_focus, None);
        assert_eq!(harness.state().state.section, Section::Overview);
    }

    #[test]
    fn items_text_groups_thousands_and_rounds_millions() {
        assert_eq!(items_text(1), "1 file or folder");
        assert_eq!(items_text(7), "7 files and folders");
        assert_eq!(items_text(999_999), "999,999 files and folders");
        assert_eq!(items_text(1_000_000), "1 million files and folders");
        assert_eq!(items_text(5_785_103), "5.8 million files and folders");
        assert_eq!(items_text(12_960_000), "13 million files and folders");
        assert_eq!(listed_items([Some(2), Some(3)]), Some(5));
        assert_eq!(listed_items([Some(2), None]), None);
        assert_eq!(listed_items([]), None);
    }

    #[test]
    fn overview_shows_the_startup_disk_item_count_only_when_known() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        settle(&mut harness);
        let used_line = |harness: &Harness<'static, Dasypus>| {
            let node = harness.get_by_label_contains(" used of ");
            let node = node.accesskit_node();
            node.value().or(node.label()).unwrap_or_default()
        };
        {
            let state = &mut harness.state_mut().state;
            state.hold_status_refresh();
            state.status.as_mut().unwrap().disk.as_mut().unwrap().items = Some(5_785_103);
        }
        harness.run_steps(3);
        assert!(used_line(&harness).ends_with(" in 5.8 million files and folders"));

        harness
            .state_mut()
            .state
            .status
            .as_mut()
            .unwrap()
            .disk
            .as_mut()
            .unwrap()
            .items = None;
        harness.run_steps(3);
        assert!(!used_line(&harness).contains("files and folders"));
    }

    #[test]
    fn overview_rows_count_entries_only_when_every_item_has_a_count() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        settle(&mut harness);
        let clean = harness.state().state.clean_items.clone();
        assert!(!clean.is_empty());
        let expected: u64 = clean.iter().map(|item| item.items.unwrap()).sum();
        let warning = "Clearing some caches can break AI agents.";
        harness.get_by_label_contains(&format!(" in {}. {warning}", items_text(expected)));

        harness.state_mut().state.clean_items[0].items = None;
        harness.run_steps(3);
        let row = harness.get_by_label_contains(warning);
        let row = row.accesskit_node();
        let text = row.value().or(row.label()).unwrap_or_default();
        assert!(!text.contains("files and folders"), "{text}");
    }

    #[test]
    fn storage_legend_shows_a_count_only_for_counted_parts() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        settle(&mut harness);
        fill_storage_fixture(&mut harness.state_mut().state);
        harness
            .state_mut()
            .state
            .breakdown
            .as_mut()
            .unwrap()
            .files
            .items = Some(1_234);
        harness.run_steps(3);
        let value = |harness: &Harness<'static, Dasypus>, label: &str| {
            harness
                .get_by_role_and_label(Role::DisclosureTriangle, label)
                .accesskit_node()
                .value()
                .unwrap_or_default()
        };
        assert!(value(&harness, "Your files").ends_with(", 1,234 files and folders"));
        for part in [
            "Developer tools",
            "Swap and sleep image",
            "System Data and other files",
            "Free",
        ] {
            let text = value(&harness, part);
            assert!(
                !text.is_empty() && !text.contains("files and folders"),
                "{part}: {text}"
            );
        }
    }

    #[test]
    fn overview_shows_the_full_storage_breakdown() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        settle(&mut harness);
        fill_storage_fixture(&mut harness.state_mut().state);
        harness.run_steps(3);
        harness.get_by_label("Your files");
        harness.get_by_label("Developer tools");
        harness.get_by_label("Swap and sleep image");
        harness.get_by_label("System Data and other files");
        harness.get_by_label_contains("Full Disk Access");
        harness.get_by_label("Measure again");
        shot(&mut harness, "overview-breakdown");

        harness.get_by_label("Your files").click();
        harness.run_steps(3);
        assert_eq!(harness.state().state.section, Section::Overview);
        assert_eq!(harness.state().storage_focus, Some(Part::Files));
        harness.get_by_label("Largest folders first");
        harness.get_by_label("Open in Storage").click();
        harness.run_steps(3);
        assert_eq!(harness.state().state.section, Section::Storage);
        assert_eq!(harness.state().storage_focus, Some(Part::Files));
        settle(&mut harness);
        fill_storage_fixture(&mut harness.state_mut().state);
        harness.run_steps(2);
        harness.get_by_label("Largest folders first");
        harness.get_by_label("~/Documents");
        shot(&mut harness, "storage-files");
        harness.state_mut().storage_focus = Some(Part::Purgeable);
        harness.run_steps(2);
        harness.get_by_label("2026-11-23 09:26:37");
        shot(&mut harness, "storage-purgeable");
        harness.state_mut().storage_focus = Some(Part::MacOs);
        harness.run_steps(2);
        harness.get_by_label("Macintosh HD");
    }

    #[test]
    fn a_running_scan_shows_a_progress_bar_with_its_share_and_count() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Installer files");
        {
            let state = &mut harness.state_mut().state;
            state.busy = Some(state::Busy {
                label: "Looking for installer files".to_string(),
                mutating: false,
                sections: vec![Section::Installers],
            });
            state.progress = state::ScanProgress {
                fraction: Some(0.42),
                checked: 123_456,
            };
        }
        harness.run_steps(3);
        shot(&mut harness, "progress");
        assert_eq!(
            harness.query_all_by_label("42%   123,456 checked").count(),
            2
        );
        shot(&mut harness, "progress");
        harness.state_mut().state.progress = state::ScanProgress::default();
        harness.run_steps(2);
        assert!(harness.query_all_by_label("Starting…").count() >= 1);
        harness.state_mut().state.busy = None;
    }

    fn long_list(harness: &mut Harness<'static, Dasypus>, rows: u64) {
        let state = &mut harness.state_mut().state;
        let template = state.clean_items[0].clone();
        state.clean_items = (0..rows)
            .map(|number| {
                let mut item = template.clone();
                item.name = format!("item-{number:03}");
                item.path = template.path.with_file_name(&item.name);
                item.bytes = 1_000_000 - number;
                item
            })
            .collect();
    }

    #[test]
    fn the_review_dialog_shows_a_long_path_in_full() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        long_list(&mut harness, 3);
        let state = &mut harness.state_mut().state;
        let deep = "Library/Caches/com.example.vendor.with.a.long.name/versions/2026.12.22/downloads/blobs/sha256/old-model.bin";
        state.clean_items[1].path = fixture_home().join(deep);
        state.set_focus(2);
        state.toggle(0);
        state.toggle(1);
        state.review();
        harness.run_steps(3);
        shot(&mut harness, "review-long-path");
        let short = harness.get_by_label("~/Library/Caches/item-000").rect();
        let long = harness.get_by_label(&format!("~/{deep}")).rect();
        assert!(
            long.height() > short.height() * 1.8,
            "a path wider than the dialog takes a second line: {short:?} {long:?}"
        );
    }

    #[test]
    fn the_review_dialog_counts_one_item_as_one() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        long_list(&mut harness, 3);
        for (tick, summary) in [
            (
                0,
                "1.00 MB in 1 location. You can put it back from the Trash until you empty it.",
            ),
            (
                1,
                "2.00 MB in 2 locations. You can put them back from the Trash until you empty it.",
            ),
        ] {
            let state = &mut harness.state_mut().state;
            state.confirmation = None;
            state.toggle(tick);
            state.review();
            harness.run_steps(3);
            harness.get_by_label(summary);
        }
    }

    fn duplicate_groups(harness: &mut Harness<'static, Dasypus>, groups: u64) {
        let state = &mut harness.state_mut().state;
        let template = state.clean_items[0].clone();
        state.duplicate_items = (0..groups * 2)
            .map(|number| {
                let mut item = template.clone();
                item.id = format!("contents-{}", number / 2);
                item.name = format!("file-{:04}", number / 2);
                item.path = template.path.with_file_name(format!("copy-{number:04}"));
                item.category = if number % 2 == 0 {
                    CleanCategory::KeptCopy
                } else {
                    CleanCategory::Duplicate
                };
                item
            })
            .collect();
    }

    fn outline_contrast(frame: &image::RgbaImage, control: Rect) -> f32 {
        let color = |x: f32| {
            let pixel = frame.get_pixel(x as u32, control.center().y as u32);
            Color32::from_rgb(pixel[0], pixel[1], pixel[2])
        };
        let outside = rgb(color(control.left() - 3.0));
        (0..14)
            .map(|step| contrast(color(control.left() + step as f32), outside))
            .fold(0.0, f32::max)
    }

    fn assert_empty_tick_boxes_stand_out(harness: &mut Harness<'static, Dasypus>, labels: &[&str]) {
        harness.remove_cursor();
        harness.run_steps(3);
        let frame = harness.render().expect("render frame");
        for label in labels {
            let ratio = outline_contrast(&frame, harness.get_by_label(label).rect());
            assert!(ratio >= 3.0, "{label}: {ratio:.2}:1");
        }
    }

    #[test]
    fn a_tick_box_stands_out_on_a_plain_and_on_a_highlighted_row() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        long_list(&mut harness, 2);
        harness.state_mut().state.set_focus(1);
        assert_empty_tick_boxes_stand_out(
            &mut harness,
            &[
                "Select or clear items without warnings",
                "Select item-000",
                "Select item-001",
            ],
        );
        shot(&mut harness, "tick-boxes");
    }

    #[test]
    fn tick_boxes_stand_out_on_every_other_page() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Disk map");
        harness.state_mut().state.open_home();
        settle(&mut harness);
        assert_empty_tick_boxes_stand_out(
            &mut harness,
            &["Select or clear every item Dasypus may move", "Select .npm"],
        );

        harness.state_mut().state.inject_homebrew(
            Arc::new(state::fake_brew::FakeBrew::default()),
            state::fake_brew::scan(),
        );
        nav(&mut harness, "Homebrew");
        assert_empty_tick_boxes_stand_out(&mut harness, &["Select obsidian"]);

        nav(&mut harness, "Duplicate files");
        harness.state_mut().state.scan(Section::Duplicates);
        settle(&mut harness);
        duplicate_groups(&mut harness, 2);
        assert_empty_tick_boxes_stand_out(
            &mut harness,
            &["Select all", "Select ~/Library/Caches/copy-0001"],
        );

        assert_empty_tick_boxes_stand_out(
            &mut scanned_chats(&chats_home()),
            &["Select all", "Select all Claude Code", "Select Alpha chat"],
        );
    }

    #[test]
    fn the_sidebar_outlines_the_row_that_has_the_keyboard_focus() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        harness
            .get_by_role_and_label(egui::Role::Button, "Duplicate files")
            .focus();
        harness.remove_cursor();
        harness.run_steps(3);
        shot(&mut harness, "sidebar-focus");
        let frame = harness.render().expect("render frame");
        let row = |title| {
            harness
                .get_by_role_and_label(egui::Role::Button, title)
                .rect()
        };
        assert!(outline_contrast(&frame, row("Build folders")) < 1.1);
        let ratio = outline_contrast(&frame, row("Duplicate files"));
        assert!(ratio >= 3.0, "{ratio:.2}:1");
    }

    fn press_tab(harness: &mut Harness<'static, Dasypus>) -> String {
        harness.key_press(Key::Tab);
        harness.run_steps(2);
        let focused = harness.get_by(|node| node.is_focused());
        let node = focused.accesskit_node();
        node.label().or_else(|| node.value()).unwrap_or_default()
    }

    fn tab_to(harness: &mut Harness<'static, Dasypus>, name: &str) {
        assert!(
            (0..60).any(|_| press_tab(harness) == name),
            "Tab never reached {name}"
        );
    }

    #[test]
    fn the_keyboard_opens_the_details_of_a_row_that_cannot_be_ticked() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        harness.state_mut().state.inject_homebrew(
            Arc::new(state::fake_brew::FakeBrew::default()),
            state::fake_brew::scan(),
        );
        nav(&mut harness, "Homebrew");
        tab_to(&mut harness, "gnupg");
        harness.key_press(Key::Enter);
        harness.run_steps(2);
        let state = &harness.state().state;
        let gnupg = state.homebrew.iter().position(|item| item.name == "gnupg");
        assert_eq!(state.focus_index(), gnupg);
        assert!(gnupg.is_some());

        let mut chats = scanned_chats(&chats_home());
        let movable = chat_index(&chats, CHAT_C);
        let in_use = chat_index(&chats, CHAT_B);
        chats.state_mut().state.set_focus(movable);
        tab_to(&mut chats, "Beta chat");
        chats.key_press(Key::Enter);
        chats.run_steps(2);
        assert_eq!(chats.state().state.focus_index(), Some(in_use));
    }

    #[test]
    fn arrow_keys_move_the_highlight_while_a_button_has_the_focus() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        long_list(&mut harness, 3);
        harness.state_mut().state.set_focus(0);
        harness.run_steps(1);
        harness.get_by_label("Scan again").focus();
        harness.run_steps(2);

        harness.key_press(Key::ArrowDown);
        harness.run_steps(2);
        assert_eq!(harness.state().state.focus_index(), Some(1));
        harness.key_press(Key::Space);
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(1));
        assert!(harness.state().state.busy.is_none(), "no new scan");
    }

    #[test]
    fn space_ticks_the_focused_tick_box_and_not_the_highlighted_row() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        long_list(&mut harness, 3);
        harness.state_mut().state.set_focus(0);
        harness.run_steps(1);
        harness.get_by_label("Select item-002").focus();
        harness.run_steps(2);
        harness.key_press(Key::Space);
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(2));
        assert!(!harness.state().state.is_selected(0));
    }

    #[test]
    fn arrow_keys_walk_the_sidebar_while_it_has_the_focus() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        long_list(&mut harness, 3);
        harness.state_mut().state.set_focus(0);
        harness
            .get_by_role_and_label(egui::Role::Button, "Applications")
            .focus();
        harness.run_steps(2);
        harness.key_press(Key::ArrowDown);
        harness.run_steps(2);
        assert_eq!(harness.state().state.focus_index(), Some(0));
        assert!(harness
            .get_by_role_and_label(egui::Role::Button, "Installer files")
            .is_focused());
    }

    fn unnamed_tab_stops(harness: &mut Harness<'static, Dasypus>, presses: usize) -> Vec<usize> {
        (1..=presses)
            .filter(|_| press_tab(harness).is_empty())
            .collect()
    }

    #[test]
    fn every_tab_stop_in_the_window_has_a_name() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        long_list(&mut harness, 2);
        harness.state_mut().state.scan(Section::Duplicates);
        settle(&mut harness);
        duplicate_groups(&mut harness, 2);
        harness.state_mut().state.inject_homebrew(
            Arc::new(state::fake_brew::FakeBrew::default()),
            state::fake_brew::scan(),
        );
        harness.state_mut().state.select_section(Section::Disk);
        harness.state_mut().state.open_home();
        settle(&mut harness);
        let mut unnamed = Vec::new();
        for section in [
            Section::Overview,
            Section::Storage,
            Section::Clean,
            Section::Duplicates,
            Section::Homebrew,
            Section::Disk,
            Section::Status,
            Section::Activity,
        ] {
            harness.state_mut().state.select_section(section);
            harness.run_steps(2);
            let stops = unnamed_tab_stops(&mut harness, 40);
            unnamed.extend(stops.into_iter().map(|stop| (section, stop)));
        }
        let mut chats = scanned_chats(&chats_home());
        let stops = unnamed_tab_stops(&mut chats, 40);
        unnamed.extend(stops.into_iter().map(|stop| (Section::TerminalChats, stop)));
        assert_eq!(unnamed, []);
    }

    fn smallest_window() -> Harness<'static, Dasypus> {
        let mut harness = harness(fixture_home());
        harness.set_size(Vec2::new(980.0, 620.0));
        settle(&mut harness);
        harness
    }

    fn status_bar_top(harness: &Harness<'static, Dasypus>) -> f32 {
        const TEST_MARGIN: f32 = 8.0;
        harness.ctx.content_rect().bottom() - TEST_MARGIN - 34.0
    }

    #[test]
    fn the_disk_map_buttons_stay_above_the_status_bar_in_the_smallest_window() {
        let mut harness = smallest_window();
        harness.state_mut().state.select_section(Section::Disk);
        harness.state_mut().state.open_home();
        settle(&mut harness);
        let name = "Quarterly planning archive with exported meeting recordings and transcripts";
        let state = &mut harness.state_mut().state;
        let folder = &mut state.disk_items[0];
        folder.name = name.to_string();
        folder.path = fixture_home()
            .join("Library/Application Support")
            .join(name);
        folder.is_directory = true;
        folder.protected = true;
        state.set_focus(0);
        harness.run_steps(3);
        shot(&mut harness, "smallest-disk");
        for label in ["Open folder", "Move this item to Trash…"] {
            let button = harness.get_by_label(label).rect();
            let panel_margin = 22.0;
            assert!(
                button.bottom() <= status_bar_top(&harness) - panel_margin,
                "{label}: {button:?}"
            );
        }
    }

    fn sidebar_shows(harness: &Harness<'static, Dasypus>, title: &str) -> bool {
        let footer = harness.get_by_label_contains("Items move to Trash, or Homebrew items");
        harness
            .query_by_role_and_label(egui::Role::Button, title)
            .is_some_and(|row| {
                let rect = row.rect();
                rect.top() >= 110.0 && rect.bottom() <= footer.rect().top()
            })
    }

    #[test]
    fn the_sidebar_scrolls_to_the_open_page_in_the_smallest_window() {
        let mut harness = smallest_window();
        assert!(sidebar_shows(&harness, "Overview"));
        assert!(!sidebar_shows(&harness, "Activity"));
        harness.state_mut().state.select_section(Section::Activity);
        harness.run_steps(30);
        shot(&mut harness, "smallest-sidebar");
        assert!(sidebar_shows(&harness, "Activity"));
    }

    #[test]
    fn the_sidebar_keeps_the_open_page_in_view_when_the_window_shrinks() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Activity");
        harness.set_size(Vec2::new(980.0, 620.0));
        harness.run_steps(30);
        assert!(sidebar_shows(&harness, "Activity"));
    }

    #[test]
    fn the_sidebar_scrolls_to_the_row_that_gets_the_keyboard_focus() {
        let mut harness = smallest_window();
        tab_to(&mut harness, "Activity");
        harness.run_steps(30);
        assert!(sidebar_shows(&harness, "Activity"));
    }

    #[derive(Debug)]
    struct PageText {
        text: String,
        in_full: bool,
    }

    fn page_texts(harness: &Harness<'static, Dasypus>) -> Vec<PageText> {
        fn collect(shape: &egui::Shape, clip: Rect, texts: &mut Vec<(PageText, Rect)>) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, clip, texts));
                }
                egui::Shape::Text(text) if !text.galley.text().is_empty() => {
                    let rect = text.visual_bounding_rect();
                    let page_text = PageText {
                        text: text.galley.text().to_string(),
                        in_full: !text.galley.elided && rect.right() <= clip.right(),
                    };
                    texts.push((page_text, rect.intersect(clip).shrink(1.0)));
                }
                _ => {}
            }
        }
        const SIDE_PANEL: f32 = 222.0;
        let page = harness.ctx.content_rect().shrink2(Vec2::X * SIDE_PANEL);
        let mut texts = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        texts.retain(|(_, visible)| visible.is_positive() && page.contains_rect(*visible));
        for index in 0..texts.len() {
            let (_, visible) = texts[index];
            if texts[index + 1..]
                .iter()
                .any(|(_, over)| over.intersects(visible))
            {
                texts[index].0.in_full = false;
            }
        }
        texts.into_iter().map(|(text, _)| text).collect()
    }

    pub(super) fn assert_page_shows_in_full(
        harness: &Harness<'static, Dasypus>,
        expected: &[&str],
    ) {
        let page = page_texts(harness);
        for expected in expected {
            let mut copies = page.iter().filter(|text| text.text == *expected).peekable();
            assert!(copies.peek().is_some(), "{expected} is not drawn: {page:?}");
            assert!(copies.all(|text| text.in_full), "{expected}: {page:?}");
        }
    }

    fn widest_age() -> Option<SystemTime> {
        let widest = SystemTime::now() - Duration::from_secs(729 * 86_400);
        assert_eq!(age(Some(widest)), "24 months ago");
        Some(widest)
    }

    #[test]
    fn a_list_shows_every_type_and_date_in_full() {
        use CleanCategory::*;
        for size in [Vec2::new(1240.0, 800.0), Vec2::new(980.0, 620.0)] {
            let mut harness = harness(fixture_home());
            harness.set_size(size);
            settle(&mut harness);
            harness.state_mut().state.select_section(Section::Leftovers);
            harness.state_mut().state.scan(Section::Leftovers);
            settle(&mut harness);
            for categories in [
                &[
                    Cache, ToolCache, Log, Temporary, Developer, LaunchItem, Leftover,
                ][..],
                &[
                    AiCache,
                    AiCacheInUse,
                    AiAppData,
                    ContainerData,
                    VirtualMachine,
                    Simulator,
                ],
            ] {
                let state = &mut harness.state_mut().state;
                let template = state.clean_items[0].clone();
                state.leftover_items = categories
                    .iter()
                    .map(|&category| {
                        let mut item = template.clone();
                        item.category = category;
                        item.name = "name".to_string();
                        item.bytes = 88_800_000;
                        item.modified = widest_age();
                        item
                    })
                    .collect();
                harness.run_steps(3);
                shot(&mut harness, &format!("types-{}", size.x));
                let page = page_texts(&harness);
                assert!(page.iter().all(|text| text.in_full), "{size:?}: {page:?}");
                for column in ["88.8 MB", "24 months ago"] {
                    let rows = page.iter().filter(|text| text.text == column).count();
                    assert_eq!(rows, categories.len(), "{size:?}: {column}");
                }
            }
        }
    }

    #[test]
    fn the_columns_of_a_conversation_fit_the_window() {
        let mut harness = scanned_chats(&chats_home());
        for chat in &mut harness.state_mut().state.chats {
            chat.changed = widest_age();
            chat.bytes = 88_800_000;
        }
        for size in [Vec2::new(1240.0, 800.0), Vec2::new(980.0, 620.0)] {
            harness.set_size(size);
            harness.run_steps(3);
            shot(&mut harness, &format!("chat-columns-{}", size.x));
            assert_page_shows_in_full(
                &harness,
                &[
                    "Show in Finder",
                    "In use",
                    "Conversation cccccccc",
                    "24 months ago",
                    "88.8 MB",
                ],
            );
        }
    }

    #[test]
    fn sizes_and_dates_fit_the_smallest_window_on_the_other_pages() {
        let mut harness = smallest_window();
        let state = &mut harness.state_mut().state;
        state.inject_homebrew(
            Arc::new(state::fake_brew::FakeBrew::default()),
            state::fake_brew::scan(),
        );
        state.select_section(Section::Disk);
        state.open_home();
        settle(&mut harness);
        harness.state_mut().state.scan(Section::Duplicates);
        settle(&mut harness);
        duplicate_groups(&mut harness, 3);
        let state = &mut harness.state_mut().state;
        for item in &mut state.disk_items {
            item.modified = widest_age();
            item.bytes = 88_800_000;
        }
        for item in &mut state.homebrew {
            item.bytes = 88_800_000;
        }
        for item in &mut state.duplicate_items {
            item.modified = widest_age();
        }
        let date = state::local_date(widest_age());
        for (section, expected) in [
            (Section::Disk, vec!["88.8 MB", "24 months ago"]),
            (Section::Duplicates, vec![date.as_str(), "Kept"]),
            (Section::Homebrew, vec!["88.8 MB", "Formula"]),
        ] {
            harness.state_mut().state.select_section(section);
            harness.run_steps(3);
            shot(&mut harness, &format!("smallest-{section:?}"));
            assert_page_shows_in_full(&harness, &expected);
        }
    }

    fn row_is_on_screen(harness: &Harness<'static, Dasypus>, label: &str) -> bool {
        harness.query_by_label(label).is_some_and(|row| {
            let rect = row.rect();
            rect.top() >= 100.0 && rect.bottom() <= status_bar_top(harness)
        })
    }

    #[test]
    fn the_list_scrolls_with_the_row_that_the_arrow_keys_highlight() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        long_list(&mut harness, 100);
        harness.state_mut().state.set_focus(0);
        harness.run_steps(3);
        assert!(!row_is_on_screen(&harness, "Select item-040"));
        for _ in 0..40 {
            harness.key_press(Key::ArrowDown);
            harness.run_steps(1);
        }
        harness.run_steps(3);
        assert_eq!(harness.state().state.focus_index(), Some(40));
        assert!(row_is_on_screen(&harness, "Select item-040"));
        for _ in 0..40 {
            harness.key_press(Key::ArrowUp);
            harness.run_steps(1);
        }
        harness.run_steps(3);
        assert!(row_is_on_screen(&harness, "Select item-000"));
    }

    fn many_duplicates(groups: u64) -> Harness<'static, Dasypus> {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        harness
            .state_mut()
            .state
            .select_section(Section::Duplicates);
        harness.state_mut().state.scan(Section::Duplicates);
        settle(&mut harness);
        duplicate_groups(&mut harness, groups);
        harness.run_steps(3);
        harness
    }

    #[test]
    fn duplicates_draws_only_the_groups_in_view() {
        let harness = many_duplicates(500);
        let headings = harness.query_all_by_label_contains("reclaimable").count();
        assert!((5..=10).contains(&headings), "{headings} groups drawn");
    }

    #[test]
    fn the_keyboard_focus_stays_on_its_tick_box_while_duplicates_scroll() {
        let mut harness = many_duplicates(100);
        let tick_box = "Select ~/Library/Caches/copy-0007";
        let first_heading = "file-0000 · 4.10 KB each · 2 copies · 4.10 KB reclaimable";
        tab_to(&mut harness, tick_box);
        let pointer = harness.get_by_label(tick_box).rect().center();
        harness.hover_at(pointer);
        assert!(harness.query_by_label(first_heading).is_some());
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -240.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(20);
        assert!(harness.query_by_label(first_heading).is_none());
        harness.key_press(Key::Space);
        harness.run_steps(2);
        assert!(harness.state().state.duplicate_items[7].selected);
        assert_eq!(
            harness.state().state.selected_total(Section::Duplicates).0,
            1
        );
    }

    #[test]
    fn duplicates_scroll_with_the_row_that_the_arrow_keys_highlight() {
        let mut harness = many_duplicates(100);
        harness.state_mut().state.set_focus(0);
        harness.run_steps(3);
        let row_40 = "Select ~/Library/Caches/copy-0040";
        assert!(!row_is_on_screen(&harness, row_40));
        for _ in 0..40 {
            harness.key_press(Key::ArrowDown);
            harness.run_steps(1);
        }
        harness.run_steps(3);
        assert_eq!(harness.state().state.focus_index(), Some(40));
        assert!(row_is_on_screen(&harness, row_40));
        for _ in 0..40 {
            harness.key_press(Key::ArrowUp);
            harness.run_steps(1);
        }
        harness.run_steps(3);
        assert_eq!(harness.state().state.focus_index(), Some(0));
        let heading = "file-0000 · 4.10 KB each · 2 copies · 4.10 KB reclaimable";
        assert!(row_is_on_screen(&harness, heading));
    }

    #[test]
    fn the_disk_map_names_what_it_measures_and_what_it_could_not_read() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Disk map");
        harness.state_mut().state.open_home();
        settle(&mut harness);
        let item = &mut harness.state_mut().state.disk_items[0];
        (item.bytes, item.complete) = (0, false);
        harness.run_steps(2);
        harness.get_by_label("Unavailable");

        harness.state_mut().state.disk_items.clear();
        harness.run_steps(2);
        harness.get_by_label("No items to show");
        let running = harness.state_mut().state.hold_first_scan(Section::Disk);
        harness.run_steps(1);
        harness.get_by_label("Measuring");
        assert!(harness.query_by_label("No items to show").is_none());
        drop(running);
    }

    #[test]
    fn the_disk_map_scrolls_with_the_row_that_the_arrow_keys_highlight() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Disk map");
        harness.state_mut().state.open_home();
        settle(&mut harness);
        let state = &mut harness.state_mut().state;
        let template = state.disk_items[0].clone();
        state.disk_items = (0..100)
            .map(|number| {
                let mut item = template.clone();
                item.name = format!("item-{number:03}");
                item.path = template.path.with_file_name(&item.name);
                item.bytes = 1_000_000 - number;
                item.protected = false;
                item
            })
            .collect();
        state.set_focus(0);
        harness.run_steps(3);
        assert!(!row_is_on_screen(&harness, "Select item-040"));
        for _ in 0..40 {
            harness.key_press(Key::ArrowDown);
            harness.run_steps(1);
        }
        harness.run_steps(3);
        assert_eq!(harness.state().state.focus_index(), Some(40));
        assert!(row_is_on_screen(&harness, "Select item-040"));
    }

    #[test]
    fn a_find_button_pressed_during_another_scan_waits_for_it() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        let running = harness.state_mut().state.hold_first_scan(Section::Overview);
        harness.run_steps(1);
        harness.get_by_label("Find installers").click();
        harness.run_steps(3);
        harness.get_by_label("Waiting for the current scan");
        shot(&mut harness, "scan-waiting");
        drop(running);
        harness.run_steps(2);
        settle(&mut harness);
        assert_eq!(harness.state().state.installer_items.len(), 4);
        assert!(harness
            .query_by_label("Waiting for the current scan")
            .is_none());
    }

    #[test]
    fn a_first_scan_never_claims_that_nothing_was_found() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        harness.state_mut().state.inject_homebrew(
            Arc::new(state::fake_brew::FakeBrew::default()),
            state::fake_brew::scan(),
        );
        for section in [
            Section::Installers,
            Section::LargeFiles,
            Section::AiLeftovers,
            Section::Duplicates,
            Section::TerminalChats,
            Section::Homebrew,
        ] {
            let running = harness.state_mut().state.hold_first_scan(section);
            harness.state_mut().state.select_section(section);
            harness.run_steps(2);
            harness.get_by_label("Scanning…");
            assert_eq!(harness.state().nav_hint(section), "");
            assert!(
                harness.query_by_label("Nothing to show").is_none(),
                "{section:?}"
            );
            harness.state_mut().state.select_section(Section::Overview);
            harness.run_steps(2);
            for claim in ["0 items", "0 files", "0 apps", "0 B"] {
                assert!(
                    harness.query_all_by_label_contains(claim).count() == 0,
                    "the Overview shows {claim:?} while {section:?} is scanned"
                );
            }
            drop(running);
            harness.run_steps(2);
        }
    }

    #[test]
    fn search_sections_wait_for_a_scan_then_list_results() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Build folders");
        harness.run_steps(2);
        harness.get_by_label("Not scanned yet");
        harness.get_by_label("Scan").click();
        settle(&mut harness);
        assert!(harness.query_all_by_label("target").count() >= 1);
        assert!(harness.query_all_by_label("node_modules").count() >= 1);
        harness.get_by_label("~/Documents/proj");
        shot(&mut harness, "build-folders");
        nav(&mut harness, "Large old files");
        harness.run_steps(2);
        harness.get_by_label("Not scanned yet");
    }

    #[test]
    fn leftovers_wait_for_a_scan_and_explain_each_item() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Leftovers");
        harness.run_steps(2);
        harness.get_by_label("Not scanned yet");
        harness.get_by_label("Scan").click();
        settle(&mut harness);
        assert!(harness.state().state.is_loaded(Section::Leftovers));
        assert!(harness
            .state()
            .state
            .leftover_items
            .iter()
            .all(|item| !item.selected));
        let item = |path: &str, category, bytes, note: &str| CleanItem {
            id: path.to_string(),
            category,
            name: Path::new(path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            path: PathBuf::from(path),
            bytes,
            selected: false,
            complete: true,
            items: None,
            identity: None,
            modified: None,
            note: Some(note.to_string()),
        };
        let state = &mut harness.state_mut().state;
        state.leftover_items = vec![
            item(
                "/Library/LaunchDaemons/com.example.updater.plist",
                CleanCategory::LaunchItem,
                4_096,
                "com.example.updater starts /Applications/Example.app/Contents/MacOS/Updater, which is no longer on this Mac.",
            ),
            item(
                "/Library/PrivilegedHelperTools/com.example.helper",
                CleanCategory::Leftover,
                2_764_800,
                "A background helper that runs with administrator rights. No installed app declares com.example.helper.",
            ),
            item(
                "/Users/example/Library/Application Support/com.example.notes",
                CleanCategory::Leftover,
                9_936_896,
                "No installed app uses com.example.notes. A command-line tool may still use it, so check before you move it.",
            ),
        ];
        state.set_focus(0);
        state.set_message(state::MessageKind::Info, "Found 3 items.");
        harness.run_steps(3);
        assert_eq!(harness.state().visible_order(), [0, 2, 1]);
        assert!(
            harness.query_all_by_label("Broken startup item").count() >= 2,
            "row and details panel name the kind"
        );
        assert_eq!(harness.query_all_by_label("Possible leftover").count(), 2);
        harness.get_by_label("Why it is listed");
        harness.get_by_label_contains("which is no longer on this Mac");
        shot(&mut harness, "leftovers");
    }

    fn plant(home: &Path, files: &[(&str, usize)]) {
        for (file, bytes) in files {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![6_u8; *bytes]).unwrap();
        }
    }

    #[test]
    fn cache_warning_survives_bulk_selection_and_cancel_at_minimum_size() {
        let home =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/gui-model-cache");
        let model = ".cache/huggingface/hub/model.bin";
        plant(
            &home,
            &[
                (model, 15_000),
                ("Library/Caches/com.example.safe/data", 90_000),
            ],
        );
        let mut harness = harness(home.clone());
        settle(&mut harness);
        harness.get_by_label_contains("Clearing some caches can break AI agents.");
        nav(&mut harness, "Caches and logs");
        settle(&mut harness);
        harness.get_by_label("May break tools");
        let bulk = "Select or clear items without warnings";
        harness.get_by_label(bulk).click();
        harness.run_steps(3);
        let items = &harness.state().state.clean_items;
        assert_eq!(items.len(), 2);
        assert!(items
            .iter()
            .any(|item| item.selected && item.name == "com.example.safe"));
        assert!(items
            .iter()
            .any(|item| !item.selected && item.name == "huggingface"));
        harness.get_by_label("Select huggingface").click();
        harness.run_steps(3);
        harness.get_by_label("What can stop working");
        harness.get_by_label_contains("AI tools can lose access to downloaded models.");
        harness.get_by_label("Move 2 items to Trash…").click();
        harness.run_steps(3);
        let mixed = harness.state().state.confirmation.as_ref().unwrap();
        assert_eq!(mixed.moves[0].0, "~/.cache/huggingface");
        assert_eq!(mixed.moves[1].0, "~/Library/Caches/com.example.safe");
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        harness.get_by_label(bulk).click();
        harness.run_steps(3);
        harness.set_size(Vec2::new(980.0, 620.0));
        harness.run_steps(3);
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 620.0));
        for label in [
            "Clearing some caches can break AI agents.",
            "May break tools",
            "What can stop working",
            "Move 1 item to Trash…",
        ] {
            let rect = harness.get_by_label(label).rect();
            assert!(viewport.contains_rect(rect), "{label} at {rect:?}");
        }
        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(3);
        for label in [
            "Moving these files can break your AI tools.",
            "Cancel",
            "Move to Trash",
        ] {
            let rect = harness.get_by_label(label).rect();
            assert!(viewport.contains_rect(rect), "{label} at {rect:?}");
        }
        harness.get_by_label_contains("use Put Back in the Trash");
        let review = harness.state().state.confirmation.as_ref().unwrap();
        assert_eq!(review.moves.len(), 1);
        assert_eq!(review.moves[0].0, "~/.cache/huggingface");
        let state::PendingAction::Items(_, warnings) = &review.action else {
            panic!("expected item review");
        };
        assert!(warnings[&review.moves[0].0].contains("downloaded models"));
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.activity.is_empty());
        assert!(home.join(model).is_file());
    }

    #[test]
    fn warning_chip_click_explains_without_selecting() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/gui-model-chip");
        let model = ".cache/huggingface/hub/model.bin";
        plant(&home, &[(model, 15_000)]);
        let mut harness = harness(home);
        settle(&mut harness);
        nav(&mut harness, "Caches and logs");
        settle(&mut harness);
        let why = "AI tools can lose access to downloaded models.";
        let keep = "Leave the folder unchecked to keep it.";
        assert_eq!(harness.query_all_by_label(keep).count(), 0);
        let chip = harness
            .get_by_role_and_label(egui::Role::Button, "May break tools")
            .rect();
        harness
            .get_by_role_and_label(egui::Role::Button, "May break tools")
            .click();
        harness.run_steps(3);
        let below_chip = |rect: Rect| rect.top() >= chip.bottom() && rect.left() < chip.right();
        assert!(harness
            .query_all_by_label_contains(why)
            .any(|node| below_chip(node.rect())));
        assert!(below_chip(harness.get_by_label(keep).rect()));
        harness.get_by_label("What can stop working");
        assert_eq!(harness.state().state.focus_index(), Some(0));
        assert!(!harness.state().state.is_selected(0));
        shot(&mut harness, "warning-chip-open");
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        assert_eq!(harness.query_all_by_label(keep).count(), 0);
        assert!(!harness
            .query_all_by_label_contains(why)
            .any(|node| below_chip(node.rect())));
        harness.get_by_label("What can stop working");
        assert!(!harness.state().state.is_selected(0));
    }

    #[test]
    fn ai_app_data_requires_individual_selection_and_a_warning() {
        let home = fixture_home();
        let mut harness = harness(home.clone());
        settle(&mut harness);
        let mut data = CleanItem::unselected(
            home.join("Library/Application Support/Codex"),
            CleanCategory::AiAppData,
            "~/Library/Application Support/Codex".to_string(),
        );
        data.note = Some("Other tools may still use these files.".to_string());
        let prune = Arc::new(state::fake_prune::FakePrune::new(Ok(PathBuf::from(
            "/opt/homebrew/bin/uv",
        ))));
        harness.state_mut().state.inject_ai(prune, vec![data]);
        nav(&mut harness, "AI leftovers");
        harness
            .get_by_role_and_label(egui::Role::Button, "Check app data")
            .click();
        harness.run_steps(3);
        harness.get_by_label("Leave the folder unchecked to keep it.");
        assert!(!harness.state().state.is_selected(0));
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        harness.state_mut().state.toggle_all(&[0]);
        assert!(!harness.state().state.is_selected(0));
        harness
            .get_by_label("Select ~/Library/Application Support/Codex")
            .click();
        harness.run_steps(2);
        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(3);
        harness.get_by_label("Moving these files can break your AI tools.");
        harness.get_by_label("Cancel").click();
        harness.run_steps(3);
        assert!(harness.state().state.activity.is_empty());
    }

    #[test]
    fn ai_leftovers_list_groups_and_cancel_moves_nothing() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/gui-ai-home");
        plant(
            &home,
            &[
                (".cache/uv/archive/pkg.whl", 3_000_000),
                (".npm/_npx/4f2a/package.json", 900_000),
                (".codex/tmp/run.log", 200_000),
                (".gemini/tmp/chat.json", 60_000),
                (".claude/settings.json", 1_000),
                (".vault/vault.gpg", 1_000),
                (".config/agents/AGENTS.md", 1_000),
            ],
        );
        let mut harness = harness(home.clone());
        settle(&mut harness);
        nav(&mut harness, "AI leftovers");
        harness.get_by_label("Not scanned yet");
        assert!(!harness.state().state.is_loaded(Section::AiLeftovers));
        harness.get_by_label("Scan").click();
        settle(&mut harness);
        let names: Vec<String> = harness
            .state()
            .state
            .ai_items
            .iter()
            .map(|item| item.name.clone())
            .collect();
        for listed in ["~/.cache/uv", "~/.npm/_npx", "~/.codex/tmp"] {
            assert!(
                names.iter().any(|name| name == listed),
                "{listed} in {names:?}"
            );
        }
        assert!(names.iter().all(|name| !name.contains(".claude")
            && !name.contains(".vault")
            && !name.contains("agents")
            && !name.contains(".gemini/tmp")));
        assert!(harness
            .state()
            .state
            .ai_items
            .iter()
            .all(|item| !item.selected));
        assert!(harness.query_all_by_label("May break tools").count() >= 3);
        assert!(
            harness
                .query_all_by_label_contains("Removing the uv cache can stop AI tools")
                .count()
                >= 1
        );
        harness.state_mut().state.set_focus(0);
        harness.run_steps(2);
        harness.get_by_label("What can stop working");
        shot(&mut harness, "ai-leftovers");

        harness.get_by_label("Select ~/.cache/uv").click();
        harness.run_steps(2);
        harness.get_by_label("Select ~/.npm/_npx").click();
        harness.run_steps(2);
        let npx_warning = "Removing the npx cache can stop MCP servers.";
        let before_review = harness.query_all_by_label_contains(npx_warning).count();
        harness.get_by_label("Move 2 items to Trash…").click();
        harness.run_steps(3);
        harness.get_by_label("Move 2 items to Trash?");
        harness.get_by_label("Moving these files can break your AI tools.");
        assert_eq!(
            harness.query_all_by_label_contains(npx_warning).count(),
            before_review + 1
        );
        let review = harness.state().state.confirmation.as_ref().unwrap();
        let state::PendingAction::Items(_, warnings) = &review.action else {
            panic!("expected item review");
        };
        assert_eq!(warnings.len(), 2);
        assert!(warnings["~/.npm/_npx"].contains(npx_warning));
        assert!(warnings["~/.cache/uv"].contains("Python environments"));
        let moves: Vec<String> = harness
            .state()
            .state
            .confirmation
            .as_ref()
            .unwrap()
            .moves
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        assert_eq!(moves.len(), 2);
        assert!(moves.contains(&"~/.cache/uv".to_string()));
        assert!(moves.contains(&"~/.npm/_npx".to_string()));
        harness.get_by_label("Cancel").click();
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.busy.is_none());
        assert!(harness.state().state.activity.is_empty());
        assert!(home.join(".cache/uv/archive/pkg.whl").exists());
        assert!(home.join(".npm/_npx/4f2a/package.json").exists());
    }

    fn ai_cache_harness(
        folder: &str,
        prune: Arc<state::fake_prune::FakePrune>,
        in_use: &[&str],
    ) -> (PathBuf, Harness<'static, Dasypus>) {
        let home = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(folder);
        plant(
            &home,
            &[
                (".cache/uv/archive/pkg.whl", 3_000_000),
                (".npm/_npx/4f2a/package.json", 900_000),
            ],
        );
        let items = [(".cache/uv", 3_000_000), (".npm/_npx", 900_000)]
            .iter()
            .map(|(relative, bytes)| {
                let category = if in_use.contains(relative) {
                    CleanCategory::AiCacheInUse
                } else {
                    CleanCategory::AiCache
                };
                let mut item =
                    CleanItem::unselected(home.join(relative), category, format!("~/{relative}"));
                item.bytes = *bytes;
                item.complete = true;
                item
            })
            .collect();
        let mut harness = harness(home.clone());
        settle(&mut harness);
        harness.state_mut().state.inject_ai(prune, items);
        nav(&mut harness, "AI leftovers");
        (home, harness)
    }

    #[test]
    fn ai_leftovers_in_use_row_cannot_be_ticked_and_select_all_skips_it() {
        let prune = Arc::new(state::fake_prune::FakePrune::new(Ok(PathBuf::from(
            "/opt/homebrew/bin/uv",
        ))));
        let (_home, mut harness) = ai_cache_harness("gui-ai-in-use", prune.clone(), &[".npm/_npx"]);
        harness.get_by_label("AI tool cache, in use");
        assert_eq!(harness.query_all_by_label("In use").count(), 1);
        let (uv, npx) = (0, 1);
        assert!(harness.state().state.can_tick(uv));
        assert!(!harness.state().state.can_tick(npx));
        harness.get_by_label("Select ~/.npm/_npx").click();
        harness.run_steps(2);
        assert!(!harness.state().state.is_selected(npx));
        harness.state_mut().state.toggle_all(&[uv, npx]);
        harness.run_steps(2);
        assert!(!harness.state().state.is_selected(uv));
        harness.get_by_label("Select ~/.cache/uv").click();
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(uv));
        assert!(
            !harness.state().state.is_selected(npx),
            "select all skips it"
        );
        harness.state_mut().state.set_focus(npx);
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("In use").count(), 2);
        harness.get_by_label_contains("A program may be using this cache");
        assert!(
            harness.query_by_label("Prune…").is_none(),
            "npx has no prune command"
        );
        shot(&mut harness, "ai-leftovers-in-use");
        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(3);
        let moves = &harness.state().state.confirmation.as_ref().unwrap().moves;
        assert_eq!(moves, &[("~/.cache/uv".to_string(), 3_000_000)]);
        assert!(prune.runs().is_empty());
    }

    #[test]
    fn ai_prune_review_shows_the_command_and_runs_only_after_prune() {
        let prune = Arc::new(state::fake_prune::FakePrune::new(Ok(PathBuf::from(
            "/opt/homebrew/bin/uv",
        ))));
        let (home, mut harness) = ai_cache_harness("gui-ai-prune", prune.clone(), &[".cache/uv"]);
        let cache = home.join(".cache/uv");
        let line = format!(
            "/opt/homebrew/bin/uv cache prune --cache-dir {} --no-config",
            cache.display()
        );
        harness.state_mut().state.set_focus(0);
        harness.run_steps(2);
        harness.get_by_label("Prune runs");
        harness.get_by_label(&line);
        harness.get_by_label("Prune…").click();
        harness.run_steps(3);
        assert!(
            harness.state().state.confirmation.is_some(),
            "{}",
            harness.state().state.message.text()
        );
        harness.get_by_label("Prune the uv cache?");
        harness.get_by_label("This runs uv's own prune command. uv removes the cache entries it no longer needs itself. They do not go to the Trash, and Put Back will not work.");
        harness.get_by_label("The cache holds 3.00 MB now. This command runs:");
        harness.get_by_label("Cache folder: ~/.cache/uv");
        assert!(
            harness.query_all_by_label(&line).count() >= 2,
            "dialog and details panel"
        );
        shot(&mut harness, "ai-prune-review");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Cancel")
            .click();
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert!(prune.runs().is_empty(), "Cancel runs nothing");

        harness.get_by_label("Prune…").click();
        harness.run_steps(3);
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Prune")
            .click();
        harness.run_steps(2);
        settle(&mut harness);
        settle(&mut harness);
        let runs = prune.runs();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].command_line(), line);
        let state = &harness.state().state;
        assert_eq!(
            state.activity[0].summary,
            "Pruned the cache: Removed 3 files (2.9MiB)"
        );
        assert!(state
            .message
            .text()
            .starts_with("Pruned the cache: Removed 3 files"));
        assert!(
            cache.join("archive/pkg.whl").exists(),
            "only the tool removes entries"
        );
    }

    const UV_LOCK_TIMEOUT_TEXT: &str = "Cache is currently in-use, waiting for other uv processes to finish (use `--force` to override)\nerror: Timeout (30s) when waiting for lock on `/Users/me/.cache/uv` at `~/.cache/uv/.lock`, is another uv process running? You can set `UV_LOCK_TIMEOUT` to increase the timeout.";

    fn failed_prune() -> Arc<state::fake_prune::FakePrune> {
        Arc::new(state::fake_prune::FakePrune::with_output(
            Ok(PathBuf::from("/opt/homebrew/bin/uv")),
            dasypus::homebrew::CommandOutput {
                success: false,
                code: Some(2),
                stdout: String::new(),
                stderr: format!("{UV_LOCK_TIMEOUT_TEXT}\n"),
            },
        ))
    }

    fn run_reviewed_prune(harness: &mut Harness<'static, Dasypus>) {
        harness.state_mut().state.set_focus(0);
        harness.run_steps(2);
        harness.get_by_label("Prune…").click();
        harness.run_steps(3);
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Prune")
            .click();
        harness.run_steps(2);
        settle(harness);
        settle(harness);
    }

    #[test]
    fn ai_prune_failure_leaves_every_control_usable() {
        let prune = failed_prune();
        let (_home, mut harness) = ai_cache_harness("gui-ai-prune-failed", prune.clone(), &[]);
        run_reviewed_prune(&mut harness);
        assert_eq!(prune.runs().len(), 1);
        let state = &harness.state().state;
        assert!(
            state.busy.is_none(),
            "{:?}",
            state.busy.as_ref().map(|b| &b.label)
        );
        assert!(state.confirmation.is_none());
        assert!(state.notice.is_none());
        assert_eq!(state.ai_items.len(), 2, "{:?}", state.ai_items);
        shot(&mut harness, "ai-prune-failed");
        harness.state_mut().state.busy = Some(state::Busy {
            label: "Looking for installer files".to_string(),
            mutating: false,
            sections: vec![Section::Installers],
        });
        harness.run_steps(3);
        let stop = harness.get_by_label("Stop");
        let rect = stop.accesskit_node().bounding_box().unwrap();
        assert!(
            rect.x1 <= 1240.0,
            "Stop is drawn off the window at {rect:?}"
        );
        stop.click();
        harness.run_steps(2);
        assert!(harness.state().state.busy.is_none(), "Stop works");
        let state = &harness.state().state;
        let (uv, npx) = (0, 1);
        assert!(state.can_tick(npx), "{:?}", state.ai_items[npx].category);
        harness.get_by_label("Select ~/.npm/_npx").click();
        harness.run_steps(2);
        assert!(
            harness.state().state.is_selected(npx),
            "tick after the failure"
        );
        harness.state_mut().state.set_focus(uv);
        harness.run_steps(2);
        harness.get_by_label("Prune…");
        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(3);
        assert!(
            harness.state().state.confirmation.is_some(),
            "another review opens"
        );
        harness.get_by_label("Cancel").click();
        harness.run_steps(3);
        nav(&mut harness, "Caches and logs");
        settle(&mut harness);
        assert_eq!(harness.state().state.section, Section::Clean);
        harness.get_by_label("Scan again").click();
        harness.run_steps(1);
        settle(&mut harness);
        assert!(
            harness.state().state.message.text().starts_with("Found"),
            "a scan ran: {}",
            harness.state().state.message.text()
        );
    }

    fn panic_was_logged(state: &state::State) -> bool {
        state.activity.first().is_some_and(|entry| {
            entry.failed
                && entry
                    .details
                    .iter()
                    .any(|line| line.contains(state::test_panic::MARKER))
        })
    }

    #[test]
    fn a_scan_that_panics_reports_it_and_every_control_stays_usable() {
        state::test_panic::quiet();
        let prune = Arc::new(state::fake_prune::FakePrune::new(Ok(PathBuf::from(
            "/opt/homebrew/bin/uv",
        ))));
        let (_home, mut harness) = ai_cache_harness("gui-scan-panic", prune, &[]);
        harness.state_mut().state.ai_processes =
            Arc::new(|| panic!("{}", state::test_panic::MARKER));
        harness.get_by_label("Scan again").click();
        harness.run_steps(1);
        settle(&mut harness);
        let state = &harness.state().state;
        assert!(state.busy.is_none());
        assert!(state.message.is_error(), "{}", state.message.text());
        assert!(panic_was_logged(state));
        harness
            .get_by_label_contains("Dasypus hit an internal error while looking for AI leftovers.");

        harness.state_mut().state.ai_processes = Arc::new(|| Some(Vec::new()));
        harness
            .get_by_role_and_label(egui::Role::Button, "Scan")
            .click();
        harness.run_steps(1);
        settle(&mut harness);
        assert_eq!(harness.state().state.ai_items.len(), 2);
        harness.get_by_label("Select ~/.npm/_npx").click();
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(1), "tick after the panic");
        nav(&mut harness, "Caches and logs");
        assert_eq!(harness.state().state.section, Section::Clean);
    }

    #[test]
    fn a_prune_that_panics_says_items_may_have_moved_and_refreshes() {
        state::test_panic::quiet();
        let prune = Arc::new(state::fake_prune::FakePrune::panicking(Ok(PathBuf::from(
            "/opt/homebrew/bin/uv",
        ))));
        let (_home, mut harness) = ai_cache_harness("gui-prune-panic", prune.clone(), &[]);
        run_reviewed_prune(&mut harness);
        assert_eq!(prune.runs().len(), 1);
        let state = &harness.state().state;
        assert!(state.busy.is_none() && state.confirmation.is_none());
        assert!(state.message.is_error());
        assert_eq!(
            state.message.text(),
            "Dasypus hit an internal error while pruning the cache. Some items may already have moved or been removed. Nothing else was changed after that point. You can try again. List refreshed."
        );
        assert!(panic_was_logged(state));
        assert!(
            state.is_loaded(Section::AiLeftovers),
            "the list was scanned again"
        );
        harness.get_by_label("Select ~/.npm/_npx").click();
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(1), "tick after the panic");
        nav(&mut harness, "Caches and logs");
        assert_eq!(harness.state().state.section, Section::Clean);
    }

    const LOCK_SENTENCE: &str = "Prune stopped: other uv processes held the cache for 30 seconds, so nothing was removed. Close the tools started by uv, then prune again.";

    #[test]
    fn ai_prune_lock_timeout_says_what_happened_in_plain_words() {
        let prune = failed_prune();
        let (_home, mut harness) = ai_cache_harness("gui-ai-prune-lock", prune.clone(), &[]);
        run_reviewed_prune(&mut harness);
        let state = &harness.state().state;
        assert!(
            state.message.text().starts_with(LOCK_SENTENCE),
            "status: {}",
            state.message.text()
        );
        assert!(state.message.is_error());
        assert_eq!(state.activity.len(), 1, "one Activity entry");
        assert_eq!(state.activity[0].summary, LOCK_SENTENCE);
        assert!(state.activity[0].failed);
        assert!(state.activity[0]
            .details
            .iter()
            .any(|line| line.starts_with("error: Timeout (30s)")));
        harness.get_by_label_contains("Prune stopped: other uv processes held the cache");
        nav(&mut harness, "Caches and logs");
        assert!(
            !harness.state().state.message.is_error(),
            "the error clears when you move on: {}",
            harness.state().state.message.text()
        );
    }

    #[test]
    fn ai_prune_that_cannot_start_reports_why_and_frees_the_app() {
        let prune = Arc::new(state::fake_prune::FakePrune::with_output(
            Ok(PathBuf::from("/opt/homebrew/bin/uv")),
            dasypus::homebrew::CommandOutput {
                stderr: "uv did not start: No such file or directory (os error 2)".to_string(),
                ..Default::default()
            },
        ));
        let (_home, mut harness) = ai_cache_harness("gui-ai-prune-nostart", prune, &[]);
        run_reviewed_prune(&mut harness);
        let state = &harness.state().state;
        assert!(
            state
                .message
                .text()
                .starts_with("Prune failed: uv did not start: No such file or directory"),
            "{}",
            state.message.text()
        );
        assert!(state.message.is_error());
        assert!(state.busy.is_none() && state.confirmation.is_none());
        harness.get_by_label("Prune…").click();
        harness.run_steps(3);
        assert!(
            harness.state().state.confirmation.is_some(),
            "another review opens"
        );
    }

    #[test]
    fn ai_prune_review_says_uv_is_busy_and_names_what_holds_it() {
        let prune = Arc::new(state::fake_prune::FakePrune::new(Ok(PathBuf::from(
            "/opt/homebrew/bin/uv",
        ))));
        let (_home, mut harness) =
            ai_cache_harness("gui-ai-prune-busy", prune.clone(), &[".cache/uv"]);
        harness.state_mut().state.set_focus(0);
        harness.run_steps(2);
        harness.get_by_label("Prune…").click();
        harness.run_steps(3);
        assert!(
            harness.query_by_label_contains("uv is busy").is_none(),
            "no uv process, no notice"
        );
        harness.get_by_label("Cancel").click();
        harness.run_steps(3);

        let fake = Arc::new(state::fake_processes::FakeProcesses::new(
            &[
                (
                    4812,
                    "/Users/me/.local/bin/uv tool uvx mcp-for-blender==2.1.9",
                ),
                (
                    4813,
                    "/Users/me/.local/bin/uv tool uvx serena start-mcp-server",
                ),
            ],
            &[],
        ));
        harness.state_mut().state.ai_processes = Arc::new(move || Some(fake.list()));
        harness.get_by_label("Prune…").click();
        harness.run_steps(3);
        harness.get_by_label("uv is busy: uvx is running 2 tools. Prune waits up to 30 seconds for them to let go of the cache, and may stop without removing anything.");
        harness.get_by_label("4812  uv tool uvx mcp-for-blender==2.1.9");
        harness.get_by_label("4813  uv tool uvx serena");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Prune");
        shot(&mut harness, "ai-prune-busy-review");
        harness.state_mut().state.accept_confirmation();
        assert_eq!(
            harness
                .state()
                .state
                .busy
                .as_ref()
                .map(|busy| busy.label.as_str()),
            Some("Pruning: waiting up to 30 seconds while uvx is running 2 tools")
        );
        settle(&mut harness);
        settle(&mut harness);
        assert_eq!(prune.runs().len(), 1, "Prune stays allowed");
    }

    const MCP: &str = "uvx mcp-for-blender";
    const LONG: &str = "uvx --from /Users/me/.cache/uv/archive-v0/abc123/lib/python3.12/site-packages/serena very_long_module_name_for_testing --context ide-assistant";

    fn ai_quit_harness(
        folder: &str,
        commands: &[(i32, &str)],
        ignores_term: &[i32],
    ) -> (
        Arc<state::fake_processes::FakeProcesses>,
        Harness<'static, Dasypus>,
    ) {
        let prune = Arc::new(state::fake_prune::FakePrune::new(Ok(PathBuf::from(
            "/opt/homebrew/bin/uv",
        ))));
        let (_home, mut harness) = ai_cache_harness(folder, prune, &[]);
        let fake = Arc::new(state::fake_processes::FakeProcesses::new(
            commands,
            ignores_term,
        ));
        let list = Arc::clone(&fake);
        harness.state_mut().state.ai_processes = Arc::new(move || Some(list.list()));
        harness.state_mut().state.process_control = fake.clone();
        harness.get_by_label("Scan again").click();
        harness.run_steps(1);
        settle(&mut harness);
        harness.state_mut().state.set_focus(0);
        harness.run_steps(2);
        assert_eq!(
            harness.state().state.ai_items[0].category,
            CleanCategory::AiCacheInUse
        );
        (fake, harness)
    }

    fn open_quit(harness: &mut Harness<'static, Dasypus>, button: &str) {
        harness.get_all_by_label(button).next().unwrap().click();
        harness.run_steps(3);
    }

    fn click_button(harness: &mut Harness<'static, Dasypus>, label: &str) {
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        harness.run_steps(3);
    }

    fn assert_inspector_fits(harness: &Harness<'static, Dasypus>, label: &str) {
        let rect = harness
            .get_by_label(label)
            .accesskit_node()
            .bounding_box()
            .unwrap();
        assert!(
            rect.x1 <= 1240.0 - 8.0,
            "{label} drawn past the inspector at {rect:?}"
        );
    }

    #[test]
    fn ai_in_use_cache_lists_its_pids_and_quit_takes_two_steps_with_cancel_default() {
        let (fake, mut harness) = ai_quit_harness("gui-ai-quit", &[(4812, MCP), (4813, LONG)], &[]);
        harness.get_by_label("4812  uvx mcp-for-blender");
        let long = harness
            .get_all_by_label_contains("4813  uvx --from serena very_long")
            .next()
            .unwrap()
            .accesskit_node()
            .bounding_box()
            .unwrap();
        assert!(long.x1 <= 1240.0, "{long:?}");
        assert_eq!(harness.get_all_by_label("Quit…").count(), 2);
        assert_inspector_fits(&harness, "Quit all…");
        for quit in harness.get_all_by_label("Quit…") {
            let rect = quit.accesskit_node().bounding_box().unwrap();
            assert!(rect.x1 <= 1240.0 - 8.0, "Quit… drawn off at {rect:?}");
        }
        shot(&mut harness, "ai-in-use-pids");

        open_quit(&mut harness, "Quit…");
        harness.get_by_label("Quit what uses this cache?");
        harness.get_by_label(state::QUIT_WARNING);
        harness.get_by_label(&format!("PID 4812  {MCP}"));
        shot(&mut harness, "ai-quit-warning");
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(
            harness.state().state.confirmation.is_none(),
            "Return cancels step 1"
        );

        open_quit(&mut harness, "Quit…");
        click_button(&mut harness, "Cancel");
        assert!(harness.state().state.confirmation.is_none());

        open_quit(&mut harness, "Quit…");
        click_button(&mut harness, "Continue");
        harness.get_by_label("Quit 1 process?");
        harness.get_by_label("PID 4812  uvx mcp-for-blender");
        shot(&mut harness, "ai-quit-confirm");
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(
            harness.state().state.confirmation.is_none(),
            "Return cancels step 2"
        );
        assert!(harness.state().state.busy.is_none(), "Return does not quit");

        open_quit(&mut harness, "Quit…");
        click_button(&mut harness, "Continue");
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());

        open_quit(&mut harness, "Quit…");
        click_button(&mut harness, "Continue");
        click_button(&mut harness, "Cancel");
        assert!(harness.state().state.confirmation.is_none());
        assert!(fake.signals().is_empty(), "Cancel and Return send nothing");

        open_quit(&mut harness, "Quit…");
        click_button(&mut harness, "Continue");
        click_button(&mut harness, "Quit");
        settle(&mut harness);
        settle(&mut harness);
        assert_eq!(
            fake.signals(),
            [(4812, dasypus::ai_leftovers::QuitSignal::Term)]
        );
        let state = &harness.state().state;
        assert_eq!(state.message.text(), "1 process quit. List refreshed.");
        assert_eq!(
            state.activity[0].summary,
            "PID 4812 uvx mcp-for-blender: SIGTERM sent, it quit."
        );
        assert_eq!(state.activity[0].details, [MCP]);
        assert!(!state.activity[0].failed);
        assert_eq!(state.holders_for(0).len(), 1, "the list was scanned again");
        assert!(harness
            .query_by_label("4812  uvx mcp-for-blender")
            .is_none());
        assert!(
            harness.query_by_label("Quit all…").is_none(),
            "one process left"
        );
    }

    #[test]
    fn ai_quit_all_reports_a_process_that_keeps_running_and_force_quit_ends_it() {
        let (fake, mut harness) =
            ai_quit_harness("gui-ai-force", &[(4812, MCP), (4813, LONG)], &[4813]);
        open_quit(&mut harness, "Quit all…");
        harness.get_by_label(&format!("PID 4813  {LONG}"));
        click_button(&mut harness, "Continue");
        harness.get_by_label("Quit 2 processes?");
        click_button(&mut harness, "Quit");
        settle(&mut harness);
        settle(&mut harness);
        use dasypus::ai_leftovers::QuitSignal::{Kill, Term};
        assert_eq!(fake.signals(), [(4812, Term), (4813, Term)]);
        let state = &harness.state().state;
        assert_eq!(
            state.message.text(),
            "1 of 2 processes quit; 1 did not. See Activity. Still running: PID 4813. Force quit… is in the details panel. List refreshed."
        );
        assert!(state.message.is_error());
        assert_eq!(state.activity.len(), 2);
        assert!(state.activity[1]
            .summary
            .ends_with(": SIGTERM sent, still running after 5 seconds."));
        assert_inspector_fits(&harness, "Force quit…");
        open_quit(&mut harness, "Force quit…");
        harness.get_by_label("Force quit 1 process?");
        harness.get_by_label(state::FORCE_QUIT_WARNING);
        harness.get_by_label(&format!("PID 4813  {LONG}"));
        shot(&mut harness, "ai-force-quit");
        harness.key_press(Key::Enter);
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert_eq!(fake.signals().len(), 2, "Return sends nothing");

        open_quit(&mut harness, "Force quit…");
        click_button(&mut harness, "Force Quit");
        settle(&mut harness);
        settle(&mut harness);
        assert_eq!(fake.signals(), [(4812, Term), (4813, Term), (4813, Kill)]);
        let state = &harness.state().state;
        assert_eq!(state.message.text(), "1 process quit. List refreshed.");
        assert!(state.still_running.is_empty());
        assert_eq!(state.ai_items[0].category, CleanCategory::AiCache);
    }

    #[test]
    fn ai_in_use_cache_shows_eight_pids_then_and_n_more() {
        let commands: Vec<(i32, String)> = (0..9)
            .map(|at| (5000 + at, format!("uvx tool-{at}")))
            .collect();
        let borrowed: Vec<(i32, &str)> = commands
            .iter()
            .map(|(pid, command)| (*pid, command.as_str()))
            .collect();
        let (fake, mut harness) = ai_quit_harness("gui-ai-nine", &borrowed, &[]);
        for at in 0..8 {
            harness.get_by_label(&format!("{}  uvx tool-{at}", 5000 + at));
        }
        assert!(harness.query_by_label("5008  uvx tool-8").is_none());
        harness.get_by_label("and 1 more");
        assert_eq!(harness.get_all_by_label("Quit…").count(), 8);
        harness.get_by_label("Quit all…");
        let pids: Vec<i32> = (5000..5009).collect();
        harness
            .state_mut()
            .state
            .review_quit(&pids, dasypus::ai_leftovers::QuitSignal::Term);
        harness.run_steps(3);
        harness.get_by_label("PID 5000  uvx tool-0");
        let moves = &harness.state().state.confirmation.as_ref().unwrap().moves;
        assert_eq!(moves.len(), 9, "the dialog list scrolls to all nine");
        assert_eq!(moves[8].0, "PID 5008  uvx tool-8");
        click_button(&mut harness, "Cancel");
        assert!(fake.signals().is_empty());
    }

    #[test]
    fn ai_prune_lock_timeout_names_the_pids_still_holding_the_cache() {
        let prune = failed_prune();
        let (_home, mut harness) = ai_cache_harness("gui-ai-prune-lock-pids", prune, &[]);
        let fake = Arc::new(state::fake_processes::FakeProcesses::new(
            &[(4812, MCP), (4813, LONG), (4814, "uvx a"), (4815, "uvx b")],
            &[],
        ));
        harness.state_mut().state.ai_processes = Arc::new(move || Some(fake.list()));
        run_reviewed_prune(&mut harness);
        let state = &harness.state().state;
        assert!(
            state.message.text().starts_with(&format!(
                "{LOCK_SENTENCE} Still using it: PID 4812, 4813, 4814, and 1 more."
            )),
            "{}",
            state.message.text()
        );
        assert_eq!(state.activity[0].summary, LOCK_SENTENCE);
        assert!(state.activity[0]
            .details
            .contains(&"Still using the cache: PID 4815: uvx b".to_string()));
        assert!(state.activity[0]
            .details
            .contains(&format!("Still using the cache: PID 4813: {LONG}")));
    }

    #[test]
    fn ai_prune_is_not_offered_when_uv_is_not_trusted() {
        let prune = Arc::new(state::fake_prune::FakePrune::new(Err(
            "Dasypus did not use the uv at /usr/local/bin/uv: it is owned by another user."
                .to_string(),
        )));
        let (_home, mut harness) = ai_cache_harness("gui-ai-untrusted", prune.clone(), &[]);
        harness.state_mut().state.set_focus(0);
        harness.run_steps(2);
        harness.get_by_label_contains("Not offered. Dasypus did not use the uv");
        assert!(harness.query_by_label("Prune…").is_none());
        harness.state_mut().state.review_prune();
        assert!(harness.state().state.confirmation.is_none());
        assert!(prune.runs().is_empty());
    }

    const CHAT_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const CHAT_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const CHAT_C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

    fn chats_home() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-scratch/gui-chats-{}-{stamp}",
            std::process::id()
        ));
        let claude = |id: &str, title: &str| {
            format!("{{\"type\":\"user\",\"cwd\":\"/Users/me/p\",\"timestamp\":\"2026-11-01T10:00:00Z\"}}\n{{\"type\":\"ai-title\",\"aiTitle\":\"{title}\"}}\n{id}\n")
        };
        let files = [
            (
                format!(".claude/projects/-p/{CHAT_A}.jsonl"),
                claude(CHAT_A, "Alpha chat"),
            ),
            (
                format!(".claude/projects/-p/{CHAT_A}/sub.jsonl"),
                "{}".to_string(),
            ),
            (
                format!(".claude/projects/-p/{CHAT_B}.jsonl"),
                claude(CHAT_B, "Beta chat"),
            ),
            (
                format!(".codex/archived_sessions/rollout-2026-11-02T10-00-00-{CHAT_C}.jsonl"),
                "{\"payload\":{\"cwd\":\"/Users/me/c\"}}\n".to_string(),
            ),
            (
                ".local/share/opencode/opencode.db".to_string(),
                "sqlite".to_string(),
            ),
            (".claude/settings.json".to_string(), "{}".to_string()),
        ];
        for (file, text) in &files {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            if !file.contains(CHAT_B) {
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(SystemTime::now() - Duration::from_secs(2 * 86_400))
                    .unwrap();
            }
        }
        home
    }

    fn scanned_chats(home: &Path) -> Harness<'static, Dasypus> {
        let mut harness = harness(home.to_path_buf());
        settle(&mut harness);
        nav(&mut harness, "Terminal chats");
        harness.get_by_label("Not scanned yet");
        assert!(!harness.state().state.is_loaded(Section::TerminalChats));
        harness.get_by_label("Scan").click();
        settle(&mut harness);
        harness
    }

    fn chat_index(harness: &Harness<'static, Dasypus>, id: &str) -> usize {
        harness
            .state()
            .state
            .chats
            .iter()
            .position(|chat| chat.id == id)
            .unwrap()
    }

    #[test]
    fn terminal_chats_group_rows_and_a_tool_header_ticks_only_that_tools_movable_rows() {
        let home = chats_home();
        let mut harness = scanned_chats(&home);
        for group in ["Claude Code  2", "Codex  1", "OpenCode  1"] {
            harness.get_by_label(group);
        }
        for title in ["Alpha chat", "Beta chat"] {
            assert!(harness.query_all_by_label(title).count() >= 1, "{title}");
        }
        harness.get_by_label(DATABASE_REASON);
        assert!(harness.query_all_by_label("In use").count() >= 1);
        assert_eq!(
            harness.query_all_by_label("Show in Finder").count(),
            2,
            "the database row and the details panel"
        );
        let state = &harness.state().state;
        assert_eq!(state.chats.len(), 4);
        assert!(state.chats.iter().all(|chat| !chat.selected));
        let (alpha, beta, codex) = (
            chat_index(&harness, CHAT_A),
            chat_index(&harness, CHAT_B),
            chat_index(&harness, CHAT_C),
        );
        let database = state
            .chats
            .iter()
            .position(|chat| chat.state == ChatState::Database)
            .unwrap();
        assert!(state.can_tick(alpha) && state.can_tick(codex));
        assert!(!state.can_tick(beta), "in use");
        assert!(!state.can_tick(database), "database store");
        assert_eq!(state.chats[alpha].paths.len(), 2);

        harness.get_by_label("Select all Claude Code").click();
        harness.run_steps(2);
        let state = &harness.state().state;
        assert!(state.is_selected(alpha));
        assert!(!state.is_selected(beta) && !state.is_selected(codex));
        assert!(!state.is_selected(database));
        assert_eq!(state.selected_total(Section::TerminalChats).0, 1);
        harness.get_by_label("Move 1 conversation to Trash…");
        harness.state_mut().state.set_focus(alpha);
        harness.run_steps(2);
        harness.get_by_label("Moves to Trash");
        shot(&mut harness, "terminal-chats");

        harness.state_mut().state.filter[Section::TerminalChats.index()] = "codex".to_string();
        assert_eq!(harness.state().state.visible_chats(), [codex]);
        harness.state_mut().state.filter[Section::TerminalChats.index()] = "alpha".to_string();
        assert_eq!(harness.state().state.visible_chats(), [alpha]);
        harness.state_mut().state.filter[Section::TerminalChats.index()].clear();
        harness.state_mut().state.chat_age = Some(7);
        assert!(harness.state().state.visible_chats().is_empty());
        harness.state_mut().state.chat_age = None;
        assert_eq!(harness.state().state.visible_chats().len(), 4);
    }

    #[test]
    fn terminal_chats_select_all_skips_in_use_and_database_rows_and_cancel_moves_nothing() {
        let home = chats_home();
        let mut harness = scanned_chats(&home);
        harness.get_by_label("Select all").click();
        harness.run_steps(2);
        let state = &harness.state().state;
        let selected: Vec<&str> = state
            .chats
            .iter()
            .filter(|chat| chat.selected)
            .map(|chat| chat.id.as_str())
            .collect();
        assert_eq!(selected, [CHAT_A, CHAT_C]);

        harness
            .get_by_label("Move 2 conversations to Trash…")
            .click();
        harness.run_steps(3);
        harness.get_by_label("Move 2 conversations to Trash?");
        for note in state::CHAT_NOTES {
            harness.get_by_label(note);
        }
        harness.get_by_label_contains("in 2 conversations");
        let moves: Vec<String> = harness
            .state()
            .state
            .confirmation
            .as_ref()
            .unwrap()
            .moves
            .iter()
            .map(|(line, _)| line.clone())
            .collect();
        assert_eq!(moves.len(), 2);
        assert!(
            moves[0].starts_with("Claude Code · /Users/me/p · "),
            "{moves:?}"
        );
        assert!(moves[1].starts_with("Codex · /Users/me/c · "), "{moves:?}");
        shot(&mut harness, "terminal-chats-review");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Cancel")
            .click();
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.busy.is_none());
        assert!(harness.state().state.activity.is_empty());
        for chat in &harness.state().state.chats {
            assert!(chat.main.exists(), "{}", chat.main.display());
            for item in &chat.paths {
                assert!(item.path.exists(), "{}", item.path.display());
            }
        }

        harness
            .get_by_label("Move 2 conversations to Trash…")
            .click();
        harness.run_steps(3);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        assert!(
            harness.state().state.confirmation.is_none(),
            "Return cancels"
        );
        assert!(harness.state().state.activity.is_empty());
        assert!(home
            .join(format!(".claude/projects/-p/{CHAT_A}.jsonl"))
            .exists());
    }

    #[test]
    fn duplicate_files_page_keeps_the_oldest_copy_unticked_and_select_all_skips_it() {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-scratch/gui-duplicates-{}-{stamp}",
            std::process::id()
        ));
        let data: Vec<u8> = (0..1_200_000).map(|index| (index % 253) as u8).collect();
        for (file, days) in [
            ("Documents/report.pdf", 30),
            ("Downloads/report copy.pdf", 2),
            ("Desktop/report.pdf", 1),
        ] {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &data).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(days * 86_400))
                .unwrap();
        }
        let mut harness = harness(home.clone());
        settle(&mut harness);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::Num7);
        harness.run_steps(2);
        assert_eq!(harness.state().state.section, Section::Duplicates);
        harness.get_by_label("Not scanned yet");
        assert!(!harness.state().state.is_loaded(Section::Duplicates));
        harness.get_by_label("Scan").click();
        settle(&mut harness);

        harness.get_by_label("report.pdf · 1.20 MB each · 3 copies · 2.40 MB reclaimable");
        assert!(
            harness.query_all_by_label("~/Documents/report.pdf").count() >= 1,
            "the row, and the details panel"
        );
        assert_eq!(harness.query_all_by_label("Kept").count(), 1);
        let state = &harness.state().state;
        assert_eq!(state.duplicate_items.len(), 3);
        let kept = state
            .duplicate_items
            .iter()
            .position(|item| item.category == CleanCategory::KeptCopy)
            .unwrap();
        assert!(state.duplicate_items[kept]
            .path
            .ends_with("Documents/report.pdf"));
        assert!(!state.can_tick(kept));
        assert!((0..3)
            .filter(|&index| index != kept)
            .all(|index| state.can_tick(index)));
        assert!(state.duplicate_items.iter().all(|item| !item.selected));
        harness.state_mut().state.toggle(kept);
        assert!(
            !harness.state().state.is_selected(kept),
            "kept copy stays clear"
        );

        harness.get_by_label("Select all").click();
        harness.run_steps(2);
        let state = &harness.state().state;
        assert!(!state.is_selected(kept));
        assert_eq!(state.selected_total(Section::Duplicates), (2, 2_400_000));
        shot(&mut harness, "duplicates");

        harness.get_by_label("Move 2 items to Trash…").click();
        harness.run_steps(3);
        harness.get_by_label("Move 2 items to Trash?");
        let moves = harness
            .state()
            .state
            .confirmation
            .as_ref()
            .unwrap()
            .moves
            .len();
        assert_eq!(moves, 2);
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Cancel")
            .click();
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.activity.is_empty());
        for item in &harness.state().state.duplicate_items {
            assert!(item.path.exists(), "{}", item.path.display());
        }

        harness.get_by_label("Select all").click();
        harness.run_steps(2);
        assert_eq!(
            harness.state().state.selected_total(Section::Duplicates).0,
            0
        );
    }

    #[test]
    fn virtual_machines_hint_counts_only_rows_that_can_move() {
        let home =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/gui-vm-hint-home");
        plant(
            &home,
            &[
                (
                    "Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw",
                    4_000_000,
                ),
                ("VMs/Ubuntu.utm/Data/disk.qcow2", 2_500_000),
            ],
        );
        let mut harness = harness(home);
        settle(&mut harness);
        harness.state_mut().state.scan(Section::VirtualMachines);
        settle(&mut harness);
        let items = &harness.state().state.vm_items;
        assert_eq!(items.len(), 2);
        let all: u64 = items.iter().map(|item| item.bytes).sum();
        let movable: u64 = items
            .iter()
            .filter(|item| item.category.can_move())
            .map(|item| item.bytes)
            .sum();
        assert!(movable > 0 && movable < all);
        assert_eq!(
            harness.state().nav_hint(Section::VirtualMachines),
            format_bytes(movable)
        );
    }

    #[test]
    fn virtual_machines_keep_docker_unticked_and_take_keys() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/gui-vm-home");
        plant(
            &home,
            &[
                (
                    "Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw",
                    4_000_000,
                ),
                (".orbstack/data/disk.img", 1_500_000),
                ("VMs/Ubuntu.utm/Data/disk.qcow2", 2_500_000),
                ("VMs/Windows 11.pvm/disk.hdd", 2_000_000),
                (
                    "Library/Developer/CoreSimulator/Devices/0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9/data/x",
                    300_000,
                ),
            ],
        );
        let mut harness = harness(home.clone());
        settle(&mut harness);
        nav(&mut harness, "Virtual machines");
        harness.get_by_label("Not scanned yet");
        harness.get_by_label("Scan").click();
        settle(&mut harness);
        let items = harness.state().state.vm_items.clone();
        let index = |name: &str| items.iter().position(|item| item.name == name).unwrap();
        let (docker, orbstack, ubuntu) =
            (index("Docker.raw"), index(".orbstack"), index("Ubuntu.utm"));
        index("Windows 11.pvm");
        assert_eq!(items.len(), 5);
        assert!(!harness.state().state.can_tick(docker));
        assert!(harness.state().state.can_tick(ubuntu));
        harness.get_by_label("Select Ubuntu.utm");
        assert!(
            harness
                .query_all_by_label_contains("Moving this breaks Docker/OrbStack.")
                .count()
                >= 2
        );

        harness.state_mut().state.toggle(docker);
        assert!(!harness.state().state.is_selected(docker));
        let all: Vec<usize> = (0..items.len()).collect();
        harness.state_mut().state.toggle_all(&all);
        assert!(!harness.state().state.is_selected(docker));
        assert!(!harness.state().state.is_selected(orbstack));
        assert_eq!(
            harness
                .state()
                .state
                .selected_total(Section::VirtualMachines)
                .0,
            3
        );
        harness.state_mut().state.toggle_all(&all);
        assert_eq!(
            harness
                .state()
                .state
                .selected_total(Section::VirtualMachines)
                .0,
            0
        );

        let order = harness.state().visible_order();
        harness.state_mut().state.set_focus(order[0]);
        harness.run_steps(2);
        harness.key_press(Key::ArrowDown);
        harness.run_steps(2);
        assert_eq!(harness.state().state.focus_index(), Some(order[1]));
        harness.state_mut().state.set_focus(ubuntu);
        harness.run_steps(2);
        harness.key_press(Key::Space);
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(ubuntu));
        harness.state_mut().state.set_focus(docker);
        harness.run_steps(2);
        harness.key_press(Key::Space);
        harness.run_steps(2);
        assert!(!harness.state().state.is_selected(docker));
        shot(&mut harness, "virtual-machines");
    }

    #[test]
    fn disk_map_measures_on_request_and_protects_home_folders() {
        let home = fixture_home();
        let mut harness = harness(home.clone());
        settle(&mut harness);
        nav(&mut harness, "Disk map");
        harness.run_steps(2);
        harness.get_by_label("Not measured yet");
        harness.get_by_label("Measure").click();
        settle(&mut harness);
        let library = harness
            .state()
            .state
            .disk_items
            .iter()
            .position(|item| item.name == "Library")
            .unwrap();
        harness.state_mut().state.set_focus(library);
        harness.run_steps(2);
        harness.get_by_label_contains("Protected.");
        assert!(harness
            .get_by_label("Move to Trash…")
            .accesskit_node()
            .is_disabled());
        harness.state_mut().state.toggle(library);
        harness.state_mut().state.review();
        assert!(harness.state().state.confirmation.is_none());
        shot(&mut harness, "disk");
    }

    #[test]
    fn a_deep_breadcrumb_stays_on_one_line_with_an_ellipsis_for_the_middle() {
        let names: Vec<String> = (1..=12)
            .map(|level| format!("a-rather-long-folder-name-{level:02}"))
            .collect();
        let deep = names.iter().fold(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/gui-deep-breadcrumb"),
            |path, name| path.join(name),
        );
        std::fs::create_dir_all(&deep).unwrap();
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Disk map");
        harness.state_mut().state.open_folder(deep.clone());
        settle(&mut harness);
        harness.run_steps(2);
        let rows_of = |label: &str| -> Vec<f64> {
            harness
                .query_all_by_label(label)
                .map(|node| {
                    let rect = node.accesskit_node().bounding_box().unwrap();
                    (rect.y0 + rect.y1) / 2.0
                })
                .collect()
        };
        let trash_row = rows_of("Move to Trash…")[0];
        for crumb in ["Startup disk", "…", names[10].as_str(), names[11].as_str()] {
            assert!(
                rows_of(crumb)
                    .iter()
                    .any(|row| (row - trash_row).abs() < 2.0),
                "{crumb} is not on the Trash button's line"
            );
        }
        assert!(harness.query_by_label(&names[2]).is_none());
        let full_path = deep.display().to_string();
        assert!(harness.query_by_label(&full_path).is_none());
        harness.get_by_label("…").hover();
        harness.run_steps(12);
        harness.get_by_label(&full_path);
        shot(&mut harness, "disk-deep-breadcrumb");
    }

    #[test]
    fn disk_map_moves_several_ticked_items_only_after_review() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/gui-disk-home");
        let caches = home.join("Library/Caches");
        let media = caches.join("com.example.player/media");
        let editor = caches.join("com.example.editor");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::create_dir_all(&editor).unwrap();
        std::fs::write(media.join("film.bin"), vec![4_u8; 3_000_000]).unwrap();
        std::fs::write(media.join("clip.bin"), vec![4_u8; 1_200_000]).unwrap();
        std::fs::write(editor.join("drafts.bin"), vec![5_u8; 40_000]).unwrap();
        let mut harness = harness(home.clone());
        settle(&mut harness);
        nav(&mut harness, "Disk map");
        harness.state_mut().state.open_folder(caches.clone());
        settle(&mut harness);
        let items = &harness.state().state.disk_items;
        assert!(
            items.iter().any(|item| !item.nested.is_empty()),
            "folders carry their largest items for the map"
        );
        let index = |name: &str| items.iter().position(|item| item.name == name).unwrap();
        let (first, second) = (index("com.example.player"), index("com.example.editor"));
        harness.state_mut().state.toggle(first);
        harness.state_mut().state.toggle(second);
        harness.run_steps(2);
        shot(&mut harness, "disk-selected");
        harness.get_by_label("Move 2 items to Trash…").click();
        harness.run_steps(3);
        harness.get_by_label("Move 2 items to Trash?");
        harness.get_by_label_contains("A folder moves with everything in it.");
        let reviewed: Vec<String> = harness
            .state()
            .state
            .confirmation
            .as_ref()
            .unwrap()
            .moves
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        assert_eq!(
            reviewed,
            [
                "~/Library/Caches/com.example.player",
                "~/Library/Caches/com.example.editor"
            ]
        );
        shot(&mut harness, "disk-review");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Cancel")
            .click();
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.busy.is_none());
        assert!(media.exists() && editor.exists());
        assert_eq!(harness.state().state.selected_total(Section::Disk).0, 2);
    }

    #[test]
    fn a_process_list_that_cannot_be_read_says_so() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "System");
        harness.state_mut().state.hold_status_refresh();
        harness.state_mut().state.cpu_samples = [dasypus::system::CpuSample {
            at: std::time::Instant::now(),
            processes: Default::default(),
        }]
        .into_iter()
        .collect();
        harness.run_steps(2);
        harness.get_by_label_contains("could not read the process list with /bin/ps");
        assert!(harness
            .query_by_label_contains("Watching CPU use")
            .is_none());
    }

    #[test]
    fn open_that_cannot_start_is_named_in_an_error() {
        let path = fixture_home().join("Library");
        let error = run_open(Path::new("/nonexistent/open"), &[path.as_os_str()])
            .expect_err("a missing program cannot start");
        let mut state = state::State::new(fixture_home(), None);
        state.finder_failed(&path, &error);
        assert!(state.message.is_error());
        assert!(
            state
                .message
                .text()
                .starts_with("Dasypus could not start /usr/bin/open to show ~/Library in Finder ("),
            "{}",
            state.message.text()
        );
        assert!(state.busy.is_none());
    }

    #[test]
    fn status_and_activity_pages_render() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "System");
        harness.run_steps(2);
        harness.get_by_label("Memory in use");
        harness.get_by_label("Load average");
        harness.state_mut().state.hold_status_refresh();
        harness.state_mut().state.cpu_samples.clear();
        harness.run_steps(1);
        harness.get_by_label_contains("Watching CPU use");
        let now = std::time::Instant::now();
        let sample = |ago: u64, ms: u64| dasypus::system::CpuSample {
            at: now - Duration::from_secs(ago),
            processes: [(4242, ("mds_stores".to_string(), Duration::from_millis(ms)))]
                .into_iter()
                .collect(),
        };
        harness.state_mut().state.cpu_samples =
            [sample(30, 0), sample(0, 36_000)].into_iter().collect();
        harness.run_steps(2);
        harness.get_by_label("mds_stores");
        harness.get_by_label("120% of a core");
        harness.get_by_label(
            "This check only looks. If an app should not be this busy, quit it from the app itself or from Activity Monitor.",
        );
        shot(&mut harness, "system");
        nav(&mut harness, "Activity");
        harness.run_steps(2);
        harness.get_by_label(
            "Everything Dasypus moved to Trash, uninstalled, pruned or quit since it opened.",
        );
        harness.get_by_label("Nothing moved yet");
        harness
            .state_mut()
            .state
            .activity
            .push(state::ActivityEntry {
                when: SystemTime::now(),
                summary: "Moved 2 items (4.00 KB) to Trash.".to_string(),
                details: vec!["~/Library/Caches/example".to_string()],
                failed: false,
            });
        harness.run_steps(2);
        harness.get_by_label("Moved 2 items (4.00 KB) to Trash.");
        shot(&mut harness, "activity");
    }

    #[test]
    fn homebrew_page_says_when_brew_is_missing() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        nav(&mut harness, "Homebrew");
        harness.run_steps(2);
        harness.get_by_label("Homebrew is not installed on this Mac.");
        assert!(harness.query_by_label("Scan").is_none());
        assert!(harness.state().state.busy.is_none());
    }

    #[test]
    fn homebrew_page_groups_rows_protects_some_and_uninstalls_only_after_review() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        let brew = Arc::new(state::fake_brew::FakeBrew::default());
        harness
            .state_mut()
            .state
            .inject_homebrew(brew.clone(), state::fake_brew::scan());
        nav(&mut harness, "Homebrew");
        harness.run_steps(2);
        for group in ["Cleanup  1", "Unused taps  1", "Casks with no app  1"] {
            harness.get_by_label(group);
        }
        harness.get_by_label("Large formulae nothing depends on  2");
        harness.get_by_label("Protected  1");
        assert!(
            harness
                .query_all_by_label_contains("Protected. On the protected list")
                .count()
                == 2
        );

        let index = |harness: &Harness<'static, Dasypus>, name: &str| {
            harness
                .state()
                .state
                .homebrew
                .iter()
                .position(|item| item.name == name)
                .unwrap()
        };
        harness.get_by_label("Select gnupg").click();
        harness.get_by_label("Select pandoc").click();
        harness.run_steps(2);
        assert_eq!(harness.state().state.selected_total(Section::Homebrew).0, 0);

        harness.get_by_label("Select ghidra").click();
        harness.run_steps(1);
        harness.get_by_label("Select exoscale/tap").click();
        harness.run_steps(2);
        assert!(harness.state().state.is_selected(index(&harness, "ghidra")));
        let ghidra = index(&harness, "ghidra");
        harness.state_mut().state.set_focus(ghidra);
        harness.run_steps(2);
        harness.get_by_label("brew uninstall --formula -- ghidra");
        shot(&mut harness, "homebrew");

        harness.get_by_label("Uninstall 2 items…").click();
        harness.run_steps(3);
        harness.get_by_label("Uninstall 2 Homebrew items?");
        harness.get_by_label(state::HOMEBREW_WARNING);
        harness.get_by_label_contains("These commands run");
        assert!(
            harness
                .query_all_by_label("brew uninstall --formula -- ghidra")
                .count()
                >= 2,
            "the dialog lists the command as well as the details panel"
        );
        harness.get_by_label("brew untap -- exoscale/tap");
        shot(&mut harness, "homebrew-review");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Cancel")
            .click();
        harness.run_steps(3);
        assert!(harness.state().state.confirmation.is_none());
        assert!(harness.state().state.busy.is_none());
        assert!(brew.calls().is_empty(), "Cancel runs nothing");

        harness.get_by_label("Uninstall 2 items…").click();
        harness.run_steps(3);
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Uninstall")
            .click();
        harness.run_steps(2);
        settle(&mut harness);
        settle(&mut harness);
        let strings = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(
            brew.changes(),
            [
                strings(&["uninstall", "--formula", "--", "ghidra"]),
                strings(&["untap", "--", "exoscale/tap"]),
            ]
        );
        assert!(harness.state().state.activity[0]
            .summary
            .starts_with("Ran 2 brew commands"));
    }

    fn uninstall_ghidra(brew: Arc<state::fake_brew::FakeBrew>) -> Harness<'static, Dasypus> {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        harness
            .state_mut()
            .state
            .inject_homebrew(brew, state::fake_brew::scan());
        nav(&mut harness, "Homebrew");
        harness.get_by_label("Select ghidra").click();
        harness.run_steps(2);
        harness.get_by_label("Uninstall 1 item…").click();
        harness.run_steps(3);
        harness
            .get_by_role_and_label(egui::Role::Button, "Uninstall")
            .click();
        harness.run_steps(2);
        assert!(!harness.state().state.can_quit());
        harness
    }

    fn window_commands(harness: &Harness<'static, Dasypus>) -> Vec<egui::ViewportCommand> {
        harness.output().viewport_output[&egui::ViewportId::ROOT]
            .commands
            .clone()
    }

    fn ask_to_close(harness: &mut Harness<'static, Dasypus>) {
        let windows = &mut harness.input_mut().viewports;
        let window = windows.entry(egui::ViewportId::ROOT).or_default();
        window.events.push(egui::ViewportEvent::Close);
        harness.step();
    }

    fn closes_when_the_job_ends(harness: &mut Harness<'static, Dasypus>) -> bool {
        for _ in 0..4_000 {
            harness.step();
            if window_commands(harness).contains(&egui::ViewportCommand::Close) {
                return true;
            }
            if harness.state().state.busy.is_none() {
                return (0..3).any(|_| {
                    harness.step();
                    window_commands(harness).contains(&egui::ViewportCommand::Close)
                });
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the job did not end");
    }

    #[test]
    fn closing_during_an_uninstall_waits_for_it_and_then_closes() {
        let brew = Arc::new(state::fake_brew::FakeBrew::default());
        let hold = brew.calls.lock().unwrap();
        let mut harness = uninstall_ghidra(Arc::clone(&brew));

        ask_to_close(&mut harness);
        assert!(window_commands(&harness).contains(&egui::ViewportCommand::CancelClose));
        harness.run_steps(2);
        assert_eq!(
            harness.state().state.message.text(),
            "Dasypus is still uninstalling with Homebrew. It closes when that is done."
        );
        assert!(!harness.state().state.can_quit());

        drop(hold);
        assert!(closes_when_the_job_ends(&mut harness));
        assert_eq!(brew.changes().len(), 1);
    }

    #[test]
    fn a_hidden_window_also_waits_for_the_uninstall_and_then_closes() {
        let brew = Arc::new(state::fake_brew::FakeBrew::default());
        let hold = brew.calls.lock().unwrap();
        let mut harness = uninstall_ghidra(Arc::clone(&brew));
        let ctx = harness.ctx.clone();
        let mut hidden_frame = |events: Vec<egui::ViewportEvent>| {
            let mut input = egui::RawInput::default();
            let window = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            window.events = events;
            let mut output = ctx.run_logic(&input, |ctx| {
                let frame = &mut eframe::Frame::_new_kittest();
                eframe::App::logic(harness.state_mut(), ctx, frame);
            });
            output
                .viewport_commands
                .remove(&egui::ViewportId::ROOT)
                .unwrap_or_default()
        };
        assert!(hidden_frame(vec![egui::ViewportEvent::Close])
            .contains(&egui::ViewportCommand::CancelClose));

        drop(hold);
        assert!((0..4_000).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            hidden_frame(Vec::new()).contains(&egui::ViewportCommand::Close)
        }));
    }

    #[test]
    fn quitting_during_an_uninstall_is_refused_and_asks_the_window_to_close() {
        let brew = Arc::new(state::fake_brew::FakeBrew::default());
        let hold = brew.calls.lock().unwrap();
        let mut harness = uninstall_ghidra(Arc::clone(&brew));
        let may_quit = harness.state().quit_check(&harness.ctx);

        assert!(!may_quit());
        harness.step();
        assert!(window_commands(&harness).contains(&egui::ViewportCommand::Close));

        drop(hold);
        settle(&mut harness);
        assert!(may_quit());
        harness.step();
        assert_eq!(window_commands(&harness), []);
    }

    #[test]
    fn the_window_stays_open_after_a_job_that_failed() {
        let brew = Arc::new(state::fake_brew::FakeBrew {
            fail: vec!["uninstall --formula -- ghidra".to_string()],
            ..Default::default()
        });
        let hold = brew.calls.lock().unwrap();
        let mut harness = uninstall_ghidra(Arc::clone(&brew));
        ask_to_close(&mut harness);

        drop(hold);
        assert!(!closes_when_the_job_ends(&mut harness));
        harness.get_by_label("Some Homebrew items need your attention");

        ask_to_close(&mut harness);
        assert!(!window_commands(&harness).contains(&egui::ViewportCommand::CancelClose));
    }

    #[test]
    fn homebrew_review_lists_what_a_cask_uninstall_also_does() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        let brew = Arc::new(state::fake_brew::FakeBrew::default());
        harness
            .state_mut()
            .state
            .inject_homebrew(brew.clone(), state::fake_brew::scan());
        nav(&mut harness, "Homebrew");
        harness.run_steps(2);
        harness.get_by_label("Select obsidian").click();
        harness.run_steps(2);
        harness.get_by_label("Uninstall 1 item…").click();
        harness.run_steps(3);
        harness.get_by_label("Uninstall 1 Homebrew item?");
        assert!(
            harness
                .query_all_by_label("brew uninstall --cask -- obsidian")
                .count()
                >= 1
        );
        harness.get_by_label("also quits md.obsidian");
        harness.get_by_label("also removes package receipts md.obsidian.*");
        assert!(brew.calls().is_empty(), "the review runs nothing");
    }

    #[test]
    fn homebrew_page_shows_a_failed_scan_instead_of_an_empty_list() {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        let failing = Arc::new(state::fake_brew::FakeBrew {
            fail: vec!["info --json=v2 --installed".to_string()],
            ..Default::default()
        });
        harness
            .state_mut()
            .state
            .inject_homebrew(failing.clone(), dasypus::homebrew::HomebrewScan::default());
        nav(&mut harness, "Homebrew");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Scan again")
            .click();
        harness.run_steps(2);
        settle(&mut harness);
        harness.get_by_label("Homebrew could not be read");
        harness
            .get_by_label_contains("brew info --json=v2 --installed failed: Error: fake failure");
        assert!(harness.query_by_label("Nothing to show").is_none());
        shot(&mut harness, "homebrew-scan-failed");
        assert!(failing.changes().is_empty());

        let working = Arc::new(state::fake_brew::FakeBrew::default());
        harness
            .state_mut()
            .state
            .inject_homebrew(working.clone(), dasypus::homebrew::HomebrewScan::default());
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Scan again")
            .click();
        harness.run_steps(2);
        settle(&mut harness);
        assert!(harness
            .query_by_label("Homebrew could not be read")
            .is_none());
        harness.get_by_label("Casks with no app  1");
        assert!(working.calls().contains(&vec![
            "info".to_string(),
            "--json=v2".to_string(),
            "--installed".to_string()
        ]));
    }

    #[test]
    fn repaints_are_requested_while_jobs_run() {
        let mut state = State::new(fixture_home(), None);
        assert!(state.update().is_some(), "overview refreshes status");
        state.select_section(Section::Disk);
        state.open_folder(fixture_home());
        assert_eq!(state.update(), Some(Duration::from_millis(120)));
    }

    #[test]
    fn cache_folders_show_names_people_recognise() {
        let apps = state::app_names(&[dasypus::model::AppItem {
            name: "Brave Browser".to_string(),
            bundle_id: Some("com.brave.Browser".to_string()),
            path: PathBuf::from("/Applications/Brave Browser.app"),
            ..Default::default()
        }]);
        assert_eq!(friendly_name("com.brave.Browser", &apps), "Brave Browser");
        assert_eq!(friendly_name("COM.BRAVE.BROWSER", &apps), "Brave Browser");
        assert_eq!(friendly_name("com.google.Chrome", &apps), "Google Chrome");
        assert_eq!(friendly_name("com.apple.Safari", &apps), "Safari");
        assert_eq!(
            friendly_name("org.mozilla.firefox", &apps),
            "Mozilla Firefox"
        );
        assert_eq!(friendly_name("com.spotify.Spotify", &apps), "Spotify");
        for unchanged in ["Homebrew", "Setup.dmg", "example.log", "pip", "a.b"] {
            assert_eq!(friendly_name(unchanged, &apps), unchanged);
        }
    }

    #[test]
    fn helpers_format_shares_and_ellipses() {
        assert_eq!(percent(1, 1_000), "<1%");
        assert_eq!(percent(500, 1_000), "50%");
        assert_eq!(percent(0, 0), "0%");
        assert_eq!(elide("abcdefghij", 40.0, 8.0), "abcd…");
        assert_eq!(duration(90_061), "1d 1h");
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(
            snapshot_label("com.apple.TimeMachine.2026-11-23-092637.local (dataless)"),
            "2026-11-23 09:26:37"
        );
        assert_eq!(snapshot_label("something else"), "something else");
        let odd = "com.apple.TimeMachine.0123456789-1é345.local";
        assert_eq!(snapshot_label(odd), odd);
    }
}
