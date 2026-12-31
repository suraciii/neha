//! Bounded document rendering, conversion, and recalculation for a Computer.
//!
//! The executor is transport-neutral: the daemon calls it for a Local Computer
//! or Hosted Worker, and the Space calls it for a Hosted Computer it runs
//! itself. It uses two engines, each on its own transport:
//!
//! - a Desktop-managed native LibreOffice engine under
//!   `<home>/.neha/runtime/office-engine/`, discovered through the same
//!   fail-closed receipt check as the managed Python runtime;
//! - the machine's `soffice`, with Poppler's `pdfinfo`/`pdftoppm` for PDF
//!   rendering. A Worker image carries both.
//!
//! Every operation is bounded: two conversions run at once with at most eight
//! waiting, an operation times out and kills its process tree after 60 seconds,
//! inputs are at most 50 MiB, outputs at most 100 MiB, and an OOXML or
//! OpenDocument archive may hold at most 10,000 entries and 250 MiB
//! uncompressed. Results are cached by content identity and bounded in memory.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use neha::computer::{ActionResult, DocumentOperation, Picture, PictureFormat, ToolOutput};
use serde::Deserialize;
use serde_json::Value;
use sha2::Digest as _;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{ChildStdout, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use super::fs::same_path;
use super::office_runtime::office_runtime_enabled;
use super::{LocalRuntime, machine_home};

/// The default raster resolution.
pub const DEFAULT_DPI: u32 = 144;
/// The lowest raster resolution a caller may ask for.
pub const MIN_DPI: u32 = 24;
/// The highest raster resolution a caller may ask for.
pub const MAX_DPI: u32 = 300;
/// The largest document the engine reads.
pub const MAX_INPUT_BYTES: u64 = 50 * 1024 * 1024;
/// The largest file the engine writes.
pub const MAX_OUTPUT_BYTES: usize = 100 * 1024 * 1024;
/// The largest number of images one render returns.
pub const MAX_RENDER_IMAGES: usize = 8;
/// The largest pixel count one rendered image may ask for.
const MAX_TILE_PIXELS: u32 = 16_777_216;
/// The largest width or height one rendered tile may ask for.
const MAX_TILE_DIMENSION: u32 = 8192;
/// The most entries an OOXML/OpenDocument archive may hold.
const MAX_ARCHIVE_ENTRIES: usize = 10_000;
/// The most uncompressed bytes an OOXML/OpenDocument archive may expand to.
const MAX_ARCHIVE_BYTES: u64 = 250 * 1024 * 1024;
/// How long one document operation may run.
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60);
/// The most operations that run at once.
const MAX_CONCURRENT: usize = 2;
/// The most operations allowed to wait for a slot.
const MAX_QUEUED: usize = 8;
/// The one foreground slot a browser preview may use, so a reader never queues
/// behind tool conversions.
const MAX_PREVIEW_CONCURRENT: usize = 1;
/// The most preview requests allowed to wait for that foreground slot.
const MAX_PREVIEW_QUEUED: usize = 2;
/// The most cached results kept in memory.
const MAX_CACHE_ENTRIES: usize = 8;
/// The most bytes the result cache may hold.
const MAX_CACHE_BYTES: usize = MAX_OUTPUT_BYTES;
/// The largest receipt the engine probe reads.
const MAX_RECEIPT_BYTES: u64 = 64 * 1024;
/// The largest prebuild inventory the engine probe reads.
const MAX_PREBUILDS_BYTES: u64 = 2 * 1024 * 1024;
/// The home-relative directory holding the Desktop-managed engine.
const ENGINE_DIR: &str = ".neha/runtime/office-engine";
/// The executable path the Desktop installer records for this platform.
const ENGINE_EXECUTABLE: &str = if cfg!(windows) {
    "bin/dsoffice.exe"
} else {
    "bin/dsoffice"
};
/// The receipt file the Desktop installer writes.
const ENGINE_RECEIPT: &str = "engine-receipt.json";
/// The prebuild inventory each platform package carries.
const ENGINE_PREBUILDS: &str = "prebuilds.json";
/// The largest image resolution passed to the native helper for PDF export.
const PDF_IMAGE_RESOLUTION: u32 = 8192;
/// The most stderr bytes an engine process may return.
const MAX_STDERR_BYTES: usize = 256 * 1024;
/// The longest single JSON answer the native helper may send.
const MAX_ENGINE_LINE_BYTES: usize = 2 * 1024 * 1024;
/// The most `fc-list` output the optional font probe may return.
const MAX_FONT_LIST_BYTES: usize = 4 * 1024 * 1024;

/// One Office document converted to PDF for the Space's preview endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentPreview {
    /// The PDF bytes, shared with the preview cache.
    pub bytes: Arc<Vec<u8>>,
    /// Font families the document names that were substituted.
    pub missing_fonts: Vec<String>,
    /// Stable validator for the source digest, extension, and engine identity.
    pub etag: String,
}

/// Why a browser preview could not be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewError {
    /// Every document slot is busy and the queue is full.
    Busy,
    /// The conversion timed out.
    Timeout,
    /// This machine has no converter.
    Unavailable,
    /// The request or document is not a previewable Office document.
    Invalid(String),
    /// The document or its PDF exceeds the engine limits.
    OutputTooLarge,
    /// The converter failed.
    Failed,
}

/// The native engine installed by the Desktop, verified read-only.
#[derive(Clone, Debug)]
struct ManagedEngine {
    executable: PathBuf,
    program_directory: PathBuf,
    manifest_digest: String,
}

/// The receipt fields the managed engine probe checks.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EngineReceipt {
    schema_version: u32,
    manifest_digest: String,
    executable_rel_path: String,
    program_directory_rel_path: String,
}

/// The machine's Poppler tools.
#[derive(Clone, Debug)]
struct PopplerTools {
    pdfinfo: PathBuf,
    pdftoppm: PathBuf,
}

/// The error a document operation reports before the operation's wording is
/// wrapped around it.
#[derive(Debug)]
enum EngineError {
    Busy,
    Timeout,
    Unavailable,
    InvalidRequest(String),
    InvalidDocument(String),
    OutputTooLarge,
    Failed(String),
}

impl EngineError {
    fn from_native(response: &NativeResponse, stderr: &[u8]) -> Self {
        let message = response
            .error
            .clone()
            .filter(|error| !error.trim().is_empty())
            .unwrap_or_else(|| String::from_utf8_lossy(stderr).trim().to_owned());
        match response.code.as_deref() {
            Some("output-too-large") => Self::OutputTooLarge,
            Some("invalid-document") => Self::InvalidDocument(message),
            Some("unsupported-format") => Self::InvalidRequest(message),
            Some("timeout") => Self::Timeout,
            Some("unavailable") => Self::Unavailable,
            Some("invalid-output" | "invalid-request") => Self::InvalidRequest(message),
            _ => Self::Failed(if message.is_empty() {
                "the document engine failed".to_owned()
            } else {
                message
            }),
        }
    }
}

/// One native helper response line.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    missing_fonts: Option<Vec<String>>,
}

/// The result of one engine operation.
enum DocumentResult {
    Rendered {
        pictures: Vec<Picture>,
        page_count: usize,
        renderer: &'static str,
        missing_fonts: Vec<String>,
    },
    Converted {
        bytes: Arc<Vec<u8>>,
        page_count: Option<u32>,
        missing_fonts: Vec<String>,
    },
    Recalculated {
        bytes: Arc<Vec<u8>>,
        missing_fonts: Vec<String>,
    },
}

impl DocumentResult {
    fn cache_bytes(&self) -> usize {
        match self {
            Self::Rendered { pictures, .. } => pictures.iter().map(|p| p.bytes.len()).sum(),
            Self::Converted { bytes, .. } | Self::Recalculated { bytes, .. } => bytes.len(),
        }
    }
}

/// One normalized operation in a cache key. The enum keeps `sheet` absent
/// distinct from a literal `"-"` and avoids delimiter collisions in the old
/// pipe-joined string keys.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CacheOperation {
    Render {
        dpi: u32,
        pages: Option<Vec<u32>>,
        sheet: Option<String>,
        range: Option<String>,
    },
    Convert {
        format: String,
        sheet: Option<String>,
    },
    Recalculate {
        format: String,
    },
}

/// A content-addressed result key. Preview and `document_convert` to PDF use
/// the same `Convert { format: "pdf", sheet: None }` operation, so a meta
/// answer can hit a PDF a tool already converted (and vice versa).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    digest: String,
    extension: String,
    operation: CacheOperation,
    engine: String,
}

/// The bounded in-memory result cache.
#[derive(Default)]
struct ResultCache {
    entries: Vec<(CacheKey, Arc<DocumentResult>, usize, u64)>,
    bytes: usize,
    clock: u64,
}

static CACHE: LazyLock<Mutex<ResultCache>> = LazyLock::new(|| Mutex::new(ResultCache::default()));

fn cache_get(key: &CacheKey) -> Option<Arc<DocumentResult>> {
    let mut cache = CACHE.lock().ok()?;
    cache.clock += 1;
    let clock = cache.clock;
    let entry = cache.entries.iter_mut().find(|(k, _, _, _)| k == key)?;
    entry.3 = clock;
    Some(Arc::clone(&entry.1))
}

fn cache_put(key: CacheKey, result: Arc<DocumentResult>) {
    let bytes = result.cache_bytes();
    if bytes > MAX_CACHE_BYTES {
        return;
    }
    let Ok(mut cache) = CACHE.lock() else {
        return;
    };
    cache.clock += 1;
    let clock = cache.clock;
    if let Some(index) = cache
        .entries
        .iter()
        .position(|(existing, _, _, _)| *existing == key)
    {
        let (_, _, removed, _) = cache.entries.remove(index);
        cache.bytes = cache.bytes.saturating_sub(removed);
    }
    cache.entries.push((key, result, bytes, clock));
    cache.bytes += bytes;
    while cache.entries.len() > MAX_CACHE_ENTRIES || cache.bytes > MAX_CACHE_BYTES {
        let Some((oldest, _)) = cache
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, (_, _, _, stamp))| *stamp)
        else {
            break;
        };
        let (_, _, removed, _) = cache.entries.remove(oldest);
        cache.bytes = cache.bytes.saturating_sub(removed);
    }
}

/// The single-flight map for previews: waiters share one conversion keyed by
/// the requested content digest, extension, operation, and engine identity.
struct PreviewInflight {
    tx: watch::Sender<Option<Result<DocumentPreview, PreviewError>>>,
}

static PREVIEW_INFLIGHT: LazyLock<Mutex<HashMap<CacheKey, Weak<PreviewInflight>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static SLOTS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(MAX_CONCURRENT)));
static WAITING: LazyLock<Mutex<usize>> = LazyLock::new(|| Mutex::new(0));
static PREVIEW_SLOTS: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(MAX_PREVIEW_CONCURRENT)));
static PREVIEW_WAITING: LazyLock<Mutex<usize>> = LazyLock::new(|| Mutex::new(0));

/// Decrements a wait counter however the waiting future ends, including a
/// client disconnect that drops the request and its future mid-await.
struct WaitingGuard(&'static LazyLock<Mutex<usize>>);

impl WaitingGuard {
    fn enter(counter: &'static LazyLock<Mutex<usize>>, limit: usize) -> Result<Self, EngineError> {
        let mut waiting = counter.lock().map_err(|_| EngineError::Busy)?;
        if *waiting >= limit {
            return Err(EngineError::Busy);
        }
        *waiting += 1;
        Ok(Self(counter))
    }
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        if let Ok(mut waiting) = self.0.lock() {
            *waiting = waiting.saturating_sub(1);
        }
    }
}

async fn acquire_slot() -> Result<OwnedSemaphorePermit, EngineError> {
    let _waiting = WaitingGuard::enter(&WAITING, MAX_QUEUED)?;
    Arc::clone(&SLOTS)
        .acquire_owned()
        .await
        .map_err(|_| EngineError::Busy)
}

async fn acquire_preview_slot() -> Result<OwnedSemaphorePermit, EngineError> {
    let _waiting = WaitingGuard::enter(&PREVIEW_WAITING, MAX_PREVIEW_QUEUED)?;
    Arc::clone(&PREVIEW_SLOTS)
        .acquire_owned()
        .await
        .map_err(|_| EngineError::Busy)
}

/// The result of running an operation on an engine.
struct EngineOutcome {
    result: DocumentResult,
    page_count: usize,
    renderer: &'static str,
}

/// The normalized input read before an operation.
struct InputDocument {
    shown: String,
    path: PathBuf,
    extension: String,
    bytes: Vec<u8>,
    digest: String,
}

/// Runs one document operation for this runtime.
fn paths_name_same_file(left: &Path, right: &Path) -> bool {
    let canonical_left = std::fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let canonical_right = std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    same_path(&canonical_left, &canonical_right)
}

impl LocalRuntime {
    pub(super) async fn document(&self, operation: &DocumentOperation) -> ActionResult {
        match self.document_inner(operation).await {
            Ok((text, pictures)) => {
                self.keep_pictures(pictures);
                ActionResult::succeeded(ToolOutput::full(text))
            }
            Err(message) => ActionResult::failed(message),
        }
    }

    async fn document_inner(
        &self,
        operation: &DocumentOperation,
    ) -> Result<(String, Vec<Picture>), String> {
        self.run_operation(operation)
            .await
            .map_err(|error| operation_error(operation, error))
    }

    async fn run_operation(
        &self,
        operation: &DocumentOperation,
    ) -> Result<(String, Vec<Picture>), EngineError> {
        // One budget covers conversion, final workspace output, and every
        // child process or bounded I/O step of this operation.
        let deadline = Instant::now() + OPERATION_TIMEOUT;
        let input = self.read_document_input(operation).await?;
        if let Some(output) = match operation {
            DocumentOperation::Convert { output, .. }
            | DocumentOperation::Recalculate { output, .. } => output.as_deref(),
            DocumentOperation::Render { .. } => None,
        } {
            let destination = self
                .resolve_read(output)
                .map_err(EngineError::InvalidRequest)?;
            if paths_name_same_file(&input.path, &destination) {
                return Err(EngineError::InvalidRequest(
                    "the output path must differ from the input path".to_owned(),
                ));
            }
        }
        let engine = self.select_engine(operation, &input.extension)?;
        let plan = operation_plan(operation, &input.extension, engine.is_managed())?;
        let key = cache_key(operation, &input, engine.key(), &plan);
        if let Some(cached) = cache_get(&key) {
            return self
                .finish_cached(operation, &input, &plan, cached, deadline)
                .await;
        }
        let _permit = acquire_slot().await?;
        // Another caller may have filled the cache while this one waited.
        if let Some(cached) = cache_get(&key) {
            return self
                .finish_cached(operation, &input, &plan, cached, deadline)
                .await;
        }
        let outcome = match engine {
            SelectedEngine::Managed(engine) => {
                self.run_managed(operation, &input, &plan, &engine, deadline)
                    .await?
            }
            SelectedEngine::Poppler(tools) => {
                self.run_poppler(operation, &input, &plan, &tools, deadline)
                    .await?
            }
            SelectedEngine::System { soffice, poppler } => {
                self.run_system(operation, &input, &plan, &soffice, &poppler, deadline)
                    .await?
            }
        };
        let page_count = outcome.page_count;
        let renderer = outcome.renderer;
        let result = Arc::new(outcome.result);
        cache_put(key, Arc::clone(&result));
        self.finish_result(
            operation, &input, &plan, result, page_count, renderer, deadline,
        )
        .await
    }

