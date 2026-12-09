use core_api::{Event, EventKind, TaskInfo};
use core_store::Store;
use core_types::{TaskId, TaskState};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::Path;
use std::time::{Duration, Instant};
use url::Url;

pub const MAX_CONNECTIONS: u32 = 32;
const SETTINGS_KEY: &str = "desktop_settings_v1";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Category {
    #[default]
    All,
    Active,
    Queued,
    Finished,
    Torrents,
    Video,
}

impl Category {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Active,
        Self::Queued,
        Self::Finished,
        Self::Torrents,
        Self::Video,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::All => "category_all",
            Self::Active => "category_active",
            Self::Queued => "category_queued",
            Self::Finished => "category_finished",
            Self::Torrents => "category_torrents",
            Self::Video => "category_video",
        }
    }

    fn includes(self, row: &TaskInfo) -> bool {
        match self {
            Self::All => true,
            Self::Active => row.state == TaskState::Running,
            Self::Queued => matches!(row.state, TaskState::Queued | TaskState::Paused),
            Self::Finished => matches!(row.state, TaskState::Completed | TaskState::Failed),
            // The core API has no media/torrent discriminator for HTTP task rows yet.
            Self::Torrents | Self::Video => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Size,
    Progress,
    Speed,
    Eta,
    Added,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortOrder {
    pub column: SortColumn,
    pub ascending: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CategoryCounts {
    pub all: usize,
    pub active: usize,
    pub queued: usize,
    pub finished: usize,
}

#[derive(Debug, Clone, Default)]
pub struct DownloadListModel {
    tasks: Vec<TaskInfo>,
    speeds: HashMap<TaskId, u64>,
    selected: Option<TaskId>,
    pub category: Category,
    pub filter: String,
    pub sort: Option<SortOrder>,
}

impl DownloadListModel {
    pub fn tasks(&self) -> &[TaskInfo] {
        &self.tasks
    }

    pub fn selected(&self) -> Option<TaskId> {
        self.selected
    }

    pub fn speed(&self, id: TaskId) -> u64 {
        self.speeds.get(&id).copied().unwrap_or(0)
    }

    pub fn replace_tasks(&mut self, tasks: Vec<TaskInfo>) {
        self.tasks = tasks;
        if self
            .selected
            .is_some_and(|id| !self.tasks.iter().any(|task| task.id == id))
        {
            self.selected = None;
        }
    }

    pub fn apply_event(&mut self, event: &Event) {
        match &event.kind {
            EventKind::Added { task } => {
                self.tasks.retain(|row| row.id != task.id);
                self.tasks.push(task.clone());
            }
            EventKind::Progress {
                id,
                done,
                total,
                rate,
                ..
            } => {
                self.speeds.insert(*id, rate.max(0.0) as u64);
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == *id) {
                    task.done = *done;
                    task.size = *total;
                }
            }
            EventKind::StateChanged { id, state, error } => {
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == *id) {
                    task.state = *state;
                    task.error.clone_from(error);
                }
            }
            EventKind::Completed { id, .. } => {
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == *id) {
                    task.state = TaskState::Completed;
                }
            }
            EventKind::Named { id, filename } => {
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == *id) {
                    task.filename = Some(filename.clone());
                }
            }
            EventKind::Removed { id } => {
                self.tasks.retain(|task| task.id != *id);
                self.speeds.remove(id);
                if self.selected == Some(*id) {
                    self.selected = None;
                }
            }
            _ => {}
        }
    }

    pub fn counts(&self) -> CategoryCounts {
        let mut counts = CategoryCounts {
            all: self.tasks.len(),
            ..CategoryCounts::default()
        };
        for task in &self.tasks {
            match task.state {
                TaskState::Running => counts.active += 1,
                TaskState::Queued | TaskState::Paused => counts.queued += 1,
                TaskState::Completed | TaskState::Failed => counts.finished += 1,
                TaskState::Cancelled => {}
            }
        }
        counts
    }

    /// Returns just the visible, sorted ids. Rendering uses GPUI Kit's virtual table, so a 10k
    /// task queue does not create 10k native elements in one frame.
    pub fn visible_ids(&self) -> Vec<TaskId> {
        let needle = self.filter.trim().to_lowercase();
        let mut rows: Vec<_> = self
            .tasks
            .iter()
            .filter(|task| self.category.includes(task))
            .filter(|task| {
                needle.is_empty()
                    || task
                        .filename
                        .as_deref()
                        .unwrap_or(&task.url)
                        .to_lowercase()
                        .contains(&needle)
            })
            .collect();
        if let Some(order) = self.sort {
            rows.sort_by(|a, b| {
                let compared = match order.column {
                    SortColumn::Name => name(a).cmp(name(b)),
                    SortColumn::Size => a.size.cmp(&b.size),
                    SortColumn::Progress => progress(a).total_cmp(&progress(b)),
                    SortColumn::Speed => self.speed(a.id).cmp(&self.speed(b.id)),
                    SortColumn::Eta => eta(a, self.speed(a.id)).cmp(&eta(b, self.speed(b.id))),
                    SortColumn::Added => a.created_at.cmp(&b.created_at),
                };
                if order.ascending {
                    compared
                } else {
                    compared.reverse()
                }
            });
        } else {
            rows.sort_by_key(|task| task.created_at);
        }
        rows.into_iter().map(|task| task.id).collect()
    }

    pub fn select(&mut self, id: TaskId) -> bool {
        if self.tasks.iter().any(|task| task.id == id) {
            self.selected = Some(id);
            true
        } else {
            false
        }
    }

    pub fn move_selection(&mut self, delta: isize) -> Option<TaskId> {
        let ids = self.visible_ids();
        if ids.is_empty() {
            self.selected = None;
            return None;
        }
        let next = match self
            .selected
            .and_then(|id| ids.iter().position(|candidate| *candidate == id))
        {
            Some(current) => (current as isize + delta).clamp(0, ids.len() as isize - 1) as usize,
            None if delta < 0 => ids.len() - 1,
            None => 0,
        };
        self.selected = Some(ids[next]);
        self.selected
    }

    pub fn row(&self, id: TaskId) -> Option<&TaskInfo> {
        self.tasks.iter().find(|task| task.id == id)
    }
}

