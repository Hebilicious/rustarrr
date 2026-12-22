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
pub mod config;
pub mod engines;
pub mod importer;
pub mod scheduler;
pub mod schema;
pub mod shadow;
pub mod state;
pub mod surfaces;

pub use bus::{BusRecord, BusStream, DomainEvent, EventBus, EventEnvelope, StoreEventBus};
pub use catalog::{build_app, build_forwarded_app, render_catalog};
pub use config::{
    AppConfigError, DaemonSectionConfig, RedactedUrl, RustarrrConfig, SecretValue,
    render_config_schema,
};
pub use importer::{AppEndpointConfig, ImportConfig, run_dry_run_import, run_import};
pub use scheduler::{
    AiredCheckOutcome, AutoImportEffect, AutoImportEvent, AutoImportState, AutoImportTracker,
    AutoSubtitleEffect, AutoSubtitleEvent, AutoSubtitleOutcome, AutoSubtitleState,
    AutoSubtitleTracker, DaemonScheduler, PeriodicLoopEffect, PeriodicLoopEvent, PeriodicLoopState,
    RssSyncOutcome,
};
pub use shadow::{
    DivergenceKind, ImprovementReason, LegacyAction, LegacyDecision, ShadowAppScope,
    ShadowCycleConfig, run_shadow_cycle,
};
pub use state::{
    AppContext, AuthContext, SCOPE_ADMIN, SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, TokenRegistry,
};
