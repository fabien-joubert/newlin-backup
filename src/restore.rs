//! Restore targets, dry runs, installation, resume and read-back verification.
pub use crate::diff::restored::{RestoreCheck, RestoreStatus, RestoreVerification, RestoredTree};
pub use crate::file::{FileInfo, Restore};
pub use crate::filesystem::{
    RenameEvent, RenameReason, ResumeAction, ResumeEvent, ResumeReport, TreeRestoreOptions,
    TreeRestoreReport,
};
pub use crate::preview::{
    DryRun, DryRunEvent, DryRunLevel, DryRunOptions, DryRunReport, DryRunStatus, ExecutionMode,
    PathRisk, PlanIssue, PlanResult, PlannedEntry, RestorePlan, VolumeEstimate,
};
