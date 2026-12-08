//! Types shared by the store, the API and every front end. No behaviour, no I/O.

use serde::{Deserialize, Serialize};

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-types";

/// Identifies one download for as long as it exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TaskId(pub u64);

impl std::fmt::Display for TaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Where a task is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Waiting for a free slot or an open schedule window.
    Queued,
    /// Downloading now.
    Running,
    /// Stopped by the user; keeps its partial data.
    Paused,
    /// Finished and verified.
    Completed,
    /// Stopped by an error; see the task's `error`.
    Failed,
    /// Removed by the user.
    Cancelled,
}

impl TaskState {
    /// Name stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Inverse of [`TaskState::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }

    /// No further work will happen without user action.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Queue priority; higher runs first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// Runs after everything else.
    Low = 0,
    /// Default.
    Normal = 1,
    /// Runs before everything else.
    High = 2,
}

impl Priority {
    /// Value stored in the database.
    pub fn as_i64(self) -> i64 {
        self as i64
    }
    /// Inverse of [`Priority::as_i64`]; unknown values become `Normal`.
    pub fn from_i64(v: i64) -> Self {
        match v {
            0 => Self::Low,
            2 => Self::High,
            _ => Self::Normal,
        }
    }
}

/// What to do when the queue runs dry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AfterQueue {
    /// Nothing.
    #[default]
    Nothing,
    /// Quit the application.
    Quit,
    /// Put the computer to sleep.
    Sleep,
    /// Shut the computer down.
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE, "core-types");
    }

    #[test]
    fn state_names_round_trip() {
        for s in [
            TaskState::Queued,
            TaskState::Running,
            TaskState::Paused,
            TaskState::Completed,
            TaskState::Failed,
            TaskState::Cancelled,
        ] {
            assert_eq!(TaskState::parse(s.as_str()), Some(s));
        }
        assert_eq!(TaskState::parse("nope"), None);
    }

    #[test]
    fn priority_orders_and_round_trips() {
        assert!(Priority::High > Priority::Normal && Priority::Normal > Priority::Low);
        for p in [Priority::Low, Priority::Normal, Priority::High] {
            assert_eq!(Priority::from_i64(p.as_i64()), p);
        }
        assert_eq!(Priority::from_i64(99), Priority::Normal);
    }
}
