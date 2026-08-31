use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, Stroke, Vec2};
use egui_plot::{Line, Plot, PlotPoints};

use crate::{
    i18n::{TranslationCatalog, system_language},
    model::{
        ConnectionStatus, HOSTS_PER_PAGE, HostRuntime, LanguagePreference, MAX_HOSTS, MetricKind,
        PersistedHost, PersistedState, SAMPLE_INTERVALS, ThemePreference,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainView {
    Dashboard,
    MetricOverview,
    Detail { host_id: u64, metric: MetricKind },
}

#[derive(Default)]
struct AddHostDialog {
    open: bool,
    name: String,
    target: String,
    local: bool,
    tested: bool,
    error: bool,
}

#[derive(Default)]
struct CardActions {
    detail: Option<(u64, MetricKind)>,
    delete: Option<u64>,
    move_before: Option<(u64, u64)>,
    add: bool,
}

pub struct MultiHostMonitorApp {
    hosts: Vec<HostRuntime>,
    translations: TranslationCatalog,
    language: LanguagePreference,
    theme: ThemePreference,
    sample_interval: u64,
    paused: bool,
    started_at: Instant,
    view: MainView,
    overview_metric: MetricKind,
    current_page: usize,
    settings_open: bool,
    add_host: AddHostDialog,
    next_host_id: u64,
}

impl MultiHostMonitorApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let persisted = cc
            .storage
            .and_then(|storage| eframe::get_value::<PersistedState>(storage, eframe::APP_KEY))
            .unwrap_or_default();
        let sample_interval = if SAMPLE_INTERVALS.contains(&persisted.sample_interval) {
            persisted.sample_interval
        } else {
            1
        };
        let next_host_id = persisted
            .hosts
            .iter()
            .map(|host| host.id)
            .max()
            .unwrap_or(0)
            + 1;
        let hosts = persisted
            .hosts
            .into_iter()
            .take(MAX_HOSTS)
            .map(|host| HostRuntime::new(host, sample_interval))
            .collect();
        cc.egui_ctx.global_style_mut(|style| {
            style.spacing.item_spacing = Vec2::new(8.0, 8.0);
            style.spacing.button_padding = Vec2::new(10.0, 5.0);
            style.visuals.widgets.noninteractive.bg_stroke =
                Stroke::new(1.0, Color32::from_gray(55));
        });

        Self {
            hosts,
            translations: TranslationCatalog::load(),
            language: persisted.language,
            theme: persisted.theme,
            sample_interval,
            paused: false,
            started_at: Instant::now(),
            view: MainView::Dashboard,
            overview_metric: MetricKind::Cpu,
            current_page: 0,
            settings_open: false,
            add_host: AddHostDialog::default(),
            next_host_id,
        }
    }

    fn effective_language(&self) -> &'static str {
        match self.language {
            LanguagePreference::System => system_language(),
            LanguagePreference::English => "en",
            LanguagePreference::Russian => "ru",
        }
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let theme = match self.theme {
            ThemePreference::System => egui::ThemePreference::System,
            ThemePreference::Light => egui::ThemePreference::Light,
            ThemePreference::Dark => egui::ThemePreference::Dark,
        };
        ctx.set_theme(theme);
    }

    fn render_top_bar(
        &mut self,
        root_ui: &mut egui::Ui,
        catalog: &TranslationCatalog,
        language: &str,
    ) {
        let tr = |key| catalog.text(language, key);
        egui::Frame::side_top_panel(root_ui.style())
            .inner_margin(10.0)
            .show(root_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(tr("app.title"));
                    ui.separator();

                    if ui
                        .selectable_label(
                            matches!(self.view, MainView::Dashboard),
                            tr("view.hosts"),
                        )
                        .clicked()
                    {
                        self.view = MainView::Dashboard;
                    }
                    if ui
                        .selectable_label(
                            matches!(self.view, MainView::MetricOverview),
                            tr("view.metric_overview"),
                        )
                        .clicked()
                    {
                        self.view = MainView::MetricOverview;
                    }

                    if matches!(self.view, MainView::MetricOverview) {
                        ui.separator();
                        ui.label(tr("toolbar.metric"));
                        egui::ComboBox::from_id_salt("overview-metric")
                            .selected_text(tr(self.overview_metric.label_key()))
                            .show_ui(ui, |ui| {
                                for metric in MetricKind::ALL {
                                    ui.selectable_value(
                                        &mut self.overview_metric,
                                        metric,
                                        tr(metric.label_key()),
                                    );
                                }
                            });
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button("⚙")
                            .on_hover_text(tr("action.settings"))
                            .clicked()
                        {
                            self.settings_open = true;
                        }
                        if ui
                            .add_enabled(
                                self.hosts.len() < MAX_HOSTS,
                                egui::Button::new(format!("＋ {}", tr("action.add_host"))),
                            )
                            .clicked()
                        {
                            self.open_add_dialog();
                        }
                        if ui
                            .button(if self.paused {
                                format!("▶ {}", tr("action.resume"))
                            } else {
                                format!("⏸ {}", tr("action.pause"))
                            })
                            .clicked()
                        {
                            self.paused = !self.paused;
                        }

                        egui::ComboBox::from_id_salt("sample-interval")
                            .selected_text(format!("{} s", self.sample_interval))
                            .show_ui(ui, |ui| {
                                for interval in SAMPLE_INTERVALS {
                                    ui.selectable_value(
                                        &mut self.sample_interval,
                                        interval,
                                        format!("{interval} s"),
                                    );
                                }
                            });
                        ui.label(format!("{}:", tr("toolbar.interval")));
                    });
                });
            });
    }

    fn render_dashboard(
        &mut self,
        root_ui: &mut egui::Ui,
        catalog: &TranslationCatalog,
        language: &str,
    ) {
        let page_count = self.hosts.len().div_ceil(HOSTS_PER_PAGE).max(1);
        self.current_page = self.current_page.min(page_count - 1);
        let start = self.current_page * HOSTS_PER_PAGE;
        let end = (start + HOSTS_PER_PAGE).min(self.hosts.len());
        let page_ids: Vec<u64> = self.hosts[start..end]
            .iter()
            .map(|host| host.definition.id)
            .collect();

        let mut actions = CardActions::default();
        egui::CentralPanel::default().show(root_ui, |ui| {
            if page_count > 1 {
                ui.horizontal(|ui| {
                    ui.label(catalog.text(language, "toolbar.page"));
                    for page in 0..page_count {
                        if ui
                            .selectable_label(self.current_page == page, (page + 1).to_string())
                            .clicked()
                        {
                            self.current_page = page;
                        }
                    }
                });
                ui.separator();
            }

            if page_ids.is_empty() {
                ui.with_layout(Layout::top_down_justified(Align::Center), |ui| {
                    ui.add_space(80.0);
                    if ui
                        .add_sized(
                            [260.0, 52.0],
                            egui::Button::new(format!(
                                "＋ {}",
                                catalog.text(language, "empty.add")
                            )),
                        )
                        .clicked()
                    {
                        actions.add = true;
                    }
                });
                return;
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    render_host_layout(ui, &self.hosts, &page_ids, catalog, language, &mut actions);
                });
        });

        if let Some((host_id, metric)) = actions.detail {
            self.view = MainView::Detail { host_id, metric };
        }
        if let Some(host_id) = actions.delete {
            self.hosts.retain(|host| host.definition.id != host_id);
        }
        if let Some((source, target)) = actions.move_before {
            self.move_host_before(source, target);
        }
        if actions.add {
            self.open_add_dialog();
        }
    }

    fn render_overview(
        &self,
        root_ui: &mut egui::Ui,
        catalog: &TranslationCatalog,
        language: &str,
    ) -> Option<(u64, MetricKind)> {
        let shared_max = shared_metric_maximum(&self.hosts, self.overview_metric);
        let mut detail = None;
        egui::CentralPanel::default().show(root_ui, |ui| {
            if self.hosts.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(catalog.text(language, "empty.add"));
                });
                return;
            }

            let rows = self.hosts.len().div_ceil(2).max(1);
            let row_height =
                ((ui.available_height() - (rows - 1) as f32 * 8.0) / rows as f32).max(150.0);
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for pair in self.hosts.chunks(2) {
                        ui.columns(2, |columns| {
                            for (index, column) in columns.iter_mut().enumerate() {
                                if let Some(host) = pair.get(index) {
                                    egui::Frame::group(column.style())
                                        .corner_radius(8.0)
                                        .inner_margin(9.0)
                                        .show(column, |ui| {
                                            ui.set_min_height(row_height - 20.0);
                                            host_heading(ui, host, catalog, language, false, None);
                                            if plot_metric(
                                                ui,
                                                host,
                                                self.overview_metric,
                                                row_height - 62.0,
                                                catalog,
                                                language,
                                                Some(shared_max),
                                                false,
                                                "overview",
                                            ) {
                                                detail = Some((
                                                    host.definition.id,
                                                    self.overview_metric,
                                                ));
                                            }
                                        });
                                }
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
        });
        detail
    }

    fn render_detail(
        &mut self,
        root_ui: &mut egui::Ui,
        catalog: &TranslationCatalog,
        language: &str,
        host_id: u64,
        metric: MetricKind,
    ) {
        egui::CentralPanel::default().show(root_ui, |ui| {
            if ui
                .button(format!("← {}", catalog.text(language, "action.back")))
                .clicked()
            {
                self.view = MainView::Dashboard;
                return;
            }
            ui.add_space(6.0);

            let Some(host) = self.hosts.iter().find(|host| host.definition.id == host_id) else {
                self.view = MainView::Dashboard;
                return;
            };

            ui.horizontal(|ui| {
                ui.heading(&host.definition.name);
                ui.label(RichText::new(&host.definition.target).weak());
            });
            ui.heading(catalog.text(language, metric.label_key()));
            match metric {
                MetricKind::Cpu => {
                    ui.label(catalog.text(language, "detail.cores"));
                }
                MetricKind::Network => {
                    ui.label(catalog.text(language, "detail.interface"));
                }
                MetricKind::Disk => {
                    ui.label(catalog.text(language, "detail.device"));
                }
                MetricKind::Memory => {}
            }
            ui.separator();

            let height = (ui.available_height() - 20.0).max(320.0);
            plot_metric(
                ui, host, metric, height, catalog, language, None, true, "detail",
            );
        });
    }

    fn render_settings(
        &mut self,
        ctx: &egui::Context,
        catalog: &TranslationCatalog,
        language: &str,
    ) {
        if !self.settings_open {
            return;
        }
        let tr = |key| catalog.text(language, key);
        let mut open = self.settings_open;
        egui::Window::new(tr("settings.title"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("settings-grid")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .show(ui, |ui| {
                        ui.label(tr("settings.language"));
                        egui::ComboBox::from_id_salt("settings-language")
                            .selected_text(match self.language {
                                LanguagePreference::System => tr("settings.system"),
                                LanguagePreference::English => tr("settings.english"),
                                LanguagePreference::Russian => tr("settings.russian"),
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.language,
                                    LanguagePreference::System,
                                    tr("settings.system"),
                                );
                                ui.selectable_value(
                                    &mut self.language,
                                    LanguagePreference::English,
                                    tr("settings.english"),
                                );
                                ui.selectable_value(
                                    &mut self.language,
                                    LanguagePreference::Russian,
                                    tr("settings.russian"),
                                );
                            });
                        ui.end_row();

                        ui.label(tr("settings.theme"));
                        egui::ComboBox::from_id_salt("settings-theme")
                            .selected_text(match self.theme {
                                ThemePreference::System => tr("settings.system"),
                                ThemePreference::Light => tr("settings.light"),
                                ThemePreference::Dark => tr("settings.dark"),
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.theme,
                                    ThemePreference::System,
                                    tr("settings.system"),
                                );
                                ui.selectable_value(
                                    &mut self.theme,
                                    ThemePreference::Light,
                                    tr("settings.light"),
                                );
                                ui.selectable_value(
                                    &mut self.theme,
                                    ThemePreference::Dark,
                                    tr("settings.dark"),
                                );
                            });
                        ui.end_row();
                    });
            });
        self.settings_open = open;
    }

    fn render_add_host(
        &mut self,
        ctx: &egui::Context,
        catalog: &TranslationCatalog,
        language: &str,
    ) {
        if !self.add_host.open {
            return;
        }
        let tr = |key| catalog.text(language, key);
        let mut open = self.add_host.open;
        let mut close = false;
        egui::Window::new(tr("add.title"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                if self.hosts.len() >= MAX_HOSTS {
                    ui.colored_label(Color32::YELLOW, tr("add.limit"));
                    return;
                }

                let local_changed = ui
                    .checkbox(&mut self.add_host.local, tr("add.local"))
                    .changed();
                ui.add_space(6.0);
                egui::Grid::new("add-host-grid")
                    .num_columns(2)
                    .spacing([12.0, 10.0])
                    .show(ui, |ui| {
                        ui.label(tr("add.name"));
                        if ui.text_edit_singleline(&mut self.add_host.name).changed() {
                            self.add_host.tested = false;
                        }
                        ui.end_row();

                        ui.add_enabled(!self.add_host.local, egui::Label::new(tr("add.target")));
                        if ui
                            .add_enabled(
                                !self.add_host.local,
                                egui::TextEdit::singleline(&mut self.add_host.target)
                                    .hint_text("user@host"),
                            )
                            .changed()
                        {
                            self.add_host.tested = false;
                        }
                        ui.end_row();
                    });
                if local_changed {
                    self.add_host.tested = false;
                }

                ui.add_space(8.0);
                if self.add_host.error {
                    ui.colored_label(Color32::LIGHT_RED, tr("add.test_error"));
                } else if self.add_host.tested {
                    ui.colored_label(Color32::LIGHT_GREEN, tr("add.test_ok"));
                } else {
                    ui.label(RichText::new(tr("add.test_required")).weak());
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("action.test")).clicked() {
                        let valid_name = !self.add_host.name.trim().is_empty();
                        let valid_target =
                            self.add_host.local || !self.add_host.target.trim().is_empty();
                        self.add_host.tested = valid_name && valid_target;
                        self.add_host.error = !self.add_host.tested;
                    }
                    if ui
                        .add_enabled(
                            self.add_host.tested,
                            egui::Button::new(tr("action.add_after_test")),
                        )
                        .clicked()
                    {
                        let target = if self.add_host.local {
                            "local".to_owned()
                        } else {
                            self.add_host.target.trim().to_owned()
                        };
                        let definition = PersistedHost {
                            id: self.next_host_id,
                            name: self.add_host.name.trim().to_owned(),
                            target,
                            is_local: self.add_host.local,
                        };
                        self.next_host_id += 1;
                        self.hosts
                            .push(HostRuntime::new(definition, self.sample_interval));
                        self.current_page = (self.hosts.len() - 1) / HOSTS_PER_PAGE;
                        close = true;
                    }
                    if ui.button(tr("action.cancel")).clicked() {
                        close = true;
                    }
                });
            });
        self.add_host.open = open && !close;
        if close {
            self.add_host = AddHostDialog::default();
        }
    }

    fn open_add_dialog(&mut self) {
        self.add_host = AddHostDialog {
            open: true,
            ..Default::default()
        };
    }

    fn move_host_before(&mut self, source_id: u64, target_id: u64) {
        if source_id == target_id {
            return;
        }
        let Some(source_index) = self
            .hosts
            .iter()
            .position(|host| host.definition.id == source_id)
        else {
            return;
        };
        let host = self.hosts.remove(source_index);
        let target_index = self
            .hosts
            .iter()
            .position(|candidate| candidate.definition.id == target_id)
            .unwrap_or(self.hosts.len());
        self.hosts.insert(target_index, host);
    }

    fn persisted_state(&self) -> PersistedState {
        PersistedState {
            hosts: self
                .hosts
                .iter()
                .map(|host| host.definition.clone())
                .collect(),
            sample_interval: self.sample_interval,
            language: self.language,
            theme: self.theme,
        }
    }
}