fn name(task: &TaskInfo) -> &str {
    task.filename.as_deref().unwrap_or(&task.url)
}

fn progress(task: &TaskInfo) -> f64 {
    task.size
        .filter(|size| *size > 0)
        .map(|size| task.done as f64 / size as f64)
        .unwrap_or(0.0)
}

fn eta(task: &TaskInfo, speed: u64) -> Option<u64> {
    let remaining = task.size?.saturating_sub(task.done);
    (speed > 0).then_some(remaining / speed)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub download_folder: String,
    pub connections: u32,
    pub global_limit_bps: Option<u64>,
    pub proxy: Option<String>,
    pub helper_folder: String,
    pub helpers_install_on_first_run: bool,
    pub instant_start: bool,
    pub close_to_tray: bool,
    pub clipboard_watch: bool,
    pub completion_notifications: bool,
    pub failure_notifications: bool,
    pub torrent_dht: bool,
    pub torrent_upnp: bool,
    pub torrent_download_limit_bps: Option<u32>,
    pub torrent_upload_limit_bps: Option<u32>,
    pub torrent_bind_interface: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let download_folder = std::env::var_os("USERPROFILE")
            .map(|p| {
                Path::new(&p)
                    .join("Downloads")
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| "Downloads".into());
        Self {
            download_folder,
            connections: 8,
            global_limit_bps: None,
            proxy: None,
            helper_folder: "helpers".into(),
            helpers_install_on_first_run: false,
            instant_start: false,
            close_to_tray: false,
            clipboard_watch: false,
            completion_notifications: true,
            failure_notifications: true,
            torrent_dht: true,
            torrent_upnp: false,
            torrent_download_limit_bps: None,
            torrent_upload_limit_bps: None,
            torrent_bind_interface: None,
        }
    }
}

