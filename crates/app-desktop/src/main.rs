use app_desktop::view_model::{
    eta_seconds, graph_push, segment_fraction, t, AddForm, AddOrigin, AddValidation, AppSettings,
    Category, DownloadListModel, FirstRun, NotificationPolicy, SetupStep, SortColumn, SortOrder,
    UiNotification,
};
use core_api::{
    AddRequest, Command, Engine, EngineConfig, Event, EventKind, Query, Reply, TaskInfo,
    TorrentApi, TorrentCommand, TorrentReply, TorrentRequest, TorrentSourceSpec,
};
use core_http::net::ProxyConfig;
use core_media::{HelperKind, HelperManager, VideoInfo, YtDlp, YtDlpOptions};
use core_store::Store;
use core_torrent::{TorrentConfig, TorrentManager};
use core_types::{TaskId, TaskState};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    table::{Column, ColumnSort, DataTable, TableDelegate, TableSelection, TableState},
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Downloads,
    Add,
    Torrents,
    Settings,
    FirstRun,
    Mini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailTab {
    Segments,
    Speed,
    Info,
    Log,
}

#[derive(Clone, Copy)]
enum FolderTarget {
    Add,
    Settings,
}

#[derive(Clone, Copy)]
enum TrayAction {
    Show,
    Mini,
    Quit,
}

struct DownloadTable {
    model: DownloadListModel,
    visible: Vec<TaskId>,
}

impl DownloadTable {
    fn new(model: DownloadListModel) -> Self {
        let visible = model.visible_ids();
        Self { model, visible }
    }

    fn refresh(&mut self) {
        self.visible = self.model.visible_ids();
    }

    fn label(&self, row: usize, col: usize) -> String {
        let Some(id) = self.visible.get(row).copied() else {
            return String::new();
        };
        let Some(task) = self.model.row(id) else {
            return String::new();
        };
        match col {
            0 => task.filename.clone().unwrap_or_else(|| task.url.clone()),
            1 => task.size.map(format_size).unwrap_or_else(|| "—".into()),
            2 => task
                .size
                .filter(|size| *size > 0)
                .map(|size| format!("{}%", task.done.saturating_mul(100) / size))
                .unwrap_or_else(|| "—".into()),
            3 => format_rate(self.model.speed(id)),
            4 => task
                .size
                .and_then(|size| eta_seconds(size, task.done, self.model.speed(id)))
                .map(format_duration)
                .unwrap_or_else(|| "—".into()),
            _ => task.created_at.to_string(),
        }
    }
}

impl TableDelegate for DownloadTable {
    fn columns_count(&self, _: &App) -> usize {
        6
    }

    fn rows_count(&self, _: &App) -> usize {
        self.visible.len()
    }

    fn column(&self, col: usize, _: &App) -> Column {
        match col {
            0 => Column::new("name", t("name")).width(px(360.)).sortable(),
            1 => Column::new("size", t("size"))
                .width(px(104.))
                .text_right()
                .sortable(),
            2 => Column::new("progress", t("progress"))
                .width(px(108.))
                .text_right()
                .sortable(),
            3 => Column::new("speed", t("speed"))
                .width(px(108.))
                .text_right()
                .sortable(),
            4 => Column::new("eta", t("eta"))
                .width(px(94.))
                .text_right()
                .sortable(),
            _ => Column::new("added", t("added"))
                .width(px(145.))
                .text_right()
                .sortable(),
        }
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let column = match col_ix {
            0 => SortColumn::Name,
            1 => SortColumn::Size,
            2 => SortColumn::Progress,
            3 => SortColumn::Speed,
            4 => SortColumn::Eta,
            _ => SortColumn::Added,
        };
        self.model.sort = match sort {
            ColumnSort::Default => None,
            ColumnSort::Ascending => Some(SortOrder {
                column,
                ascending: true,
            }),
            ColumnSort::Descending => Some(SortOrder {
                column,
                ascending: false,
            }),
        };
        self.refresh();
        cx.notify();
    }

    fn render_tr(
        &mut self,
        row: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let id = self.visible.get(row).map(|id| id.0).unwrap_or(row as u64);
        div().id(format!("download-{id}"))
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(self.label(row, col).into())
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().px_3().py_2().child(self.label(row, col))
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        v_flex()
            .w_full()
            .items_center()
            .justify_center()
            .py_12()
            .child(div().text_lg().child(t("no_downloads")))
            .child(div().text_sm().child(t("empty_hint")))
    }
}

struct AppView {
    engine: Engine,
    torrent_api: TorrentApi,
    _runtime: Arc<Runtime>,
    settings_store: Store,
    settings: AppSettings,
    screen: Screen,
    table: Entity<TableState<DownloadTable>>,
    search: Entity<InputState>,
    add_url: Entity<InputState>,
    add_filename: Entity<InputState>,
    add_folder: Entity<InputState>,
    add_connections: Entity<InputState>,
    add_subtitle_languages: Entity<InputState>,
    settings_folder: Entity<InputState>,
    settings_connections: Entity<InputState>,
    settings_global_limit: Entity<InputState>,
    settings_proxy: Entity<InputState>,
    settings_helper_folder: Entity<InputState>,
    settings_torrent_download: Entity<InputState>,
    settings_torrent_upload: Entity<InputState>,
    settings_torrent_bind: Entity<InputState>,
    torrent_source: Entity<InputState>,
    torrents: Vec<core_torrent::TorrentInfo>,
    selected_torrent: Option<core_torrent::TorrentInfo>,
    torrent_selected_files: Vec<usize>,
    clipboard_enabled: Arc<AtomicBool>,
    clipboard_events: Option<tokio::sync::mpsc::UnboundedReceiver<String>>,
    _tray_icon: Option<tray_icon::TrayIcon>,
    tray_events: Option<tokio::sync::mpsc::UnboundedReceiver<TrayAction>>,
    add_form: AddForm,
    video_info: Option<VideoInfo>,
    selected_video_format: Option<String>,
    selected_video_has_audio: bool,
    selected_video_playlist: Option<usize>,
    video_subtitles: bool,
    video_download_active: bool,
    probe_generation: u64,
    show_add_warning: bool,
    add_error: Option<String>,
    detail_tab: DetailTab,
    detail_expanded: bool,
    segments: Vec<core_api::SegmentInfo>,
    samples: VecDeque<u64>,
    logs: VecDeque<String>,
    _subscriptions: Vec<Subscription>,
    first_run: FirstRun,
    initialized: bool,
    notification_policy: NotificationPolicy,
    last_private_warning: bool,
    helper_installing: bool,
    helper_install_complete: bool,
    extension_requests:
        Option<tokio::sync::mpsc::UnboundedReceiver<host_native::AddDownloadRequest>>,
}