    async fn read_document_input(
        &self,
        operation: &DocumentOperation,
    ) -> Result<InputDocument, EngineError> {
        let input = operation_input(operation).to_owned();
        let path = self
            .resolve_read(&input)
            .map_err(EngineError::InvalidRequest)?;
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| EngineError::InvalidRequest(format!("{input} has no file extension")))?;
        // Validate the operation and extension before opening anything, so a
        // non-document such as credential.json never exposes its existence or
        // size through the document tools.
        operation_plan(operation, &extension, false)?;
        let read = self.read_handle();
        let open_path = path.clone();
        let shown = input.clone();
        let read_extension = extension.clone();
        let (bytes, digest) =
            tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, String), EngineError> {
                let (file, metadata) = read.open_read(&open_path).map_err(|error| {
                    EngineError::Failed(format!("cannot read {shown}: {error}"))
                })?;
                if !metadata.is_file() {
                    return Err(EngineError::InvalidDocument(format!(
                        "{shown} is not a regular file"
                    )));
                }
                if metadata.len() > MAX_INPUT_BYTES {
                    return Err(EngineError::InvalidRequest(format!(
                        "{shown} is larger than the 50 MiB input limit"
                    )));
                }
                let mut bytes = Vec::new();
                file.take(MAX_INPUT_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|error| {
                        EngineError::Failed(format!("cannot read {shown}: {error}"))
                    })?;
                if bytes.len() as u64 > MAX_INPUT_BYTES {
                    return Err(EngineError::InvalidRequest(format!(
                        "{shown} is larger than the 50 MiB input limit"
                    )));
                }
                if is_archive_extension(&read_extension) {
                    validate_archive(&bytes).map_err(|reason| {
                        EngineError::InvalidDocument(format!(
                            "{shown} is not a bounded Office archive: {reason}"
                        ))
                    })?;
                }
                let digest = sha256_hex(&bytes);
                Ok((bytes, digest))
            })
            .await
            .map_err(|error| {
                EngineError::Failed(format!("the document read task failed: {error}"))
            })??;
        Ok(InputDocument {
            shown: input,
            path,
            extension,
            bytes,
            digest,
        })
    }

    fn select_engine(
        &self,
        operation: &DocumentOperation,
        extension: &str,
    ) -> Result<SelectedEngine, EngineError> {
        let managed = if matches!(self.mode, super::Mode::Machine) {
            managed_office_engine()
        } else {
            None
        };
        let poppler = poppler_tools();
        let soffice = system_soffice();
        match operation {
            DocumentOperation::Render { .. } => {
                if extension == "pdf" {
                    if let Some(tools) = poppler {
                        return Ok(SelectedEngine::Poppler(tools));
                    }
                    if let Some(engine) = managed {
                        return Ok(SelectedEngine::Managed(engine));
                    }
                    return Err(EngineError::Unavailable);
                }
                if let Some(engine) = managed {
                    Ok(SelectedEngine::Managed(engine))
                } else if let Some(soffice) = soffice
                    && let Some(poppler) = poppler
                {
                    Ok(SelectedEngine::System {
                        soffice,
                        poppler: Some(poppler),
                    })
                } else {
                    Err(EngineError::Unavailable)
                }
            }
            DocumentOperation::Convert { .. } | DocumentOperation::Recalculate { .. } => {
                if let Some(engine) = managed {
                    Ok(SelectedEngine::Managed(engine))
                } else if let Some(soffice) = soffice {
                    Ok(SelectedEngine::System {
                        soffice,
                        poppler: poppler_tools(),
                    })
                } else {
                    Err(EngineError::Unavailable)
                }
            }
        }
    }

    async fn run_managed(
        &self,
        operation: &DocumentOperation,
        input: &InputDocument,
        plan: &PlanKind,
        engine: &ManagedEngine,
        deadline: Instant,
    ) -> Result<EngineOutcome, EngineError> {
        match plan {
            PlanKind::Render(render) => {
                let outcome = self
                    .render_with_native(engine, input, render, deadline)
                    .await?;
                Ok(outcome)
            }
            PlanKind::Convert { format } => {
                let native = native_convert(
                    engine,
                    input,
                    format,
                    false,
                    convert_sheet(operation),
                    deadline,
                )
                .await?;
                let missing_fonts =
                    missing_fonts_for(input, native.missing_fonts, deadline).await?;
                let page_count = if format == "pdf" {
                    pdf_page_count_from_bytes(&native.bytes, deadline).await
                } else {
                    None
                };
                Ok(EngineOutcome {
                    result: DocumentResult::Converted {
                        bytes: Arc::new(native.bytes),
                        page_count,
                        missing_fonts,
                    },
                    page_count: page_count.unwrap_or(0) as usize,
                    renderer: "libreoffice",
                })
            }
            PlanKind::Recalculate { format } => {
                let native = native_convert(engine, input, format, true, None, deadline).await?;
                let missing_fonts =
                    missing_fonts_for(input, native.missing_fonts, deadline).await?;
                Ok(EngineOutcome {
                    result: DocumentResult::Recalculated {
                        bytes: Arc::new(native.bytes),
                        missing_fonts,
                    },
                    page_count: 0,
                    renderer: "libreoffice",
                })
            }
        }
    }

    async fn run_poppler(
        &self,
        _operation: &DocumentOperation,
        input: &InputDocument,
        plan: &PlanKind,
        tools: &PopplerTools,
        deadline: Instant,
    ) -> Result<EngineOutcome, EngineError> {
        let PlanKind::Render(render) = plan else {
            return Err(EngineError::InvalidRequest(
                "conversion is not available through the PDF renderer".to_owned(),
            ));
        };
        let page_count = poppler_page_count(tools, &input.bytes, deadline).await?;
        let pages = select_pages(render.pages.as_deref(), page_count, MAX_RENDER_IMAGES)?;
        let mut pictures = Vec::with_capacity(pages.len());
        for page in &pages {
            pictures
                .push(poppler_render_page(tools, &input.bytes, render.dpi, *page, deadline).await?);
        }
        Ok(EngineOutcome {
            result: DocumentResult::Rendered {
                pictures,
                page_count,
                renderer: "poppler",
                missing_fonts: missing_fonts_for(input, None, deadline).await?,
            },
            page_count,
            renderer: "poppler",
        })
    }

    async fn run_system(
        &self,
        operation: &DocumentOperation,
        input: &InputDocument,
        plan: &PlanKind,
        soffice: &Path,
        poppler: &Option<PopplerTools>,
        deadline: Instant,
    ) -> Result<EngineOutcome, EngineError> {
        match plan {
            PlanKind::Render(render) => {
                if input.extension == "pdf" {
                    return Err(EngineError::Unavailable);
                }
                if render.sheet.is_some() || render.range.is_some() {
                    return Err(EngineError::InvalidRequest(
                        "worksheet selection requires the managed document engine on this Computer"
                            .to_owned(),
                    ));
                }
                let pdf = soffice_convert(soffice, input, "pdf", None, false, deadline).await?;
                let Some(tools) = poppler else {
                    return Err(EngineError::Unavailable);
                };
                let page_count = poppler_page_count(tools, &pdf, deadline).await?;
                if render.pages.is_none()
                    && is_spreadsheet_extension(&input.extension)
                    && page_count > MAX_RENDER_IMAGES
                {
                    return Err(EngineError::InvalidRequest(format!(
                        "the workbook prints on {page_count} pages; pass pages to render up to {MAX_RENDER_IMAGES} printed pages"
                    )));
                }
                let pages = select_pages(render.pages.as_deref(), page_count, MAX_RENDER_IMAGES)?;
                let mut pictures = Vec::with_capacity(pages.len());
                for page in &pages {
                    pictures.push(render_pdf_page(tools, &pdf, render.dpi, *page, deadline).await?);
                }
                Ok(EngineOutcome {
                    result: DocumentResult::Rendered {
                        pictures,
                        page_count,
                        renderer: "poppler",
                        missing_fonts: missing_fonts_for(input, None, deadline).await?,
                    },
                    page_count,
                    renderer: "poppler",
                })
            }
            PlanKind::Convert { format } => {
                if convert_sheet(operation).is_some() && format == "csv" {
                    return Err(EngineError::InvalidRequest(
                        "worksheet selection for CSV export requires the managed document engine on this Computer"
                            .to_owned(),
                    ));
                }
                let bytes = soffice_convert(soffice, input, format, None, false, deadline).await?;
                let page_count = if format == "pdf" {
                    pdf_page_count_from_bytes(&bytes, deadline).await
                } else {
                    None
                };
                Ok(EngineOutcome {
                    result: DocumentResult::Converted {
                        bytes: Arc::new(bytes),
                        page_count,
                        missing_fonts: missing_fonts_for(input, None, deadline).await?,
                    },
                    page_count: page_count.unwrap_or(0) as usize,
                    renderer: "libreoffice",
                })
            }
            PlanKind::Recalculate { format } => {
                let bytes = soffice_convert(soffice, input, format, None, true, deadline).await?;
                Ok(EngineOutcome {
                    result: DocumentResult::Recalculated {
                        bytes: Arc::new(bytes),
                        missing_fonts: missing_fonts_for(input, None, deadline).await?,
                    },
                    page_count: 0,
                    renderer: "libreoffice",
                })
            }
        }
    }

    async fn render_with_native(
        &self,
        engine: &ManagedEngine,
        input: &InputDocument,
        render: &RenderSpec,
        deadline: Instant,
    ) -> Result<EngineOutcome, EngineError> {
        let outcome = native_render(engine, input, render, deadline).await?;
        Ok(EngineOutcome {
            result: DocumentResult::Rendered {
                pictures: outcome.pictures,
                page_count: outcome.page_count,
                renderer: outcome.renderer,
                missing_fonts: missing_fonts_for(input, outcome.missing_fonts, deadline).await?,
            },
            page_count: outcome.page_count,
            renderer: outcome.renderer,
        })
    }

    async fn finish_cached(
        &self,
        operation: &DocumentOperation,
        input: &InputDocument,
        plan: &PlanKind,
        cached: Arc<DocumentResult>,
        deadline: Instant,
    ) -> Result<(String, Vec<Picture>), EngineError> {
        let (page_count, renderer) = match cached.as_ref() {
            DocumentResult::Rendered {
                page_count,
                renderer,
                ..
            } => (*page_count, *renderer),
            DocumentResult::Converted { page_count, .. } => {
                (page_count.unwrap_or(0) as usize, "libreoffice")
            }
            DocumentResult::Recalculated { .. } => (0, "libreoffice"),
        };
        self.finish_result(
            operation, input, plan, cached, page_count, renderer, deadline,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_result(
        &self,
        operation: &DocumentOperation,
        input: &InputDocument,
        plan: &PlanKind,
        result: Arc<DocumentResult>,
        page_count: usize,
        renderer: &'static str,
        deadline: Instant,
    ) -> Result<(String, Vec<Picture>), EngineError> {
        match (plan, result.as_ref()) {
            (
                PlanKind::Render(render),
                DocumentResult::Rendered {
                    pictures,
                    missing_fonts,
                    ..
                },
            ) => {
                let text = render_text(
                    &input.shown,
                    pictures.len(),
                    page_count,
                    render.dpi,
                    renderer,
                    missing_fonts,
                );
                Ok((text, pictures.clone()))
            }
            (
                PlanKind::Convert { format },
                DocumentResult::Converted {
                    bytes,
                    page_count,
                    missing_fonts,
                },
            ) => {
                let output = self
                    .write_document_output(operation, input, format, bytes, deadline)
                    .await?;
                let text = convert_text(
                    &input.shown,
                    format,
                    bytes.len(),
                    *page_count,
                    &output,
                    missing_fonts,
                );
                Ok((text, Vec::new()))
            }
            (
                PlanKind::Recalculate { format },
                DocumentResult::Recalculated {
                    bytes,
                    missing_fonts,
                },
            ) => {
                let output = self
                    .write_document_output(operation, input, format, bytes, deadline)
                    .await?;
                let text =
                    recalculate_text(&input.shown, format, bytes.len(), &output, missing_fonts);
                Ok((text, Vec::new()))
            }
            _ => Err(EngineError::Failed(
                "the cached document result did not match the operation".to_owned(),
            )),
        }
    }

    async fn write_document_output(
        &self,
        operation: &DocumentOperation,
        input: &InputDocument,
        format: &str,
        bytes: &Arc<Vec<u8>>,
        deadline: Instant,
    ) -> Result<String, EngineError> {
        if bytes.len() > MAX_OUTPUT_BYTES {
            return Err(EngineError::OutputTooLarge);
        }
        let output = match operation {
            DocumentOperation::Convert { output, .. }
            | DocumentOperation::Recalculate { output, .. } => output.clone(),
            DocumentOperation::Render { .. } => None,
        };
        let requested = match output {
            Some(output) => Some(output),
            None => Some(self.default_document_output(&input.shown, format, operation)),
        };
        let Some(requested) = requested else {
            return Err(EngineError::InvalidRequest(
                "the document output path is missing".to_owned(),
            ));
        };
        if let (Ok(source), Ok(destination)) = (
            self.resolve_read(&input.shown),
            self.resolve_read(&requested),
        ) && paths_name_same_file(&source, &destination)
        {
            return Err(EngineError::InvalidRequest(
                "the output path must differ from the input path".to_owned(),
            ));
        }
        validate_output_format(format, bytes)?;
        // Writing the final document can move up to 100 MiB; keep it off the
        // async worker and inside the operation's shared deadline. A copy of
        // the runtime carries only the path fence fields this write needs.
        let writer = self.read_handle();
        let requested = requested.clone();
        let bytes = Arc::clone(bytes);
        run_blocking_io(deadline, move || {
            writer
                .write_to_root(&requested, bytes.as_slice(), None, false)
                .map_err(|error| EngineError::Failed(error.to_string()))
        })
        .await
    }

    fn default_document_output(
        &self,
        input: &str,
        format: &str,
        operation: &DocumentOperation,
    ) -> String {
        let path = Path::new(input);
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("document");
        let suffix = match operation {
            DocumentOperation::Recalculate { .. } => "-recalculated",
            _ => "",
        };
        let mut candidate = parent.join(format!("{stem}{suffix}.{format}"));
        let mut index = 1;
        while self.document_path_exists(&candidate) {
            candidate = parent.join(format!("{stem}{suffix}-{index}.{format}"));
            index += 1;
        }
        candidate.to_string_lossy().into_owned()
    }

    fn document_path_exists(&self, candidate: &Path) -> bool {
        let Some(text) = candidate.to_str() else {
            return true;
        };
        self.resolve_read(text).ok().is_some_and(|path| {
            if matches!(self.mode, super::Mode::Machine) && self.refuses_machine_path(&path) {
                return true;
            }
            std::fs::symlink_metadata(path).is_ok()
        })
    }
}

enum SelectedEngine {
    Managed(ManagedEngine),
    Poppler(PopplerTools),
    System {
        soffice: PathBuf,
        poppler: Option<PopplerTools>,
    },
}

/// A stable identity for one executable path: its length and modification
/// time change when a system converter is upgraded, so an old cached result
/// cannot be served against a new engine.
fn file_identity(path: &Path) -> String {
    let metadata = std::fs::metadata(path).ok();
    let modified = metadata
        .as_ref()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos());
    let length = metadata.map_or(0, |metadata| metadata.len());
    format!("{}:{length}:{modified}", path.display())
}

impl SelectedEngine {
    fn is_managed(&self) -> bool {
        matches!(self, Self::Managed(_))
    }

    fn key(&self) -> String {
        match self {
            Self::Managed(engine) => format!(
                "managed:{}:{}",
                engine.manifest_digest,
                file_identity(&engine.executable)
            ),
            Self::Poppler(tools) => format!(
                "poppler:{}:{}",
                file_identity(&tools.pdfinfo),
                file_identity(&tools.pdftoppm)
            ),
            Self::System { soffice, poppler } => format!(
                "system:{}:{}",
                file_identity(soffice),
                poppler
                    .as_ref()
                    .map_or_else(String::new, |tools| file_identity(&tools.pdftoppm))
            ),
        }
    }
}

/// The validated operation plan, with paths stripped for the engine.
enum PlanKind {
    Render(RenderSpec),
    Convert { format: String },
    Recalculate { format: String },
}

struct RenderSpec {
    dpi: u32,
    pages: Option<Vec<u32>>,
    sheet: Option<String>,
    range: Option<String>,
}

/// A parsed render request.
struct RenderPlanSource {
    pages: Option<Vec<u32>>,
    sheet: Option<String>,
    range: Option<String>,
    dpi: Option<u32>,
}

impl RenderPlanSource {
    fn resolve(self, extension: &str, managed: bool) -> Result<RenderSpec, EngineError> {
        let dpi = self.dpi.unwrap_or(DEFAULT_DPI);
        if !(MIN_DPI..=MAX_DPI).contains(&dpi) {
            return Err(EngineError::InvalidRequest(format!(
                "dpi must be between {MIN_DPI} and {MAX_DPI}"
            )));
        }
        let spreadsheet = is_spreadsheet_extension(extension);
        if spreadsheet {
            if managed && self.pages.is_some() {
                return Err(EngineError::InvalidRequest(
                    "worksheets use sheet and A1 range, not printed page numbers".to_owned(),
                ));
            }
            if self.range.is_some() && self.sheet.is_none() {
                return Err(EngineError::InvalidRequest(
                    "range requires an exact worksheet name in sheet".to_owned(),
                ));
            }
        } else if self.sheet.is_some() || self.range.is_some() {
            return Err(EngineError::InvalidRequest(
                "sheet and range apply only to spreadsheets".to_owned(),
            ));
        }
        let pages = match self.pages {
            Some(pages) => Some(normalize_pages(pages)?),
            None => None,
        };
        Ok(RenderSpec {
            dpi,
            pages,
            sheet: self.sheet,
            range: self.range,
        })
    }
}

fn operation_input(operation: &DocumentOperation) -> &str {
    match operation {
        DocumentOperation::Render { input, .. }
        | DocumentOperation::Convert { input, .. }
        | DocumentOperation::Recalculate { input, .. } => input,
    }
}

fn operation_plan(
    operation: &DocumentOperation,
    extension: &str,
    managed: bool,
) -> Result<PlanKind, EngineError> {
    match operation {
        DocumentOperation::Render {
            pages,
            sheet,
            range,
            dpi,
            ..
        } => {
            if !is_render_input(extension) {
                return Err(EngineError::InvalidRequest(format!(
                    "unsupported input format {extension} for rendering"
                )));
            }
            let source = RenderPlanSource {
                pages: pages.clone(),
                sheet: sheet.clone(),
                range: range.clone(),
                dpi: *dpi,
            }
            .resolve(extension, managed)?;
            Ok(PlanKind::Render(source))
        }
        DocumentOperation::Convert { format, sheet, .. } => {
            if !is_convert_input(extension) {
                return Err(EngineError::InvalidRequest(format!(
                    "unsupported input format {extension} for conversion"
                )));
            }
            let format = format.trim().to_ascii_lowercase();
            if !convert_formats(extension).contains(&format.as_str()) {
                return Err(EngineError::InvalidRequest(format!(
                    "unsupported conversion from {extension} to {format}"
                )));
            }
            if sheet.is_some() && format != "csv" {
                return Err(EngineError::InvalidRequest(
                    "sheet applies only to a CSV export".to_owned(),
                ));
            }
            Ok(PlanKind::Convert { format })
        }
        DocumentOperation::Recalculate { format, .. } => {
            if !is_spreadsheet_extension(extension) {
                return Err(EngineError::InvalidRequest(format!(
                    "unsupported input format {extension} for recalculation"
                )));
            }
            let format = format.trim().to_ascii_lowercase();
            if format != "xlsx" && format != "ods" {
                return Err(EngineError::InvalidRequest(format!(
                    "unsupported recalculation format {format}; use xlsx or ods"
                )));
            }
            Ok(PlanKind::Recalculate { format })
        }
    }
}

fn convert_sheet(operation: &DocumentOperation) -> Option<&str> {
    match operation {
        DocumentOperation::Convert { sheet, .. } => sheet.as_deref(),
        _ => None,
    }
}

fn operation_error(operation: &DocumentOperation, error: EngineError) -> String {
    let verb = match operation {
        DocumentOperation::Render { .. } => "render",
        DocumentOperation::Convert { .. } => "convert",
        DocumentOperation::Recalculate { .. } => "recalculate",
    };
    let input = operation_input(operation);
    let reason = match error {
        EngineError::Busy => "the document engine is busy; try again shortly.".to_owned(),
        EngineError::Timeout => "the document engine timed out.".to_owned(),
        EngineError::Unavailable => match operation {
            DocumentOperation::Render { .. } => {
                "the document renderer is unavailable on this Computer. Do not install LibreOffice or other converters; verify structure with Python instead and explain the limitation if visual review was requested."
                    .to_owned()
            }
            DocumentOperation::Convert { .. } => {
                "the document converter is unavailable on this Computer. Do not install LibreOffice or other converters; verify structure with Python instead and explain the limitation if conversion was requested."
                    .to_owned()
            }
            DocumentOperation::Recalculate { .. } => {
                "the document converter is unavailable on this Computer. Do not install LibreOffice or other converters; verify structure with Python instead and explain the limitation if recalculation was requested."
                    .to_owned()
            }
        },
        EngineError::InvalidRequest(reason) => format!("{reason}."),
        EngineError::InvalidDocument(reason) => format!("the input is not a valid document: {reason}."),
        EngineError::OutputTooLarge => match operation {
            DocumentOperation::Render { .. } => {
                "rendered output exceeds limits; select fewer pages, a smaller range, or a lower dpi."
                    .to_owned()
            }
            _ => "the output exceeds the 100 MiB limit; choose a smaller document.".to_owned(),
        },
        EngineError::Failed(reason) => format!("{reason}."),
    };
    format!("cannot {verb} \"{input}\": {reason}")
}

