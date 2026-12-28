use crate::app::Entry;
use crate::app::{ResultSortMode, ResultSortScope, SortMetadata};
use crate::entry::EntryKind;
use crate::indexer::IndexSource;
use crate::indexer::MaxDepth;
use crate::search_catalog::{SearchCatalog, SearchPreset};
use crate::updater::{UpdateCandidate, UpdateInstallControl};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

// Shared only for the live query on a lent, filtered FileList.
pub(in crate::app) type SearchPage = Arc<std::sync::OnceLock<crate::search::FileListScorePage>>;

pub(in crate::app) enum FileListPageWork {
    Capture(SearchPage),
    Resume(Arc<crate::search::RankedPrefix>),
}

pub(in crate::app) struct SearchRequest {
    pub(in crate::app) filelist: Option<FileListPageWork>,
    pub(in crate::app) background: bool,
    pub(in crate::app) request_id: u64,
    pub(in crate::app) query: String,
    pub(in crate::app) entries: Arc<Vec<Entry>>,
    pub(in crate::app) limit: usize,
    pub(in crate::app) use_regex: bool,
    pub(in crate::app) ignore_case: bool,
    pub(in crate::app) root: PathBuf,
    pub(in crate::app) prefer_relative: bool,
    pub(in crate::app) sort_mode: ResultSortMode,
    pub(in crate::app) sort_scope: ResultSortScope,
    pub(in crate::app) cancel: Arc<AtomicBool>,
}

pub(in crate::app) struct SearchResponse {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) results: Vec<(PathBuf, f64)>,
    pub(in crate::app) total_match_count: usize,
    pub(in crate::app) sort_mode: ResultSortMode,
    pub(in crate::app) sort_scope: ResultSortScope,
    pub(in crate::app) error: Option<String>,
}

#[derive(Clone, Debug)]
pub(in crate::app) struct IndexEntry {
    pub(in crate::app) path: PathBuf,
    pub(in crate::app) kind: EntryKind,
    // With kind_known=false, a positive is_dir bit is only a V2
    // directory probe. Preserve the original untyped vs LINK distinction.
    pub(in crate::app) kind_known: bool,
}

impl IndexEntry {
    pub(in crate::app) fn record_ignore_directory(&self, rules: &crate::ignore_list::IgnoreRules) {
        if !self.kind_known && self.kind.is_dir == Some(true) {
            rules.record_dir(self.path.clone());
        }
    }

    pub(in crate::app) fn entry_kind(&self) -> Option<EntryKind> {
        if !self.kind_known && self.kind.is_dir == Some(true) {
            return self.kind.is_link().then(EntryKind::link_unknown);
        }
        (self.kind_known || self.kind.is_link() || self.kind.needs_resolution())
            .then_some(self.kind)
    }
}

impl From<IndexEntry> for crate::entry::Entry {
    fn from(value: IndexEntry) -> Self {
        let kind = value.entry_kind();
        Self::new(value.path, kind)
    }
}

#[derive(Clone)]
pub(in crate::app) struct IndexRequest {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) tab_id: u64,
    pub(in crate::app) root: PathBuf,
    pub(in crate::app) use_filelist: bool,
    pub(in crate::app) include_files: bool,
    pub(in crate::app) include_dirs: bool,
    pub(in crate::app) max_depth: MaxDepth,
    pub(in crate::app) follow_links: bool,
    pub(in crate::app) complete_walker_snapshot: bool,
}

impl IndexRequest {
    pub(in crate::app) fn covers_full_tree(&self) -> bool {
        self.include_files && self.include_dirs && self.max_depth.is_unlimited()
    }
}

pub(in crate::app) enum IndexResponse {
    Started {
        request_id: u64,
        source: IndexSource,
    },
    Batch {
        request_id: u64,
        entries: Vec<IndexEntry>,
    },
    ReplaceAll {
        request_id: u64,
        entries: Vec<IndexEntry>,
    },
    Finished {
        request_id: u64,
        source: IndexSource,
    },
    Failed {
        request_id: u64,
        error: String,
    },
    Canceled {
        request_id: u64,
    },
    Truncated {
        request_id: u64,
        limit: usize,
    },
}

pub(in crate::app) struct PreviewRequest {
    pub(in crate::app) revalidate: bool,
    pub(in crate::app) request_id: u64,
    pub(in crate::app) path: PathBuf,
    pub(in crate::app) is_dir: bool,
    pub(in crate::app) document: Option<Arc<crate::ui_model::PagedTextPreview>>,
}

#[derive(Clone)]
pub(in crate::app) struct PreviewResponse {
    pub(in crate::app) canceled: bool,
    pub(in crate::app) request_id: u64,
    pub(in crate::app) path: PathBuf,
    pub(in crate::app) preview: String,
    pub(in crate::app) document: Option<Arc<crate::ui_model::PagedTextPreview>>,
    pub(in crate::app) page_error: Option<crate::ui_model::PreviewPageError>,
    pub(in crate::app) is_more: bool,
}

pub(in crate::app) struct ActionRequest {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) root: PathBuf,
    pub(in crate::app) paths: Vec<PathBuf>,
    pub(in crate::app) open_parent_for_files: bool,
}

pub(in crate::app) struct ActionResponse {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) notice: String,
}

pub(in crate::app) enum UpdateRequestKind {
    Check,
    DownloadAndApply {
        candidate: Box<UpdateCandidate>,
        current_exe: PathBuf,
    },
}

pub(in crate::app) struct UpdateRequest {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) kind: UpdateRequestKind,
    pub(in crate::app) control: Arc<UpdateInstallControl>,
}

