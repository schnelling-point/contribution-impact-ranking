//! The records that every later stage works on. GitHub's GraphQL responses
//! are converted into these records when they are ingested, and nothing
//! after ingestion sees GitHub's shapes.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// A contribution in any state: a proposed change or an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// The `owner/name` of the repository the item belongs to.
    pub repo: String,
    pub number: u64,
    pub kind: ItemKind,
    pub url: String,
    pub title: String,
    pub body: String,
    /// The author's login; `None` for a deleted account.
    pub author: Option<String>,
    pub state: ItemState,
    /// Why an issue was closed, as the source reports it (for example
    /// `completed`, `not_planned` or `duplicate`).
    pub state_reason: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    pub labels: Vec<String>,
    pub thumbs_up: u64,
    pub comment_count: u64,
    /// Present for changes, absent for issues.
    pub change: Option<Change>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind {
    /// A proposed change: a GitHub pull request.
    Change,
    Issue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItemState {
    Open,
    Closed,
    Merged,
}

/// What a proposed change contains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub draft: bool,
    pub merged_at: Option<Timestamp>,
    pub base_ref: String,
    pub base_sha: String,
    pub head_ref: String,
    pub head_sha: String,
    /// The `owner/name` of the repository the head branch is in; `None` if
    /// that repository was deleted.
    pub head_repo: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    /// How many files and commits the source says the change has. The lists
    /// below can be shorter, because the source caps them: GitHub lists at
    /// most 250 commits. The work clone has the full history.
    pub file_count: u64,
    pub commit_count: u64,
    pub files: Vec<ChangedFile>,
    /// In the order the source lists them (oldest first on GitHub).
    pub commits: Vec<Commit>,
    /// The issues this change says it closes.
    pub closes: Vec<ItemRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub status: FileStatus,
    pub additions: u64,
    pub deletions: u64,
}

/// How a change touches a file. GitHub doesn't report the old path of a
/// rename; that comes from the facts read from the work clone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    /// The file's mode or type changed; its contents may not have.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    pub headline: String,
    /// The commit author's login, when the author maps to an account.
    pub author: Option<String>,
    pub authored_at: Timestamp,
}

impl Change {
    /// Whether the source listed fewer files or commits than it says exist.
    pub fn is_truncated(&self) -> bool {
        (self.files.len() as u64) < self.file_count
            || (self.commits.len() as u64) < self.commit_count
    }
}

/// A reference to an item, possibly in another repository.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ItemRef {
    pub repo: String,
    pub number: u64,
}