fn render_text(
    input: &str,
    count: usize,
    page_count: usize,
    dpi: u32,
    renderer: &str,
    missing_fonts: &[String],
) -> String {
    let mut text = format!(
        "Rendered {count} image(s) of {input} ({page_count} total) at {dpi} DPI using {renderer}."
    );
    append_missing_fonts(&mut text, missing_fonts);
    text
}

fn convert_text(
    input: &str,
    format: &str,
    bytes: usize,
    pages: Option<u32>,
    output: &str,
    missing_fonts: &[String],
) -> String {
    let optional_pages = pages.map_or_else(String::new, |pages| format!(", {pages} pages"));
    let mut text =
        format!("Converted {input} to {format} ({bytes} bytes{optional_pages}): {output}");
    append_missing_fonts(&mut text, missing_fonts);
    text
}

fn recalculate_text(
    input: &str,
    format: &str,
    bytes: usize,
    output: &str,
    missing_fonts: &[String],
) -> String {
    let mut text = format!("Recalculated {input} as {format} ({bytes} bytes): {output}");
    append_missing_fonts(&mut text, missing_fonts);
    text
}

fn append_missing_fonts(text: &mut String, missing_fonts: &[String]) {
    if !missing_fonts.is_empty() {
        text.push_str("\nFonts not installed and substituted: ");
        text.push_str(&missing_fonts.join(", "));
        text.push('.');
    }
}

fn is_render_input(extension: &str) -> bool {
    matches!(
        extension,
        "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp" | "pdf"
    )
}

fn is_convert_input(extension: &str) -> bool {
    matches!(
        extension,
        "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp"
    )
}

fn is_spreadsheet_extension(extension: &str) -> bool {
    matches!(extension, "xls" | "xlsx" | "ods")
}

fn is_archive_extension(extension: &str) -> bool {
    matches!(extension, "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp")
}

fn convert_formats(extension: &str) -> &'static [&'static str] {
    if matches!(extension, "doc" | "docx" | "odt") {
        &["pdf", "docx", "odt", "txt"]
    } else if is_spreadsheet_extension(extension) {
        &["pdf", "xlsx", "ods", "csv"]
    } else {
        &["pdf", "pptx", "odp"]
    }
}

fn normalize_pages(pages: Vec<u32>) -> Result<Vec<u32>, EngineError> {
    if pages.is_empty() {
        return Err(EngineError::InvalidRequest(
            "pages must list at least one page".to_owned(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for page in &pages {
        if *page == 0 {
            return Err(EngineError::InvalidRequest(
                "pages are 1-based; zero is not a page".to_owned(),
            ));
        }
        if !seen.insert(*page) {
            return Err(EngineError::InvalidRequest(format!(
                "page {page} is listed more than once"
            )));
        }
    }
    Ok(pages)
}

fn select_pages(
    pages: Option<&[u32]>,
    page_count: usize,
    limit: usize,
) -> Result<Vec<u32>, EngineError> {
    if page_count == 0 {
        return Err(EngineError::InvalidDocument(
            "the document contains no renderable pages".to_owned(),
        ));
    }
    let selected: Vec<u32> = match pages {
        Some(pages) => pages.to_vec(),
        None => (1..=page_count.min(limit + 1) as u32).collect(),
    };
    if selected.len() > limit {
        return Err(EngineError::OutputTooLarge);
    }
    if let Some(page) = selected.iter().find(|page| **page as usize > page_count) {
        return Err(EngineError::InvalidRequest(format!(
            "selected page {page} lies outside the {page_count}-page document"
        )));
    }
    Ok(selected)
}

fn cache_key(
    operation: &DocumentOperation,
    input: &InputDocument,
    engine: String,
    plan: &PlanKind,
) -> CacheKey {
    let operation = match (operation, plan) {
        (
            DocumentOperation::Render {
                pages,
                sheet,
                range,
                ..
            },
            PlanKind::Render(render),
        ) => CacheOperation::Render {
            dpi: render.dpi,
            pages: pages.clone(),
            sheet: sheet.clone(),
            range: range.clone(),
        },
        (DocumentOperation::Convert { sheet, .. }, PlanKind::Convert { format }) => {
            CacheOperation::Convert {
                format: format.clone(),
                sheet: sheet.clone(),
            }
        }
        (DocumentOperation::Recalculate { .. }, PlanKind::Recalculate { format }) => {
            CacheOperation::Recalculate {
                format: format.clone(),
            }
        }
        _ => CacheOperation::Convert {
            format: "invalid".to_owned(),
            sheet: None,
        },
    };
    CacheKey {
        digest: input.digest.clone(),
        extension: input.extension.clone(),
        operation,
        engine,
    }
}

/// The native helper's convert/recalculate response.
struct NativeConverted {
    bytes: Vec<u8>,
    missing_fonts: Option<Vec<String>>,
}

/// The native helper's render outcome.
struct NativeRendered {
    pictures: Vec<Picture>,
    page_count: usize,
    renderer: &'static str,
    missing_fonts: Option<Vec<String>>,
}

/// Reads the fail-closed managed engine under the machine home.
fn managed_office_engine() -> Option<ManagedEngine> {
    if !office_runtime_enabled() {
        return None;
    }
    let home = machine_home()?;
    office_engine(&home)
}

fn office_engine(home: &Path) -> Option<ManagedEngine> {
    let canonical_home = std::fs::canonicalize(home).ok()?;
    let runtime_root = home.join(".neha/runtime");
    let engine_root = home.join(ENGINE_DIR);
    if !real_directory(&runtime_root) || !real_directory(&engine_root) {
        return None;
    }
    let canonical_runtime = std::fs::canonicalize(&runtime_root).ok()?;
    if canonical_runtime != canonical_home.join(".neha/runtime") {
        return None;
    }
    let canonical_root = std::fs::canonicalize(&engine_root).ok()?;
    if canonical_root != canonical_home.join(ENGINE_DIR) {
        return None;
    }
    let receipt = read_small_regular(&canonical_root.join(ENGINE_RECEIPT))?;
    let receipt: EngineReceipt = serde_json::from_slice(&receipt).ok()?;
    if receipt.schema_version != 1 || receipt.manifest_digest.trim().is_empty() {
        return None;
    }
    if receipt.executable_rel_path != ENGINE_EXECUTABLE {
        return None;
    }
    let executable_rel = safe_relative(&receipt.executable_rel_path)?;
    let program_rel = safe_relative(&receipt.program_directory_rel_path)?;
    let executable = canonical_root.join(executable_rel);
    let program_directory = canonical_root.join(program_rel);
    let executable_real = std::fs::canonicalize(&executable).ok()?;
    let program_real = std::fs::canonicalize(&program_directory).ok()?;
    if !executable_real.starts_with(&canonical_root) || !program_real.starts_with(&canonical_root) {
        return None;
    }
    let metadata = std::fs::symlink_metadata(&executable_real).ok()?;
    if !metadata.is_file() || !is_executable(&metadata) {
        return None;
    }
    if !std::fs::symlink_metadata(&program_real).ok()?.is_dir() {
        return None;
    }
    // The prebuild inventory names the exact engine package this build knows.
    let prebuilds =
        read_bounded_regular(&canonical_root.join(ENGINE_PREBUILDS), MAX_PREBUILDS_BYTES)?;
    let prebuilds: Value = serde_json::from_slice(&prebuilds).ok()?;
    if prebuilds.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || prebuilds.get("status").and_then(Value::as_str) != Some("built")
        || prebuilds
            .get("engine")
            .and_then(|engine| engine.get("executable"))
            .and_then(Value::as_str)
            != Some(ENGINE_EXECUTABLE)
    {
        return None;
    }
    Some(ManagedEngine {
        executable: executable_real,
        program_directory: program_real,
        manifest_digest: receipt.manifest_digest,
    })
}

fn real_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
}

fn read_small_regular(path: &Path) -> Option<Vec<u8>> {
    read_bounded_regular(path, MAX_RECEIPT_BYTES)
}

fn read_bounded_regular(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > limit {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn safe_relative(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.len() > 512 || raw.contains('\0') {
        return None;
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return None;
    }
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => result.push(part),
            _ => return None,
        }
    }
    (!result.as_os_str().is_empty()).then_some(result)
}

fn is_executable(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for name in names {
            let candidate = directory.join(name);
            let Ok(metadata) = std::fs::metadata(&candidate) else {
                continue;
            };
            if metadata.is_file() && is_executable(&metadata) {
                return Some(candidate);
            }
        }
    }
    None
}

fn system_soffice() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["soffice.exe", "soffice.com", "soffice"]
    } else {
        &["soffice"]
    };
    find_on_path(names)
}

fn poppler_tools() -> Option<PopplerTools> {
    let (pdfinfo_names, pdftoppm_names): (&[&str], &[&str]) = if cfg!(windows) {
        (&["pdfinfo.exe", "pdfinfo"], &["pdftoppm.exe", "pdftoppm"])
    } else {
        (&["pdfinfo"], &["pdftoppm"])
    };
    let pdfinfo = find_on_path(pdfinfo_names);
    let pdftoppm = find_on_path(pdftoppm_names);
    Some(PopplerTools {
        pdfinfo: pdfinfo?,
        pdftoppm: pdftoppm?,
    })
}

/// The helper's environment: only the variables the engine needs, with a
/// private profile for HOME and TMPDIR so nothing writes the user's home.
fn native_environment(profile: &Path, program_directory: &Path) -> Vec<(OsString, OsString)> {
    let mut env = Vec::new();
    const KEYS: &[&str] = &[
        "PATH",
        "LANG",
        "LC_ALL",
        "TZ",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
    ];
    for key in KEYS {
        if let Some(value) = std::env::var_os(key) {
            env.push((OsString::from(key), value));
        }
    }
    env.push(("HOME".into(), profile.as_os_str().to_owned()));
    env.push(("USERPROFILE".into(), profile.as_os_str().to_owned()));
    env.push(("TMPDIR".into(), profile.as_os_str().to_owned()));
    env.push(("TMP".into(), profile.as_os_str().to_owned()));
    env.push(("TEMP".into(), profile.as_os_str().to_owned()));
    env.push(("SAL_DISABLE_PRINTERLIST".into(), "1".into()));
    env.push(("SAL_DISABLE_DEFAULTPRINTER".into(), "1".into()));
    if cfg!(target_os = "linux") {
        env.push((
            "LD_LIBRARY_PATH".into(),
            program_directory.as_os_str().to_owned(),
        ));
    }
    env
}

fn apply_environment(command: &mut Command, env: Vec<(OsString, OsString)>) {
    command.env_clear();
    command.envs(env);
}

#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[cfg(unix)]
fn kill_process_tree(pid: Option<u32>) {
    super::process::kill_tree(pid);
}

fn prepare_command(command: &mut Command) {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP);
}

#[derive(Debug)]
struct ProcessOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Kills the process tree if the operation future is dropped before the child
/// is reaped. That covers client cancellation and every early return.
///
/// On Unix, `reaped` is shared with the wait future: once the direct child has
/// been waited and reaped, its pid can be recycled even while a descendant
/// still holds a pipe open, so dropping this guard must not signal the old pid.
/// On Windows, the child is assigned suspended to a `JobObject` configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so dropping the guard terminates and
/// closes the job non-blockingly without spawning `taskkill`.
struct ChildGuard {
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<neha_sandbox::win32::JobObject>,
    reaped: Arc<AtomicBool>,
}

impl ChildGuard {
    #[cfg(unix)]
    fn new(pid: Option<u32>) -> Self {
        Self {
            pid,
            reaped: Arc::new(AtomicBool::new(false)),
        }
    }

    #[cfg(windows)]
    fn new(job: neha_sandbox::win32::JobObject) -> Self {
        Self {
            job: Some(job),
            reaped: Arc::new(AtomicBool::new(false)),
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn new() -> Self {
        Self {
            reaped: Arc::new(AtomicBool::new(false)),
        }
    }

    fn reaped_signal(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.reaped)
    }

    fn disarm(&mut self) {
        self.reaped.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        {
            self.pid = None;
        }
        #[cfg(windows)]
        {
            // Closing the job after normal child exit also reaps any stray
            // descendant still inside it without signalling an unrelated pid.
            if let Some(job) = self.job.take() {
                job.close();
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            if let Some(pid) = self.pid.take()
                && !self.reaped.load(Ordering::SeqCst)
            {
                kill_process_tree(Some(pid));
            }
        }
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                if !self.reaped.load(Ordering::SeqCst) {
                    job.terminate();
                }
                job.close();
            }
        }
    }
}

async fn spawn_guarded(
    command: &mut Command,
) -> Result<(tokio::process::Child, ChildGuard), EngineError> {
    prepare_command(command);
    #[cfg(windows)]
    {
        let job = neha_sandbox::win32::JobObject::create().ok_or_else(|| {
            EngineError::Failed(
                "cannot start the document engine: Windows could not create its process job"
                    .to_owned(),
            )
        })?;
        let mut child = command.spawn().map_err(|error| {
            EngineError::Failed(format!("cannot start the document engine: {error}"))
        })?;
        let Some(pid) = child.id() else {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(EngineError::Failed(
                "cannot start the document engine: Windows did not return a process id".to_owned(),
            ));
        };
        #[allow(unsafe_code)]
        let assigned = child.raw_handle().is_some_and(|handle| {
            // SAFETY: `raw_handle` is the live child process handle and the
            // child is suspended and has not been reaped.
            unsafe { job.assign(handle) }
        });
        if !assigned {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(EngineError::Failed(
                "cannot start the document engine: Windows could not put it under its process job"
                    .to_owned(),
            ));
        }
        let guard = ChildGuard::new(job);
        if !neha_sandbox::win32::JobObject::resume_suspended_child(pid) {
            drop(guard);
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(EngineError::Failed(
                "cannot start the document engine: Windows could not resume its process job child"
                    .to_owned(),
            ));
        }
        Ok((child, guard))
    }
    #[cfg(not(windows))]
    {
        let child = command.spawn().map_err(|error| {
            EngineError::Failed(format!("cannot start the document engine: {error}"))
        })?;
        #[cfg(unix)]
        let guard = ChildGuard::new(child.id());
        #[cfg(not(unix))]
        let guard = ChildGuard::new();
        Ok((child, guard))
    }
}

async fn read_limited<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut overflow = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = limit.saturating_sub(bytes.len());
                let take = n.min(room);
                bytes.extend_from_slice(&chunk[..take]);
                if n > room {
                    overflow = true;
                }
            }
        }
    }
    (bytes, overflow)
}

async fn run_process(
    command: Command,
    input: Vec<u8>,
    deadline: Instant,
) -> Result<ProcessOutput, EngineError> {
    run_process_bounded(command, input, deadline, MAX_OUTPUT_BYTES).await
}

async fn run_process_bounded(
    mut command: Command,
    input: Vec<u8>,
    deadline: Instant,
    stdout_limit: usize,
) -> Result<ProcessOutput, EngineError> {
    let (mut child, mut guard) = spawn_guarded(&mut command).await?;
    let reaped = guard.reaped_signal();
    let stdin = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| EngineError::Failed("the document engine has no stdout".to_owned()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| EngineError::Failed("the document engine has no stderr".to_owned()))?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(EngineError::Timeout);
    }
    let operation = async {
        let write = async move {
            if let Some(mut stdin) = stdin {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
            }
        };
        // Wait for both output pipes to close before reaping the direct child:
        // while a descendant still holds a pipe, the child has not been waited
        // here, so a timeout can safely kill its whole process group instead
        // of something that can no longer be targeted by a reaped pid.
        let (_, out, err) = tokio::join!(
            write,
            read_limited(stdout, stdout_limit),
            read_limited(stderr, MAX_STDERR_BYTES)
        );
        let status = child.wait().await;
        if status.is_ok() {
            reaped.store(true, Ordering::SeqCst);
        }
        let status = status
            .map_err(|error| EngineError::Failed(format!("the document engine failed: {error}")))?;
        if out.1 {
            return Err(EngineError::OutputTooLarge);
        }
        Ok((status, out.0, err.0))
    };
    match tokio::time::timeout(remaining, operation).await {
        Ok(Ok((status, stdout, stderr))) => {
            guard.disarm();
            Ok(ProcessOutput {
                status,
                stdout,
                stderr,
            })
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err(EngineError::Timeout),
    }
}

async fn native_convert(
    engine: &ManagedEngine,
    input: &InputDocument,
    format: &str,
    recalculate: bool,
    sheet: Option<&str>,
    deadline: Instant,
) -> Result<NativeConverted, EngineError> {
    let temp = tempfile::Builder::new()
        .prefix("neha-doc-")
        .tempdir()
        .map_err(|error| {
            EngineError::Failed(format!("cannot make a document scratch directory: {error}"))
        })?;
    let profile = temp.path().join("profile");
    let scratch = temp.path().join("scratch");
    std::fs::create_dir_all(&profile)
        .and_then(|()| std::fs::create_dir_all(&scratch))
        .map_err(|error| {
            EngineError::Failed(format!("cannot make a document scratch directory: {error}"))
        })?;
    let output = scratch.join(format!("output.{format}"));
    let mut command = Command::new(&engine.executable);
    command
        .arg("--program-directory")
        .arg(&engine.program_directory)
        .arg("--input-bytes")
        .arg(input.bytes.len().to_string())
        .arg("--input-format")
        .arg(&input.extension)
        .arg("--output-path")
        .arg(&output)
        .arg("--profile-directory")
        .arg(&profile)
        .arg("--max-output-bytes")
        .arg(MAX_OUTPUT_BYTES.to_string())
        .arg("--max-image-resolution")
        .arg(PDF_IMAGE_RESOLUTION.to_string())
        .arg("--format")
        .arg(format)
        .arg("--recalculate")
        .arg(if recalculate { "true" } else { "false" });
    if let Some(sheet) = sheet {
        command.arg("--sheet").arg(sheet);
    }
    apply_environment(
        &mut command,
        native_environment(&profile, &engine.program_directory),
    );
    let output_process = run_process(command, input.bytes.clone(), deadline).await?;
    let response = parse_native_line(&output_process.stdout, &output_process.stderr)?;
    if !response.ok {
        return Err(EngineError::from_native(&response, &output_process.stderr));
    }
    if !output_process.status.success() {
        return Err(EngineError::Failed(format!(
            "the document engine exited with {}",
            output_process.status
        )));
    }
    let bytes = read_output_file(&output, deadline).await?;
    validate_output_format(format, &bytes)?;
    Ok(NativeConverted {
        bytes,
        missing_fonts: response.missing_fonts,
    })
}