impl AppView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        engine: Engine,
        torrent_api: TorrentApi,
        runtime: Arc<Runtime>,
        settings_store: Store,
        settings: AppSettings,
        first_run: FirstRun,
        extension_requests: tokio::sync::mpsc::UnboundedReceiver<host_native::AddDownloadRequest>,
    ) -> Self {
        let mut model = DownloadListModel::default();
        if let Ok(Reply::Tasks { tasks }) = engine.send(Command::Query {
            query: Query::Tasks,
        }) {
            model.replace_tasks(tasks);
        }
        let table = cx
            .new(|cx| TableState::new(DownloadTable::new(model), window, cx).cell_selectable(true));
        let search = cx.new(|cx| InputState::new(window, cx));
        let add_url = cx.new(|cx| InputState::new(window, cx));
        let add_filename = cx.new(|cx| InputState::new(window, cx));
        let add_folder = cx
            .new(|cx| InputState::new(window, cx).default_value(settings.download_folder.clone()));
        let add_connections = cx
            .new(|cx| InputState::new(window, cx).default_value(settings.connections.to_string()));
        let add_subtitle_languages = cx.new(|cx| InputState::new(window, cx).default_value("en"));
        let settings_folder = cx
            .new(|cx| InputState::new(window, cx).default_value(settings.download_folder.clone()));
        let settings_connections = cx
            .new(|cx| InputState::new(window, cx).default_value(settings.connections.to_string()));
        let settings_global_limit = cx.new(|cx| {
            InputState::new(window, cx).default_value(
                settings
                    .global_limit_bps
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            )
        });
        let settings_proxy = cx.new(|cx| {
            InputState::new(window, cx).default_value(settings.proxy.clone().unwrap_or_default())
        });
        let settings_helper_folder =
            cx.new(|cx| InputState::new(window, cx).default_value(settings.helper_folder.clone()));
        let settings_torrent_download = cx.new(|cx| {
            InputState::new(window, cx).default_value(
                settings
                    .torrent_download_limit_bps
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            )
        });
        let settings_torrent_upload = cx.new(|cx| {
            InputState::new(window, cx).default_value(
                settings
                    .torrent_upload_limit_bps
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            )
        });
        let settings_torrent_bind = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(settings.torrent_bind_interface.clone().unwrap_or_default())
        });
        let torrent_source = cx.new(|cx| InputState::new(window, cx));
        let (clipboard_enabled, clipboard_events) =
            start_clipboard_monitor(settings.clipboard_watch);
        let (tray_icon, tray_events) = create_tray_icon();
        let mut notification_policy = NotificationPolicy::default();
        notification_policy.completion_enabled = settings.completion_notifications;
        notification_policy.failure_enabled = settings.failure_notifications;
        notification_policy.coalesce_window = Duration::from_secs(5);
        Self {
            engine,
            torrent_api,
            _runtime: runtime,
            settings_store,
            settings: settings.clone(),
            screen: if first_run.step == SetupStep::Complete {
                Screen::Downloads
            } else {
                Screen::FirstRun
            },
            table,
            search,
            add_url,
            add_filename,
            add_folder,
            add_connections,
            add_subtitle_languages,
            settings_folder,
            settings_connections,
            settings_global_limit,
            settings_proxy,
            settings_helper_folder,
            settings_torrent_download,
            settings_torrent_upload,
            settings_torrent_bind,
            torrent_source,
            torrents: Vec::new(),
            selected_torrent: None,
            torrent_selected_files: Vec::new(),
            clipboard_enabled,
            clipboard_events: Some(clipboard_events),
            _tray_icon: tray_icon,
            tray_events: Some(tray_events),
            add_form: AddForm::default(),
            video_info: None,
            selected_video_format: None,
            selected_video_has_audio: false,
            selected_video_playlist: None,
            video_subtitles: false,
            video_download_active: false,
            probe_generation: 0,
            show_add_warning: false,
            add_error: None,
            detail_tab: DetailTab::Segments,
            detail_expanded: true,
            segments: Vec::new(),
            samples: VecDeque::new(),
            logs: VecDeque::new(),
            first_run,
            initialized: false,
            _subscriptions: Vec::new(),
            notification_policy,
            last_private_warning: false,
            helper_installing: false,
            helper_install_complete: false,
            extension_requests: Some(extension_requests),
        }
    }

    fn install_handlers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        if let Some(mut extension_requests) = self.extension_requests.take() {
            let weak = cx.entity().downgrade();
            cx.spawn(async move |_, cx| {
                while let Some(request) = extension_requests.recv().await {
                    let Some(entity) = weak.upgrade() else { break };
                    entity.update(cx, |this, cx| {
                        let mut form = AddForm::from_extension(
                            request.url.clone(),
                            this.settings.download_folder.clone(),
                            this.settings.connections.to_string(),
                        );
                        form.filename = request
                            .title
                            .as_deref()
                            .filter(|title| !title.trim().is_empty())
                            .map(core_http::sanitize::sanitize_filename)
                            .unwrap_or_default();
                        form.extension_headers = request
                            .headers
                            .into_iter()
                            .map(|header| (header.name, header.value))
                            .collect();
                        form.extension_cookie = request.cookie;
                        form.extension_referer = request.referer;
                        form.extension_source = request.page_url;
                        this.add_form = form;
                        this.set_input_value(this.add_url.clone(), request.url, cx);
                        this.set_input_value(
                            this.add_filename.clone(),
                            this.add_form.filename.clone(),
                            cx,
                        );
                        this.set_input_value(
                            this.add_folder.clone(),
                            this.add_form.folder.clone(),
                            cx,
                        );
                        this.set_input_value(
                            this.add_connections.clone(),
                            this.add_form.connections.clone(),
                            cx,
                        );
                        this.video_info = None;
                        this.selected_video_format = None;
                        this.add_error = None;
                        this.show_add_warning = false;
                        this.screen = Screen::Add;
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        let weak = cx.entity().downgrade();
        let tray_available = self._tray_icon.is_some();
        window.on_window_should_close(cx, move |window, cx| {
            let close_to_tray = weak
                .upgrade()
                .is_some_and(|entity| entity.read(cx).settings.close_to_tray)
                && tray_available;
            if close_to_tray {
                window.minimize_window();
                false
            } else {
                true
            }
        });

        let mut events = self.engine.subscribe();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            while let Some(event) = events.recv().await {
                let Some(entity) = weak.upgrade() else { break };
                entity.update(cx, |this, cx| this.handle_event(event, cx));
            }
        })
        .detach();

        if let Some(mut clipboard_events) = self.clipboard_events.take() {
            let weak = cx.entity().downgrade();
            cx.spawn(async move |_, cx| {
                while let Some(url) = clipboard_events.recv().await {
                    let Some(entity) = weak.upgrade() else { break };
                    entity.update(cx, |this, cx| {
                        let folder = this.settings.download_folder.clone();
                        let connections = this.settings.connections.to_string();
                        this.add_form = AddForm {
                            url: url.clone(),
                            folder: folder.clone(),
                            connections: connections.clone(),
                            ..Default::default()
                        };
                        this.set_input_value(this.add_url.clone(), url, cx);
                        this.set_input_value(this.add_folder.clone(), folder, cx);
                        this.set_input_value(this.add_connections.clone(), connections, cx);
                        this.add_error = Some(t("clipboard_review").into());
                        this.show_add_warning = false;
                        this.screen = Screen::Add;
                        cx.notify();
                    });
                }
            })
            .detach();
        }

        if let Some(mut tray_events) = self.tray_events.take() {
            let weak = cx.entity().downgrade();
            cx.spawn(async move |_, cx| {
                while let Some(action) = tray_events.recv().await {
                    let Some(entity) = weak.upgrade() else { break };
                    entity.update(cx, |this, cx| {
                        let entity_id = cx.entity().entity_id();
                        match action {
                            TrayAction::Show => {
                                this.screen = Screen::Downloads;
                                cx.activate(true);
                                let _ = cx.with_window(entity_id, |window, _| {
                                    window.resize(size(px(1240.), px(820.)));
                                    window.activate_window();
                                });
                            }
                            TrayAction::Mini => {
                                this.screen = Screen::Mini;
                                cx.activate(true);
                                let _ = cx.with_window(entity_id, |window, _| {
                                    window.resize(size(px(370.), px(180.)));
                                    window.activate_window();
                                });
                            }
                            TrayAction::Quit => cx.quit(),
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
        }

        let search = self.search.clone();
        let table = self.table.clone();
        let search_subscription = cx.subscribe(&search, move |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let query = input.read(cx).value().to_string();
                table.update(cx, |table, cx| {
                    table.delegate_mut().model.filter = query;
                    table.delegate_mut().refresh();
                    cx.notify();
                });
            }
        });
        self._subscriptions.push(search_subscription);

        let form_fields = [
            (self.add_url.clone(), 0_u8),
            (self.add_filename.clone(), 1),
            (self.add_folder.clone(), 2),
            (self.add_connections.clone(), 3),
        ];
        for (input, field) in form_fields {
            let subscription = cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let value = input.read(cx).value().to_string();
                this.show_add_warning = false;
                match field {
                    0 => {
                        this.add_form.url = value;
                        this.add_form.size = None;
                        this.add_form.resume_supported = None;
                        this.add_form.probed_private_target = false;
                        this.probe_generation = this.probe_generation.wrapping_add(1);
                    }
                    1 => this.add_form.filename = value,
                    2 => this.add_form.folder = value,
                    _ => this.add_form.connections = value,
                }
                this.add_error = None;
                cx.notify();
            });
            self._subscriptions.push(subscription);
        }
    }

    fn handle_event(&mut self, event: Event, cx: &mut Context<Self>) {
        if let Some(notification) = self
            .notification_policy
            .event(&event, std::time::Instant::now())
        {
            let (title, id) = match notification {
                UiNotification::Completed(id) => (t("toast_completed"), id),
                UiNotification::Failed(id) => (t("toast_failed"), id),
            };
            cx.show_system_notification(SystemNotification {
                tag: format!("cdm-task-{}", id.0).into(),
                title: title.into(),
                body: format!("{} {}", t("task_number"), id.0).into(),
                actions: Vec::new(),
            });
            self.logs.push_back(format!("{title}: {id}"));
        }
        match &event.kind {
            EventKind::Progress { id, rate, .. } => {
                graph_push(&mut self.samples, rate.max(0.0) as u64, 120);
                if self.selected_id(cx) == Some(*id) {
                    if let Ok(Reply::Segments { segments }) = self.engine.send(Command::Query {
                        query: Query::Segments { id: *id },
                    }) {
                        self.segments = segments;
                    }
                }
            }
            EventKind::Log { message, .. } => {
                self.logs.push_back(message.clone());
                while self.logs.len() > 200 {
                    self.logs.pop_front();
                }
            }
            _ => {}
        }
        self.table.update(cx, |table, cx| {
            table.delegate_mut().model.apply_event(&event);
            table.delegate_mut().refresh();
            cx.notify();
        });
        cx.notify();
    }

    fn selected_id(&self, cx: &App) -> Option<TaskId> {
        let table = self.table.read(cx);
        let row = match table.selection() {
            TableSelection::Row(row) | TableSelection::Cell(row, _) => row,
            _ => return None,
        };
        table.delegate().visible.get(row).copied()
    }

    fn switch_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        if screen != Screen::Add && self.add_form.origin == AddOrigin::BrowserExtension {
            self.add_form.extension_headers.clear();
            self.add_form.extension_cookie = None;
            self.add_form.extension_referer = None;
            self.add_form.extension_source = None;
            self.add_form.origin = AddOrigin::Manual;
        }
        self.screen = screen;
        if screen == Screen::Torrents {
            self.refresh_torrents();
        }
        if screen == Screen::Add {
            self.show_add_warning = false;
            self.add_error = None;
            self.add_form = AddForm {
                folder: self.settings.download_folder.clone(),
                connections: self.settings.connections.to_string(),
                ..Default::default()
            };
            self.set_input_value(self.add_url.clone(), String::new(), cx);
            self.set_input_value(self.add_filename.clone(), String::new(), cx);
            self.set_input_value(
                self.add_folder.clone(),
                self.settings.download_folder.clone(),
                cx,
            );
            self.set_input_value(
                self.add_connections.clone(),
                self.settings.connections.to_string(),
                cx,
            );
        }
        cx.notify();
    }

    fn set_input_value(&self, input: Entity<InputState>, value: String, cx: &mut Context<Self>) {
        let window_id = cx.entity().entity_id();
        let _ = cx.with_window(window_id, |window, cx| {
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        });
    }

    fn refresh_torrents(&mut self) {
        if let Ok(TorrentReply::Torrents { torrents }) = self._runtime.block_on(
            self.torrent_api
                .request(TorrentRequest::new(TorrentCommand::List)),
        ) {
            self.torrents = torrents;
        }
    }

    fn add_torrent_source(&mut self, source: TorrentSourceSpec) {
        let result = self
            ._runtime
            .block_on(
                self.torrent_api
                    .request(TorrentRequest::new(TorrentCommand::Add {
                        source,
                        output_dir: Some(self.settings.download_folder.clone()),
                        only_files: None,
                        overwrite: false,
                        download_limit_bps: self.settings.torrent_download_limit_bps,
                        seed_ratio: None,
                        seed_for_secs: None,
                        initial_peers: Vec::new(),
                    })),
            );
        match result {
            Ok(TorrentReply::Added { torrent }) => {
                self.torrent_selected_files = torrent.files.iter().map(|file| file.index).collect();
                self.selected_torrent = Some(torrent);
                self.refresh_torrents();
                self.add_error = None;
            }
            Ok(_) => self.add_error = Some(t("unexpected_torrent_reply").into()),
            Err(error) => self.add_error = Some(error.to_string()),
        }
    }

    fn choose_folder(&mut self, target: FolderTarget, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("folder").into()),
        });
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    let path = path.to_string_lossy().into_owned();
                    if let Some(entity) = weak.upgrade() {
                        entity.update(cx, |this, cx| {
                            match target {
                                FolderTarget::Add => {
                                    this.add_form.folder = path.clone();
                                    this.set_input_value(this.add_folder.clone(), path, cx);
                                }
                                FolderTarget::Settings => {
                                    this.set_input_value(this.settings_folder.clone(), path, cx);
                                }
                            }
                            cx.notify();
                        });
                    }
                }
            }
        })
        .detach();
    }

    fn submit_add(&mut self, cx: &mut Context<Self>) {
        if self.video_info.is_some() {
            if self.video_download_active {
                return;
            }
            let Some(format_id) = self.selected_video_format.clone() else {
                self.add_error = Some(t("video_format_required").into());
                cx.notify();
                return;
            };
            let url = self.add_form.url.clone();
            let folder = PathBuf::from(self.add_form.folder.clone());
            let this_audio = self.selected_video_has_audio;
            let playlist_index = self.selected_video_playlist;
            let subtitle_input = self.add_subtitle_languages.read(cx);
            let subtitle_languages = subtitle_input
                .value()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let subtitle_options = YtDlpOptions {
                include_automatic_subtitles: self.video_subtitles,
                subtitle_languages,
            };
            self.video_download_active = true;
            if let Err(error) = std::fs::create_dir_all(&folder) {
                self.add_error = Some(format!("{} {error}", t("folder_create_failed")));
                cx.notify();
                return;
            }
            let runtime = self._runtime.clone();
            let weak = cx.entity().downgrade();
            cx.spawn(async move |_, cx| {
                let result = runtime
                    .spawn(async move {
                        let manager = HelperManager::app_data_default().map_err(|_| ())?;
                        let helper = manager.installed(HelperKind::YtDlp).map_err(|_| ())?;
                        if manager.installed(HelperKind::Ffmpeg).is_err() {
                            manager.update_ffmpeg().await.map_err(|_| ())?;
                        }
                        if manager.installed(HelperKind::Deno).is_err() {
                            manager.update_deno().await.map_err(|_| ())?;
                        }
                        YtDlp::new(&manager, &helper)
                            .download(
                                &url,
                                &format_id,
                                this_audio,
                                &folder,
                                playlist_index,
                                &subtitle_options,
                            )
                            .await
                            .map_err(|_| ())
                    })
                    .await;
                if let Some(entity) = weak.upgrade() {
                    entity.update(cx, |this, cx| {
                        match result {
                            Ok(Ok(())) => {
                                this.screen = Screen::Downloads;
                                this.video_download_active = false;
                                this.video_info = None;
                                this.selected_video_format = None;
                                this.selected_video_has_audio = false;
                                this.selected_video_playlist = None;
                                this.video_subtitles = false;
                                this.add_error = None;
                            }
                            _ => {
                                this.video_download_active = false;
                                this.add_error = Some(t("video_download_failed").into());
                            }
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
            cx.notify();
            return;
        }
        let current = self.table.read(cx).delegate().model.tasks().to_vec();
        match self.add_form.validate(&current) {
            AddValidation::Invalid(message) => self.add_error = Some(message),
            AddValidation::Ready {
                private_target,
                duplicate,
                extension_initiated,
            } => {
                if (private_target || duplicate || extension_initiated) && !self.show_add_warning {
                    self.show_add_warning = true;
                    self.last_private_warning = private_target;
                    cx.notify();
                    return;
                }
                if let Err(error) = std::fs::create_dir_all(&self.add_form.folder) {
                    self.add_error = Some(format!("{} {error}", t("folder_create_failed")));
                    cx.notify();
                    return;
                }
                let paused = !self.settings.instant_start;
                let mut request =
                    AddRequest::new(self.add_form.url.clone(), self.add_form.folder.clone());
                request.filename = (!self.add_form.filename.trim().is_empty())
                    .then(|| self.add_form.filename.clone());
                request.connections = self.add_form.connections.trim().parse().ok();
                request.paused = paused;
                request.headers = self.add_form.extension_headers.clone();
                request.cookie = self.add_form.extension_cookie.clone();
                request.referer = self.add_form.extension_referer.clone();
                if let Err(error) = self.engine.send(Command::Add(request)) {
                    self.add_error = Some(error.to_string());
                } else {
                    self.settings.download_folder = self.add_form.folder.clone();
                    let _ = self.settings.save(&mut self.settings_store);
                    self.screen = Screen::Downloads;
                    self.show_add_warning = false;
                    self.add_form.origin = AddOrigin::Manual;
                    self.add_form.extension_headers.clear();
                    self.add_form.extension_cookie = None;
                    self.add_form.extension_referer = None;
                    self.add_form.extension_source = None;
                }
            }
        }
        cx.notify();
    }

    fn submit_media_manifest(&mut self, cx: &mut Context<Self>) {
        let url = self.add_url.read(cx).value().to_string().trim().to_owned();
        self.add_form.url = url.clone();
        self.add_form.filename = self.add_filename.read(cx).value().to_string();
        self.add_form.folder = self.add_folder.read(cx).value().to_string();
        let parsed = match url::Url::parse(&url) {
            Ok(value) => value,
            Err(_) => {
                self.add_error = Some(t("url_invalid").into());
                cx.notify();
                return;
            }
        };
        let kind = parsed.path().to_ascii_lowercase();
        let is_hls = kind.ends_with(".m3u8");
        let is_dash = kind.ends_with(".mpd");
        if !is_hls && !is_dash {
            self.add_error = Some(t("media_manifest_required").into());
            cx.notify();
            return;
        }
        let current = self.table.read(cx).delegate().model.tasks().to_vec();
        let allow_private_targets = match self.add_form.validate(&current) {
            AddValidation::Invalid(message) => {
                self.add_error = Some(message);
                cx.notify();
                return;
            }
            AddValidation::Ready {
                private_target,
                duplicate,
                extension_initiated,
            } => {
                if (private_target || duplicate || extension_initiated) && !self.show_add_warning {
                    self.show_add_warning = true;
                    self.last_private_warning = private_target;
                    cx.notify();
                    return;
                }
                private_target
            }
        };
        let folder = PathBuf::from(self.add_form.folder.clone());
        if let Err(error) = std::fs::create_dir_all(&folder) {
            self.add_error = Some(format!("{} {error}", t("folder_create_failed")));
            cx.notify();
            return;
        }
        let mut filename = core_http::sanitize::sanitize_filename(&self.add_form.filename);
        if self.add_form.filename.trim().is_empty() {
            filename = "video.mkv".into();
        }
        if PathBuf::from(&filename).extension().is_none() {
            filename.push_str(".mkv");
        }
        let output = folder.join(filename);
        let runtime = self._runtime.clone();
        let weak = cx.entity().downgrade();
        self.video_download_active = true;
        cx.spawn(async move |_, cx| {
            let result = runtime
                .spawn(async move {
                    let manager = HelperManager::app_data_default().map_err(|_| ())?;
                    let ffmpeg = match manager.installed(HelperKind::Ffmpeg) {
                        Ok(record) => record,
                        Err(_) => manager.update_ffmpeg().await.map_err(|_| ())?,
                    };
                    let options = core_media::SegmentDownloadOptions {
                        allow_private_targets,
                        ..Default::default()
                    };
                    if is_hls {
                        core_media::download_hls_url(&url, &output, &manager, &ffmpeg, options)
                            .await
                            .map_err(|_| ())
                    } else {
                        core_media::download_dash_url(
                            &url, None, &output, &manager, &ffmpeg, options,
                        )
                        .await
                        .map_err(|_| ())
                    }
                })
                .await;
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |this, cx| {
                    this.video_download_active = false;
                    match result {
                        Ok(Ok(())) => {
                            this.screen = Screen::Downloads;
                            this.add_error = None;
                            this.show_add_warning = false;
                        }
                        _ => this.add_error = Some(t("media_manifest_failed").into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn probe_add_url(&mut self, cx: &mut Context<Self>) {
        let url = self.add_url.read(cx).value().to_string().trim().to_owned();
        if !matches!(url::Url::parse(&url), Ok(parsed) if matches!(parsed.scheme(), "http" | "https"))
        {
            self.add_error = Some(t("url_invalid").into());
            cx.notify();
            return;
        }
        self.add_form.url = url.clone();
        let private_target = {
            let table = self.table.read(cx);
            matches!(
                self.add_form.validate(table.delegate().model.tasks()),
                AddValidation::Ready {
                    private_target: true,
                    ..
                }
            )
        };
        if private_target && !self.show_add_warning {
            self.show_add_warning = true;
            self.add_error = Some(t("private_warning").into());
            cx.notify();
            return;
        }
        self.probe_generation = self.probe_generation.wrapping_add(1);
        let generation = self.probe_generation;
        let runtime = self._runtime.clone();
        let probe_url = url.clone();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let client = core_http::probe_client();
            let result = runtime
                .spawn(async move { core_http::probe(&client, &probe_url).await })
                .await;
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |this, cx| {
                    if this.probe_generation != generation || this.add_form.url.trim() != url {
                        return;
                    }
                    match result {
                        Ok(Ok(probe)) => {
                            this.add_form.size = probe.size;
                            this.add_form.resume_supported = Some(probe.accepts_ranges);
                            this.add_form.probed_private_target =
                                probe.warnings.contains(&core_http::Warning::PrivateTarget);
                            if this.add_form.filename.trim().is_empty() {
                                this.add_form.filename = probe.filename.clone();
                                this.set_input_value(this.add_filename.clone(), probe.filename, cx);
                            }
                            this.add_error = None;
                        }
                        _ => this.add_error = Some(t("link_probe_failed").into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn probe_video_url(&mut self, cx: &mut Context<Self>) {
        let url = self.add_url.read(cx).value().to_string().trim().to_owned();
        if !matches!(url::Url::parse(&url), Ok(parsed) if matches!(parsed.scheme(), "http" | "https"))
        {
            self.add_error = Some(t("url_invalid").into());
            cx.notify();
            return;
        }
        self.add_form.url = url.clone();
        self.video_info = None;
        self.selected_video_format = None;
        self.selected_video_has_audio = false;
        self.selected_video_playlist = None;
        self.video_subtitles = false;
        self.add_error = Some(t("video_extracting").into());
        let runtime = self._runtime.clone();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = runtime
                .spawn(async move {
                    let manager = HelperManager::app_data_default().map_err(|_| ())?;
                    let helper = match manager.installed(HelperKind::YtDlp) {
                        Ok(helper) => helper,
                        Err(_) => manager.update_ytdlp().await.map_err(|_| ())?,
                    };
                    if manager.installed(HelperKind::Deno).is_err() {
                        manager.update_deno().await.map_err(|_| ())?;
                    }
                    YtDlp::new(&manager, &helper)
                        .extract_update_retry(&url, || async { manager.update_ytdlp().await })
                        .await
                        .map_err(|_| ())
                })
                .await;
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |this, cx| {
                    match result {
                        Ok(Ok(info)) => {
                            let selected = info
                                .formats
                                .iter()
                                .filter(|format| format.has_video && format.has_audio)
                                .max_by_key(|format| format.height.unwrap_or(0))
                                .or_else(|| {
                                    info.formats
                                        .iter()
                                        .filter(|format| format.has_video)
                                        .max_by_key(|format| format.height.unwrap_or(0))
                                })
                                .cloned();
                            this.selected_video_format =
                                selected.as_ref().map(|format| format.format_id.clone());
                            this.selected_video_has_audio =
                                selected.is_some_and(|format| format.has_audio);
                            this.video_info = Some(info);
                            this.add_error = None;
                        }
                        _ => this.add_error = Some(t("video_extract_failed").into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn install_helpers(&mut self, cx: &mut Context<Self>) {
        if self.helper_installing {
            return;
        }
        self.helper_installing = true;
        self.first_run.install_helpers_now = true;
        self.add_error = Some(t("helpers_installing").into());
        let runtime = self._runtime.clone();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = runtime
                .spawn(async move {
                    HelperManager::app_data_default()
                        .map_err(|_| ())?
                        .install_all()
                        .await
                        .map_err(|_| ())
                })
                .await;
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |this, cx| {
                    this.helper_installing = false;
                    match result {
                        Ok(Ok(_)) => {
                            this.helper_install_complete = true;
                            this.add_error = None;
                        }
                        _ => this.add_error = Some(t("helpers_install_failed").into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        let global_limit = self.settings_global_limit.read(cx).value().to_string();
        let torrent_download = self.settings_torrent_download.read(cx).value().to_string();
        let torrent_upload = self.settings_torrent_upload.read(cx).value().to_string();
        let parse_optional = |value: String| -> Result<Option<u64>, String> {
            let value = value.trim();
            if value.is_empty() {
                Ok(None)
            } else {
                value
                    .parse()
                    .map(Some)
                    .map_err(|_| t("invalid_speed_limit").into())
            }
        };
        let Ok(global_limit) = parse_optional(global_limit) else {
            self.add_error = Some(t("invalid_speed_limit").into());
            cx.notify();
            return;
        };
        let parse_torrent_limit = |value: String| -> Result<Option<u32>, String> {
            let value = value.trim();
            if value.is_empty() {
                Ok(None)
            } else {
                value
                    .parse()
                    .map(Some)
                    .map_err(|_| t("invalid_speed_limit").into())
            }
        };
        let (Ok(torrent_download), Ok(torrent_upload)) = (
            parse_torrent_limit(torrent_download),
            parse_torrent_limit(torrent_upload),
        ) else {
            self.add_error = Some(t("invalid_speed_limit").into());
            cx.notify();
            return;
        };
        self.settings.download_folder = self.settings_folder.read(cx).value().to_string();
        self.settings.connections = self
            .settings_connections
            .read(cx)
            .value()
            .to_string()
            .trim()
            .parse()
            .unwrap_or(0);
        self.settings.global_limit_bps = global_limit;
        self.settings.proxy = match self.settings_proxy.read(cx).value().to_string().trim() {
            "" => None,
            proxy => Some(proxy.to_owned()),
        };
        self.settings.helper_folder = self.settings_helper_folder.read(cx).value().to_string();
        self.settings.torrent_download_limit_bps = torrent_download;
        self.settings.torrent_upload_limit_bps = torrent_upload;
        self.settings.torrent_bind_interface = match self
            .settings_torrent_bind
            .read(cx)
            .value()
            .to_string()
            .trim()
        {
            "" => None,
            bind => Some(bind.to_owned()),
        };
        match self.settings.save(&mut self.settings_store) {
            Ok(()) => {
                self.notification_policy.completion_enabled =
                    self.settings.completion_notifications;
                self.notification_policy.failure_enabled = self.settings.failure_notifications;
                let _ = self.engine.send(Command::SetLimits {
                    id: None,
                    limit_bps: self.settings.global_limit_bps,
                    connections: None,
                });
                let _ = self
                    ._runtime
                    .block_on(self.torrent_api.request(TorrentRequest::new(
                        TorrentCommand::SetSharedLimits {
                            download_bps: self.settings.torrent_download_limit_bps,
                            upload_bps: self.settings.torrent_upload_limit_bps,
                        },
                    )));
                if self.settings.clipboard_watch {
                    self.clipboard_enabled.store(true, Ordering::Relaxed);
                    self.logs.push_back(t("clipboard_opt_in_ack").into());
                } else {
                    self.clipboard_enabled.store(false, Ordering::Relaxed);
                }
            }
            Err(error) => self.add_error = Some(error),
        }
        cx.notify();
    }

    fn run_task_action(&mut self, command: Command, cx: &mut Context<Self>) {
        if let Err(error) = self.engine.send(command) {
            self.add_error = Some(error.to_string());
        }
        cx.notify();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let add = Button::new("add-download")
            .primary()
            .label(t("add"))
            .accessibility_label(t("add"))
            .on_click(cx.listener(|this, _, _, cx| this.switch_screen(Screen::Add, cx)));
        let torrents = Button::new("torrents-view")
            .ghost()
            .label(t("torrents"))
            .accessibility_label(t("torrents"))
            .on_click(cx.listener(|this, _, _, cx| this.switch_screen(Screen::Torrents, cx)));
        let settings = Button::new("settings-view")
            .ghost()
            .label(t("settings"))
            .accessibility_label(t("settings"))
            .on_click(cx.listener(|this, _, _, cx| this.switch_screen(Screen::Settings, cx)));
        h_flex()
            .w_full()
            .h(px(54.))
            .px_4()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child(t("app_name")),
            )
            .child(div().flex_1())
            .child(add)
            .child(torrents)
            .child(settings)
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let counts = self.table.read(cx).delegate().model.counts();
        let selected = self.table.read(cx).delegate().model.category;
        let rows = [
            (Category::All, t("all_downloads"), counts.all),
            (Category::Active, t("active"), counts.active),
            (Category::Queued, t("queued"), counts.queued),
            (Category::Finished, t("finished"), counts.finished),
            (Category::Torrents, t("torrents"), 0),
            (Category::Video, t("video"), 0),
        ];
        v_flex()
            .w(px(190.))
            .h_full()
            .p_2()
            .gap_1()
            .border_r_1()
            .border_color(cx.theme().border)
            .children(rows.into_iter().map(|(category, label, count)| {
                let active = category == selected;
                Button::new(category.key())
                    .ghost()
                    .w_full()
                    .justify_start()
                    .label(format!("{label}   {count}"))
                    .accessibility_label(format!("{label}, {count}"))
                    .when(active, |button| button.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.table.update(cx, |table, cx| {
                            table.delegate_mut().model.category = category;
                            table.delegate_mut().refresh();
                            cx.notify();
                        });
                        cx.notify();
                    }))
            }))
    }

    fn render_downloads(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected_id(cx);
        let detail = selected.and_then(|id| self.table.read(cx).delegate().model.row(id).cloned());
        let table = DataTable::new(&self.table).stripe(true);
        let filter = Input::new(&self.search)
            .small()
            .cleanable(true)
            .aria_label(t("filter_active"));
        let toolbar = h_flex()
            .w_full()
            .h(px(48.))
            .px_3()
            .gap_2()
            .items_center()
            .child(filter)
            .child(div().flex_1())
            .child(
                Button::new("pause-task")
                    .ghost()
                    .label(t("pause"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(id) = this.selected_id(cx) {
                            this.run_task_action(Command::Pause { id }, cx);
                        }
                    })),
            )
            .child(
                Button::new("resume-task")
                    .ghost()
                    .label(t("resume"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(id) = this.selected_id(cx) {
                            this.run_task_action(Command::Resume { id, url: None }, cx);
                        }
                    })),
            )
            .child(
                Button::new("remove-task")
                    .ghost()
                    .label(t("delete"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(id) = this.selected_id(cx) {
                            this.run_task_action(
                                Command::Cancel {
                                    id,
                                    delete_files: false,
                                },
                                cx,
                            );
                        }
                    })),
            );
        let detail_panel = if self.detail_expanded {
            self.render_detail(detail, cx).into_any_element()
        } else {
            div().h(px(1.)).bg(cx.theme().border).into_any_element()
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(table))
            .child(detail_panel)
    }

    fn render_detail(&self, detail: Option<TaskInfo>, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.detail_tab;
        let tabs = [
            (DetailTab::Segments, t("detail_segments")),
            (DetailTab::Speed, t("detail_speed")),
            (DetailTab::Info, t("detail_info")),
            (DetailTab::Log, t("detail_log")),
        ];
        let content: AnyElement = match tab {
            DetailTab::Segments => {
                if self.segments.is_empty() {
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("no_segments"))
                        .into_any_element()
                } else {
                    h_flex()
                        .w_full()
                        .h(px(22.))
                        .gap_1()
                        .children(self.segments.iter().map(|segment| {
                            let fraction =
                                segment_fraction(segment.start, segment.end, segment.pos);
                            div()
                                .flex_1()
                                .h(px(14.))
                                .rounded_sm()
                                .bg(cx.theme().muted)
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(fraction.clamp(0.0, 1.0)))
                                        .bg(cx.theme().primary),
                                )
                        }))
                        .into_any_element()
                }
            }
            DetailTab::Speed => {
                let max = self.samples.iter().copied().max().unwrap_or(1).max(1);
                h_flex()
                    .w_full()
                    .h(px(42.))
                    .items_end()
                    .gap_1()
                    .children(self.samples.iter().map(|sample| {
                        div()
                            .flex_1()
                            .h(relative(*sample as f32 / max as f32))
                            .bg(cx.theme().primary)
                            .rounded_t_sm()
                    }))
                    .into_any_element()
            }
            DetailTab::Info => {
                let info = detail
                    .map(|task| {
                        format!(
                            "{} · {} · {}",
                            task.filename.unwrap_or(task.url),
                            format_size(task.size.unwrap_or(0)),
                            task.dest_dir
                        )
                    })
                    .unwrap_or_else(|| t("select_download").into());
                div().text_sm().child(info).into_any_element()
            }
            DetailTab::Log => v_flex()
                .max_h(px(84.))
                .children(
                    self.logs
                        .iter()
                        .rev()
                        .take(8)
                        .map(|line| div().text_xs().child(line.clone())),
                )
                .into_any_element(),
        };
        v_flex()
            .w_full()
            .h(px(154.))
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .h(px(38.))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .children(tabs.into_iter().map(|(detail_tab, label)| {
                        let active = detail_tab == self.detail_tab;
                        Button::new(format!("detail-{}", label))
                            .ghost()
                            .label(label)
                            .when(active, |button| button.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.detail_tab = detail_tab;
                                cx.notify();
                            }))
                    }))
                    .child(div().flex_1())
                    .child(
                        Button::new("collapse-detail")
                            .ghost()
                            .label("⌄")
                            .accessibility_label(t("collapse_detail"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.detail_expanded = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().px_3().py_2().child(content))
    }

    fn render_add(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let validation = {
            let table = self.table.read(cx);
            self.add_form.validate(table.delegate().model.tasks())
        };
        let warning = match validation {
            AddValidation::Ready {
                private_target: true,
                ..
            } => t("private_warning"),
            AddValidation::Ready {
                duplicate: true, ..
            } => t("duplicate_warning"),
            AddValidation::Ready {
                extension_initiated: true,
                ..
            } => t("extension_confirmation"),
            _ => "",
        };
        v_flex()
            .flex_1()
            .h_full()
            .max_w(px(760.))
            .p_6()
            .gap_4()
            .child(div().text_xl().child(t("add")))
            .when_some(self.add_form.extension_source.clone(), |view, source| {
                view.child(
                    div()
                        .text_sm()
                        .child(format!("{} {source}", t("extension_request_source"))),
                )
            })
            .child(form_field(
                t("url"),
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(Input::new(&self.add_url).flex_1().aria_label(t("url")))
                    .child(
                        Button::new("check-download-link")
                            .ghost()
                            .label(t("check_link"))
                            .on_click(cx.listener(|this, _, _, cx| this.probe_add_url(cx))),
                    ),
            ))
            .child(form_field(
                t("filename"),
                Input::new(&self.add_filename)
                    .w_full()
                    .aria_label(t("filename")),
            ))
            .child(form_field(
                t("folder"),
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Input::new(&self.add_folder)
                            .flex_1()
                            .aria_label(t("folder")),
                    )
                    .child(
                        Button::new("add-folder-picker")
                            .ghost()
                            .label(t("browse"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_folder(FolderTarget::Add, cx)
                            })),
                    ),
            ))
            .child(form_field(
                t("connections"),
                Input::new(&self.add_connections)
                    .w(px(160.))
                    .aria_label(t("connections")),
            ))
            .child(form_field(
                t("size"),
                div().child(
                    self.add_form
                        .size
                        .map(format_size)
                        .unwrap_or_else(|| t("checking_size").into()),
                ),
            ))
            .child(form_field(
                t("resume_support"),
                div().child(
                    self.add_form
                        .resume_supported
                        .map(|v| if v { t("supported") } else { t("unsupported") })
                        .unwrap_or(t("check_link")),
                ),
            ))
            .child(form_field(
                t("quality"),
                v_flex()
                    .gap_1()
                    .child(
                        Button::new("extract-video-formats")
                            .ghost()
                            .label(t("video_extract"))
                            .on_click(cx.listener(|this, _, _, cx| this.probe_video_url(cx))),
                    )
                    .child(
                        Button::new("download-media-manifest")
                            .ghost()
                            .label(t("download_media_manifest"))
                            .disabled(self.video_download_active)
                            .on_click(cx.listener(|this, _, _, cx| this.submit_media_manifest(cx))),
                    )
                    .when_some(self.video_info.as_ref(), |view, info| {
                        view.child(div().text_sm().child(info.title.clone()))
                            .children(info.formats.iter().filter(|f| f.has_video).take(24).map(
                                |format| {
                                    let id = format.format_id.clone();
                                    let has_audio = format.has_audio;
                                    let selected =
                                        self.selected_video_format.as_deref() == Some(&id);
                                    let description = format!(
                                        "{}{}  {}{}",
                                        if selected { "✓ " } else { "" },
                                        format
                                            .height
                                            .map(|h| format!("{h}p"))
                                            .unwrap_or_else(|| t("video_unknown_quality").into()),
                                        format.ext.as_deref().unwrap_or("video"),
                                        format
                                            .filesize
                                            .map(|size| format!("  {}", format_size(size)))
                                            .unwrap_or_default(),
                                    );
                                    Button::new(format!(
                                        "video-format-{}",
                                        id.chars()
                                            .filter(|c| c.is_ascii_alphanumeric())
                                            .collect::<String>()
                                    ))
                                    .ghost()
                                    .w_full()
                                    .justify_start()
                                    .label(description)
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.selected_video_format = Some(id.clone());
                                            this.selected_video_has_audio = has_audio;
                                            cx.notify();
                                        },
                                    ))
                                },
                            ))
                            .when(!info.playlist.is_empty(), |view| {
                                view.child(div().text_sm().child(t("video_playlist")))
                                    .children(info.playlist.iter().take(30).enumerate().map(
                                        |(index, entry)| {
                                            let selected =
                                                self.selected_video_playlist == Some(index);
                                            let title =
                                                entry.title.as_deref().unwrap_or("(untitled)");
                                            let label = format!(
                                                "{}{}  {}",
                                                if selected { "✓ " } else { "" },
                                                index + 1,
                                                title
                                            );
                                            Button::new(format!("video-playlist-{index}"))
                                                .ghost()
                                                .w_full()
                                                .justify_start()
                                                .label(label)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.selected_video_playlist = Some(index);
                                                    cx.notify();
                                                }))
                                        },
                                    ))
                            })
                            .child(
                                Button::new("video-subtitles-toggle")
                                    .ghost()
                                    .label(format!(
                                        "{}  {}",
                                        if self.video_subtitles { "✓" } else { "□" },
                                        t("video_subtitles")
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.video_subtitles = !this.video_subtitles;
                                        cx.notify();
                                    })),
                            )
                            .when(self.video_subtitles, |view| {
                                view.child(
                                    Input::new(&self.add_subtitle_languages)
                                        .w_full()
                                        .aria_label(t("video_subtitle_languages")),
                                )
                            })
                    })
                    .when(self.video_info.is_none(), |view| {
                        view.child(div().child(t("quality_placeholder")))
                    }),
            ))
            .when(!warning.is_empty(), |view| {
                view.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(cx.theme().muted)
                        .text_color(cx.theme().warning)
                        .child(warning),
                )
            })
            .when_some(self.add_error.clone(), |view, error| {
                view.child(div().text_color(cx.theme().danger).child(error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("add-cancel")
                            .ghost()
                            .label(t("cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_screen(Screen::Downloads, cx)
                            })),
                    )
                    .child(
                        Button::new("add-later")
                            .ghost()
                            .label(t("add_later"))
                            .disabled(self.video_info.is_some() || self.video_download_active)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.instant_start = false;
                                this.submit_add(cx);
                            })),
                    )
                    .child(
                        Button::new("add-start")
                            .primary()
                            .disabled(self.video_download_active)
                            .label(if self.video_download_active {
                                t("video_downloading")
                            } else if self.video_info.is_some() {
                                t("video_download")
                            } else if self.show_add_warning {
                                t("confirm_and_start")
                            } else {
                                t("start")
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.submit_add(cx))),
                    ),
            )
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle =
            |key: &'static str, value: bool, label: &'static str, f: fn(&mut AppSettings, bool)| {
                Button::new(key)
                    .ghost()
                    .w_full()
                    .justify_start()
                    .label(format!("{}  {}", if value { "✓" } else { "□" }, label))
                    .accessibility_label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        f(&mut this.settings, !value);
                        this.save_settings(cx);
                    }))
            };
        v_flex()
            .flex_1()
            .h_full()
            .p_6()
            .gap_3()
            .child(div().text_xl().child(t("settings")))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .child(t("settings_downloads")),
            )
            .child(form_field(
                t("folder"),
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Input::new(&self.settings_folder)
                            .flex_1()
                            .aria_label(t("folder")),
                    )
                    .child(
                        Button::new("settings-folder-picker")
                            .ghost()
                            .label(t("browse"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_folder(FolderTarget::Settings, cx)
                            })),
                    ),
            ))
            .child(form_field(
                t("connections"),
                Input::new(&self.settings_connections)
                    .w(px(180.))
                    .aria_label(t("connections")),
            ))
            .child(form_field(
                t("global_limit"),
                Input::new(&self.settings_global_limit)
                    .w(px(180.))
                    .aria_label(t("global_limit")),
            ))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .child(t("settings_network")),
            )
            .child(form_field(
                t("proxy"),
                Input::new(&self.settings_proxy)
                    .w_full()
                    .aria_label(t("proxy")),
            ))
            .child(form_field(
                t("helper_folder"),
                Input::new(&self.settings_helper_folder)
                    .w_full()
                    .aria_label(t("helper_folder")),
            ))
            .child(toggle(
                "instant-start",
                self.settings.instant_start,
                t("instant_start"),
                |s, v| s.instant_start = v,
            ))
            .child(toggle(
                "close-to-tray",
                self.settings.close_to_tray,
                t("close_to_tray"),
                |s, v| s.close_to_tray = v,
            ))
            .child(toggle(
                "clipboard-watch",
                self.settings.clipboard_watch,
                t("clipboard_watch"),
                |s, v| s.clipboard_watch = v,
            ))
            .child(toggle(
                "notify-complete",
                self.settings.completion_notifications,
                t("completion_notifications"),
                |s, v| s.completion_notifications = v,
            ))
            .child(toggle(
                "notify-failure",
                self.settings.failure_notifications,
                t("failure_notifications"),
                |s, v| s.failure_notifications = v,
            ))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .child(t("settings_torrents")),
            )
            .child(toggle(
                "torrent-dht",
                self.settings.torrent_dht,
                t("torrent_dht"),
                |s, v| s.torrent_dht = v,
            ))
            .child(toggle(
                "torrent-upnp",
                self.settings.torrent_upnp,
                t("torrent_upnp"),
                |s, v| s.torrent_upnp = v,
            ))
            .child(form_field(
                t("torrent_download_limit"),
                Input::new(&self.settings_torrent_download)
                    .w(px(180.))
                    .aria_label(t("torrent_download_limit")),
            ))
            .child(form_field(
                t("torrent_upload_limit"),
                Input::new(&self.settings_torrent_upload)
                    .w(px(180.))
                    .aria_label(t("torrent_upload_limit")),
            ))
            .child(form_field(
                t("torrent_bind_interface"),
                Input::new(&self.settings_torrent_bind)
                    .w_full()
                    .aria_label(t("torrent_bind_interface")),
            ))
            .child(
                div()
                    .mt_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("torrent_privacy")),
            )
            .child(
                Button::new("settings-save")
                    .primary()
                    .label(t("save"))
                    .on_click(cx.listener(|this, _, _, cx| this.save_settings(cx))),
            )
            .when_some(self.add_error.clone(), |view, error| {
                view.child(div().text_color(cx.theme().danger).child(error))
            })
    }

    fn render_torrents(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let torrents = self.torrents.clone();
        let selected = self.selected_torrent.clone();
        let files = selected
            .as_ref()
            .map(|torrent| torrent.files.clone())
            .unwrap_or_default();
        v_flex()
            .flex_1()
            .h_full()
            .p_4()
            .gap_3()
            .child(div().text_xl().child(t("torrents")))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .child(t("torrent_privacy")),
            )
            .children(torrents.into_iter().map(|torrent| {
                let id = torrent.id;
                let status = if torrent.paused {
                    t("paused")
                } else if torrent.finished {
                    t("seeding")
                } else {
                    t("downloading")
                };
                let label = format!(
                    "{}  {}%  ↓ {}  ↑ {}",
                    torrent.name.clone().unwrap_or(torrent.info_hash.clone()),
                    torrent
                        .progress_bytes
                        .saturating_mul(100)
                        .checked_div(torrent.total_bytes)
                        .unwrap_or(0),
                    format_size(torrent.total_bytes),
                    status
                );
                Button::new(format!("torrent-{id}"))
                    .ghost()
                    .w_full()
                    .justify_start()
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(info) = this
                            .torrents
                            .iter()
                            .find(|torrent| torrent.id == id)
                            .cloned()
                        {
                            this.torrent_selected_files =
                                info.selected_files.clone().unwrap_or_else(|| {
                                    info.files.iter().map(|file| file.index).collect()
                                });
                            this.selected_torrent = Some(info);
                        }
                        cx.notify();
                    }))
            }))
            .when_some(selected, |view, torrent| {
                view.child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .child(torrent.name.clone().unwrap_or(torrent.info_hash.clone())),
                )
                .children(files.into_iter().map(|file| {
                    let id = torrent.id;
                    let selected = self.torrent_selected_files.contains(&file.index);
                    let index = file.index;
                    Button::new(format!("torrent-file-{id}-{index}"))
                        .ghost()
                        .w_full()
                        .justify_start()
                        .label(format!(
                            "{}  {}  {}",
                            if selected { "✓" } else { "□" },
                            file.path.display(),
                            format_size(file.size)
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(info) = &this.selected_torrent {
                                let id = info.id;
                                if this.torrent_selected_files.contains(&index) {
                                    this.torrent_selected_files.retain(|file| *file != index);
                                } else {
                                    this.torrent_selected_files.push(index);
                                }
                                match this._runtime.block_on(this.torrent_api.request(
                                    TorrentRequest::new(TorrentCommand::SelectFiles {
                                        id,
                                        files: this.torrent_selected_files.clone(),
                                    }),
                                )) {
                                    Ok(TorrentReply::Ok) => {}
                                    Ok(_) => {
                                        this.add_error = Some(t("unexpected_torrent_reply").into())
                                    }
                                    Err(error) => this.add_error = Some(error.to_string()),
                                }
                            }
                            cx.notify();
                        }))
                }))
            })
            .child(div().flex_1())
            .child(form_field(
                t("magnet_url"),
                Input::new(&self.torrent_source)
                    .w_full()
                    .aria_label(t("magnet_url")),
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("torrent-magnet")
                            .primary()
                            .label(t("add_magnet"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let source = this.torrent_source.read(cx).value().to_string();
                                if source.trim().starts_with("magnet:") {
                                    this.add_torrent_source(TorrentSourceSpec::Magnet {
                                        uri: source.trim().into(),
                                    });
                                } else {
                                    this.add_error = Some(t("invalid_magnet").into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("torrent-file-picker")
                            .ghost()
                            .label(t("file_picker"))
                            .on_click(cx.listener(|_this, _, _, cx| {
                                let receiver = cx.prompt_for_paths(PathPromptOptions {
                                    files: true,
                                    directories: false,
                                    multiple: false,
                                    prompt: Some(t("file_picker").into()),
                                });
                                let weak = cx.entity().downgrade();
                                cx.spawn(async move |_, cx| {
                                    if let Ok(Ok(Some(paths))) = receiver.await {
                                        if let Some(path) = paths.into_iter().next() {
                                            let valid = path.extension().is_some_and(|ext| {
                                                ext.to_string_lossy()
                                                    .eq_ignore_ascii_case("torrent")
                                            });
                                            if let Some(entity) = weak.upgrade() {
                                                entity.update(cx, |this, cx| {
                                                    if valid {
                                                        this.add_torrent_source(
                                                            TorrentSourceSpec::File {
                                                                path: path
                                                                    .to_string_lossy()
                                                                    .into_owned(),
                                                            },
                                                        );
                                                    } else {
                                                        this.add_error =
                                                            Some(t("torrent_file_required").into());
                                                    }
                                                    cx.notify();
                                                });
                                            }
                                        }
                                    }
                                })
                                .detach();
                            })),
                    )
                    .child(
                        Button::new("torrent-privacy")
                            .ghost()
                            .label(t("privacy_notice"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.add_error = Some(t("torrent_privacy_long").into());
                                cx.notify();
                            })),
                    ),
            )
            .when_some(self.add_error.clone(), |view, error| {
                view.child(div().text_sm().child(error))
            })
    }

    fn render_first_run(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (step, heading, index) = match self.first_run.step {
            SetupStep::DownloadFolder => (0, t("step_folder"), 1),
            SetupStep::BrowserExtension => (1, t("step_extension"), 2),
            SetupStep::Helpers => (2, t("step_helpers"), 3),
            SetupStep::Complete => (3, t("first_run_title"), 3),
        };
        let contents: AnyElement = match step {
            0 => form_field(
                t("folder"),
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        Input::new(&self.add_folder)
                            .flex_1()
                            .aria_label(t("folder")),
                    )
                    .child(
                        Button::new("setup-folder-picker")
                            .ghost()
                            .label(t("browse"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_folder(FolderTarget::Add, cx)
                            })),
                    ),
            )
            .into_any_element(),
            1 => v_flex()
                .gap_3()
                .child(div().child(t("extension_help")))
                .child(
                    Button::new("extension-instructions")
                        .ghost()
                        .label(t("extension_open"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.open_url(t("extension_install_url"));
                            this.first_run.extension_link_opened = true;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            2 => v_flex()
                .gap_3()
                .child(
                    Button::new("helpers-now")
                        .ghost()
                        .label(if self.helper_installing {
                            t("helpers_installing")
                        } else if self.helper_install_complete {
                            t("helpers_installed")
                        } else {
                            t("helpers_now")
                        })
                        .disabled(self.helper_installing || self.helper_install_complete)
                        .on_click(cx.listener(|this, _, _, cx| this.install_helpers(cx))),
                )
                .child(
                    Button::new("helpers-later")
                        .ghost()
                        .label(t("helpers_later"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.first_run.install_helpers_now = false;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            _ => div().child(t("setup_complete")).into_any_element(),
        };
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_4()
            .child(div().text_2xl().child(t("first_run_title")))
            .child(div().text_sm().child(format!("{} / 3", index)))
            .child(div().text_lg().child(heading))
            .child(contents)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("high_contrast")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("setup-back")
                            .ghost()
                            .label(t("back"))
                            .disabled(step == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.first_run.step = match this.first_run.step {
                                    SetupStep::BrowserExtension => SetupStep::DownloadFolder,
                                    SetupStep::Helpers => SetupStep::BrowserExtension,
                                    v => v,
                                };
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("setup-next")
                            .primary()
                            .label(if step == 2 { t("finish") } else { t("next") })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.first_run.step == SetupStep::DownloadFolder {
                                    this.first_run.folder =
                                        this.add_folder.read(cx).value().to_string();
                                }
                                if this.first_run.step == SetupStep::Helpers {
                                    if this.first_run.install_helpers_now
                                        && !this.helper_install_complete
                                    {
                                        this.add_error = Some(
                                            if this.helper_installing {
                                                t("helpers_installing")
                                            } else {
                                                t("helpers_install_failed")
                                            }
                                            .into(),
                                        );
                                        cx.notify();
                                        return;
                                    }
                                    this.first_run.step = SetupStep::Complete;
                                    this.first_run.apply(&mut this.settings);
                                    if let Err(error) = this.settings.save(&mut this.settings_store)
                                    {
                                        this.add_error = Some(error);
                                        return;
                                    }
                                    if let Err(error) = this
                                        .settings_store
                                        .set_setting("first_run_complete", "true")
                                    {
                                        this.add_error = Some(error.to_string());
                                        return;
                                    }
                                    this.screen = Screen::Downloads;
                                } else if let Err(error) = this.first_run.advance() {
                                    this.add_error = Some(error.into());
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when_some(self.add_error.clone(), |view, error| {
                view.child(div().text_color(cx.theme().danger).child(error))
            })
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.install_handlers(window, cx);
        if self.screen == Screen::Mini {
            let table = self.table.read(cx);
            let active = table.delegate().model.counts().active;
            let items = table
                .delegate()
                .model
                .tasks()
                .iter()
                .filter(|task| task.state == TaskState::Running)
                .take(3)
                .map(|task| {
                    let name = task.filename.as_deref().unwrap_or(&task.url);
                    let percent = task
                        .size
                        .filter(|size| *size > 0)
                        .map(|size| format!("{}%", task.done.saturating_mul(100) / size))
                        .unwrap_or_else(|| "—".into());
                    format!(
                        "{name}  {percent}  {}",
                        format_rate(table.delegate().model.speed(task.id))
                    )
                })
                .collect::<Vec<_>>();
            return v_flex()
                .size_full()
                .p_3()
                .gap_2()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .child(t("mini_progress")),
                )
                .child(
                    div()
                        .text_sm()
                        .child(format!("{} {active}", t("active_count"))),
                )
                .children(items.into_iter().map(|item| div().text_xs().child(item)))
                .child(
                    Button::new("mini-show-main")
                        .primary()
                        .w_full()
                        .label(t("tray_show"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.screen = Screen::Downloads;
                            window.resize(size(px(1240.), px(820.)));
                            window.activate_window();
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        let body: AnyElement = match self.screen {
            Screen::Downloads => h_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .child(self.render_sidebar(cx))
                .child(self.render_downloads(cx))
                .into_any_element(),
            Screen::Add => self.render_add(cx).into_any_element(),
            Screen::Torrents => self.render_torrents(cx).into_any_element(),
            Screen::Settings => self.render_settings(cx).into_any_element(),
            Screen::FirstRun => self.render_first_run(cx).into_any_element(),
            Screen::Mini => unreachable!("mini screen returns before the main shell"),
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_header(cx))
            .child(body)
            .into_any_element()
    }
}

fn form_field(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_4()
        .items_center()
        .child(div().w(px(150.)).text_sm().child(label))
        .child(div().flex_1().child(field))
}

fn app_data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Cdm")
}

fn format_size(size: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn format_rate(rate: u64) -> String {
    format!("{}/s", format_size(rate))
}
fn format_duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs / 60) % 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn start_clipboard_monitor(
    initially_enabled: bool,
) -> (
    Arc<AtomicBool>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let enabled = Arc::new(AtomicBool::new(initially_enabled));
    let enabled_for_worker = enabled.clone();
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("cdm-clipboard-watch".into())
        .spawn(move || {
            let mut clipboard = None;
            let mut last_text = String::new();
            loop {
                if enabled_for_worker.load(Ordering::Relaxed) {
                    if clipboard.is_none() {
                        clipboard = arboard::Clipboard::new().ok();
                    }
                    let text_result = clipboard.as_mut().map(|clipboard| clipboard.get_text());
                    match text_result {
                        Some(Ok(text)) => {
                            let text = text.trim().to_owned();
                            if text != last_text {
                                last_text.clone_from(&text);
                                if is_http_url(&text) && sender.send(text).is_err() {
                                    break;
                                }
                            }
                        }
                        Some(Err(_)) => {
                            clipboard = None;
                        }
                        None => {}
                    }
                } else {
                    // Do not hold an OS clipboard handle or read it while monitoring is disabled.
                    clipboard = None;
                    last_text.clear();
                }
                std::thread::sleep(Duration::from_millis(650));
            }
        })
        .expect("start clipboard monitor thread");
    (enabled, receiver)
}

fn is_http_url(value: &str) -> bool {
    url::Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

fn create_tray_icon() -> (
    Option<tray_icon::TrayIcon>,
    tokio::sync::mpsc::UnboundedReceiver<TrayAction>,
) {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};

    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let show_item = MenuItem::new(t("tray_show"), true, None);
    let mini_item = MenuItem::new(t("tray_mini"), true, None);
    let quit_item = MenuItem::new(t("tray_quit"), true, None);
    let show_id = show_item.id().clone();
    let mini_id = mini_item.id().clone();
    let quit_id = quit_item.id().clone();
    let menu = Menu::new();

    let result = (|| -> Result<tray_icon::TrayIcon, String> {
        menu.append(&show_item).map_err(|error| error.to_string())?;
        menu.append(&mini_item).map_err(|error| error.to_string())?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|error| error.to_string())?;
        menu.append(&quit_item).map_err(|error| error.to_string())?;

        let mut rgba = vec![0; 16 * 16 * 4];
        for y in 2..14 {
            for x in 2..14 {
                let offset = (y * 16 + x) * 4;
                rgba[offset..offset + 4].copy_from_slice(&[43, 111, 224, 255]);
            }
        }
        let icon = tray_icon::Icon::from_rgba(rgba, 16, 16).map_err(|error| error.to_string())?;
        tray_icon::TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(t("app_name"))
            .with_icon(icon)
            .build()
            .map_err(|error| error.to_string())
    })();

    match result {
        Ok(icon) => {
            let menu_events = MenuEvent::receiver().clone();
            std::thread::Builder::new()
                .name("cdm-tray-events".into())
                .spawn(move || loop {
                    match menu_events.recv_timeout(Duration::from_millis(200)) {
                        Ok(event) => {
                            let action = if event.id() == &show_id {
                                TrayAction::Show
                            } else if event.id() == &mini_id {
                                TrayAction::Mini
                            } else if event.id() == &quit_id {
                                TrayAction::Quit
                            } else {
                                continue;
                            };
                            if sender.send(action).is_err() {
                                break;
                            }
                        }
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    }
                })
                .expect("start tray event worker");
            (Some(icon), receiver)
        }
        Err(error) => {
            eprintln!("{} {error}", t("tray_creation_failed"));
            (None, receiver)
        }
    }
}

#[cfg(windows)]
fn apply_windows_accent_and_contrast(cx: &mut App) {
    use windows_registry::CURRENT_USER;

    fn color(key: &windows_registry::Key, name: &str) -> Option<u32> {
        let value = key.get_string(name).ok()?;
        let mut components = value.split_whitespace().map(str::parse::<u8>);
        let r = components.next()?.ok()?;
        let g = components.next()?.ok()?;
        let b = components.next()?.ok()?;
        Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
    }

    let accent_key = CURRENT_USER.open("Software\\Microsoft\\Windows\\DWM").ok();
    let accent_rgb = accent_key
        .as_ref()
        .and_then(|key| key.get_u32("ColorizationColor").ok())
        .map(|argb| argb & 0x00ff_ffff)
        .unwrap_or(0x0000_78d4);
    let accent = gpui_kit::rgb(accent_rgb).into();

    let contrast_key = CURRENT_USER
        .open("Control Panel\\Accessibility\\HighContrast")
        .ok();
    let high_contrast = contrast_key
        .as_ref()
        .and_then(|key| key.get_string("Flags").ok())
        .and_then(|flags| flags.parse::<u32>().ok())
        .is_some_and(|flags| flags & 1 != 0);
    let system_colors = CURRENT_USER.open("Control Panel\\Colors").ok();

    gpui_kit::component::theme::Theme::update(cx, |theme| {
        theme.primary = accent;
        theme.accent = accent;
        theme.ring = accent;
        theme.button_primary = accent;
        if high_contrast {
            let system_color = |name, fallback| {
                system_colors
                    .as_ref()
                    .and_then(|key| color(key, name))
                    .unwrap_or(fallback)
            };
            let window = gpui_kit::rgb(system_color("Window", 0x000000)).into();
            let window_text = gpui_kit::rgb(system_color("WindowText", 0xffffff)).into();
            let highlight = gpui_kit::rgb(system_color("Hilight", accent_rgb)).into();
            let highlight_text = gpui_kit::rgb(system_color("HilightText", 0xffffff)).into();
            let border = gpui_kit::rgb(system_color("WindowFrame", 0xffffff)).into();
            theme.background = window;
            theme.input = window;
            theme.popover = window;
            theme.foreground = window_text;
            theme.popover_foreground = window_text;
            theme.border = border;
            theme.primary = highlight;
            theme.accent = highlight;
            theme.ring = highlight;
            theme.button_primary = highlight;
            theme.primary_foreground = highlight_text;
            theme.button_primary_foreground = highlight_text;
            theme.selection = highlight;
            theme.caret = window_text;
        }
    });
}

#[cfg(not(windows))]
fn apply_windows_accent_and_contrast(_cx: &mut App) {}

fn main() {
    let data_dir = app_data_dir();
    std::fs::create_dir_all(&data_dir).expect("create app data folder");
    let db_path = data_dir.join("cdm.sqlite3");
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("create async runtime"),
    );
    let settings_store = Store::open(&db_path).expect("open settings store");
    let settings = AppSettings::load(&settings_store).unwrap_or_default();
    let mut engine_config = EngineConfig {
        store_path: Some(db_path.clone()),
        ..Default::default()
    };
    engine_config.base.connections = settings.connections as usize;
    engine_config.base.max_connections = settings.connections as usize;
    engine_config.base.net.proxy = settings
        .proxy
        .as_deref()
        .and_then(|proxy| {
            url::Url::parse(proxy)
                .ok()
                .map(|url| (proxy, url.scheme().to_owned()))
        })
        .map(|(proxy, scheme)| match scheme.as_str() {
            "socks5" | "socks5h" => ProxyConfig::Socks5(proxy.to_owned()),
            _ => ProxyConfig::Http(proxy.to_owned()),
        })
        .unwrap_or_default();
    let engine = runtime
        .block_on(async { Engine::start(engine_config) })
        .expect("start download engine");
    let (extension_sender, extension_receiver) = tokio::sync::mpsc::unbounded_channel();
    runtime.spawn(async move {
        if host_native::serve_desktop_pipe(extension_sender)
            .await
            .is_err()
        {
            eprintln!("browser integration pipe could not start");
        }
    });
    let _ = engine.send(Command::SetLimits {
        id: None,
        limit_bps: settings.global_limit_bps,
        connections: None,
    });
    let mut torrent_config = TorrentConfig::new(data_dir.join("torrents"));
    torrent_config.dht = settings.torrent_dht;
    torrent_config.upnp = settings.torrent_upnp;
    torrent_config.download_limit_bps = settings.torrent_download_limit_bps;
    torrent_config.upload_limit_bps = settings.torrent_upload_limit_bps;
    torrent_config.bind_interface = settings.torrent_bind_interface.clone();
    let torrent_manager = runtime
        .block_on(TorrentManager::new(torrent_config))
        .expect("start torrent engine");
    let torrent_api = TorrentApi::new(torrent_manager);
    let complete = settings_store
        .setting("first_run_complete")
        .ok()
        .flatten()
        .as_deref()
        == Some("true");
    let first_run = if complete {
        FirstRun {
            step: SetupStep::Complete,
            ..Default::default()
        }
    } else {
        FirstRun::default()
    };
    let engine_for_ui = engine.clone();
    let torrent_for_ui = torrent_api.clone();
    let settings_for_ui = settings.clone();
    let extension_receiver = Arc::new(std::sync::Mutex::new(Some(extension_receiver)));
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            let extension_receiver = extension_receiver.clone();
            gpui_kit::init(cx);
            cx.set_app_identity("com.cdm.downloads", t("app_name"));
            gpui_kit::component::theme::Theme::sync_system_appearance(None, cx);
            apply_windows_accent_and_contrast(cx);
            let bounds = Bounds::centered(None, size(px(1240.), px(820.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    let extension_requests = extension_receiver
                        .lock()
                        .expect("extension receiver lock")
                        .take()
                        .expect("extension receiver used once");
                    cx.new(|cx| {
                        let mut view = AppView::new(
                            window,
                            cx,
                            engine_for_ui.clone(),
                            torrent_for_ui.clone(),
                            runtime.clone(),
                            Store::open(&db_path).expect("settings"),
                            settings_for_ui.clone(),
                            first_run.clone(),
                            extension_requests,
                        );
                        view.add_form.folder = settings_for_ui.download_folder.clone();
                        view
                    })
                },
            )
            .detach_and_log_err(cx);
        });
}
