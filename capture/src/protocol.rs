use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const PAGE_SIZE: usize = 50;
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Status,
    List {
        #[serde(default)]
        query: String,
        before: Option<i64>,
    },
    Get {
        id: i64,
    },
    Thumbnail {
        id: i64,
    },
    Restore {
        id: i64,
    },
    Delete {
        id: i64,
    },
    Pause,
    Resume,
    Clear,
    #[doc(hidden)]
    IngestPng {
        generation: u64,
        bytes: usize,
    },
    #[doc(hidden)]
    Ingest {
        generation: u64,
        text: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: i64,
    pub captured_at: i64,
    pub kind: Kind,
    pub preview: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Link,
    File,
    Image,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Link => "Link",
            Self::File => "File",
            Self::Image => "Image",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Reply {
    Status {
        recording: bool,
        generation: u64,
        /// Changes whenever entries are added or removed, so viewers know to reload.
        #[serde(default)]
        changes: u64,
    },
    Page {
        entries: Vec<Entry>,
        next_before: Option<i64>,
        recording: bool,
        /// How many entries match the query in all, sent with the first page only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<usize>,
    },
    Text {
        text: String,
    },
    Png {
        bytes: usize,
    },
    Ok,
    Error {
        message: String,
    },
}
