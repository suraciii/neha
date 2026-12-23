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

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use neha::computer::{ActionResult, DocumentOperation, Picture, PictureFormat, ToolOutput};
use serde::Deserialize;
use serde_json::Value;
use sha2::Digest as _;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{ChildStdout, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// The largest receipt the engine probe reads.
const MAX_RECEIPT_BYTES: u64 = 64 * 1024;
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

/// One Office document converted to PDF for the Space's preview endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentPreview {
    /// The PDF bytes.
    pub bytes: Vec<u8>,
    /// Font families the document names that were substituted.
    pub missing_fonts: Vec<String>,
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

/// The bounded in-memory result cache.
#[derive(Default)]
struct ResultCache {
    entries: Vec<(String, Arc<DocumentResult>, usize, u64)>,
    bytes: usize,
    clock: u64,
}

static CACHE: LazyLock<Mutex<ResultCache>> = LazyLock::new(|| Mutex::new(ResultCache::default()));

fn cache_get(key: &str) -> Option<Arc<DocumentResult>> {
    let mut cache = CACHE.lock().ok()?;
    cache.clock += 1;
    let clock = cache.clock;
    let entry = cache.entries.iter_mut().find(|(k, _, _, _)| k == key)?;
    entry.3 = clock;
    Some(Arc::clone(&entry.1))
}

fn cache_put(key: String, result: Arc<DocumentResult>) {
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
        let input = self.read_document_input(operation)?;
        let plan = operation_plan(operation, &input.extension)?;
        let engine = self.select_engine(operation, &input.extension)?;
        let key = cache_key(operation, &input, engine.id(), &plan);
        if let Some(cached) = cache_get(&key) {
            return self.finish_cached(operation, &input, &plan, cached).await;
        }
        let _permit = acquire_slot().await?;
        // Another caller may have filled the cache while this one waited.
        if let Some(cached) = cache_get(&key) {
            return self.finish_cached(operation, &input, &plan, cached).await;
        }
        let outcome = match engine {
            SelectedEngine::Managed(engine) => {
                self.run_managed(operation, &input, &plan, &engine).await?
            }
            SelectedEngine::Poppler(tools) => {
                self.run_poppler(operation, &input, &plan, &tools).await?
            }
            SelectedEngine::System { soffice, poppler } => {
                self.run_system(operation, &input, &plan, &soffice, &poppler)
                    .await?
            }
        };
        let page_count = outcome.page_count;
        let renderer = outcome.renderer;
        let result = Arc::new(outcome.result);
        cache_put(key, Arc::clone(&result));
        self.finish_result(operation, &input, &plan, result, page_count, renderer)
            .await
    }

    fn read_document_input(
        &self,
        operation: &DocumentOperation,
    ) -> Result<InputDocument, EngineError> {
        let input = operation_input(operation);
        let path = self
            .resolve_read(input)
            .map_err(EngineError::InvalidRequest)?;
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|_| EngineError::InvalidDocument(format!("{input} does not exist")))?;
        if !metadata.is_file() {
            return Err(EngineError::InvalidDocument(format!(
                "{input} is not a regular file"
            )));
        }
        if metadata.len() > MAX_INPUT_BYTES {
            return Err(EngineError::InvalidRequest(format!(
                "{input} is larger than the 50 MiB input limit"
            )));
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| EngineError::InvalidRequest(format!("{input} has no file extension")))?;
        let bytes = std::fs::read(&path)
            .map_err(|error| EngineError::Failed(format!("cannot read {input}: {error}")))?;
        if bytes.len() as u64 > MAX_INPUT_BYTES {
            return Err(EngineError::InvalidRequest(format!(
                "{input} is larger than the 50 MiB input limit"
            )));
        }
        if is_archive_extension(&extension) {
            validate_archive(&bytes).map_err(|reason| {
                EngineError::InvalidDocument(format!(
                    "{input} is not a bounded Office archive: {reason}"
                ))
            })?;
        }
        let digest = sha256_hex(&bytes);
        Ok(InputDocument {
            shown: input.to_owned(),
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
    ) -> Result<EngineOutcome, EngineError> {
        match plan {
            PlanKind::Render(render) => {
                let outcome = self.render_with_native(engine, input, render).await?;
                Ok(outcome)
            }
            PlanKind::Convert { format } => {
                let native =
                    native_convert(engine, input, format, false, convert_sheet(operation)).await?;
                let missing_fonts = missing_fonts_for(input, Some(native.missing_fonts)).await;
                let page_count = if format == "pdf" {
                    pdf_page_count_from_bytes(&native.bytes).await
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
                let native = native_convert(engine, input, format, true, None).await?;
                let missing_fonts = missing_fonts_for(input, Some(native.missing_fonts)).await;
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
    ) -> Result<EngineOutcome, EngineError> {
        let PlanKind::Render(render) = plan else {
            return Err(EngineError::InvalidRequest(
                "conversion is not available through the PDF renderer".to_owned(),
            ));
        };
        let page_count = poppler_page_count(tools, &input.bytes).await?;
        let pages = select_pages(render.pages.as_deref(), page_count, MAX_RENDER_IMAGES)?;
        let mut pictures = Vec::with_capacity(pages.len());
        for page in &pages {
            pictures.push(poppler_render_page(tools, &input.bytes, render.dpi, *page).await?);
        }
        Ok(EngineOutcome {
            result: DocumentResult::Rendered {
                pictures,
                page_count,
                renderer: "poppler",
                missing_fonts: missing_fonts_for(input, None).await,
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
                let pdf = soffice_convert(soffice, &input.path, "pdf", None).await?;
                let Some(tools) = poppler else {
                    return Err(EngineError::Unavailable);
                };
                let page_count = poppler_page_count(tools, &pdf).await?;
                let pages = select_pages(render.pages.as_deref(), page_count, MAX_RENDER_IMAGES)?;
                let mut pictures = Vec::with_capacity(pages.len());
                for page in &pages {
                    pictures.push(render_pdf_page(tools, &pdf, render.dpi, *page).await?);
                }
                Ok(EngineOutcome {
                    result: DocumentResult::Rendered {
                        pictures,
                        page_count,
                        renderer: "poppler",
                        missing_fonts: missing_fonts_for(input, None).await,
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
                let bytes = soffice_convert(soffice, &input.path, format, None).await?;
                let page_count = if format == "pdf" {
                    pdf_page_count_from_bytes(&bytes).await
                } else {
                    None
                };
                Ok(EngineOutcome {
                    result: DocumentResult::Converted {
                        bytes: Arc::new(bytes),
                        page_count,
                        missing_fonts: missing_fonts_for(input, None).await,
                    },
                    page_count: page_count.unwrap_or(0) as usize,
                    renderer: "libreoffice",
                })
            }
            PlanKind::Recalculate { format } => {
                let bytes = soffice_convert(soffice, &input.path, format, None).await?;
                Ok(EngineOutcome {
                    result: DocumentResult::Recalculated {
                        bytes: Arc::new(bytes),
                        missing_fonts: missing_fonts_for(input, None).await,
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
    ) -> Result<EngineOutcome, EngineError> {
        let outcome = native_render(engine, input, render).await?;
        Ok(EngineOutcome {
            result: DocumentResult::Rendered {
                pictures: outcome.pictures,
                page_count: outcome.page_count,
                renderer: outcome.renderer,
                missing_fonts: missing_fonts_for(input, None).await,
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
        self.finish_result(operation, input, plan, cached, page_count, renderer)
            .await
    }

    async fn finish_result(
        &self,
        operation: &DocumentOperation,
        input: &InputDocument,
        plan: &PlanKind,
        result: Arc<DocumentResult>,
        page_count: usize,
        renderer: &'static str,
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
                    .write_document_output(operation, input, format, bytes)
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
                    .write_document_output(operation, input, format, bytes)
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
        bytes: &[u8],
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
        ) && source == destination
        {
            return Err(EngineError::InvalidRequest(
                "the output path must differ from the input path".to_owned(),
            ));
        }
        validate_output_format(format, bytes)?;
        let shown = self
            .write_to_root(&requested, bytes, None, false)
            .map_err(|error| EngineError::Failed(error.to_string()))?;
        Ok(shown)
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
        self.resolve_read(text)
            .ok()
            .is_some_and(|path| std::fs::symlink_metadata(path).is_ok())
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

impl SelectedEngine {
    fn id(&self) -> String {
        match self {
            Self::Managed(engine) => format!("managed:{}", engine.executable.display()),
            Self::Poppler(tools) => format!("poppler:{}", tools.pdftoppm.display()),
            Self::System { soffice, poppler } => format!(
                "system:{}:{}",
                soffice.display(),
                poppler
                    .as_ref()
                    .map_or_else(String::new, |tools| tools.pdftoppm.display().to_string())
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
    fn resolve(self, extension: &str) -> Result<RenderSpec, EngineError> {
        let dpi = self.dpi.unwrap_or(DEFAULT_DPI);
        if !(MIN_DPI..=MAX_DPI).contains(&dpi) {
            return Err(EngineError::InvalidRequest(format!(
                "dpi must be between {MIN_DPI} and {MAX_DPI}"
            )));
        }
        let spreadsheet = is_spreadsheet_extension(extension);
        if spreadsheet {
            if self.pages.is_some() {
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

fn operation_plan(operation: &DocumentOperation, extension: &str) -> Result<PlanKind, EngineError> {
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
            .resolve(extension)?;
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
) -> String {
    let spec = match (operation, plan) {
        (
            DocumentOperation::Render {
                pages,
                sheet,
                range,
                ..
            },
            PlanKind::Render(render),
        ) => format!(
            "render|{}|{}|{}|{}|{}|{}",
            render.dpi,
            pages
                .as_ref()
                .map_or_else(|| "-".to_owned(), |pages| format!("{pages:?}")),
            sheet.as_deref().unwrap_or("-"),
            range.as_deref().unwrap_or("-"),
            render.renderer_hint(),
            engine
        ),
        (
            DocumentOperation::Convert { format, sheet, .. },
            PlanKind::Convert { format: resolved },
        ) => {
            format!(
                "convert|{}|{}|{}|{}",
                resolved,
                format,
                sheet.as_deref().unwrap_or("-"),
                engine
            )
        }
        (
            DocumentOperation::Recalculate { format, .. },
            PlanKind::Recalculate { format: resolved },
        ) => {
            format!("recalculate|{resolved}|{format}|{engine}")
        }
        _ => format!("invalid|{:?}|{engine}", operation),
    };
    let _ = input;
    format!("{}|{}", input.digest, spec)
}

impl RenderSpec {
    fn renderer_hint(&self) -> &'static str {
        "auto"
    }
}

/// The native helper's convert/recalculate response.
struct NativeConverted {
    bytes: Vec<u8>,
    missing_fonts: Vec<String>,
}

/// The native helper's render outcome.
struct NativeRendered {
    pictures: Vec<Picture>,
    page_count: usize,
    renderer: &'static str,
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
    let prebuilds = std::fs::read(canonical_root.join(ENGINE_PREBUILDS)).ok()?;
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
    })
}

fn real_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
}

fn read_small_regular(path: &Path) -> Option<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > MAX_RECEIPT_BYTES
    {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_RECEIPT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_RECEIPT_BYTES).then_some(bytes)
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
    let pdfinfo = find_on_path(&["pdfinfo"]);
    let pdftoppm = find_on_path(&["pdftoppm"]);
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

fn kill_process_tree(pid: Option<u32>) {
    #[cfg(unix)]
    {
        super::process::kill_tree(pid);
    }
    #[cfg(windows)]
    {
        if let Some(pid) = pid {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .output();
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

fn prepare_command(command: &mut Command) {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
}

struct ProcessOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn run_process(
    mut command: Command,
    input: Vec<u8>,
    timeout: Duration,
) -> Result<ProcessOutput, EngineError> {
    prepare_command(&mut command);
    let mut child = command.spawn().map_err(|error| {
        EngineError::Failed(format!("cannot start the document engine: {error}"))
    })?;
    let pid = child.id();
    let mut stdin = child.stdin.take();
    let writer = tokio::spawn(async move {
        if let Some(mut stdin) = stdin.take() {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        }
    });
    let mut wait = tokio::spawn(async move { child.wait_with_output().await });
    match tokio::time::timeout(timeout, &mut wait).await {
        Ok(joined) => {
            let _ = writer.await;
            let output = joined
                .map_err(|error| {
                    EngineError::Failed(format!("the document engine task failed: {error}"))
                })?
                .map_err(|error| {
                    EngineError::Failed(format!("the document engine failed: {error}"))
                })?;
            Ok(ProcessOutput {
                status: output.status,
                stdout: output.stdout,
                stderr: output.stderr,
            })
        }
        Err(_) => {
            kill_process_tree(pid);
            let _ = tokio::time::timeout(Duration::from_secs(2), &mut wait).await;
            Err(EngineError::Timeout)
        }
    }
}

async fn native_convert(
    engine: &ManagedEngine,
    input: &InputDocument,
    format: &str,
    recalculate: bool,
    sheet: Option<&str>,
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
    let output_process = run_process(command, input.bytes.clone(), OPERATION_TIMEOUT).await?;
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
    let bytes = std::fs::read(&output)
        .map_err(|_| EngineError::Failed("the document engine produced no output".to_owned()))?;
    if bytes.len() > MAX_OUTPUT_BYTES {
        return Err(EngineError::OutputTooLarge);
    }
    validate_output_format(format, &bytes)?;
    Ok(NativeConverted {
        bytes,
        missing_fonts: response.missing_fonts.unwrap_or_default(),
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

async fn native_render(
    engine: &ManagedEngine,
    input: &InputDocument,
    render: &RenderSpec,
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
        .arg(&scratch)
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
    prepare_command(&mut command);
    let mut child = command.spawn().map_err(|error| {
        EngineError::Failed(format!("cannot start the document engine: {error}"))
    })?;
    let pid = child.id();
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
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    let result = async {
        stdin.write_all(&input.bytes).await.map_err(|error| {
            EngineError::Failed(format!("cannot send input to the document engine: {error}"))
        })?;
        stdin.flush().await.map_err(|error| {
            EngineError::Failed(format!("cannot send input to the document engine: {error}"))
        })?;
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
            stdin
                .write_all(command_line.as_bytes())
                .await
                .map_err(|error| EngineError::Failed(format!("cannot request a page: {error}")))?;
            stdin
                .flush()
                .await
                .map_err(|error| EngineError::Failed(format!("cannot request a page: {error}")))?;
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
            let tile_path = PathBuf::from(tile_path);
            if !tile_path
                .starts_with(std::fs::canonicalize(&scratch).unwrap_or_else(|_| scratch.clone()))
            {
                return Err(EngineError::Failed(
                    "the document engine returned a page outside its scratch directory".to_owned(),
                ));
            }
            let raw = std::fs::read(&tile_path).map_err(|error| {
                EngineError::Failed(format!("cannot read the painted page: {error}"))
            })?;
            let expected = (canvas_width as usize)
                .checked_mul(canvas_height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .ok_or(EngineError::OutputTooLarge)?;
            if raw.len() != expected {
                return Err(EngineError::Failed(
                    "the document engine returned an incomplete page".to_owned(),
                ));
            }
            let rgb = straighten_tile(&raw, canvas_width, canvas_height, tile_mode, region.rtl)?;
            let picture = crate::picture::encode_picture_owned(rgb, canvas_width, canvas_height)
                .map_err(|_| EngineError::OutputTooLarge)?;
            pictures.push(picture);
        }
        stdin.write_all(b"DONE\n").await.map_err(|error| {
            EngineError::Failed(format!("cannot finish the document engine: {error}"))
        })?;
        stdin.flush().await.map_err(|error| {
            EngineError::Failed(format!("cannot finish the document engine: {error}"))
        })?;
        let done = read_json_line(&mut reader, deadline).await?;
        if done.get("ok").and_then(Value::as_bool) != Some(true)
            || done.get("kind").and_then(Value::as_str) != Some("done")
        {
            return Err(EngineError::Failed(
                "the document engine did not finish cleanly".to_owned(),
            ));
        }
        drop(stdin);
        let remaining = deadline.saturating_duration_since(Instant::now());
        let status = tokio::time::timeout(remaining.max(Duration::from_millis(1)), child.wait())
            .await
            .map_err(|_| EngineError::Timeout)?
            .map_err(|error| EngineError::Failed(format!("the document engine failed: {error}")))?;
        let stderr = match stderr_task {
            Some(task) => task.await.unwrap_or_default(),
            None => Vec::new(),
        };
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
        })
    }
    .await;
    if result.is_err() {
        kill_process_tree(pid);
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
    result
}

async fn read_json_line(
    reader: &mut BufReader<ChildStdout>,
    deadline: Instant,
) -> Result<Value, EngineError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(EngineError::Timeout);
    }
    let mut line = String::new();
    let read = tokio::time::timeout(remaining, reader.read_line(&mut line))
        .await
        .map_err(|_| EngineError::Timeout)?
        .map_err(|error| {
            EngineError::Failed(format!("cannot read the document engine: {error}"))
        })?;
    if read == 0 {
        return Err(EngineError::Failed(
            "the document engine exited before answering".to_owned(),
        ));
    }
    serde_json::from_str(line.trim()).map_err(|error| {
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
            x: x as f64,
            y: y as f64,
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

async fn poppler_page_count(tools: &PopplerTools, pdf: &[u8]) -> Result<usize, EngineError> {
    let mut command = Command::new(&tools.pdfinfo);
    command.arg("-");
    let output = run_process(command, pdf.to_vec(), OPERATION_TIMEOUT).await?;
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
) -> Result<Picture, EngineError> {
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
    let output = run_process(command, pdf.to_vec(), OPERATION_TIMEOUT).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::Failed(if stderr.trim().is_empty() {
            "Poppler could not render the page".to_owned()
        } else {
            stderr.trim().to_owned()
        }));
    }
    crate::picture::encode_image(&output.stdout, PictureFormat::Png).map_err(|error| {
        EngineError::Failed(format!("the rendered page is not a valid image: {error}"))
    })
}

async fn poppler_render_page(
    tools: &PopplerTools,
    pdf: &[u8],
    dpi: u32,
    page: u32,
) -> Result<Picture, EngineError> {
    render_pdf_page(tools, pdf, dpi, page).await
}

async fn pdf_page_count_from_bytes(bytes: &[u8]) -> Option<u32> {
    let tools = poppler_tools()?;
    poppler_page_count(&tools, bytes)
        .await
        .ok()
        .and_then(|count| u32::try_from(count).ok())
}

async fn soffice_convert(
    soffice: &Path,
    input_path: &Path,
    format: &str,
    sheet: Option<&str>,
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
        .arg(input_path);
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
    env.push(("TMPDIR".into(), profile.as_os_str().to_owned()));
    env.push(("TMP".into(), profile.as_os_str().to_owned()));
    env.push(("TEMP".into(), profile.as_os_str().to_owned()));
    env.push(("SAL_DISABLE_PRINTERLIST".into(), "1".into()));
    env.push(("SAL_DISABLE_DEFAULTPRINTER".into(), "1".into()));
    apply_environment(&mut command, env);
    let output = run_process(command, Vec::new(), OPERATION_TIMEOUT).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::Failed(if stderr.trim().is_empty() {
            format!("LibreOffice exited with {}", output.status)
        } else {
            stderr.trim().to_owned()
        }));
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&outdir)
        .map_err(|error| {
            EngineError::Failed(format!("cannot read the conversion output: {error}"))
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    let Some(file) = files.first() else {
        return Err(EngineError::Failed(
            "LibreOffice produced no output file".to_owned(),
        ));
    };
    let bytes = std::fs::read(file)
        .map_err(|error| EngineError::Failed(format!("cannot read the converted file: {error}")))?;
    if bytes.len() > MAX_OUTPUT_BYTES {
        return Err(EngineError::OutputTooLarge);
    }
    validate_output_format(format, &bytes)?;
    Ok(bytes)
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
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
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
        if next > directory_end {
            return Err("the central directory is invalid");
        }
        cursor = next;
        count += 1;
    }
    if count != entries {
        return Err("the central directory entry count does not match");
    }
    Ok(())
}

async fn missing_fonts_for(input: &InputDocument, extra: Option<Vec<String>>) -> Vec<String> {
    let mut fonts = extra.unwrap_or_default();
    if !is_archive_extension(&input.extension) {
        return normalize_fonts(fonts);
    }
    let bytes = input.bytes.clone();
    let extension = input.extension.clone();
    let detected = tokio::task::spawn_blocking(move || detect_missing_fonts(&bytes, &extension))
        .await
        .unwrap_or_default();
    fonts.extend(detected);
    normalize_fonts(fonts)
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

static INSTALLED_FONTS: LazyLock<Option<std::collections::HashSet<String>>> = LazyLock::new(|| {
    let fc_list = find_on_path(&["fc-list"])?;
    let output = std::process::Command::new(fc_list)
        .arg("--format=%{family}\n")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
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
    (!fonts.is_empty()).then_some(fonts)
});

fn detect_missing_fonts(bytes: &[u8], extension: &str) -> Vec<String> {
    let Some(installed) = INSTALLED_FONTS.as_ref() else {
        return Vec::new();
    };
    let mut missing = Vec::new();
    for font in archive_fonts(bytes, extension) {
        if !installed.contains(&font.to_lowercase()) {
            missing.push(font);
        }
    }
    normalize_fonts(missing)
}

struct ArchiveEntry {
    name: String,
    method: u16,
    compressed_size: usize,
    uncompressed_size: usize,
    local_offset: usize,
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
        let name =
            String::from_utf8_lossy(&bytes[cursor + 46..cursor + 46 + name_len]).into_owned();
        if name.starts_with('/') || name.split('/').any(|part| part == "..") {
            return Err("the archive names an unsafe member");
        }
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
        if !entry.name.to_ascii_lowercase().ends_with(".xml") {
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
    fn id(&self) -> String {
        match self {
            Self::Managed(engine) => format!("managed:{}", engine.executable.display()),
            Self::System(soffice) => format!("system:{}", soffice.display()),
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
        bytes: bytes.as_ref().clone(),
        missing_fonts: missing_fonts.clone(),
    })
}

/// Converts one Office File's bytes to a PDF for the Space's preview endpoint.
///
/// This is the same bounded engine the `document_*` tools use: the managed
/// engine when this machine has one, otherwise the machine's `soffice`. It has
/// one foreground slot of its own so a reader never waits behind queued tool
/// conversions, and keeps its result in the same content-addressed cache. The
/// Space owns file authentication and calls this only for a File it already
/// authorized.
pub async fn convert_document_preview(
    file_name: &str,
    bytes: Vec<u8>,
) -> Result<DocumentPreview, PreviewError> {
    let extension = preview_extension(file_name).ok_or_else(|| {
        PreviewError::Invalid(
            "only Word, PowerPoint, and Excel documents can be previewed".to_owned(),
        )
    })?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(PreviewError::Invalid(
            "the document is empty or larger than the 50 MiB preview limit".to_owned(),
        ));
    }
    if is_archive_extension(extension) {
        validate_archive(&bytes).map_err(|reason| {
            PreviewError::Invalid(format!(
                "the document is not a bounded Office archive: {reason}"
            ))
        })?;
    }
    let digest = sha256_hex(&bytes);
    let engine = select_preview_engine().map_err(preview_error)?;
    let key = format!("preview|{digest}|{extension}|{}", engine.id());
    if let Some(cached) = cache_get(&key)
        && let Some(preview) = cached_preview(&cached)
    {
        return Ok(preview);
    }
    let input = InputDocument {
        shown: file_name.to_owned(),
        path: PathBuf::new(),
        extension: extension.to_owned(),
        bytes,
        digest,
    };
    // The conversion belongs to a detached task: a browser refresh or a
    // closed dialog drops this request future, but the bounded operation still
    // holds its permit, reaches its timeout, and fills the cache for the next
    // reader. A dropped handler therefore cannot leak a queue slot or strip a
    // running converter of its timeout.
    match tokio::spawn(run_preview_conversion(engine, key, input)).await {
        Ok(result) => result,
        Err(_) => Err(PreviewError::Failed),
    }
}

async fn run_preview_conversion(
    engine: PreviewEngine,
    key: String,
    input: InputDocument,
) -> Result<DocumentPreview, PreviewError> {
    // A browser preview waits on its own foreground slot, so it never sits
    // behind a queue of tool conversions; it shares their content-addressed
    // result cache and engine helpers.
    let _permit = acquire_preview_slot().await.map_err(preview_error)?;
    if let Some(cached) = cache_get(&key)
        && let Some(preview) = cached_preview(&cached)
    {
        return Ok(preview);
    }
    let (pdf, missing_fonts) = match engine {
        PreviewEngine::Managed(engine) => {
            let native = native_convert(&engine, &input, "pdf", false, None)
                .await
                .map_err(preview_error)?;
            let missing_fonts = missing_fonts_for(&input, Some(native.missing_fonts)).await;
            (native.bytes, missing_fonts)
        }
        PreviewEngine::System(soffice) => {
            let temp = tempfile::Builder::new()
                .prefix("neha-preview-")
                .tempdir()
                .map_err(|_| PreviewError::Failed)?;
            let input_path = temp.path().join(format!("input.{}", input.extension));
            std::fs::write(&input_path, &input.bytes).map_err(|_| PreviewError::Failed)?;
            let pdf = soffice_convert(&soffice, &input_path, "pdf", None)
                .await
                .map_err(preview_error)?;
            let missing_fonts = missing_fonts_for(&input, None).await;
            (pdf, missing_fonts)
        }
    };
    let result = Arc::new(DocumentResult::Converted {
        bytes: Arc::new(pdf.clone()),
        page_count: None,
        missing_fonts: missing_fonts.clone(),
    });
    cache_put(key, result);
    Ok(DocumentPreview {
        bytes: pdf,
        missing_fonts,
    })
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
        let key = format!("test-cache-{}", std::process::id());
        let small = Arc::new(DocumentResult::Converted {
            bytes: Arc::new(vec![1, 2, 3]),
            page_count: None,
            missing_fonts: Vec::new(),
        });
        cache_put(key.clone(), Arc::clone(&small));
        assert!(cache_get(&key).is_some());
        let huge = Arc::new(DocumentResult::Converted {
            bytes: Arc::new(vec![0; MAX_CACHE_BYTES + 1]),
            page_count: None,
            missing_fonts: Vec::new(),
        });
        cache_put(format!("{key}-huge"), huge);
        assert!(cache_get(&format!("{key}-huge")).is_none());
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
            )
        };
        assert!(matches!(
            render(Some(vec![1]), None, None),
            Err(EngineError::InvalidRequest(_))
        ));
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
}