fn parse_native_line(stdout: &[u8], stderr: &[u8]) -> Result<NativeResponse, EngineError> {
    let line = String::from_utf8_lossy(stdout)
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            let stderr = String::from_utf8_lossy(stderr);
            EngineError::Failed(if stderr.trim().is_empty() {
                "the document engine gave no answer".to_owned()
            } else {
                stderr.trim().to_owned()
            })
        })?;
    let value: Value = serde_json::from_str(line.trim()).map_err(|error| {
        EngineError::Failed(format!(
            "the document engine returned invalid JSON: {error}"
        ))
    })?;
    let response: NativeResponse = serde_json::from_value(value).map_err(|error| {
        EngineError::Failed(format!(
            "the document engine returned an invalid answer: {error}"
        ))
    })?;
    Ok(response)
}

/// Accepts only a regular, non-symlink page file inside the canonical scratch
/// directory. The lexical path is never trusted: macOS `/var` -> `/private/var`
/// and Windows verbatim prefixes both change the spelling, and a symlink or
/// `..` escape must not leave the scratch tree.
fn bounded_tile_path(scratch: &Path, tile: &Path) -> Result<PathBuf, EngineError> {
    let metadata = std::fs::symlink_metadata(tile).map_err(|error| {
        EngineError::Failed(format!("cannot inspect the painted page: {error}"))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(EngineError::Failed(
            "the document engine returned a page that is not a regular file".to_owned(),
        ));
    }
    let canonical = std::fs::canonicalize(tile).map_err(|error| {
        EngineError::Failed(format!("cannot resolve the painted page: {error}"))
    })?;
    if canonical == scratch || !canonical.starts_with(scratch) {
        return Err(EngineError::Failed(
            "the document engine returned a page outside its scratch directory".to_owned(),
        ));
    }
    Ok(canonical)
}

/// Writes to a child while the operation deadline is live. A closed stdin is
/// not surfaced here: the child may have exited with a structured JSON error
/// on stdout, which the caller must read instead of masking with BrokenPipe.
async fn write_deadline<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    deadline: Instant,
) -> Result<(), EngineError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(EngineError::Timeout);
    }
    match tokio::time::timeout(remaining, writer.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Ok(()),
        Err(_) => Err(EngineError::Timeout),
    }
}

/// Waits for the detached stderr reader only while the operation deadline is
/// live. A descendant that inherited stderr must not keep the render slot
/// forever after the direct child has exited; on timeout the reader is
/// aborted and the operation reports Timeout so the still-armed child guard
/// kills its process tree. A stderr reader that fails only drops diagnostics.
async fn join_stderr(
    task: Option<tokio::task::JoinHandle<Vec<u8>>>,
    deadline: Instant,
) -> Result<Vec<u8>, EngineError> {
    let Some(mut task) = task else {
        return Ok(Vec::new());
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        task.abort();
        return Err(EngineError::Timeout);
    }
    match tokio::time::timeout(remaining, &mut task).await {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(_)) => Ok(Vec::new()),
        Err(_) => {
            task.abort();
            Err(EngineError::Timeout)
        }
    }
}

async fn native_render(
    engine: &ManagedEngine,
    input: &InputDocument,
    render: &RenderSpec,
    deadline: Instant,
) -> Result<NativeRendered, EngineError> {
    let temp = tempfile::Builder::new()
        .prefix("neha-doc-")
        .tempdir()
        .map_err(|error| {
            EngineError::Failed(format!("cannot make a document scratch directory: {error}"))
        })?;
    let profile = temp.path().join("profile");
    let scratch = temp.path().join("scratch");
    std::fs::create_dir_all(&profile)
        .and_then(|()| std::fs::create_dir_all(&scratch))
        .map_err(|error| {
            EngineError::Failed(format!("cannot make a document scratch directory: {error}"))
        })?;
    let canonical_scratch = std::fs::canonicalize(&scratch).map_err(|error| {
        EngineError::Failed(format!(
            "cannot resolve the document scratch directory: {error}"
        ))
    })?;
    let mut command = Command::new(&engine.executable);
    command
        .arg("--operation")
        .arg("render-images")
        .arg("--program-directory")
        .arg(&engine.program_directory)
        .arg("--input-bytes")
        .arg(input.bytes.len().to_string())
        .arg("--input-format")
        .arg(&input.extension)
        .arg("--scratch-directory")
        .arg(&canonical_scratch)
        .arg("--profile-directory")
        .arg(&profile)
        .arg("--max-output-bytes")
        .arg(MAX_OUTPUT_BYTES.to_string())
        .arg("--max-image-resolution")
        .arg(render.dpi.max(DEFAULT_DPI).to_string());
    apply_environment(
        &mut command,
        native_environment(&profile, &engine.program_directory),
    );
    let (mut child, mut guard) = spawn_guarded(&mut command).await?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| EngineError::Failed("the document engine has no stdin".to_owned()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| EngineError::Failed("the document engine has no stdout".to_owned()))?;
    let mut reader = BufReader::new(stdout);
    let stderr_task = child.stderr.take().map(|stderr| {
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buffer = Vec::new();
            let mut line = [0u8; 4096];
            loop {
                match tokio::io::AsyncReadExt::read(&mut reader, &mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if buffer.len() < 64 * 1024 {
                            let take = n.min(64 * 1024 - buffer.len());
                            buffer.extend_from_slice(&line[..take]);
                        }
                    }
                }
            }
            buffer
        })
    });
    let result = async {
        write_deadline(&mut stdin, &input.bytes, deadline).await?;
        let ready = read_json_line(&mut reader, deadline).await?;
        if ready.get("ok").and_then(Value::as_bool) != Some(true) {
            let response: NativeResponse =
                serde_json::from_value(ready).unwrap_or(NativeResponse {
                    ok: false,
                    code: None,
                    error: None,
                    missing_fonts: None,
                });
            return Err(EngineError::from_native(&response, &[]));
        }
        if ready.get("kind").and_then(Value::as_str) != Some("ready") {
            return Err(EngineError::Failed(
                "the document engine did not announce a ready document".to_owned(),
            ));
        }
        let document_type = ready
            .get("documentType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut missing_fonts = missing_fonts_from_response(&ready);
        let tile_mode = ready.get("tileMode").and_then(Value::as_u64).unwrap_or(0) as u32;
        let regions = plan_regions(&document_type, &ready, render)?;
        let page_count = region_page_count(&document_type, &ready, &regions)?;
        let mut pictures = Vec::with_capacity(regions.len());
        for (index, region) in regions.iter().enumerate() {
            let canvas_width = (region.rect.width * region.scale).ceil() as u32;
            let canvas_height = (region.rect.height * region.scale).ceil() as u32;
            if canvas_width == 0
                || canvas_height == 0
                || canvas_width > MAX_TILE_DIMENSION
                || canvas_height > MAX_TILE_DIMENSION
                || canvas_width.saturating_mul(canvas_height) > MAX_TILE_PIXELS
            {
                return Err(EngineError::OutputTooLarge);
            }
            let twips_x = (region.page.x * 15.0).round() as i64;
            let twips_y = (region.page.y * 15.0).round() as i64;
            let twips_w = ((region.rect.width * 15.0).round() as i64).max(1);
            let twips_h = ((region.rect.height * 15.0).round() as i64).max(1);
            let x = ((region.rect.x * 15.0).round() as i64 + twips_x).max(0);
            let y = ((region.rect.y * 15.0).round() as i64 + twips_y).max(0);
            let index = index + 1;
            let command_line = format!(
                "P {index} {} {} {} {x} {y} {twips_w} {twips_h}\n",
                region.page.part, canvas_width, canvas_height,
            );
            write_deadline(&mut stdin, command_line.as_bytes(), deadline).await?;
            let painted = read_json_line(&mut reader, deadline).await?;
            if painted.get("ok").and_then(Value::as_bool) != Some(true) {
                let response: NativeResponse =
                    serde_json::from_value(painted).unwrap_or(NativeResponse {
                        ok: false,
                        code: None,
                        error: None,
                        missing_fonts: None,
                    });
                return Err(EngineError::from_native(&response, &[]));
            }
            if painted.get("kind").and_then(Value::as_str) != Some("paint") {
                return Err(EngineError::Failed(
                    "the document engine did not return a painted page".to_owned(),
                ));
            }
            if painted.get("index").and_then(Value::as_u64) != Some(index as u64)
                || painted.get("width").and_then(Value::as_u64) != Some(canvas_width as u64)
                || painted.get("height").and_then(Value::as_u64) != Some(canvas_height as u64)
            {
                return Err(EngineError::Failed(
                    "the document engine returned an inconsistent page".to_owned(),
                ));
            }
            let Some(tile_path) = painted.get("path").and_then(Value::as_str) else {
                return Err(EngineError::Failed(
                    "the document engine returned no page path".to_owned(),
                ));
            };
            let tile_path = bounded_tile_path(&canonical_scratch, Path::new(tile_path))?;
            let expected = (canvas_width as usize)
                .checked_mul(canvas_height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .ok_or(EngineError::OutputTooLarge)?;
            let raw = read_tile_file(&tile_path, expected, deadline).await?;
            let rgb = straighten_tile(&raw, canvas_width, canvas_height, tile_mode, region.rtl)?;
            let picture = crate::picture::encode_picture_owned(rgb, canvas_width, canvas_height)
                .map_err(|_| EngineError::OutputTooLarge)?;
            pictures.push(picture);
        }
        write_deadline(&mut stdin, b"DONE\n", deadline).await?;
        let done = read_json_line(&mut reader, deadline).await?;
        if done.get("ok").and_then(Value::as_bool) != Some(true)
            || done.get("kind").and_then(Value::as_str) != Some("done")
        {
            return Err(EngineError::Failed(
                "the document engine did not finish cleanly".to_owned(),
            ));
        }
        if let Some(fonts) = missing_fonts_from_response(&done) {
            missing_fonts = Some(fonts);
        }
        drop(stdin);
        // Keep the guard armed until stderr has closed and the child is
        // reaped: a descendant holding stderr is still part of the unreaped
        // process tree this guard may kill, and a stderr timeout is a real
        // operation failure rather than a successful render.
        let stderr = join_stderr(stderr_task, deadline).await?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let status = tokio::time::timeout(remaining.max(Duration::from_millis(1)), child.wait())
            .await
            .map_err(|_| EngineError::Timeout)?
            .map_err(|error| EngineError::Failed(format!("the document engine failed: {error}")))?;
        guard.disarm();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr);
            return Err(EngineError::Failed(if stderr.trim().is_empty() {
                format!("the document engine exited with {status}")
            } else {
                stderr.trim().to_owned()
            }));
        }
        let renderer = if document_type == "pdf" {
            "pdfium"
        } else {
            "libreoffice"
        };
        Ok(NativeRendered {
            pictures,
            page_count,
            renderer,
            missing_fonts,
        })
    }
    .await;
    // `guard` kills the process tree if `result` failed or this future was
    // cancelled before the child was reaped; a reaped child was disarmed above
    // so a recycled pid is never signalled.
    result
}

/// Reads one newline-terminated JSON answer under the operation deadline.
///
/// The line is accumulated in bounded chunks rather than through
/// `read_line`, which would grow without limit when a broken engine answers
/// with one enormous line.
async fn read_json_line(
    reader: &mut BufReader<ChildStdout>,
    deadline: Instant,
) -> Result<Value, EngineError> {
    let mut line: Vec<u8> = Vec::new();
    'chunks: loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(EngineError::Timeout);
        }
        let (consumed, newline, empty) = {
            let available = match tokio::time::timeout(remaining, reader.fill_buf()).await {
                Err(_) => return Err(EngineError::Timeout),
                Ok(Err(error)) => {
                    return Err(EngineError::Failed(format!(
                        "cannot read the document engine: {error}"
                    )));
                }
                Ok(Ok(available)) => available,
            };
            if available.is_empty() {
                (0, None, true)
            } else {
                match available.iter().position(|byte| *byte == b'\n') {
                    Some(position) => {
                        line.extend_from_slice(&available[..position]);
                        (position + 1, Some(position), false)
                    }
                    None => {
                        line.extend_from_slice(available);
                        (available.len(), None, false)
                    }
                }
            }
        };
        if empty {
            if line.is_empty() {
                return Err(EngineError::Failed(
                    "the document engine exited before answering".to_owned(),
                ));
            }
            break 'chunks;
        }
        reader.consume(consumed);
        if line.len() > MAX_ENGINE_LINE_BYTES {
            return Err(EngineError::OutputTooLarge);
        }
        if newline.is_some() {
            break 'chunks;
        }
    }
    let text = String::from_utf8_lossy(&line);
    serde_json::from_str(text.trim()).map_err(|error| {
        EngineError::Failed(format!(
            "the document engine returned invalid JSON: {error}"
        ))
    })
}

struct EnginePage {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    part: i32,
}

struct Rectangle {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

struct Region {
    page: EnginePage,
    rect: Rectangle,
    scale: f64,
    rtl: bool,
}

fn plan_regions(
    document_type: &str,
    ready: &Value,
    render: &RenderSpec,
) -> Result<Vec<Region>, EngineError> {
    let scale = f64::from(render.dpi) / 96.0;
    match document_type {
        "pdf" | "presentation" => {
            let pages = ready
                .get("pages")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    EngineError::InvalidDocument(
                        "the engine returned no page dimensions".to_owned(),
                    )
                })?;
            let engine_pages = pages
                .iter()
                .enumerate()
                .map(|(index, page)| {
                    let width = page.get("width").and_then(Value::as_f64).unwrap_or(-1.0);
                    let height = page.get("height").and_then(Value::as_f64).unwrap_or(-1.0);
                    if width < 1.0 || height < 1.0 {
                        return Err(EngineError::InvalidDocument(
                            "the engine returned invalid page dimensions".to_owned(),
                        ));
                    }
                    Ok(EnginePage {
                        x: 0.0,
                        y: 0.0,
                        width: width / 15.0,
                        height: height / 15.0,
                        part: index as i32,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            select_regions(&engine_pages, render.pages.as_deref(), scale)
        }
        "text" => {
            let rectangles = ready
                .get("writerRectangles")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    EngineError::InvalidDocument("the engine returned no Writer pages".to_owned())
                })?;
            let pages = writer_pages(rectangles)?;
            select_regions(&pages, render.pages.as_deref(), scale)
        }
        "spreadsheet" => {
            let sheets = ready
                .get("sheets")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    EngineError::InvalidDocument("the engine returned no worksheets".to_owned())
                })?;
            let mut all = Vec::new();
            for sheet in sheets {
                let part = sheet.get("part").and_then(Value::as_i64).unwrap_or(0) as i32;
                let info_text = sheet.get("info").and_then(Value::as_str).ok_or_else(|| {
                    EngineError::InvalidDocument(
                        "the engine returned no worksheet metadata".to_owned(),
                    )
                })?;
                let geometry_text =
                    sheet
                        .get("geometry")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            EngineError::InvalidDocument(
                                "the engine returned no worksheet geometry".to_owned(),
                            )
                        })?;
                let info = sheet_info(info_text)?;
                let geometry = sheet_geometry(geometry_text)?;
                all.push((part, info, geometry));
            }
            let visible_count = all.iter().filter(|(_, info, _)| info.visible).count();
            let chosen: Vec<_> = match render.sheet.as_deref() {
                Some(name) => all
                    .into_iter()
                    .filter(|(_, info, _)| info.name == name)
                    .collect(),
                None => all
                    .into_iter()
                    .filter(|(_, info, _)| info.visible)
                    .collect(),
            };
            if chosen.is_empty() {
                return Err(EngineError::InvalidDocument(
                    "the exact worksheet name does not exist or the workbook has no visible sheets"
                        .to_owned(),
                ));
            }
            if chosen.len() > MAX_RENDER_IMAGES {
                return Err(EngineError::OutputTooLarge);
            }
            let _ = visible_count;
            let mut regions = Vec::new();
            for (part, info, geometry) in chosen {
                let range = match render.range.as_deref() {
                    Some(range) => parse_cell_range(range)?,
                    None => CellRange {
                        first_column: 0,
                        first_row: 0,
                        last_column: info.last_column,
                        last_row: info.last_row,
                    },
                };
                let rectangle = sheet_range_rectangle(&geometry, &range, scale)?;
                let tiles = split_raster_rectangle(
                    &rectangle,
                    scale,
                    MAX_TILE_PIXELS,
                    MAX_TILE_DIMENSION,
                    MAX_RENDER_IMAGES.saturating_sub(regions.len()),
                )?;
                for tile in tiles {
                    regions.push(Region {
                        page: EnginePage {
                            x: 0.0,
                            y: 0.0,
                            width: rectangle.x + rectangle.width,
                            height: rectangle.y + rectangle.height,
                            part,
                        },
                        rect: tile,
                        scale,
                        rtl: info.rtl_layout,
                    });
                }
            }
            Ok(regions)
        }
        _ => Err(EngineError::InvalidDocument(
            "the engine returned an unsupported document type".to_owned(),
        )),
    }
}

fn region_page_count(
    document_type: &str,
    ready: &Value,
    regions: &[Region],
) -> Result<usize, EngineError> {
    let _ = regions;
    let count = match document_type {
        "pdf" | "presentation" => ready
            .get("pages")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        "text" => ready
            .get("writerRectangles")
            .and_then(Value::as_str)
            .map_or(0, |rectangles| {
                writer_pages(rectangles)
                    .map(|pages| pages.len())
                    .unwrap_or(0)
            }),
        "spreadsheet" => ready
            .get("sheets")
            .and_then(Value::as_array)
            .map_or(0, |sheets| {
                sheets
                    .iter()
                    .filter(|sheet| {
                        sheet
                            .get("info")
                            .and_then(Value::as_str)
                            .and_then(|info| sheet_info(info).ok())
                            .is_some_and(|info| info.visible)
                    })
                    .count()
            }),
        _ => 0,
    };
    if count == 0 {
        return Err(EngineError::InvalidDocument(
            "the document contains no renderable pages".to_owned(),
        ));
    }
    Ok(count)
}