impl AppSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_CONNECTIONS).contains(&self.connections) {
            return Err(t("connections_range").replace("{max}", &MAX_CONNECTIONS.to_string()));
        }
        if self.download_folder.trim().is_empty() || self.helper_folder.trim().is_empty() {
            return Err(t("folder_required").into());
        }
        let folder = Path::new(self.download_folder.trim());
        if (folder.exists() && !folder.is_dir())
            || folder
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .is_some_and(|parent| !parent.exists())
        {
            return Err(t("folder_invalid").into());
        }
        if let Some(proxy) = &self.proxy {
            let parsed = Url::parse(proxy).map_err(|_| t("proxy_invalid").to_string())?;
            if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
                return Err(t("proxy_invalid").into());
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(t("proxy_credentials_unsupported").into());
            }
        }
        Ok(())
    }

    pub fn load(store: &Store) -> Result<Self, String> {
        store
            .setting(SETTINGS_KEY)
            .map_err(|e| e.to_string())?
            .map(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
            .unwrap_or_else(|| Ok(Self::default()))
    }

    pub fn save(&self, store: &mut Store) -> Result<(), String> {
        self.validate()?;
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        store
            .set_setting(SETTINGS_KEY, &json)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddForm {
    pub url: String,
    pub filename: String,
    pub folder: String,
    pub connections: String,
    pub size: Option<u64>,
    pub resume_supported: Option<bool>,
    pub probed_private_target: bool,
    pub origin: AddOrigin,
    pub extension_headers: Vec<(String, String)>,
    pub extension_cookie: Option<String>,
    pub extension_referer: Option<String>,
    pub extension_source: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AddOrigin {
    #[default]
    Manual,
    BrowserExtension,
}

impl AddForm {
    /// Build a form for a trusted native-host request. The UI must still obtain
    /// explicit confirmation before this request can be sent to the engine.
    pub fn from_extension(url: String, folder: String, connections: String) -> Self {
        Self {
            url,
            folder,
            connections,
            origin: AddOrigin::BrowserExtension,
            extension_headers: Vec::new(),
            extension_cookie: None,
            extension_referer: None,
            extension_source: None,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddValidation {
    Ready {
        private_target: bool,
        duplicate: bool,
        extension_initiated: bool,
    },
    Invalid(String),
}

impl AddForm {
    pub fn validate(&self, current: &[TaskInfo]) -> AddValidation {
        let parsed = match Url::parse(self.url.trim()) {
            Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => url,
            _ => return AddValidation::Invalid(t("url_invalid").into()),
        };
        if self.folder.trim().is_empty() {
            return AddValidation::Invalid(t("folder_required").into());
        }
        let folder = Path::new(self.folder.trim());
        if (folder.exists() && !folder.is_dir())
            || folder
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .is_some_and(|parent| !parent.exists())
        {
            return AddValidation::Invalid(t("folder_invalid").into());
        }
        let Ok(connections) = self.connections.trim().parse::<u32>() else {
            return AddValidation::Invalid(t("connections_whole_number").into());
        };
        if !(1..=MAX_CONNECTIONS).contains(&connections) {
            return AddValidation::Invalid(
                t("connections_range").replace("{max}", &MAX_CONNECTIONS.to_string()),
            );
        }
        let duplicate = current
            .iter()
            .any(|task| task.url.eq_ignore_ascii_case(&self.url));
        let host = parsed.host_str().unwrap_or_default();
        let private_target = is_private_host(host) || self.probed_private_target;
        AddValidation::Ready {
            private_target,
            duplicate,
            extension_initiated: self.origin == AddOrigin::BrowserExtension,
        }
    }
}

fn is_private_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost")
        || host.ends_with(".localhost")
        || host.ends_with(".local")
    {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
        }
        Err(_) => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStep {
    DownloadFolder,
    BrowserExtension,
    Helpers,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstRun {
    pub step: SetupStep,
    pub folder: String,
    pub extension_link_opened: bool,
    pub install_helpers_now: bool,
}

impl Default for FirstRun {
    fn default() -> Self {
        Self {
            step: SetupStep::DownloadFolder,
            folder: AppSettings::default().download_folder,
            extension_link_opened: false,
            install_helpers_now: false,
        }
    }
}

impl FirstRun {
    pub fn advance(&mut self) -> Result<SetupStep, &'static str> {
        self.step = match self.step {
            SetupStep::DownloadFolder => {
                if self.folder.trim().is_empty() {
                    return Err(t("folder_required"));
                }
                SetupStep::BrowserExtension
            }
            SetupStep::BrowserExtension => SetupStep::Helpers,
            SetupStep::Helpers => SetupStep::Complete,
            SetupStep::Complete => SetupStep::Complete,
        };
        Ok(self.step)
    }

    pub fn apply(&self, settings: &mut AppSettings) {
        settings.download_folder = self.folder.clone();
        settings.helpers_install_on_first_run = self.install_helpers_now;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiNotification {
    Completed(TaskId),
    Failed(TaskId),
}

/// Produces only terminal notifications. It suppresses duplicate terminal events for one item.
#[derive(Debug, Default)]
pub struct NotificationPolicy {
    seen: HashMap<(TaskId, NotificationKind), Instant>,
    last_emitted: Option<Instant>,
    pub completion_enabled: bool,
    pub failure_enabled: bool,
    pub coalesce_window: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum NotificationKind {
    Completed,
    Failed,
}

impl NotificationPolicy {
    pub fn event(&mut self, event: &Event, now: Instant) -> Option<UiNotification> {
        let (id, kind, notification, enabled) = match &event.kind {
            EventKind::Completed { id, .. } => (
                *id,
                NotificationKind::Completed,
                UiNotification::Completed(*id),
                self.completion_enabled,
            ),
            EventKind::StateChanged {
                id,
                state: TaskState::Failed,
                ..
            } => (
                *id,
                NotificationKind::Failed,
                UiNotification::Failed(*id),
                self.failure_enabled,
            ),
            _ => return None,
        };
        if !enabled {
            return None;
        }
        self.seen
            .retain(|_, at| now.saturating_duration_since(*at) <= self.coalesce_window);
        if self.seen.insert((id, kind), now).is_some()
            || self
                .last_emitted
                .is_some_and(|at| now.saturating_duration_since(at) <= self.coalesce_window)
        {
            None
        } else {
            self.last_emitted = Some(now);
            Some(notification)
        }
    }
}

pub fn graph_push(samples: &mut VecDeque<u64>, rate: u64, capacity: usize) {
    samples.push_back(rate);
    while samples.len() > capacity {
        samples.pop_front();
    }
}

pub fn segment_fraction(start: u64, end: u64, pos: u64) -> f32 {
    if end <= start {
        return 0.0;
    }
    let completed = end
        .saturating_sub(start)
        .saturating_sub(end.saturating_sub(pos));
    (completed as f32 / (end - start) as f32).clamp(0.0, 1.0)
}

pub fn eta_seconds(size: u64, done: u64, speed: u64) -> Option<u64> {
    (speed > 0).then(|| size.saturating_sub(done) / speed)
}

pub fn t(key: &'static str) -> &'static str {
    static STRINGS: std::sync::OnceLock<HashMap<&'static str, &'static str>> =
        std::sync::OnceLock::new();
    let strings = STRINGS.get_or_init(|| {
        let parsed: HashMap<String, String> = serde_json::from_str(include_str!("strings/en.json"))
            .expect("valid English UI strings");
        parsed
            .into_iter()
            .map(|(key, value)| {
                (
                    Box::leak(key.into_boxed_str()) as &'static str,
                    Box::leak(value.into_boxed_str()) as &'static str,
                )
            })
            .collect()
    });
    strings.get(key).copied().unwrap_or(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_api::{EventKind, TaskInfo};
    use core_types::Priority;

    fn row(id: u64, name: &str, state: TaskState, created_at: i64) -> TaskInfo {
        TaskInfo {
            id: TaskId(id),
            url: format!("https://example.test/{name}"),
            filename: Some(name.into()),
            dest_dir: "Downloads".into(),
            state,
            error: None,
            size: Some(100),
            done: 25,
            priority: Priority::Normal,
            limit_bps: None,
            connections: Some(8),
            created_at,
        }
    }

    #[test]
    fn list_filters_sorts_counts_and_navigates_by_id() {
        let mut list = DownloadListModel::default();
        list.replace_tasks(vec![
            row(2, "beta.iso", TaskState::Queued, 2),
            row(1, "alpha.iso", TaskState::Running, 1),
            row(3, "done.iso", TaskState::Completed, 3),
        ]);
        assert_eq!(
            list.counts(),
            CategoryCounts {
                all: 3,
                active: 1,
                queued: 1,
                finished: 1
            }
        );
        list.sort = Some(SortOrder {
            column: SortColumn::Name,
            ascending: true,
        });
        assert_eq!(list.visible_ids(), vec![TaskId(1), TaskId(2), TaskId(3)]);
        list.filter = "beta".into();
        assert_eq!(list.visible_ids(), vec![TaskId(2)]);
        list.filter.clear();
        assert_eq!(list.move_selection(1), Some(TaskId(1)));
        assert_eq!(list.move_selection(1), Some(TaskId(2)));
        list.category = Category::Active;
        assert_eq!(list.visible_ids(), vec![TaskId(1)]);
    }

    #[test]
    fn ten_thousand_rows_are_kept_as_models_for_virtual_table_rendering() {
        let mut list = DownloadListModel::default();
        list.replace_tasks(
            (0..10_000)
                .map(|i| row(i, &format!("{i:05}.bin"), TaskState::Queued, i as i64))
                .collect(),
        );
        assert_eq!(list.visible_ids().len(), 10_000);
    }

    #[test]
    fn add_form_rejects_bad_input_detects_private_targets_and_duplicates() {
        let current = vec![row(1, "item.iso", TaskState::Queued, 1)];
        let mut form = AddForm {
            url: "http://127.0.0.1/file".into(),
            folder: "Downloads".into(),
            connections: "8".into(),
            ..Default::default()
        };
        assert_eq!(
            form.validate(&current),
            AddValidation::Ready {
                private_target: true,
                duplicate: false,
                extension_initiated: false
            }
        );
        form.url = current[0].url.clone();
        assert_eq!(
            form.validate(&current),
            AddValidation::Ready {
                private_target: false,
                duplicate: true,
                extension_initiated: false
            }
        );
        form.url = "file:///etc/passwd".into();
        assert!(matches!(form.validate(&current), AddValidation::Invalid(_)));
        form.url = "https://example.test/file".into();
        form.connections = "100".into();
        assert!(matches!(form.validate(&current), AddValidation::Invalid(_)));
    }

    #[test]
    fn add_form_rejects_nonexistent_parent_folder_and_marks_extension_requests() {
        let current = [];
        let missing_folder = std::env::temp_dir()
            .join(format!("cdm-m4-missing-parent-{}", std::process::id()))
            .join("downloads");
        let mut form = AddForm {
            url: "https://example.test/file".into(),
            folder: missing_folder.to_string_lossy().into_owned(),
            connections: "8".into(),
            ..Default::default()
        };
        assert!(matches!(form.validate(&current), AddValidation::Invalid(_)));

        form = AddForm::from_extension(
            "https://example.test/file".into(),
            std::env::temp_dir().to_string_lossy().into_owned(),
            "8".into(),
        );
        assert!(matches!(
            form.validate(&current),
            AddValidation::Ready {
                extension_initiated: true,
                ..
            }
        ));
    }

    #[test]
    fn ui_strings_are_externalized_from_visible_literal_builders() {
        let source = include_str!("main.rs");
        for line in source.lines() {
            for marker in [
                ".child(\"",
                ".label(\"",
                ".placeholder(\"",
                ".aria_label(\"",
                ".accessibility_label(\"",
            ] {
                if let Some(start) = line.find(marker) {
                    let value = line[start + marker.len()..]
                        .split_once('\"')
                        .map(|(value, _)| value)
                        .unwrap_or_default();
                    assert!(
                        value.chars().all(|ch| !ch.is_alphanumeric()),
                        "visible UI string must use t(key): {line}"
                    );
                }
            }
        }
    }

    #[test]
    fn all_settings_round_trip_through_core_store() {
        let mut store = Store::open_memory().unwrap();
        let settings = AppSettings {
            clipboard_watch: true,
            instant_start: true,
            torrent_upnp: true,
            helpers_install_on_first_run: true,
            proxy: Some("socks5h://127.0.0.1:1080".into()),
            ..AppSettings::default()
        };
        settings.save(&mut store).unwrap();
        assert_eq!(AppSettings::load(&store).unwrap(), settings);
        let bad = AppSettings {
            connections: 0,
            ..settings
        };
        assert!(bad.save(&mut store).is_err());
    }

    #[test]
    fn first_run_has_three_forward_steps_and_saves_the_folder() {
        let mut flow = FirstRun::default();
        assert_eq!(flow.advance(), Ok(SetupStep::BrowserExtension));
        assert_eq!(flow.advance(), Ok(SetupStep::Helpers));
        assert_eq!(flow.advance(), Ok(SetupStep::Complete));
        let mut settings = AppSettings::default();
        flow.folder = "D:/Downloads".into();
        flow.apply(&mut settings);
        assert_eq!(settings.download_folder, "D:/Downloads");
    }

    #[test]
    fn notification_policy_only_emits_each_terminal_event_once() {
        let mut policy = NotificationPolicy {
            completion_enabled: true,
            failure_enabled: true,
            coalesce_window: Duration::from_secs(2),
            ..Default::default()
        };
        let now = Instant::now();
        let event = Event {
            seq: 1,
            at: 0,
            kind: EventKind::Completed {
                id: TaskId(1),
                path: "file".into(),
            },
        };
        assert_eq!(
            policy.event(&event, now),
            Some(UiNotification::Completed(TaskId(1)))
        );
        assert_eq!(policy.event(&event, now + Duration::from_millis(50)), None);
        let progress = Event {
            kind: EventKind::Progress {
                id: TaskId(2),
                done: 2,
                total: Some(10),
                rate: 1.0,
                connections: 1,
            },
            ..event.clone()
        };
        assert_eq!(policy.event(&progress, now), None);
    }

    #[test]
    fn notification_policy_coalesces_terminal_events_across_downloads() {
        let mut policy = NotificationPolicy {
            completion_enabled: true,
            failure_enabled: true,
            coalesce_window: Duration::from_secs(2),
            ..Default::default()
        };
        let now = Instant::now();
        let completed = Event {
            seq: 1,
            at: 0,
            kind: EventKind::Completed {
                id: TaskId(1),
                path: "one".into(),
            },
        };
        let failed = Event {
            seq: 2,
            at: 0,
            kind: EventKind::StateChanged {
                id: TaskId(2),
                state: TaskState::Failed,
                error: Some("network".into()),
            },
        };
        assert!(policy.event(&completed, now).is_some());
        assert!(policy
            .event(&failed, now + Duration::from_millis(50))
            .is_none());
        assert!(policy
            .event(&failed, now + Duration::from_secs(3))
            .is_some());
    }

    #[test]
    fn graph_window_is_bounded() {
        let mut samples = VecDeque::new();
        for sample in 0..6 {
            graph_push(&mut samples, sample, 4);
        }
        assert_eq!(
            samples.iter().copied().collect::<Vec<_>>(),
            vec![2, 3, 4, 5]
        );
    }

    #[test]
    fn segment_progress_maps_to_a_clamped_fraction() {
        assert_eq!(segment_fraction(10, 110, 60), 0.5);
        assert_eq!(segment_fraction(10, 110, 0), 0.0);
        assert_eq!(segment_fraction(10, 110, 120), 1.0);
        assert_eq!(segment_fraction(10, 10, 10), 0.0);
    }

    #[test]
    fn eta_is_unavailable_when_speed_is_zero() {
        assert_eq!(eta_seconds(100, 25, 0), None);
        assert_eq!(eta_seconds(100, 25, 5), Some(15));
        assert_eq!(eta_seconds(100, 125, 5), Some(0));
    }

    #[test]
    fn english_strings_are_externalized() {
        assert_eq!(t("add"), "Add download");
        assert_eq!(t("theme_dark"), "Dark");
    }
}