pub(in crate::app) enum UpdateResponse {
    UpToDate {
        request_id: u64,
    },
    CheckFailed {
        request_id: u64,
        error: String,
    },
    Available {
        request_id: u64,
        candidate: Box<UpdateCandidate>,
    },
    RecoveryRequired {
        request_id: u64,
        error: String,
    },
    ApplyStarted {
        request_id: u64,
        target_version: String,
    },
    Failed {
        request_id: u64,
        error: String,
    },
    Canceled {
        request_id: u64,
    },
}

pub(in crate::app) struct SortMetadataRequest {
    // Only the GUI route owns a strong reference. Replacing or closing that
    // tab cancels its work without invalidating requests from other tabs.
    pub(in crate::app) route: std::sync::Weak<()>,
    pub(in crate::app) request_id: u64,
    pub(in crate::app) paths: Vec<PathBuf>,
    pub(in crate::app) mode: ResultSortMode,
}

pub(in crate::app) struct SortMetadataResponse {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) entries: Vec<(PathBuf, SortMetadata)>,
    pub(in crate::app) mode: ResultSortMode,
}

pub(in crate::app) struct KindResolveRequest {
    pub(in crate::app) tab_id: u64,
    pub(in crate::app) epoch: u64,
    pub(in crate::app) path: PathBuf,
}

pub(in crate::app) struct KindResolveResponse {
    pub(in crate::app) tab_id: u64,
    pub(in crate::app) epoch: u64,
    pub(in crate::app) path: PathBuf,
    pub(in crate::app) kind: Option<EntryKind>,
}

pub(in crate::app) enum FileListInput {
    Paths {
        entries: crate::indexer::WalkSnapshot,
        ignore_terms: Option<Arc<crate::ignore_list::IgnoreRules>>,
        ignore_case: bool,
    },
    Dedicated {
        entries: Vec<Entry>,
        ignore_terms: Option<Arc<crate::ignore_list::IgnoreRules>>,
        ignore_case: bool,
    },
    Walker {
        entries: Arc<Vec<Entry>>,
        ignore_terms: Option<Arc<crate::ignore_list::IgnoreRules>>,
        ignore_case: bool,
    },
}

#[cfg(test)]
impl From<Vec<PathBuf>> for FileListInput {
    fn from(paths: Vec<PathBuf>) -> Self {
        Self::Paths {
            entries: paths.into(),
            ignore_terms: None,
            ignore_case: false,
        }
    }
}

pub(in crate::app) struct FileListRequest {
    #[cfg(test)]
    pub(in crate::app) profile: Option<PathBuf>,
    pub(in crate::app) walked_root: Option<crate::indexer::WalkedRoot>,
    pub(in crate::app) request_id: u64,
    pub(in crate::app) tab_id: u64,
    pub(in crate::app) root: PathBuf,
    pub(in crate::app) entries: Option<FileListInput>,
    pub(in crate::app) prepared_request_id: Option<u64>,
    pub(in crate::app) phase: FileListRequestPhase,
    // None keeps the policy from the exact FileList snapshot being replaced.
    pub(in crate::app) auto_update_change: Option<bool>,
    pub(in crate::app) propagate_to_ancestors: bool,
    pub(in crate::app) cancel: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum FileListRequestPhase {
    Preflight,
    Write,
    WriteFull,
    WriteCache,
    // Only sent after confirming removal of the prepared text list.
    ReplaceTextWithCache,
    Discard,
}

pub(in crate::app) enum FileListResponse {
    PreflightFinished {
        request_id: u64,
        root: PathBuf,
        existing_path: Option<PathBuf>,
        auto_update: Option<bool>,
        ancestor_confirmation_needed: bool,
    },
    Finished {
        request_id: u64,
        root: PathBuf,
        path: PathBuf,
        cache_skip: Option<crate::indexer::CacheSkip>,
        warning: String,
        count: usize,
    },
    Failed {
        request_id: u64,
        root: PathBuf,
        error: String,
    },
    Canceled {
        request_id: u64,
        root: PathBuf,
    },
}

pub(in crate::app) struct CatalogRequest {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) kind: CatalogRequestKind,
}

pub(in crate::app) enum CatalogRequestKind {
    Load,
    AddNamedRoot {
        name: String,
        path: PathBuf,
    },
    ReplaceNamedRoot {
        original_name: String,
        name: String,
        path: PathBuf,
    },
    RemoveNamedRoot {
        name: String,
    },
    AddPreset {
        preset: SearchPreset,
        observed_root: Option<PathBuf>,
    },
    ReplacePreset {
        original_name: String,
        preset: SearchPreset,
        observed_root: Option<PathBuf>,
    },
    RemovePreset {
        name: String,
    },
}

pub(in crate::app) struct CatalogResponse {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) result: Result<SearchCatalog, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum RootValidationIntent {
    Add,
    Edit { index: usize },
}

pub(in crate::app) struct RootValidationRequest {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) dialog_generation: u64,
    pub(in crate::app) intent: RootValidationIntent,
    pub(in crate::app) input: String,
    pub(in crate::app) draft_roots: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ValidatedRoot {
    pub(in crate::app) path: PathBuf,
    pub(in crate::app) key: String,
}

pub(in crate::app) struct RootValidationResponse {
    pub(in crate::app) request_id: u64,
    pub(in crate::app) dialog_generation: u64,
    pub(in crate::app) intent: RootValidationIntent,
    pub(in crate::app) result: Result<ValidatedRoot, String>,
}