fn select_regions(
    pages: &[EnginePage],
    requested: Option<&[u32]>,
    scale: f64,
) -> Result<Vec<Region>, EngineError> {
    let selected = select_pages(requested, pages.len(), MAX_RENDER_IMAGES)?;
    Ok(selected
        .into_iter()
        .map(|number| {
            let page = &pages[number as usize - 1];
            Region {
                page: EnginePage {
                    x: page.x,
                    y: page.y,
                    width: page.width,
                    height: page.height,
                    part: page.part,
                },
                rect: Rectangle {
                    x: 0.0,
                    y: 0.0,
                    width: page.width,
                    height: page.height,
                },
                scale,
                rtl: false,
            }
        })
        .collect())
}

fn writer_pages(rectangles: &str) -> Result<Vec<EnginePage>, EngineError> {
    let mut pages = Vec::new();
    for rectangle in rectangles.split(';') {
        let rectangle = rectangle.trim();
        if rectangle.is_empty() {
            continue;
        }
        let fields: Vec<&str> = rectangle.split(',').collect();
        if fields.len() != 4 {
            return Err(EngineError::InvalidDocument(
                "the engine returned invalid Writer page rectangles".to_owned(),
            ));
        }
        let values = fields
            .iter()
            .map(|field| field.trim().parse::<i64>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| EngineError::InvalidDocument("invalid page rectangle".to_owned()))?;
        let [x, y, width, height] = [values[0], values[1], values[2], values[3]];
        if [x, y, width, height]
            .iter()
            .any(|value| *value < 0 || *value > 2_147_483_647)
            || (width == 0) != (height == 0)
            || x + width > 2_147_483_647
            || y + height > 2_147_483_647
        {
            return Err(EngineError::InvalidDocument(
                "the engine returned invalid Writer page rectangles".to_owned(),
            ));
        }
        if width == 0 {
            continue;
        }
        pages.push(EnginePage {
            x: x as f64 / 15.0,
            y: y as f64 / 15.0,
            width: width as f64 / 15.0,
            height: height as f64 / 15.0,
            part: -1,
        });
    }
    if pages.is_empty() {
        return Err(EngineError::InvalidDocument(
            "the engine returned no document pages".to_owned(),
        ));
    }
    Ok(pages)
}

#[derive(Clone, Debug)]
struct SheetInfo {
    name: String,
    visible: bool,
    rtl_layout: bool,
    last_column: u32,
    last_row: u32,
}

fn sheet_info(value: &str) -> Result<SheetInfo, EngineError> {
    let info: Value = serde_json::from_str(value)
        .map_err(|_| EngineError::InvalidDocument("invalid worksheet metadata".to_owned()))?;
    let name = info
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| EngineError::InvalidDocument("invalid worksheet metadata".to_owned()))?
        .to_owned();
    let flag = |key: &str| -> Result<bool, EngineError> {
        match info.get(key) {
            Some(Value::Bool(value)) => Ok(*value),
            Some(Value::Number(number)) => Ok(number.as_u64() == Some(1)),
            _ => Err(EngineError::InvalidDocument(
                "invalid worksheet metadata".to_owned(),
            )),
        }
    };
    let last_column = info
        .get("lastcolumn")
        .and_then(Value::as_u64)
        .filter(|value| *value <= u64::from(MAX_COLUMN))
        .ok_or_else(|| EngineError::InvalidDocument("invalid worksheet metadata".to_owned()))?;
    let last_row = info
        .get("lastrow")
        .and_then(Value::as_u64)
        .filter(|value| *value <= u64::from(MAX_ROW))
        .ok_or_else(|| EngineError::InvalidDocument("invalid worksheet metadata".to_owned()))?;
    Ok(SheetInfo {
        name,
        visible: flag("visible")?,
        rtl_layout: flag("rtllayout")?,
        last_column: last_column as u32,
        last_row: last_row as u32,
    })
}

const MAX_COLUMN: u32 = 16_383;
const MAX_ROW: u32 = 1_048_575;

struct SheetGeometry {
    columns: AxisGeometry,
    rows: AxisGeometry,
}

struct AxisGeometry {
    sizes: String,
    hidden: String,
    filtered: String,
}

fn sheet_geometry(value: &str) -> Result<SheetGeometry, EngineError> {
    let geometry: Value = serde_json::from_str(value)
        .map_err(|_| EngineError::InvalidDocument("invalid worksheet geometry".to_owned()))?;
    let axis = |key: &str| -> Result<AxisGeometry, EngineError> {
        let axis = geometry
            .get(key)
            .ok_or_else(|| EngineError::InvalidDocument("invalid worksheet geometry".to_owned()))?;
        let text = |field: &str| -> Result<String, EngineError> {
            axis.get(field)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    EngineError::InvalidDocument("invalid worksheet geometry".to_owned())
                })
        };
        Ok(AxisGeometry {
            sizes: text("sizes")?,
            hidden: text("hidden")?,
            filtered: text("filtered")?,
        })
    };
    Ok(SheetGeometry {
        columns: axis("columns")?,
        rows: axis("rows")?,
    })
}

struct Span {
    end: u32,
    value: u32,
}

fn spans(encoded: &str, flags: bool, maximum: u32) -> Result<Vec<Span>, EngineError> {
    if encoded.len() > 33_554_432 {
        return Err(EngineError::InvalidDocument(
            "invalid worksheet geometry span encoding".to_owned(),
        ));
    }
    let tokens: Vec<&str> = encoded.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(EngineError::InvalidDocument(
            "invalid worksheet geometry span encoding".to_owned(),
        ));
    }
    let mut previous: i64 = -1;
    let mut flag_value = 0u32;
    let mut result = Vec::with_capacity(tokens.len());
    for (index, token) in tokens.iter().enumerate() {
        let fields: Vec<&str> = token.split(':').collect();
        let (value, end) = if flags && index > 0 {
            if fields.len() != 1 {
                return Err(EngineError::InvalidDocument(
                    "invalid worksheet flag span".to_owned(),
                ));
            }
            flag_value = 1 - flag_value;
            let end = fields[0].parse::<i64>().map_err(|_| {
                EngineError::InvalidDocument("invalid worksheet flag span".to_owned())
            })?;
            (flag_value, end)
        } else {
            if fields.len() != 2 {
                return Err(EngineError::InvalidDocument(
                    "invalid worksheet size span".to_owned(),
                ));
            }
            let value = fields[0].parse::<i64>().map_err(|_| {
                EngineError::InvalidDocument("invalid worksheet size span".to_owned())
            })?;
            let end = fields[1].parse::<i64>().map_err(|_| {
                EngineError::InvalidDocument("invalid worksheet size span".to_owned())
            })?;
            flag_value = value as u32;
            if !(0..=65_535).contains(&value) {
                return Err(EngineError::InvalidDocument(
                    "invalid worksheet size span".to_owned(),
                ));
            }
            (value as u32, end)
        };
        if end <= previous || end > i64::from(maximum) {
            return Err(EngineError::InvalidDocument(
                "invalid worksheet geometry span".to_owned(),
            ));
        }
        previous = end;
        result.push(Span {
            end: end as u32,
            value,
        });
    }
    if previous != i64::from(maximum) {
        return Err(EngineError::InvalidDocument(
            "worksheet geometry does not cover the complete dimension".to_owned(),
        ));
    }
    Ok(result)
}

fn dimension(
    data: &AxisGeometry,
    first: u32,
    last: u32,
    maximum: u32,
    scale: f64,
) -> Result<(f64, f64), EngineError> {
    let sizes = spans(&data.sizes, false, maximum)?;
    let hidden = spans(&data.hidden, true, maximum)?;
    let filtered = spans(&data.filtered, true, maximum)?;
    let mut position = 0.0f64;
    let mut start = 0.0f64;
    let mut index = 0u32;
    let mut si = 0usize;
    let mut hi = 0usize;
    let mut fi = 0usize;
    while index <= last {
        let size = sizes.get(si).ok_or_else(|| {
            EngineError::InvalidDocument("worksheet geometry is incomplete".to_owned())
        })?;
        let hide = hidden.get(hi).ok_or_else(|| {
            EngineError::InvalidDocument("worksheet geometry is incomplete".to_owned())
        })?;
        let filter = filtered.get(fi).ok_or_else(|| {
            EngineError::InvalidDocument("worksheet geometry is incomplete".to_owned())
        })?;
        let mut end = size.end.min(hide.end).min(filter.end).min(last);
        if index < first {
            end = end.min(first - 1);
        }
        let pixels = if hide.value != 0 || filter.value != 0 || size.value == 0 {
            0.0
        } else {
            ((f64::from(size.value) * scale / 15.0).floor()).max(1.0)
        };
        if index == first {
            start = position;
        }
        position += f64::from(end - index + 1) * pixels;
        index = end + 1;
        if index > size.end {
            si += 1;
        }
        if index > hide.end {
            hi += 1;
        }
        if index > filter.end {
            fi += 1;
        }
    }
    Ok((start / scale, (position - start) / scale))
}

#[derive(Clone, Copy)]
struct CellRange {
    first_column: u32,
    first_row: u32,
    last_column: u32,
    last_row: u32,
}

fn parse_cell_range(value: &str) -> Result<CellRange, EngineError> {
    let trimmed = value.trim();
    let mut parts = trimmed.split(':');
    let first = parts.next().ok_or_else(|| {
        EngineError::InvalidRequest("range must be an A1 cell or rectangle".to_owned())
    })?;
    let last = parts.next();
    if parts.next().is_some() {
        return Err(EngineError::InvalidRequest(
            "range must be an A1 cell or rectangle".to_owned(),
        ));
    }
    let parse_cell = |cell: &str| -> Result<(u32, u32), EngineError> {
        let cell = cell.trim().trim_start_matches('$');
        let mut letters = String::new();
        let mut digits = String::new();
        let mut in_digits = false;
        for ch in cell.chars() {
            if ch == '$' {
                continue;
            }
            if ch.is_ascii_alphabetic() && !in_digits {
                letters.push(ch.to_ascii_uppercase());
            } else if ch.is_ascii_digit() {
                in_digits = true;
                digits.push(ch);
            } else {
                return Err(EngineError::InvalidRequest(
                    "range must be an A1 cell or rectangle without a sheet prefix".to_owned(),
                ));
            }
        }
        if letters.is_empty()
            || letters.len() > 3
            || digits.is_empty()
            || digits.len() > 7
            || digits.starts_with('0')
        {
            return Err(EngineError::InvalidRequest(
                "range must be an A1 cell or rectangle without a sheet prefix".to_owned(),
            ));
        }
        let column = letters
            .bytes()
            .fold(0u32, |sum, byte| sum * 26 + u32::from(byte - b'A' + 1))
            - 1;
        let row = digits.parse::<u32>().map_err(|_| {
            EngineError::InvalidRequest("range is not a valid A1 address".to_owned())
        })? - 1;
        Ok((column, row))
    };
    let (first_column, first_row) = parse_cell(first)?;
    let (last_column, last_row) = match last {
        Some(last) => parse_cell(last)?,
        None => (first_column, first_row),
    };
    if last_column < first_column
        || last_row < first_row
        || last_column > MAX_COLUMN
        || last_row > MAX_ROW
    {
        return Err(EngineError::InvalidRequest(
            "range exceeds Calc worksheet bounds or has reversed endpoints".to_owned(),
        ));
    }
    Ok(CellRange {
        first_column,
        first_row,
        last_column,
        last_row,
    })
}

fn sheet_range_rectangle(
    geometry: &SheetGeometry,
    range: &CellRange,
    scale: f64,
) -> Result<Rectangle, EngineError> {
    if !(scale.is_finite() && scale > 0.0 && scale <= 16.0) {
        return Err(EngineError::InvalidRequest(
            "invalid worksheet raster scale".to_owned(),
        ));
    }
    let (x, width) = dimension(
        &geometry.columns,
        range.first_column,
        range.last_column,
        MAX_COLUMN,
        scale,
    )?;
    let (y, height) = dimension(
        &geometry.rows,
        range.first_row,
        range.last_row,
        MAX_ROW,
        scale,
    )?;
    if width <= 0.0 || height <= 0.0 {
        return Err(EngineError::InvalidDocument(
            "the selected worksheet range is entirely hidden or filtered".to_owned(),
        ));
    }
    if [x, y, width, height, x + width, y + height]
        .iter()
        .any(|value| !value.is_finite() || value * 15.0 > 2_147_483_647.0)
    {
        return Err(EngineError::InvalidRequest(
            "the selected worksheet range exceeds the supported coordinate range".to_owned(),
        ));
    }
    Ok(Rectangle {
        x,
        y,
        width,
        height,
    })
}

fn split_raster_rectangle(
    rectangle: &Rectangle,
    scale: f64,
    max_pixels: u32,
    max_dimension: u32,
    max_tiles: usize,
) -> Result<Vec<Rectangle>, EngineError> {
    let Rectangle {
        x,
        y,
        width,
        height,
    } = *rectangle;
    if ![x, y, width, height, scale]
        .iter()
        .all(|value| value.is_finite())
        || x < 0.0
        || y < 0.0
        || width <= 0.0
        || height <= 0.0
        || scale <= 0.0
        || max_pixels == 0
        || max_pixels > MAX_TILE_PIXELS
        || max_dimension == 0
    {
        return Err(EngineError::InvalidRequest(
            "invalid raster splitting limits or rectangle".to_owned(),
        ));
    }
    let pixel_width = (width * scale - 1e-9).ceil();
    let pixel_height = (height * scale - 1e-9).ceil();
    if !pixel_width.is_finite()
        || !pixel_height.is_finite()
        || pixel_width < 1.0
        || pixel_height < 1.0
        || pixel_width > f64::from(u32::MAX)
        || pixel_height > f64::from(u32::MAX)
    {
        return Err(EngineError::OutputTooLarge);
    }
    let pixel_width = pixel_width as u64;
    let pixel_height = pixel_height as u64;
    let mut tile_width = pixel_width.min(u64::from(max_dimension));
    let mut tile_height = pixel_height.min(u64::from(max_dimension));
    if tile_width * tile_height > u64::from(max_pixels) {
        let side = (u64::from(max_pixels) as f64).sqrt().floor() as u64;
        if tile_width <= side {
            tile_height = u64::from(max_pixels) / tile_width;
        } else if tile_height <= side {
            tile_width = u64::from(max_pixels) / tile_height;
        } else {
            tile_width = side;
            tile_height = (u64::from(max_pixels) / tile_width).min(tile_height);
        }
    }
    if tile_width == 0 || tile_height == 0 {
        return Err(EngineError::OutputTooLarge);
    }
    let columns = pixel_width.div_ceil(tile_width);
    let rows = pixel_height.div_ceil(tile_height);
    if columns.saturating_mul(rows) > max_tiles as u64 {
        return Err(EngineError::OutputTooLarge);
    }
    let mut result = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let left = (column * tile_width) as f64 / scale;
            let top = (row * tile_height) as f64 / scale;
            result.push(Rectangle {
                x: x + left,
                y: y + top,
                width: (tile_width as f64 / scale).min(width - left),
                height: (tile_height as f64 / scale).min(height - top),
            });
        }
    }
    Ok(result)
}

/// Converts the engine's tile pixels to straight RGB and undoes Calc's RTL
/// transport mirroring.
fn straighten_tile(
    raw: &[u8],
    width: u32,
    height: u32,
    tile_mode: u32,
    rtl: bool,
) -> Result<Vec<u8>, EngineError> {
    if tile_mode > 1 || !raw.len().is_multiple_of(4) {
        return Err(EngineError::Failed(
            "the document engine returned an unsupported tile pixel format".to_owned(),
        ));
    }
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or(EngineError::OutputTooLarge)?;
    let mut straight = vec![0u8; pixels * 4];
    for (index, source) in raw.as_chunks::<4>().0.iter().enumerate() {
        let offset = index * 4;
        if tile_mode == 1 {
            let alpha = u32::from(source[3]);
            let multiplier = if alpha == 0 {
                0.0
            } else {
                255.0 / f64::from(alpha)
            };
            straight[offset] = (f64::from(source[2]) * multiplier)
                .round()
                .clamp(0.0, 255.0) as u8;
            straight[offset + 1] = (f64::from(source[1]) * multiplier)
                .round()
                .clamp(0.0, 255.0) as u8;
            straight[offset + 2] = (f64::from(source[0]) * multiplier)
                .round()
                .clamp(0.0, 255.0) as u8;
            straight[offset + 3] = source[3];
        } else {
            straight[offset..offset + 4].copy_from_slice(source);
        }
    }
    if rtl {
        let row_bytes = width as usize * 4;
        for row in 0..height as usize {
            let start = row * row_bytes;
            for column in 0..(width as usize / 2) {
                let left = start + column * 4;
                let right = start + (width as usize - 1 - column) * 4;
                for channel in 0..4 {
                    straight.swap(left + channel, right + channel);
                }
            }
        }
    }
    let mut rgb = Vec::with_capacity(pixels * 3);
    for pixel in straight.as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }
    Ok(rgb)
}

async fn poppler_page_count(
    tools: &PopplerTools,
    pdf: &[u8],
    deadline: Instant,
) -> Result<usize, EngineError> {
    let mut command = Command::new(&tools.pdfinfo);
    command.arg("-");
    let output = run_process(command, pdf.to_vec(), deadline).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::InvalidDocument(if stderr.trim().is_empty() {
            "the PDF could not be read".to_owned()
        } else {
            stderr.trim().to_owned()
        }));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let pages = text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("Pages:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|pages| *pages > 0)
        .ok_or_else(|| EngineError::InvalidDocument("the PDF reported no pages".to_owned()))?;
    Ok(pages)
}

