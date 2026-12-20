pub use rustarrr_domain as domain;
pub use rustarrr_download as download;
pub use rustarrr_import as import;
pub use rustarrr_indexers as indexers;
pub use rustarrr_meta as meta;
pub use rustarrr_parse as parse;
pub use rustarrr_policy as policy;
pub use rustarrr_store as store;
pub use rustarrr_subtitles as subtitles;

pub mod bus;
pub mod catalog;
pub mod download_machine;
pub mod importer;
pub mod schema;
pub mod shadow;
pub mod state;
pub mod surfaces;

pub use bus::{BusRecord, BusStream, DomainEvent, EventBus, EventEnvelope, InMemoryEventBus};
pub use catalog::{build_app, build_forwarded_app, render_catalog};
pub use download_machine::{DownloadEvent, DownloadTransitionError, transition_download};
pub use importer::{
    AppEndpointConfig, CategoryCount, CompiledCustomFormatReport, ImportConfig, ImportError,
    ImportReport, run_dry_run_import, run_import,
};
pub use shadow::{
    CandidateSource, DivergenceKind, LegacyAction, LegacyDecision, ShadowAppScope,
    ShadowCycleConfig, ShadowCycleResult, ShadowDiffReport, ShadowError, ShadowEvaluationItem,
    build_shadow_diff_report, run_shadow_cycle,
};
pub use state::{
    AppContext, AuthContext, SCOPE_ADMIN, SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, TokenRegistry,
};
