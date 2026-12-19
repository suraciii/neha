//! Single-Space logical export and import (`neha-space-export/1`).
//!
//! The format is a gzip-compressed tar archive holding one JSONL entry per
//! whitelisted business table, the referenced content and Plugin blobs, and a
//! trailing `manifest.json` with per-entry SHA-256 checksums. Nothing outside
//! the whitelist is exported: secrets, events, commands, runtime state, and
//! Host tables never enter the archive.
//!
//! [`export`] writes an archive from a consistent read-only snapshot of one
//! Space (SQLite or PostgreSQL) and [`import`] builds a fresh Space from one.
//! The `format` module holds the shared archive format, manifest, and streaming
//! reader/writer primitives.

pub mod export;
pub mod format;
pub mod import;

#[cfg(feature = "postgres")]
pub use export::export_postgres_snapshot;
pub use export::export_sqlite_snapshot;
#[cfg(feature = "postgres")]
pub(crate) use export::prepare_postgres_export;
pub(crate) use export::{
    ExportGuard, OwnedBlobSource, prepare_sqlite_export, write_archive_to_writer,
};
pub use format::{
    BlobKind, EXPORT_FORMAT, EXPORT_TABLES, ExportBlob, ExportManifest, ExportMeta, ExportSource,
    ExportSummary, ExportTable, SpaceExportMeta, TransferError,
};
#[cfg(feature = "postgres")]
pub use import::{ImportSummary, cleanup_postgres_space_rows, import_postgres_archive};
pub use import::{cleanup_sqlite_space_dir, import_sqlite_archive};