async fn render_pdf_page(
    tools: &PopplerTools,
    pdf: &[u8],
    dpi: u32,
    page: u32,
    deadline: Instant,
) -> Result<Picture, EngineError> {
    let (width_pt, height_pt) = pdf_page_size(tools, pdf, page, deadline).await?;
    let width = (width_pt / 72.0 * f64::from(dpi)).ceil();
    let height = (height_pt / 72.0 * f64::from(dpi)).ceil();
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || width > f64::from(MAX_TILE_DIMENSION)
        || height > f64::from(MAX_TILE_DIMENSION)
        || width * height > f64::from(MAX_TILE_PIXELS)
    {
        return Err(EngineError::OutputTooLarge);
    }
    let mut command = Command::new(&tools.pdftoppm);
    command
        .arg("-png")
        .arg("-cropbox")
        .arg("-r")
        .arg(dpi.to_string())
        .arg("-f")
        .arg(page.to_string())
        .arg("-l")
        .arg(page.to_string())
        .arg("-singlefile")
        .arg("-");
    let output = run_process(command, pdf.to_vec(), deadline).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::Failed(if stderr.trim().is_empty() {
            "Poppler could not render the page".to_owned()
        } else {
            stderr.trim().to_owned()
        }));
    }
    crate::picture::encode_image(&output.stdout, PictureFormat::Png).map_err(|error| {
        if error.contains("larger than") {
            EngineError::OutputTooLarge
        } else {
            EngineError::Failed(format!("the rendered page is not a valid image: {error}"))
        }
    })
}

async fn pdf_page_size(
    tools: &PopplerTools,
    pdf: &[u8],
    page: u32,
    deadline: Instant,
) -> Result<(f64, f64), EngineError> {
    let mut command = Command::new(&tools.pdfinfo);
    command
        .arg("-f")
        .arg(page.to_string())
        .arg("-l")
        .arg(page.to_string())
        .arg("-");
    let output = run_process(command, pdf.to_vec(), deadline).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::InvalidDocument(if stderr.trim().is_empty() {
            "the PDF page size could not be read".to_owned()
        } else {
            stderr.trim().to_owned()
        }));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let Some(value) = line.trim().strip_prefix("Page size:") else {
            continue;
        };
        let mut numbers = value
            .split_whitespace()
            .filter_map(|part| part.parse::<f64>().ok());
        if let (Some(width), Some(height)) = (numbers.next(), numbers.next())
            && width > 0.0
            && height > 0.0
        {
            return Ok((width, height));
        }
    }
    Err(EngineError::InvalidDocument(
        "the PDF page size could not be read".to_owned(),
    ))
}

async fn poppler_render_page(
    tools: &PopplerTools,
    pdf: &[u8],
    dpi: u32,
    page: u32,
    deadline: Instant,
) -> Result<Picture, EngineError> {
    render_pdf_page(tools, pdf, dpi, page, deadline).await
}

async fn pdf_page_count_from_bytes(bytes: &[u8], deadline: Instant) -> Option<u32> {
    let tools = poppler_tools()?;
    poppler_page_count(&tools, bytes, deadline)
        .await
        .ok()
        .and_then(|count| u32::try_from(count).ok())
}

async fn soffice_convert(
    soffice: &Path,
    input: &InputDocument,
    format: &str,
    sheet: Option<&str>,
    recalculate: bool,
    deadline: Instant,
) -> Result<Vec<u8>, EngineError> {
    if sheet.is_some() {
        return Err(EngineError::InvalidRequest(
            "worksheet selection requires the managed document engine on this Computer".to_owned(),
        ));
    }
    let temp = tempfile::Builder::new()
        .prefix("neha-soffice-")
        .tempdir()
        .map_err(|error| {
            EngineError::Failed(format!("cannot make a conversion directory: {error}"))
        })?;
    let profile = temp.path().join("profile");
    let outdir = temp.path().join("out");
    std::fs::create_dir_all(&profile)
        .and_then(|()| std::fs::create_dir_all(&outdir))
        .map_err(|error| {
            EngineError::Failed(format!("cannot make a conversion directory: {error}"))
        })?;
    if recalculate {
        let recalc_profile = profile.clone();
        run_blocking_io(deadline, move || write_recalc_profile(&recalc_profile)).await?;
    }
    // Never hand the workspace's original path to a sandbox-less soffice: a
    // link swapped after the read could redirect it, and its lock files would
    // land in the user's directory. Write the verified bytes into this private
    // conversion directory.
    let input_path = temp.path().join(format!("input.{}", input.extension));
    {
        let path = input_path.clone();
        let bytes = input.bytes.clone();
        run_blocking_io(deadline, move || {
            std::fs::write(&path, bytes).map_err(|error| {
                EngineError::Failed(format!("cannot write the conversion input: {error}"))
            })
        })
        .await?;
    }
    let mut command = Command::new(soffice);
    command
        .arg("--headless")
        .arg("--norestore")
        .arg("--nofirststartwizard")
        .arg(format!("-env:UserInstallation={}", file_url(&profile)))
        .arg("--convert-to")
        .arg(format)
        .arg("--outdir")
        .arg(&outdir)
        .arg(&input_path);
    let mut env = Vec::new();
    const KEYS: &[&str] = &[
        "PATH",
        "LANG",
        "LC_ALL",
        "TZ",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
    ];
    for key in KEYS {
        if let Some(value) = std::env::var_os(key) {
            env.push((OsString::from(key), value));
        }
    }
    env.push(("HOME".into(), profile.as_os_str().to_owned()));
    env.push(("USERPROFILE".into(), profile.as_os_str().to_owned()));
    env.push(("TMPDIR".into(), profile.as_os_str().to_owned()));
    env.push(("TMP".into(), profile.as_os_str().to_owned()));
    env.push(("TEMP".into(), profile.as_os_str().to_owned()));
    env.push(("SAL_DISABLE_PRINTERLIST".into(), "1".into()));
    env.push(("SAL_DISABLE_DEFAULTPRINTER".into(), "1".into()));
    apply_environment(&mut command, env);
    let output = run_process(command, Vec::new(), deadline).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::Failed(if stderr.trim().is_empty() {
            format!("LibreOffice exited with {}", output.status)
        } else {
            stderr.trim().to_owned()
        }));
    }
    let list_dir = outdir.clone();
    let file = run_blocking_io(deadline, move || -> Result<PathBuf, EngineError> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&list_dir)
            .map_err(|error| {
                EngineError::Failed(format!("cannot read the conversion output: {error}"))
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        files
            .into_iter()
            .next()
            .ok_or_else(|| EngineError::Failed("LibreOffice produced no output file".to_owned()))
    })
    .await?;
    let bytes = read_output_file(&file, deadline).await?;
    validate_output_format(format, &bytes)?;
    Ok(bytes)
}

/// Runs one bounded filesystem step off the async thread under the shared
/// operation deadline. A timed-out blocking read is bounded in size and ends
/// on its own; the caller returns Timeout immediately.
async fn run_blocking_io<T, F>(deadline: Instant, task: F) -> Result<T, EngineError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, EngineError> + Send + 'static,
{
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(EngineError::Timeout);
    }
    match tokio::time::timeout(remaining, tokio::task::spawn_blocking(task)).await {
        Err(_) => Err(EngineError::Timeout),
        Ok(Err(_)) => Err(EngineError::Failed("a document I/O task failed".to_owned())),
        Ok(Ok(result)) => result,
    }
}

/// Reads one engine output file on a blocking thread under the shared
/// deadline, with the same 100 MiB bound as the process output path.
async fn read_output_file(path: &Path, deadline: Instant) -> Result<Vec<u8>, EngineError> {
    let path = path.to_path_buf();
    run_blocking_io(deadline, move || -> Result<Vec<u8>, EngineError> {
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| {
            EngineError::Failed("the document engine produced no output".to_owned())
        })?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(EngineError::Failed(
                "the document engine produced no regular output file".to_owned(),
            ));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .map_err(|_| EngineError::Failed("the document engine produced no output".to_owned()))?
            .take(MAX_OUTPUT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                EngineError::Failed(format!("cannot read the document engine output: {error}"))
            })?;
        if bytes.len() > MAX_OUTPUT_BYTES {
            return Err(EngineError::OutputTooLarge);
        }
        Ok(bytes)
    })
    .await
}

/// Reads a painted tile off the async thread, bounded by its expected raw
/// RGBA size, under the same operation deadline as the child's paint command.
async fn read_tile_file(
    path: &Path,
    expected: usize,
    deadline: Instant,
) -> Result<Vec<u8>, EngineError> {
    let path = path.to_path_buf();
    run_blocking_io(deadline, move || -> Result<Vec<u8>, EngineError> {
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
            EngineError::Failed(format!("cannot inspect the painted page: {error}"))
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(EngineError::Failed(
                "the document engine returned a page that is not a regular file".to_owned(),
            ));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .map_err(|error| EngineError::Failed(format!("cannot read the painted page: {error}")))?
            .take(expected as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                EngineError::Failed(format!("cannot read the painted page: {error}"))
            })?;
        if bytes.len() > expected {
            return Err(EngineError::OutputTooLarge);
        }
        if bytes.len() != expected {
            return Err(EngineError::Failed(
                "the document engine returned an incomplete page".to_owned(),
            ));
        }
        Ok(bytes)
    })
    .await
}

/// Forces the system LibreOffice profile to recalculate both OOXML and ODF
/// formula caches instead of trusting existing `<v>` values.
fn write_recalc_profile(profile: &Path) -> Result<(), EngineError> {
    let user = profile.join("user");
    std::fs::create_dir_all(&user).map_err(|error| {
        EngineError::Failed(format!("cannot make the LibreOffice profile: {error}"))
    })?;
    let xcu = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
 <item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="OOXMLRecalcMode" oor:op="fuse"><value>0</value></prop></item>
 <item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="ODFRecalcMode" oor:op="fuse"><value>0</value></prop></item>
</oor:items>
"#;
    std::fs::write(user.join("registrymodifications.xcu"), xcu).map_err(|error| {
        EngineError::Failed(format!(
            "cannot write the LibreOffice recalculation profile: {error}"
        ))
    })
}

fn validate_output_format(format: &str, bytes: &[u8]) -> Result<(), EngineError> {
    let valid = match format {
        "pdf" => bytes.starts_with(b"%PDF-"),
        "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" => bytes.starts_with(b"PK\x03\x04"),
        "csv" | "txt" => !bytes.contains(&0),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(EngineError::Failed(format!(
            "the converted file is not a valid {format} document"
        )))
    }
}

/// Returns a `file://` URL for one absolute path on either path style.
///
/// Windows verbatim prefixes (`\\?\`) are stripped before encoding, and
/// every byte outside the RFC 3986 path-safe set is percent-encoded, so
/// spaces, CJK user names, `#`, `%`, and `?` survive `-env:UserInstallation`.
fn file_url(path: &Path) -> String {
    let raw = path.to_string_lossy();
    // A verbatim UNC path (`\\?\UNC\server\share`) names the same share as
    // its ordinary UNC spelling; strip that prefix before turning it into a
    // `file://server/share` URL. Other verbatim paths keep their drive letter.
    let raw = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
    };
    let normalized = raw.replace('\\', "/");
    let (prefix, file) = if let Some(unc) = normalized.strip_prefix("//") {
        ("file://", unc.to_owned())
    } else if normalized.starts_with('/') {
        ("file://", normalized)
    } else {
        ("file:///", normalized)
    };
    let mut encoded = String::with_capacity(file.len() + 8);
    for byte in file.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':') {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    format!("{prefix}{encoded}")
}

/// Rejects an OOXML or OpenDocument archive whose directory exceeds the
/// bounded entry count or uncompressed size.
fn validate_archive(bytes: &[u8]) -> Result<(), &'static str> {
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const CENTRAL: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    if bytes.len() < 22 {
        return Err("the archive is too short");
    }
    let search_start = bytes.len().saturating_sub(22 + 65_535);
    let mut position = bytes.len() - 22;
    let eocd = loop {
        if bytes[position..position + 4] == EOCD {
            break position;
        }
        if position == search_start {
            return Err("the archive has no central directory");
        }
        position -= 1;
    };
    let entries = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let comment_len = u16::from_le_bytes([bytes[eocd + 20], bytes[eocd + 21]]) as usize;
    if eocd + 22 + comment_len != bytes.len() {
        return Err("the archive has trailing bytes after its directory");
    }
    let directory_size =
        u32::from_le_bytes(bytes[eocd + 12..eocd + 16].try_into().unwrap()) as usize;
    let directory_offset =
        u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    if entries == 0xFFFF || directory_size == 0xFFFF_FFFF || directory_offset == 0xFFFF_FFFF {
        return Err("ZIP64 archives are not accepted");
    }
    if entries == 0 || entries > MAX_ARCHIVE_ENTRIES {
        return Err("the archive has too many entries");
    }
    let Some(directory_end) = directory_offset.checked_add(directory_size) else {
        return Err("the central directory is invalid");
    };
    if directory_end > bytes.len() {
        return Err("the central directory is invalid");
    }
    let mut cursor = directory_offset;
    let mut uncompressed = 0u64;
    let mut count = 0usize;
    while cursor < directory_end {
        if cursor + 46 > directory_end || bytes[cursor..cursor + 4] != CENTRAL {
            return Err("the central directory is invalid");
        }
        let compressed = u32::from_le_bytes(bytes[cursor + 20..cursor + 24].try_into().unwrap());
        let size = u32::from_le_bytes(bytes[cursor + 24..cursor + 28].try_into().unwrap());
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        if size == 0xFFFF_FFFF || compressed == 0xFFFF_FFFF {
            return Err("ZIP64 archives are not accepted");
        }
        uncompressed += u64::from(size);
        if uncompressed > MAX_ARCHIVE_BYTES {
            return Err("the archive expands beyond the size limit");
        }
        let step = 46usize
            .checked_add(name_len)
            .and_then(|value| value.checked_add(extra_len))
            .and_then(|value| value.checked_add(comment_len))
            .ok_or("the central directory is invalid")?;
        let Some(next) = cursor.checked_add(step) else {
            return Err("the central directory is invalid");
        };
        if next > directory_end || cursor + 46 + name_len > directory_end {
            return Err("the central directory is invalid");
        }
        let name = &bytes[cursor + 46..cursor + 46 + name_len];
        if !archive_member_is_safe(name) {
            return Err("the archive names an unsafe member");
        }
        cursor = next;
        count += 1;
    }
    if count != entries {
        return Err("the central directory entry count does not match");
    }
    Ok(())
}

async fn missing_fonts_for(
    input: &InputDocument,
    extra: Option<Vec<String>>,
    deadline: Instant,
) -> Result<Vec<String>, EngineError> {
    // A managed-engine report is authoritative: it knows the fonts actually
    // used while loading, whereas the XML scan can only guess from every font
    // table and theme in the package. Only the system-soffice path falls back
    // to the bounded XML scan.
    if let Some(extra) = extra {
        return Ok(normalize_fonts(extra));
    }
    if !is_archive_extension(&input.extension) {
        return Ok(Vec::new());
    }
    let bytes = input.bytes.clone();
    let extension = input.extension.clone();
    let fonts = tokio::task::spawn_blocking(move || archive_fonts(&bytes, &extension))
        .await
        .unwrap_or_default();
    if fonts.is_empty() {
        return Ok(Vec::new());
    }
    // `fc-list` is an optional diagnostic probe, but it still runs as a child
    // process on this operation's deadline and is killed with its process
    // tree on timeout. Its absence or ordinary failure only suppresses the
    // inferred font list; a timeout fails the operation rather than extending
    // it past the shared budget.
    let Some(installed) = installed_fonts(deadline).await? else {
        return Ok(Vec::new());
    };
    let mut missing = Vec::new();
    for font in fonts {
        if !installed.contains(&font.to_lowercase()) {
            missing.push(font);
        }
    }
    Ok(normalize_fonts(missing))
}

async fn installed_fonts(
    deadline: Instant,
) -> Result<Option<std::collections::HashSet<String>>, EngineError> {
    let Some(fc_list) = find_on_path(&["fc-list"]) else {
        return Ok(None);
    };
    let mut command = Command::new(fc_list);
    command.arg("--format=%{family}\n");
    let output = match run_process_bounded(command, Vec::new(), deadline, MAX_FONT_LIST_BYTES).await
    {
        Ok(output) => output,
        Err(EngineError::Timeout) => return Err(EngineError::Timeout),
        Err(_) => return Ok(None),
    };
    if !output.status.success() {
        return Ok(None);
    }
    let mut fonts = std::collections::HashSet::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        for name in line.split(',') {
            let name = name.trim().to_lowercase();
            if !name.is_empty() {
                fonts.insert(name);
            }
        }
    }
    Ok((!fonts.is_empty()).then_some(fonts))
}