impl eframe::App for MultiHostMonitorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.apply_theme(&ctx);
        let catalog = self.translations.clone();
        let language = self.effective_language().to_owned();

        if !self.paused {
            let elapsed = self.started_at.elapsed().as_secs_f64();
            for host in &mut self.hosts {
                host.update_if_due(self.sample_interval, elapsed);
            }
        }

        self.render_top_bar(ui, &catalog, &language);
        match self.view {
            MainView::Dashboard => self.render_dashboard(ui, &catalog, &language),
            MainView::MetricOverview => {
                if let Some((host_id, metric)) = self.render_overview(ui, &catalog, &language) {
                    self.view = MainView::Detail { host_id, metric };
                }
            }
            MainView::Detail { host_id, metric } => {
                self.render_detail(ui, &catalog, &language, host_id, metric)
            }
        }
        self.render_settings(&ctx, &catalog, &language);
        self.render_add_host(&ctx, &catalog, &language);

        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.persisted_state());
    }
}

fn render_host_layout(
    ui: &mut egui::Ui,
    hosts: &[HostRuntime],
    ids: &[u64],
    catalog: &TranslationCatalog,
    language: &str,
    actions: &mut CardActions,
) {
    let available_height = ui.available_height().clamp(600.0, 940.0);
    let two_row_height = ((available_height - 10.0) / 2.0).max(330.0);
    match ids.len() {
        1 => render_host_row(
            ui,
            hosts,
            ids,
            1,
            available_height.max(560.0),
            catalog,
            language,
            actions,
        ),
        2 => render_host_row(
            ui,
            hosts,
            ids,
            2,
            available_height.max(560.0),
            catalog,
            language,
            actions,
        ),
        3 => {
            render_host_row(
                ui,
                hosts,
                &ids[..2],
                2,
                two_row_height,
                catalog,
                language,
                actions,
            );
            ui.add_space(8.0);
            render_host_row(
                ui,
                hosts,
                &ids[2..],
                1,
                two_row_height,
                catalog,
                language,
                actions,
            );
        }
        4 => {
            render_host_row(
                ui,
                hosts,
                &ids[..2],
                2,
                two_row_height,
                catalog,
                language,
                actions,
            );
            ui.add_space(8.0);
            render_host_row(
                ui,
                hosts,
                &ids[2..],
                2,
                two_row_height,
                catalog,
                language,
                actions,
            );
        }
        5 | 6 => {
            render_host_row(
                ui,
                hosts,
                &ids[..3],
                3,
                two_row_height,
                catalog,
                language,
                actions,
            );
            ui.add_space(8.0);
            render_host_row(
                ui,
                hosts,
                &ids[3..],
                3,
                two_row_height,
                catalog,
                language,
                actions,
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn render_host_row(
    ui: &mut egui::Ui,
    hosts: &[HostRuntime],
    ids: &[u64],
    columns_count: usize,
    height: f32,
    catalog: &TranslationCatalog,
    language: &str,
    actions: &mut CardActions,
) {
    ui.columns(columns_count, |columns| {
        for (column_index, column) in columns.iter_mut().enumerate() {
            let Some(host_id) = ids.get(column_index) else {
                egui::Frame::group(column.style())
                    .corner_radius(8.0)
                    .inner_margin(10.0)
                    .show(column, |ui| {
                        ui.set_min_height(height - 20.0);
                    });
                continue;
            };
            let Some(host) = hosts.iter().find(|host| host.definition.id == *host_id) else {
                continue;
            };

            let (_, payload) = column.dnd_drop_zone::<u64, _>(egui::Frame::NONE, |ui| {
                ui.dnd_drag_source(
                    egui::Id::new(("host-card", host.definition.id)),
                    host.definition.id,
                    |ui| render_host_card(ui, host, height, catalog, language, actions),
                );
            });
            if let Some(source_id) = payload
                && *source_id != host.definition.id
            {
                actions.move_before = Some((*source_id, host.definition.id));
            }
        }
    });
}

fn render_host_card(
    ui: &mut egui::Ui,
    host: &HostRuntime,
    height: f32,
    catalog: &TranslationCatalog,
    language: &str,
    actions: &mut CardActions,
) {
    egui::Frame::group(ui.style())
        .corner_radius(8.0)
        .inner_margin(9.0)
        .show(ui, |ui| {
            ui.set_min_height(height - 20.0);
            host_heading(ui, host, catalog, language, true, Some(&mut actions.delete));
            ui.separator();

            let plot_height = ((height - 100.0) / 2.0).max(105.0);
            for row in MetricKind::ALL.chunks(2) {
                ui.columns(2, |columns| {
                    for (column, metric) in columns.iter_mut().zip(row.iter().copied()) {
                        if plot_metric(
                            column,
                            host,
                            metric,
                            plot_height,
                            catalog,
                            language,
                            None,
                            false,
                            "card",
                        ) {
                            actions.detail = Some((host.definition.id, metric));
                        }
                    }
                });
            }
        });
}

fn host_heading(
    ui: &mut egui::Ui,
    host: &HostRuntime,
    catalog: &TranslationCatalog,
    language: &str,
    draggable: bool,
    delete: Option<&mut Option<u64>>,
) {
    ui.horizontal(|ui| {
        if draggable {
            ui.label(RichText::new("⠿").weak());
        }
        ui.strong(&host.definition.name);
        ui.label(RichText::new(&host.definition.target).small().weak());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(delete) = delete
                && ui
                    .small_button("×")
                    .on_hover_text(catalog.text(language, "action.delete"))
                    .clicked()
            {
                *delete = Some(host.definition.id);
            }
            let (color, key) = match host.status {
                ConnectionStatus::Connected => (Color32::LIGHT_GREEN, "status.connected"),
                ConnectionStatus::AuthenticationRequired => {
                    (Color32::YELLOW, "status.auth_required")
                }
                ConnectionStatus::Connecting => (Color32::LIGHT_BLUE, "status.connecting"),
                ConnectionStatus::Unavailable => (Color32::LIGHT_RED, "status.unavailable"),
            };
            ui.colored_label(color, format!("● {}", catalog.text(language, key)));
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn plot_metric(
    ui: &mut egui::Ui,
    host: &HostRuntime,
    metric: MetricKind,
    height: f32,
    catalog: &TranslationCatalog,
    language: &str,
    shared_max: Option<f64>,
    detailed: bool,
    scope: &'static str,
) -> bool {
    let Some(latest) = host.latest() else {
        return false;
    };

    ui.horizontal(|ui| {
        ui.strong(catalog.text(language, metric.label_key()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match metric {
            MetricKind::Cpu => {
                ui.label(format!("{:.0}%", latest.cpu));
            }
            MetricKind::Memory => {
                ui.label(format!(
                    "{:.0}% + {:.0}% {}",
                    latest.memory_used,
                    latest.memory_cache,
                    catalog.text(language, "metric.cache")
                ));
            }
            MetricKind::Network => {
                ui.label(format!(
                    "↓ {:.1}  ↑ {:.1} MiB/s",
                    latest.network_rx, latest.network_tx
                ));
            }
            MetricKind::Disk => {
                if detailed {
                    ui.label(format!(
                        "{:.0} {} · {:.0}% {}",
                        latest.disk_iops,
                        catalog.text(language, "metric.iops"),
                        latest.disk_utilisation,
                        catalog.text(language, "metric.utilisation")
                    ));
                } else {
                    ui.label(format!(
                        "R {:.1}  W {:.1} MiB/s",
                        latest.disk_read, latest.disk_write
                    ));
                }
            }
        });
    });

    let point_limit = ((ui.available_width() / 2.0) as usize).clamp(30, host.history.len().max(30));
    let y_max = shared_max.unwrap_or_else(|| metric_maximum(host, metric));
    let plot = Plot::new((scope, host.definition.id, metric))
        .height((height - 24.0).max(70.0))
        .show_axes([false, false])
        .show_grid([false, false])
        .allow_drag(false)
        .allow_zoom(false)
        .allow_scroll(false)
        .allow_boxed_zoom(false)
        .include_y(0.0)
        .include_y(y_max);

    let response = plot.show(ui, |plot_ui| match metric {
        MetricKind::Cpu if detailed => {
            const CORE_COLORS: [Color32; 8] = [
                Color32::from_rgb(91, 192, 235),
                Color32::from_rgb(253, 180, 98),
                Color32::from_rgb(179, 222, 105),
                Color32::from_rgb(188, 128, 189),
                Color32::from_rgb(255, 237, 111),
                Color32::from_rgb(141, 211, 199),
                Color32::from_rgb(252, 205, 229),
                Color32::from_rgb(190, 186, 218),
            ];
            for (core, color) in CORE_COLORS.into_iter().enumerate() {
                let points = history_points(host, point_limit, |sample| {
                    sample.cpu_cores.get(core).copied().unwrap_or_default()
                });
                plot_ui.line(Line::new(format!("CPU {core}"), points).color(color));
            }
        }
        MetricKind::Cpu => {
            let points = history_points(host, point_limit, |sample| sample.cpu);
            plot_ui.line(
                Line::new("CPU", points)
                    .color(Color32::from_rgb(91, 192, 235))
                    .fill(0.0),
            );
        }
        MetricKind::Memory => {
            let total = history_points(host, point_limit, |sample| {
                sample.memory_used + sample.memory_cache
            });
            let used = history_points(host, point_limit, |sample| sample.memory_used);
            plot_ui.line(
                Line::new(catalog.text(language, "metric.cache"), total)
                    .color(Color32::from_rgb(91, 192, 235))
                    .fill(0.0),
            );
            plot_ui.line(
                Line::new(catalog.text(language, "metric.used"), used)
                    .color(Color32::from_rgb(253, 180, 98))
                    .fill(0.0),
            );
        }
        MetricKind::Network => {
            let rx = history_points(host, point_limit, |sample| sample.network_rx);
            let tx = history_points(host, point_limit, |sample| sample.network_tx);
            plot_ui.line(
                Line::new(catalog.text(language, "metric.rx"), rx)
                    .color(Color32::from_rgb(88, 214, 141)),
            );
            plot_ui.line(
                Line::new(catalog.text(language, "metric.tx"), tx)
                    .color(Color32::from_rgb(91, 192, 235)),
            );
        }
        MetricKind::Disk => {
            let read = history_points(host, point_limit, |sample| sample.disk_read);
            let write = history_points(host, point_limit, |sample| sample.disk_write);
            plot_ui.line(
                Line::new(catalog.text(language, "metric.read"), read)
                    .color(Color32::from_rgb(253, 180, 98)),
            );
            plot_ui.line(
                Line::new(catalog.text(language, "metric.write"), write)
                    .color(Color32::from_rgb(188, 128, 189)),
            );
        }
    });

    response.response.interact(Sense::click()).clicked()
}

fn history_points(
    host: &HostRuntime,
    point_limit: usize,
    value: impl Fn(&crate::model::MetricSample) -> f64,
) -> PlotPoints<'static> {
    let skip = host.history.len().saturating_sub(point_limit);
    host.history
        .iter()
        .skip(skip)
        .map(|sample| [sample.timestamp, value(sample)])
        .collect::<Vec<_>>()
        .into()
}

fn metric_maximum(host: &HostRuntime, metric: MetricKind) -> f64 {
    match metric {
        MetricKind::Cpu | MetricKind::Memory => 100.0,
        MetricKind::Network => {
            host.history
                .iter()
                .map(|sample| sample.network_rx.max(sample.network_tx))
                .fold(1.0, f64::max)
                * 1.1
        }
        MetricKind::Disk => {
            host.history
                .iter()
                .map(|sample| sample.disk_read.max(sample.disk_write))
                .fold(1.0, f64::max)
                * 1.1
        }
    }
}

fn shared_metric_maximum(hosts: &[HostRuntime], metric: MetricKind) -> f64 {
    match metric {
        MetricKind::Cpu | MetricKind::Memory => 100.0,
        MetricKind::Network | MetricKind::Disk => hosts
            .iter()
            .map(|host| metric_maximum(host, metric))
            .fold(1.0, f64::max),
    }
}