fn missing_fonts_from_response(response: &Value) -> Option<Vec<String>> {
    response
        .get("missingFonts")
        .and_then(Value::as_array)
        .map(|fonts| {
            fonts
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
}

fn normalize_fonts(fonts: Vec<String>) -> Vec<String> {
    let mut unique = std::collections::BTreeMap::new();
    for font in fonts {
        let trimmed = font.trim();
        if trimmed.is_empty() {
            continue;
        }
        unique
            .entry(trimmed.to_lowercase())
            .or_insert_with(|| trimmed.to_owned());
    }
    unique.into_values().collect()
}

struct ArchiveEntry {
    name: String,
    method: u16,
    compressed_size: usize,
    uncompressed_size: usize,
    local_offset: usize,
}

/// Rejects member names that can change directory when interpreted by a
/// POSIX or Windows extractor: absolute/UNC roots, drive letters, backslashes,
/// NUL bytes, and parent-directory components. The document engine only reads
/// selected XML entries, but an archive is validated before any engine sees
/// it, so a path that one platform would extract outside the target must be
/// refused on every platform.
fn archive_member_is_safe(name: &[u8]) -> bool {
    !name.is_empty()
        && !name.iter().any(|byte| *byte == b'\\' || *byte == 0)
        && name[0] != b'/'
        && !(name.len() >= 2 && name[1] == b':' && name[0].is_ascii_alphabetic())
        && !name.split(|byte| *byte == b'/').any(|part| part == b"..")
}

fn archive_entries(bytes: &[u8]) -> Result<Vec<ArchiveEntry>, &'static str> {
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const CENTRAL: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    if bytes.len() < 22 {
        return Err("the archive is too short");
    }
    let search_start = bytes.len().saturating_sub(22 + 65_535);
    let mut position = bytes.len() - 22;
    let eocd = loop {
        if bytes[position..position + 4] == EOCD {
            break position;
        }
        if position == search_start {
            return Err("the archive has no central directory");
        }
        position -= 1;
    };
    let entries = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let comment_len = u16::from_le_bytes([bytes[eocd + 20], bytes[eocd + 21]]) as usize;
    if eocd + 22 + comment_len != bytes.len() {
        return Err("the archive has trailing bytes after its directory");
    }
    let directory_size =
        u32::from_le_bytes(bytes[eocd + 12..eocd + 16].try_into().unwrap()) as usize;
    let directory_offset =
        u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    if entries == 0xFFFF || directory_size == 0xFFFF_FFFF || directory_offset == 0xFFFF_FFFF {
        return Err("ZIP64 archives are not accepted");
    }
    if entries == 0 || entries > MAX_ARCHIVE_ENTRIES {
        return Err("the archive has too many entries");
    }
    let directory_end = directory_offset
        .checked_add(directory_size)
        .ok_or("the central directory is invalid")?;
    if directory_end > bytes.len() {
        return Err("the central directory is invalid");
    }
    let mut cursor = directory_offset;
    let mut uncompressed_total = 0u64;
    let mut result = Vec::with_capacity(entries);
    while cursor < directory_end {
        if cursor + 46 > directory_end || bytes[cursor..cursor + 4] != CENTRAL {
            return Err("the central directory is invalid");
        }
        let method = u16::from_le_bytes([bytes[cursor + 10], bytes[cursor + 11]]);
        let compressed_size =
            u32::from_le_bytes(bytes[cursor + 20..cursor + 24].try_into().unwrap());
        let uncompressed_size =
            u32::from_le_bytes(bytes[cursor + 24..cursor + 28].try_into().unwrap());
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let local_offset = u32::from_le_bytes(bytes[cursor + 42..cursor + 46].try_into().unwrap());
        if uncompressed_size == 0xFFFF_FFFF || compressed_size == 0xFFFF_FFFF {
            return Err("ZIP64 archives are not accepted");
        }
        uncompressed_total += u64::from(uncompressed_size);
        if uncompressed_total > MAX_ARCHIVE_BYTES {
            return Err("the archive expands beyond the size limit");
        }
        let step = 46usize
            .checked_add(name_len)
            .and_then(|value| value.checked_add(extra_len))
            .and_then(|value| value.checked_add(comment_len))
            .ok_or("the central directory is invalid")?;
        let next = cursor
            .checked_add(step)
            .ok_or("the central directory is invalid")?;
        if next > directory_end || cursor + 46 + name_len > directory_end {
            return Err("the central directory is invalid");
        }
        let name_bytes = &bytes[cursor + 46..cursor + 46 + name_len];
        if !archive_member_is_safe(name_bytes) {
            return Err("the archive names an unsafe member");
        }
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        result.push(ArchiveEntry {
            name,
            method,
            compressed_size: compressed_size as usize,
            uncompressed_size: uncompressed_size as usize,
            local_offset: local_offset as usize,
        });
        cursor = next;
    }
    if result.len() != entries {
        return Err("the central directory entry count does not match");
    }
    Ok(result)
}

fn read_archive_entry(bytes: &[u8], entry: &ArchiveEntry) -> Option<Vec<u8>> {
    if entry.uncompressed_size == 0 || entry.uncompressed_size > 4 * 1024 * 1024 {
        return None;
    }
    let offset = entry.local_offset;
    if offset.checked_add(30)? > bytes.len() || bytes[offset..offset + 4] != *b"PK\x03\x04" {
        return None;
    }
    let name_len = u16::from_le_bytes([bytes[offset + 26], bytes[offset + 27]]) as usize;
    let extra_len = u16::from_le_bytes([bytes[offset + 28], bytes[offset + 29]]) as usize;
    let data_start = offset
        .checked_add(30)?
        .checked_add(name_len)?
        .checked_add(extra_len)?;
    let data_end = data_start.checked_add(entry.compressed_size)?;
    if data_end > bytes.len() {
        return None;
    }
    let compressed = &bytes[data_start..data_end];
    let data = match entry.method {
        0 => compressed.to_vec(),
        8 => {
            let decoder = flate2::read::DeflateDecoder::new(compressed);
            let mut data = Vec::new();
            decoder
                .take(entry.uncompressed_size as u64 + 1)
                .read_to_end(&mut data)
                .ok()?;
            data
        }
        _ => return None,
    };
    (data.len() == entry.uncompressed_size).then_some(data)
}

fn archive_fonts(bytes: &[u8], _extension: &str) -> Vec<String> {
    let Ok(entries) = archive_entries(bytes) else {
        return Vec::new();
    };
    let mut fonts = std::collections::BTreeSet::new();
    let mut scanned = 0usize;
    let mut decompressed_total = 0usize;
    for entry in entries {
        let name = entry.name.to_ascii_lowercase();
        if !name.ends_with(".xml") || name.contains("/theme/") {
            continue;
        }
        if scanned >= 64 || decompressed_total >= 32 * 1024 * 1024 {
            break;
        }
        scanned += 1;
        decompressed_total += entry.uncompressed_size;
        let Some(data) = read_archive_entry(bytes, &entry) else {
            continue;
        };
        extract_fonts_from_xml(&String::from_utf8_lossy(&data), &mut fonts);
    }
    fonts.into_iter().collect()
}

fn extract_fonts_from_xml(xml: &str, fonts: &mut std::collections::BTreeSet<String>) {
    const KEYS: &[&str] = &[
        "w:ascii=",
        "w:hAnsi=",
        "w:eastAsia=",
        "w:cs=",
        "typeface=",
        "fo:font-family=",
        "svg:font-family=",
        "name val=",
        "rFont val=",
    ];
    for key in KEYS {
        let mut rest = xml;
        while let Some(index) = rest.find(key) {
            rest = &rest[index + key.len()..];
            let Some(quote) = rest
                .chars()
                .next()
                .filter(|value| *value == '"' || *value == '\'')
            else {
                continue;
            };
            let rest_after_quote = &rest[quote.len_utf8()..];
            let Some(end) = rest_after_quote.find(quote) else {
                break;
            };
            let raw = &rest_after_quote[..end];
            rest = &rest_after_quote[end + quote.len_utf8()..];
            for value in raw.split(',') {
                let value = value.trim().trim_matches(|ch| ch == '\'' || ch == '"');
                if value.is_empty()
                    || value.starts_with('+')
                    || matches!(
                        value.to_ascii_lowercase().as_str(),
                        "sans-serif" | "serif" | "monospace" | "normal" | "inherit" | "default"
                    )
                {
                    continue;
                }
                fonts.insert(value.to_owned());
            }
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The engine a browser preview may use.
enum PreviewEngine {
    Managed(ManagedEngine),
    System(PathBuf),
}

impl PreviewEngine {
    fn key(&self) -> String {
        match self {
            Self::Managed(engine) => format!(
                "managed:{}:{}",
                engine.manifest_digest,
                file_identity(&engine.executable)
            ),
            Self::System(soffice) => {
                let poppler = poppler_tools()
                    .map(|tools| file_identity(&tools.pdftoppm))
                    .unwrap_or_default();
                format!("system:{}:{poppler}", file_identity(soffice))
            }
        }
    }
}

fn select_preview_engine() -> Result<PreviewEngine, EngineError> {
    if let Some(engine) = managed_office_engine() {
        return Ok(PreviewEngine::Managed(engine));
    }
    if let Some(soffice) = system_soffice() {
        return Ok(PreviewEngine::System(soffice));
    }
    Err(EngineError::Unavailable)
}

fn preview_extension(file_name: &str) -> Option<&'static str> {
    let extension = Path::new(file_name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    match extension.as_str() {
        "doc" => Some("doc"),
        "docx" => Some("docx"),
        "xls" => Some("xls"),
        "xlsx" => Some("xlsx"),
        "ppt" => Some("ppt"),
        "pptx" => Some("pptx"),
        _ => None,
    }
}

fn preview_error(error: EngineError) -> PreviewError {
    match error {
        EngineError::Busy => PreviewError::Busy,
        EngineError::Timeout => PreviewError::Timeout,
        EngineError::Unavailable => PreviewError::Unavailable,
        EngineError::InvalidRequest(message) | EngineError::InvalidDocument(message) => {
            PreviewError::Invalid(message)
        }
        EngineError::OutputTooLarge => PreviewError::OutputTooLarge,
        EngineError::Failed(_) => PreviewError::Failed,
    }
}

fn cached_preview(result: &DocumentResult) -> Option<DocumentPreview> {
    let DocumentResult::Converted {
        bytes,
        missing_fonts,
        ..
    } = result
    else {
        return None;
    };
    Some(DocumentPreview {
        bytes: Arc::clone(bytes),
        missing_fonts: missing_fonts.clone(),
        etag: String::new(),
    })
}

/// Whether this process can convert an Office document for the preview
/// endpoint. The Space checks this before reading a blob so a Hosted Space
/// without LibreOffice fails fast instead of spending I/O and CPU on a
/// conversion that cannot run.
pub fn document_preview_available() -> bool {
    select_preview_engine().is_ok()
}

fn preview_key(
    file_sha256: &str,
    extension: &str,
    engine: &PreviewEngine,
) -> Result<CacheKey, PreviewError> {
    if file_sha256.len() != 64 || !file_sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PreviewError::Invalid(
            "the File digest is not a SHA-256 value".to_owned(),
        ));
    }
    Ok(CacheKey {
        digest: file_sha256.to_ascii_lowercase(),
        extension: extension.to_owned(),
        // A preview is exactly the PDF conversion of the same document; a
        // document_convert to PDF and a preview therefore share cache entries.
        operation: CacheOperation::Convert {
            format: "pdf".to_owned(),
            sheet: None,
        },
        engine: engine.key(),
    })
}

fn cache_etag(key: &CacheKey) -> String {
    sha256_hex(format!("{key:?}").as_bytes())
}

/// The validator a conditional preview request checks before reading the
/// blob. `None` means this process has no preview engine or the request names
/// a non-previewable document.
pub fn document_preview_etag(file_name: &str, file_sha256: &str) -> Option<String> {
    let extension = preview_extension(file_name)?;
    let engine = select_preview_engine().ok()?;
    let key = preview_key(file_sha256, extension, &engine).ok()?;
    Some(cache_etag(&key))
}

async fn wait_preview(
    receiver: &mut watch::Receiver<Option<Result<DocumentPreview, PreviewError>>>,
) -> Result<DocumentPreview, PreviewError> {
    loop {
        if let Some(value) = receiver.borrow().clone() {
            return value;
        }
        if receiver.changed().await.is_err() {
            return Err(PreviewError::Failed);
        }
    }
}

/// Converts one Office File's bytes to a PDF for the Space's preview endpoint.
///
/// The Space supplies the content digest and a loader for the bytes. A cache
/// hit returns the converted bytes (or just their missing-font metadata)
/// without calling the loader, and concurrent requests for the same document
/// share one conversion. This is the same bounded engine the `document_*`
/// tools use: the managed engine when this machine has one, otherwise the
/// machine's `soffice`; it has one foreground slot so a reader never waits
/// behind queued tool conversions. The Space owns file authentication.
pub async fn convert_document_preview<F, Fut>(
    file_name: &str,
    file_sha256: &str,
    load: F,
) -> Result<DocumentPreview, PreviewError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Vec<u8>, PreviewError>> + Send + 'static,
{
    let extension = preview_extension(file_name).ok_or_else(|| {
        PreviewError::Invalid(
            "only Word, PowerPoint, and Excel documents can be previewed".to_owned(),
        )
    })?;
    let engine = select_preview_engine().map_err(preview_error)?;
    let key = preview_key(file_sha256, extension, &engine)?;
    if let Some(cached) = cache_get(&key)
        && let Some(mut preview) = cached_preview(&cached)
    {
        preview.etag = cache_etag(&key);
        return Ok(preview);
    }
    let (inflight, mut receiver, owner) = {
        let mut map = PREVIEW_INFLIGHT.lock().map_err(|_| PreviewError::Failed)?;
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            let receiver = existing.tx.subscribe();
            (existing, receiver, false)
        } else {
            map.retain(|_, weak| weak.strong_count() > 0);
            let (tx, receiver) = watch::channel(None);
            let inflight = Arc::new(PreviewInflight { tx });
            map.insert(key.clone(), Arc::downgrade(&inflight));
            (inflight, receiver, true)
        }
    };
    if owner {
        let task_key = key.clone();
        let task_engine = engine;
        let task_name = file_name.to_owned();
        let task_sha = file_sha256.to_ascii_lowercase();
        let task_extension = extension.to_owned();
        let inflight_for_task = Arc::clone(&inflight);
        // Detached by design: concurrent callers share this one single-flight
        // answer, so one aborted HTTP request must not cancel work another
        // waiter depends on or leave an uninitialized entry behind. The shared
        // 60-second deadline bounds the task and its slot.
        tokio::spawn(async move {
            let result = run_preview_conversion(
                task_engine,
                task_key.clone(),
                task_name,
                task_extension,
                task_sha,
                load,
            )
            .await;
            if let Ok(mut map) = PREVIEW_INFLIGHT.lock() {
                map.remove(&task_key);
            }
            let _ = inflight_for_task.tx.send(Some(result));
        });
    }
    wait_preview(&mut receiver).await
}

async fn run_preview_conversion<F, Fut>(
    engine: PreviewEngine,
    key: CacheKey,
    file_name: String,
    extension: String,
    file_sha256: String,
    load: F,
) -> Result<DocumentPreview, PreviewError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Vec<u8>, PreviewError>> + Send + 'static,
{
    // A browser preview waits on its own foreground slot, so it never sits
    // behind a queue of tool conversions; it shares their content-addressed
    // result cache and engine helpers.
    let _permit = acquire_preview_slot().await.map_err(preview_error)?;
    if let Some(cached) = cache_get(&key)
        && let Some(mut preview) = cached_preview(&cached)
    {
        preview.etag = cache_etag(&key);
        return Ok(preview);
    }
    // Reading the blob, validating it, and converting it share one deadline,
    // so a slow disk read cannot reset the engine's 60-second budget.
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let bytes = tokio::time::timeout(remaining, load())
        .await
        .map_err(|_| PreviewError::Timeout)??;
    let file_sha = file_sha256.clone();
    let input = run_blocking_io(deadline, move || -> Result<InputDocument, EngineError> {
        if bytes.is_empty() || bytes.len() as u64 > MAX_INPUT_BYTES {
            return Err(EngineError::InvalidRequest(
                "the document is empty or larger than the 50 MiB preview limit".to_owned(),
            ));
        }
        if is_archive_extension(&extension) {
            validate_archive(&bytes).map_err(|reason| {
                EngineError::InvalidDocument(format!(
                    "the document is not a bounded Office archive: {reason}"
                ))
            })?;
        }
        let digest = sha256_hex(&bytes);
        if digest != file_sha {
            return Err(EngineError::Failed(
                "the preview bytes do not match the File digest".to_owned(),
            ));
        }
        Ok(InputDocument {
            shown: file_name,
            path: PathBuf::new(),
            extension,
            bytes,
            digest,
        })
    })
    .await
    .map_err(preview_error)?;
    let (pdf, missing_fonts) = match engine {
        PreviewEngine::Managed(engine) => {
            let native = native_convert(&engine, &input, "pdf", false, None, deadline)
                .await
                .map_err(preview_error)?;
            let missing_fonts = missing_fonts_for(&input, native.missing_fonts, deadline)
                .await
                .map_err(preview_error)?;
            (native.bytes, missing_fonts)
        }
        PreviewEngine::System(soffice) => {
            let pdf = soffice_convert(&soffice, &input, "pdf", None, false, deadline)
                .await
                .map_err(preview_error)?;
            let missing_fonts = missing_fonts_for(&input, None, deadline)
                .await
                .map_err(preview_error)?;
            (pdf, missing_fonts)
        }
    };
    let preview = DocumentPreview {
        bytes: Arc::new(pdf),
        missing_fonts,
        etag: cache_etag(&key),
    };
    let result = Arc::new(DocumentResult::Converted {
        bytes: Arc::clone(&preview.bytes),
        page_count: None,
        missing_fonts: preview.missing_fonts.clone(),
    });
    cache_put(key, result);
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_selection_keeps_requested_order_and_bounds() {
        assert_eq!(select_pages(None, 3, 8).unwrap(), vec![1, 2, 3]);
        assert_eq!(select_pages(Some(&[3, 1]), 3, 8).unwrap(), vec![3, 1]);
        assert!(matches!(
            select_pages(Some(&[4]), 3, 8),
            Err(EngineError::InvalidRequest(_))
        ));
        assert!(matches!(
            select_pages(None, 9, 8),
            Err(EngineError::OutputTooLarge)
        ));
        assert!(matches!(
            select_pages(None, 0, 8),
            Err(EngineError::InvalidDocument(_))
        ));
    }

    #[test]
    fn cell_ranges_are_bounded_and_ordered() {
        let range = parse_cell_range("A1:H40").unwrap();
        assert_eq!(
            (
                range.first_column,
                range.first_row,
                range.last_column,
                range.last_row
            ),
            (0, 0, 7, 39)
        );
        assert!(parse_cell_range("$B$2").is_ok());
        assert!(parse_cell_range("ZZZ99999").is_err());
        assert!(parse_cell_range("B2:A1").is_err());
        assert!(parse_cell_range("Sheet!A1").is_err());
    }

    #[test]
    fn archive_limits_reject_garbage_and_huge_directories() {
        assert!(validate_archive(b"not a zip").is_err());
        assert!(validate_archive(b"PK\x03\x04").is_err());
    }

    #[test]
    fn result_text_matches_the_published_wording() {
        assert_eq!(
            render_text("报告.docx", 2, 5, 144, "libreoffice", &[]),
            "Rendered 2 image(s) of 报告.docx (5 total) at 144 DPI using libreoffice."
        );
        assert_eq!(
            render_text("报告.docx", 1, 1, 144, "libreoffice", &["Arial".to_owned()]),
            "Rendered 1 image(s) of 报告.docx (1 total) at 144 DPI using libreoffice.\nFonts not installed and substituted: Arial."
        );
        assert_eq!(
            convert_text("a.docx", "pdf", 42, Some(3), "a.pdf", &[]),
            "Converted a.docx to pdf (42 bytes, 3 pages): a.pdf"
        );
        assert_eq!(
            recalculate_text("a.xlsx", "xlsx", 42, "a-recalculated.xlsx", &[]),
            "Recalculated a.xlsx as xlsx (42 bytes): a-recalculated.xlsx"
        );
    }

    #[test]
    fn cache_evicts_oldest_entries_and_oversized_results() {
        let key = CacheKey {
            digest: format!("test-cache-{}", std::process::id()),
            extension: "docx".to_owned(),
            operation: CacheOperation::Convert {
                format: "pdf".to_owned(),
                sheet: None,
            },
            engine: "test".to_owned(),
        };
        let small = Arc::new(DocumentResult::Converted {
            bytes: Arc::new(vec![1, 2, 3]),
            page_count: None,
            missing_fonts: Vec::new(),
        });
        cache_put(key.clone(), Arc::clone(&small));
        assert!(cache_get(&key).is_some());
        let huge_key = CacheKey {
            digest: format!("{}-huge", key.digest),
            ..key.clone()
        };
        let huge = Arc::new(DocumentResult::Converted {
            bytes: Arc::new(vec![0; MAX_CACHE_BYTES + 1]),
            page_count: None,
            missing_fonts: Vec::new(),
        });
        cache_put(huge_key.clone(), huge);
        assert!(cache_get(&huge_key).is_none());
        if let Ok(mut cache) = CACHE.lock() {
            cache.entries.retain(|(existing, _, _, _)| existing != &key);
        }
    }

    #[test]
    fn spans_cover_a_dimension() {
        let sizes = spans("4320:1 1530:16383", false, MAX_COLUMN).unwrap();
        assert_eq!(sizes.len(), 2);
        assert_eq!(sizes[0].end, 1);
        assert_eq!(sizes[1].value, 1530);
        let hidden = spans("0:16383", true, MAX_COLUMN).unwrap();
        assert_eq!(hidden[0].value, 0);
    }

    #[test]
    fn fonts_are_read_from_ooxml_and_odf_attributes() {
        let xml = r#"<w:rFonts w:ascii="Arial" w:eastAsia="SimSun"/><a:latin typeface="Calibri"/><font><name val="Times New Roman"/></font><style fo:font-family="'Liberation Sans', sans-serif"/>"#;
        let mut fonts = std::collections::BTreeSet::new();
        extract_fonts_from_xml(xml, &mut fonts);
        assert!(fonts.contains("Arial"));
        assert!(fonts.contains("SimSun"));
        assert!(fonts.contains("Calibri"));
        assert!(fonts.contains("Times New Roman"));
        assert!(fonts.contains("Liberation Sans"));
        assert!(!fonts.contains("sans-serif"));
    }

    #[test]
    fn missing_font_names_are_sorted_and_unique() {
        assert_eq!(
            normalize_fonts(vec![
                "SimSun".to_owned(),
                "Arial".to_owned(),
                "simsun".to_owned(),
            ]),
            vec!["Arial".to_owned(), "SimSun".to_owned()]
        );
    }

    #[test]
    fn render_errors_use_the_published_wording() {
        let operation = DocumentOperation::Render {
            input: "report.docx".to_owned(),
            pages: None,
            sheet: None,
            range: None,
            dpi: None,
        };
        assert_eq!(
            operation_error(&operation, EngineError::Unavailable),
            "cannot render \"report.docx\": the document renderer is unavailable on this Computer. Do not install LibreOffice or other converters; verify structure with Python instead and explain the limitation if visual review was requested."
        );
        assert_eq!(
            operation_error(&operation, EngineError::OutputTooLarge),
            "cannot render \"report.docx\": rendered output exceeds limits; select fewer pages, a smaller range, or a lower dpi."
        );
    }

    #[test]
    fn render_plan_rejects_mixed_page_and_sheet_options() {
        let render = |pages, sheet, range| {
            operation_plan(
                &DocumentOperation::Render {
                    input: "book.xlsx".to_owned(),
                    pages,
                    sheet,
                    range,
                    dpi: None,
                },
                "xlsx",
                true,
            )
        };
        assert!(matches!(
            render(Some(vec![1]), None, None),
            Err(EngineError::InvalidRequest(_))
        ));
        assert!(
            operation_plan(
                &DocumentOperation::Render {
                    input: "book.xlsx".to_owned(),
                    pages: Some(vec![1]),
                    sheet: None,
                    range: None,
                    dpi: None,
                },
                "xlsx",
                false,
            )
            .is_ok(),
            "the system soffice path may pick printed pages of a wide workbook"
        );
        assert!(matches!(
            render(None, None, Some("A1:B2".to_owned())),
            Err(EngineError::InvalidRequest(_))
        ));
        assert!(render(None, Some("Render".to_owned()), Some("A1:B2".to_owned())).is_ok());
        assert!(matches!(
            operation_plan(
                &DocumentOperation::Render {
                    input: "report.docx".to_owned(),
                    pages: None,
                    sheet: Some("Render".to_owned()),
                    range: None,
                    dpi: None,
                },
                "docx",
                true,
            ),
            Err(EngineError::InvalidRequest(_))
        ));
    }

    #[test]
    fn preview_accepts_only_the_six_office_extensions() {
        for name in [
            "report.doc",
            "report.DOCX",
            "sheet.xls",
            "sheet.xlsx",
            "deck.ppt",
            "deck.pptx",
        ] {
            assert!(preview_extension(name).is_some(), "{name}");
        }
        for name in ["report.pdf", "report.odt", "report.txt", "report"] {
            assert!(preview_extension(name).is_none(), "{name}");
        }
    }

    #[tokio::test]
    async fn a_cancelled_preview_wait_returns_its_queue_slot() {
        let held = Arc::clone(&PREVIEW_SLOTS).acquire_owned().await.unwrap();
        let mut waiting = Box::pin(acquire_preview_slot());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut waiting)
                .await
                .is_err(),
            "the held permit keeps the second waiter queued"
        );
        assert_eq!(*PREVIEW_WAITING.lock().unwrap(), 1);
        drop(waiting);
        assert_eq!(*PREVIEW_WAITING.lock().unwrap(), 0);
        drop(held);
        let permit = acquire_preview_slot().await.unwrap();
        drop(permit);
    }
    fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = Vec::new();
        let mut directory = Vec::new();
        for (name, data) in files {
            let offset = archive.len() as u32;
            let name = name.as_bytes();
            let length = data.len() as u32;
            archive.extend_from_slice(b"PK\x03\x04");
            archive.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            archive.extend_from_slice(&0u32.to_le_bytes());
            archive.extend_from_slice(&length.to_le_bytes());
            archive.extend_from_slice(&length.to_le_bytes());
            archive.extend_from_slice(&(name.len() as u16).to_le_bytes());
            archive.extend_from_slice(&0u16.to_le_bytes());
            archive.extend_from_slice(name);
            archive.extend_from_slice(data);
            directory.extend_from_slice(b"PK\x01\x02");
            directory.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            directory.extend_from_slice(&0u32.to_le_bytes());
            directory.extend_from_slice(&length.to_le_bytes());
            directory.extend_from_slice(&length.to_le_bytes());
            directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u32.to_le_bytes());
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(name);
        }
        let directory_offset = archive.len() as u32;
        let directory_size = directory.len() as u32;
        archive.extend_from_slice(&directory);
        archive.extend_from_slice(b"PK\x05\x06");
        archive.extend_from_slice(&[0, 0, 0, 0]);
        archive.extend_from_slice(&(files.len() as u16).to_le_bytes());
        archive.extend_from_slice(&(files.len() as u16).to_le_bytes());
        archive.extend_from_slice(&directory_size.to_le_bytes());
        archive.extend_from_slice(&directory_offset.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive
    }

    #[test]
    fn writer_page_origins_use_the_same_twip_scale_as_sizes() {
        let pages = writer_pages("150,300,450,600;900,1200,0,0").unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!((pages[0].x, pages[0].y), (10.0, 20.0));
        assert_eq!((pages[0].width, pages[0].height), (30.0, 40.0));
    }

    #[test]
    fn tile_paths_must_resolve_inside_the_canonical_scratch() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        let scratch = real.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("tile.bin"), b"tile").unwrap();
        std::fs::write(real.join("outside.bin"), b"x").unwrap();
        let canonical = std::fs::canonicalize(&scratch).unwrap();
        assert!(bounded_tile_path(&canonical, &scratch.join("tile.bin")).is_ok());
        assert!(bounded_tile_path(&canonical, &real.join("outside.bin")).is_err());
        assert!(bounded_tile_path(&canonical, &scratch.join("../outside.bin")).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let alias = temp.path().join("alias");
            symlink(&real, &alias).unwrap();
            assert!(
                bounded_tile_path(&canonical, &alias.join("scratch").join("tile.bin")).is_ok(),
                "a symlinked parent spelling of the scratch still resolves inside it"
            );
            symlink(real.join("outside.bin"), scratch.join("link.bin")).unwrap();
            assert!(bounded_tile_path(&canonical, &scratch.join("link.bin")).is_err());
        }
    }

    #[test]
    fn file_urls_are_rfc3986_and_strip_windows_verbatim_prefixes() {
        assert_eq!(
            file_url(Path::new("/tmp/a b#?.docx")),
            "file:///tmp/a%20b%23%3F.docx"
        );
        assert_eq!(
            file_url(Path::new(r"\\?\C:\Users\张三\a b")),
            "file:///C:/Users/%E5%BC%A0%E4%B8%89/a%20b"
        );
        assert_eq!(
            file_url(Path::new(r"\\?\UNC\server\share\a b")),
            "file://server/share/a%20b"
        );
        assert_eq!(
            file_url(Path::new(r"\\server\share\report.docx")),
            "file://server/share/report.docx"
        );
    }

    #[tokio::test]
    async fn managed_missing_fonts_are_authoritative_and_theme_fonts_are_ignored() {
        let archive = stored_zip(&[
            ("word/document.xml", br#"<w:rFonts w:eastAsia="Arial"/>"#),
            (
                "word/theme/theme1.xml",
                br#"<w:rFonts w:eastAsia="ThemeOnly"/>"#,
            ),
        ]);
        validate_archive(&archive).unwrap();
        assert_eq!(archive_fonts(&archive, "docx"), vec!["Arial".to_owned()]);
        let input = InputDocument {
            shown: "report.docx".to_owned(),
            path: PathBuf::new(),
            extension: "docx".to_owned(),
            bytes: archive.clone(),
            digest: sha256_hex(&archive),
        };
        assert_eq!(
            missing_fonts_for(
                &input,
                Some(vec!["EngineFont".to_owned()]),
                Instant::now() + OPERATION_TIMEOUT,
            )
            .await
            .unwrap(),
            vec!["EngineFont".to_owned()]
        );
        let mut trailing = archive.clone();
        trailing.push(0);
        assert!(validate_archive(&trailing).is_err());
        for unsafe_name in [
            "../evil.xml",
            "..\\evil.xml",
            "C:/evil.xml",
            "/evil.xml",
            "\\\\server\\share\\evil.xml",
            "bad\0name.xml",
        ] {
            let unsafe_archive = stored_zip(&[(unsafe_name, b"x")]);
            assert!(
                validate_archive(&unsafe_archive).is_err(),
                "refused {unsafe_name:?}"
            );
            assert!(archive_fonts(&unsafe_archive, "docx").is_empty());
        }
        let safe_archive =
            stored_zip(&[("word/document.xml", br#"<w:rFonts w:eastAsia="Arial"/>"#)]);
        assert!(validate_archive(&safe_archive).is_ok());
    }

    #[test]
    fn the_recalc_profile_forces_both_formula_recalculation_modes() {
        let temp = tempfile::tempdir().unwrap();
        write_recalc_profile(temp.path()).unwrap();
        let text =
            std::fs::read_to_string(temp.path().join("user").join("registrymodifications.xcu"))
                .unwrap();
        assert!(text.contains("OOXMLRecalcMode"));
        assert!(text.contains("ODFRecalcMode"));
        assert!(text.contains("<value>0</value>"));
    }

    #[tokio::test]
    async fn hidden_and_denied_documents_are_refused_without_existence_oracles() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        std::fs::create_dir_all(&root).unwrap();
        let hidden = temp.path().join("private");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::write(hidden.join("secret.docx"), b"not a zip").unwrap();
        let denied = temp.path().join("credential.json");
        std::fs::write(&denied, b"{}").unwrap();
        let runtime = LocalRuntime::machine_with_hidden(root.clone(), vec![hidden.clone()])
            .unwrap()
            .with_denied(vec![denied.clone()]);
        let operation = |input: PathBuf| DocumentOperation::Render {
            input: input.to_string_lossy().into_owned(),
            pages: None,
            sheet: None,
            range: None,
            dpi: None,
        };
        let hidden_result = runtime
            .document(&operation(hidden.join("secret.docx")))
            .await;
        assert_eq!(hidden_result.status, neha::computer::ActionStatus::Failed);
        assert!(
            hidden_result
                .error
                .unwrap_or_default()
                .contains("hidden from this Computer")
        );
        let existing = runtime.document(&operation(denied.clone())).await;
        assert_eq!(existing.status, neha::computer::ActionStatus::Failed);
        let existing_error = existing.error.unwrap_or_default();
        assert!(
            existing_error.contains("unsupported input format json"),
            "{existing_error}"
        );
        std::fs::remove_file(&denied).unwrap();
        let missing = runtime.document(&operation(denied)).await;
        assert_eq!(
            missing.error.unwrap_or_default(),
            existing_error,
            "existence must not change the refusal"
        );
    }

    // A Hosted runtime is a bubblewrap sandbox, which only Linux has: the
    // refusal below is the managed fence's, and a macOS or Windows run would
    // fail at `LocalRuntime::hosted` before it tested anything.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn managed_symlinked_documents_are_refused() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the managed symlink test: NEHA_TEST_BWRAP is not set");
            return;
        }
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        // Canonicalize the temp root so macOS's `/var -> /private/var` symlink
        // does not trip `LocalRuntime::hosted` before the symlinked document is
        // even tested.
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let outside = root.join("outside.docx");
        std::fs::write(&outside, b"not a zip").unwrap();
        let runtime = LocalRuntime::hosted(workspace.clone())
            .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
        symlink(&outside, workspace.join("report.docx")).unwrap();
        let result = runtime
            .document(&DocumentOperation::Render {
                input: "report.docx".to_owned(),
                pages: None,
                sheet: None,
                range: None,
                dpi: None,
            })
            .await;
        assert_eq!(result.status, neha::computer::ActionStatus::Failed);
        assert!(
            result.error.unwrap_or_default().contains("symlink"),
            "the managed fence refuses a symlinked document"
        );
    }

    #[test]
    fn preview_keys_are_typed_and_share_pdf_conversion_entries() {
        let digest = "a".repeat(64);
        let engine = PreviewEngine::System(PathBuf::from("/bin/true"));
        let preview = preview_key(&digest, "docx", &engine).unwrap();
        let tool = cache_key(
            &DocumentOperation::Convert {
                input: "report.docx".to_owned(),
                format: "pdf".to_owned(),
                sheet: None,
                output: None,
            },
            &InputDocument {
                shown: "report.docx".to_owned(),
                path: PathBuf::new(),
                extension: "docx".to_owned(),
                bytes: Vec::new(),
                digest: digest.clone(),
            },
            engine.key(),
            &PlanKind::Convert {
                format: "pdf".to_owned(),
            },
        );
        assert_eq!(preview, tool);
        assert!(preview_key("short", "docx", &engine).is_err());
        assert_eq!(cache_etag(&preview), cache_etag(&tool));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn a_flooding_engine_is_bounded_on_both_streams() {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("head -c 400000 /dev/zero | tr '\\0' 'a' >&2; printf 'ok'; exit 3");
        let output = run_process(
            command,
            Vec::new(),
            Instant::now() + Duration::from_secs(30),
        )
        .await
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"ok");
        assert_eq!(output.stderr.len(), MAX_STDERR_BYTES);
        assert!(output.stderr.iter().all(|byte| *byte == b'a'));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_process_past_its_deadline_times_out_promptly() {
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg("sleep 30; printf done");
        let started = Instant::now();
        let error = run_process(
            command,
            Vec::new(),
            Instant::now() + Duration::from_millis(150),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, EngineError::Timeout), "{error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the wait ends with the deadline, not the child's own exit"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancelled_engine_run_kills_its_process() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("pid");
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("printf '%s\n' \"$$\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; exec sleep 30")
            .arg("sh")
            .arg(&marker);
        let pid = {
            let run = run_process(
                command,
                Vec::new(),
                Instant::now() + Duration::from_secs(30),
            );
            tokio::pin!(run);
            let wait_for_pid = async {
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    if let Ok(text) = std::fs::read_to_string(&marker)
                        && let Ok(value) = text.trim().parse::<i32>()
                    {
                        return value;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "the child process did not record its pid in time"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            // Wait until the child has actually started and recorded its PID,
            // then drop `run` at the end of this block to simulate caller
            // cancellation without racing shell startup against a short timer.
            tokio::select! {
                outcome = &mut run => panic!("the child exited before cancellation: {outcome:?}"),
                pid = wait_for_pid => pid,
            }
        };
        let alive = |pid: i32| {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .is_ok_and(|status| status.success())
        };
        for _ in 0..100 {
            if !alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let still_alive = alive(pid);
        if still_alive {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
        assert!(
            !still_alive,
            "a dropped run kills the child it started instead of leaving it running"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn a_child_whose_descendant_holds_pipes_is_killed_at_the_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("descendant");
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg("sleep 30 & pid=$!; printf '%s\n' \"$pid\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; exit 0")
            .arg("sh")
            .arg(&marker);
        let started = Instant::now();
        let error = run_process(
            command,
            Vec::new(),
            Instant::now() + Duration::from_millis(1200),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, EngineError::Timeout), "{error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "a descendant holding the pipes still ends at the operation deadline"
        );
        let mut pid = None;
        for _ in 0..50 {
            if let Ok(text) = std::fs::read_to_string(&marker)
                && let Ok(value) = text.trim().parse::<i32>()
            {
                pid = Some(value);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pid = pid.expect("the descendant recorded its pid");
        // The direct child is not reaped until its pipes close, so the guard
        // can still kill the whole process group when the deadline expires.
        let alive = |pid: i32| {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .is_ok_and(|status| status.success())
        };
        for _ in 0..100 {
            if !alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let still_alive = alive(pid);
        if still_alive {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
        assert!(
            !still_alive,
            "the pipe-holding descendant belongs to the killed process tree"
        );
    }

    #[tokio::test]
    async fn the_stderr_reader_wait_is_bounded_by_the_operation_deadline() {
        let task = tokio::spawn(async { std::future::pending::<Vec<u8>>().await });
        let started = Instant::now();
        let error = join_stderr(Some(task), Instant::now() + Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(matches!(error, EngineError::Timeout), "{error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a stderr pipe held by a descendant cannot hold the render slot"
        );
    }
}
