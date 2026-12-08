//! Process diagnostics: structured logs, panic capture, and
//! the one place that installs them.
//!
//! The binary calls [`init`] once, after parsing the command line and before a
//! command touches the home. A library never calls it; a crate that emits
//! events stays silent when no subscriber is installed.
//!
//! `eng/diagnostics.md` states the event catalog and the field allowlist. This
//! module implements the process-wide rules: `NEHA_LOG`, `NEHA_LOG_FORMAT`,
//! `NEHA_ENV` and the JSON line shape.

use std::cell::Cell;
use std::panic;
use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::SdkTracerProvider;
use serde_json::json;
use tracing_subscriber::Layer as _;
use tracing_subscriber::Registry;
use tracing_subscriber::filter::{EnvFilter, FilterExt as _, Targets, filter_fn};
use tracing_subscriber::layer::Filter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// The way this process is used, which selects its service name and default
/// log level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// `neha serve`: a long-lived Space.
    Serve,
    /// `neha serve --role gateway`: a long-lived Cluster router.
    Gateway,
    /// `neha serve --role host`: the stateless root-domain control plane.
    Host,
    /// `neha computer run` and `neha computer worker`: a long-lived daemon.
    Computer,
    /// `neha supervisor`: the local container Worker backend.
    Supervisor,
    /// Any one-shot command; its output is the result, not a log stream.
    Cli,
}

impl Mode {
    fn service(self) -> &'static str {
        match self {
            Self::Serve => "neha-space",
            Self::Gateway => "neha-gateway",
            Self::Host => "neha-host",
            Self::Computer => "neha-computer",
            Self::Supervisor => "neha-supervisor",
            Self::Cli => "neha-cli",
        }
    }

    fn default_level(self) -> &'static str {
        match self {
            Self::Serve | Self::Gateway | Self::Host | Self::Computer | Self::Supervisor => "info",
            Self::Cli => "warn",
        }
    }
}

/// The trace provider stays alive for the process so a span created in a
/// library has a valid context; no exporter is attached.
static TRACER_PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

/// Installs the subscriber, the panic hook, and the JSON line fields.
///
/// An invalid `NEHA_LOG`, `NEHA_LOG_FORMAT`, or `NEHA_ENV` fails before a
/// command opens its home, so a typo cannot leave a Space half started.
pub fn init(mode: Mode) -> Result<()> {
    let filters = match std::env::var("NEHA_LOG") {
        Ok(value) => {
            let value = value.trim().to_owned();
            if value.is_empty() {
                bail!("NEHA_LOG is empty; name a level or directives");
            }
            value
        }
        Err(std::env::VarError::NotPresent) => mode.default_level().to_owned(),
        Err(std::env::VarError::NotUnicode(_)) => {
            bail!("NEHA_LOG is not valid UTF-8");
        }
    };
    let format = match std::env::var("NEHA_LOG_FORMAT") {
        Ok(value) if value == "json" => Format::Json,
        Ok(value) if value == "text" => Format::Text,
        Ok(value) => bail!("NEHA_LOG_FORMAT must be `json` or `text`, not `{value}`"),
        Err(std::env::VarError::NotPresent) => Format::Json,
        Err(std::env::VarError::NotUnicode(_)) => {
            bail!("NEHA_LOG_FORMAT is not valid UTF-8");
        }
    };
    let environment = environment()?;
    let filter = directive_filter(&filters)?;
    opentelemetry::global::set_text_map_propagator(
        opentelemetry_sdk::propagation::TraceContextPropagator::new(),
    );

    let service = mode.service();
    let version = env!("CARGO_PKG_VERSION");
    let provider = SdkTracerProvider::builder().build();
    TRACER_PROVIDER
        .set(provider)
        .map_err(|_| anyhow!("diagnostics were initialized twice"))?;

    match format {
        Format::Json => {
            let otel_layer = tracer_layer();
            let mut json_layer = json_subscriber::fmt::layer()
                .with_current_span(false)
                .with_span_list(false)
                .flatten_event(true)
                .with_writer(std::io::stderr);
            {
                let inner = json_layer.inner_layer_mut();
                inner.with_opentelemetry_ids(true);
                inner.add_static_field("service", json!(service));
                inner.add_static_field("service_version", json!(version));
                inner.add_static_field("deployment_environment", json!(environment));
            }
            tracing_subscriber::registry()
                .with(json_layer.with_filter(filter_fn(diagnostic_target).and(filter)))
                .with(otel_layer.with_filter(filter_fn(diagnostic_target)))
                .try_init()
                .map_err(|error| anyhow!("cannot install the log subscriber: {error}"))?;
        }
        Format::Text => {
            let otel_layer = tracer_layer();
            let fmt_layer = tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .with_target(true);
            tracing_subscriber::registry()
                .with(fmt_layer.with_filter(filter_fn(diagnostic_target).and(filter)))
                .with(otel_layer.with_filter(filter_fn(diagnostic_target)))
                .try_init()
                .map_err(|error| anyhow!("cannot install the log subscriber: {error}"))?;
        }
    }

    install_panic_hook();
    tracing::debug!(
        target: "neha::diag",
        event = "diag.start",
        log_format = ?format,
        "diagnostics initialized"
    );

    Ok(())
}

/// Flushes anything a future sink holds.
///
/// The stderr sink is unbuffered; the function exists so callers have one
/// shutdown point when a file or network sink joins the design.
pub fn shutdown() {
    tracing::debug!(target: "neha::diag", event = "diag.shutdown", "diagnostics stopping");
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Format {
    Json,
    Text,
}

/// Targets a Neha diagnostic may use. A dependency target is never enabled,
/// because a dependency logs its own request and message payloads.
const TARGET_PREFIX: &str = "neha::";

fn diagnostic_target(meta: &tracing::Metadata<'_>) -> bool {
    meta.target().starts_with(TARGET_PREFIX)
}

fn environment() -> Result<String> {
    const ALLOWED: [&str; 4] = ["development", "staging", "production", "test"];

    match std::env::var("NEHA_ENV") {
        Ok(value) if ALLOWED.contains(&value.as_str()) => Ok(value),
        Ok(value) => {
            bail!("NEHA_ENV must be one of development, staging, production, test, not `{value}`")
        }
        Err(std::env::VarError::NotPresent) => Ok("production".to_owned()),
        Err(std::env::VarError::NotUnicode(_)) => bail!("NEHA_ENV is not valid UTF-8"),
    }
}

/// Builds the level filter from `RUST_LOG`-style directives.
///
/// A plain list of levels and `target=level` pairs goes through [`Targets`],
/// which keeps no state per span. A directive that names a span or field needs
/// [`EnvFilter`], the only filter that understands it. The function refuses an
/// invalid directive instead of silently dropping it.
fn directive_filter(directives: &str) -> Result<Box<dyn Filter<Registry> + Send + Sync>> {
    if directives
        .split(',')
        .any(|directive| directive.trim().is_empty())
    {
        bail!("NEHA_LOG has an empty directive");
    }

    if plain_directives(directives) {
        let targets = directives
            .parse::<Targets>()
            .map_err(|error| anyhow!("invalid NEHA_LOG directive `{directives}`: {error}"))?;
        return Ok(Box::new(targets));
    }

    let env_filter = EnvFilter::try_new(directives)
        .map_err(|error| anyhow!("invalid NEHA_LOG directive `{directives}`: {error}"))?;
    Ok(Box::new(env_filter))
}

fn plain_directives(directives: &str) -> bool {
    directives.split(',').all(|directive| {
        let directive = directive.trim();
        !directive.is_empty()
            && !directive.starts_with('=')
            && !directive.ends_with('=')
            && directive.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | ':' | '-' | '=')
            })
    })
}

fn tracer_layer<S>()
-> tracing_opentelemetry::OpenTelemetryLayer<S, opentelemetry_sdk::trace::SdkTracer>
where
    S: tracing::Subscriber + for<'span> tracing_subscriber::registry::LookupSpan<'span>,
{
    let provider = TRACER_PROVIDER
        .get()
        .expect("the trace provider is installed before the subscriber");
    tracing_opentelemetry::layer().with_tracer(provider.tracer("neha"))
}

fn install_panic_hook() {
    panic::set_hook(Box::new(|info| {
        if IN_PANIC_HOOK.with(|flag| flag.replace(true)) {
            return;
        }

        let location = info.location().map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        });
        let thread = std::thread::current()
            .name()
            .map(str::to_owned)
            .unwrap_or_else(|| "unnamed".to_owned());

        let frames = backtrace_frames();
        if let Some(frames) = &frames {
            tracing::error!(
                target: "neha::diag",
                event = "diag.panic",
                location = location.as_deref(),
                thread = thread.as_str(),
                frames = ?frames,
                "the process panicked"
            );
        } else {
            tracing::error!(
                target: "neha::diag",
                event = "diag.panic",
                location = location.as_deref(),
                thread = thread.as_str(),
                "the process panicked"
            );
        }

        // The default hook prints the payload verbatim. A panic message can
        // carry content, so neither output copies it; a backtrace is printed
        // only when the operator asks for one.
        eprintln!(
            "thread '{thread}' panicked at {} (the panic message is not recorded by diagnostics)",
            location.as_deref().unwrap_or("an unknown location")
        );
        if let Some(frames) = frames {
            for (index, frame) in frames.iter().enumerate() {
                eprintln!("  {index}: {frame}");
            }
        }

        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }));
}

fn backtrace_enabled() -> bool {
    backtrace_enabled_with(
        std::env::var("NEHA_LOG_BACKTRACE").ok().as_deref(),
        std::env::var_os("RUST_BACKTRACE").is_some_and(|value| value != "0"),
    )
}

fn backtrace_enabled_with(neha: Option<&str>, legacy: bool) -> bool {
    match neha {
        Some(value) => value == "1",
        None => legacy,
    }
}

/// Captures at most five symbol/file/line frames. The default backtrace
/// formatter is never printed: it can include absolute paths and symbol detail
/// beyond the diagnostic allowlist.
fn backtrace_frames() -> Option<Vec<String>> {
    backtrace_enabled().then(captured_frames)
}

fn captured_frames() -> Vec<String> {
    let backtrace = std::backtrace::Backtrace::force_capture();
    let mut frames = Vec::new();
    let mut symbol: Option<String> = None;
    for line in backtrace.to_string().lines() {
        let line = line.trim();
        if let Some((index, name)) = line.split_once(": ")
            && !index.is_empty()
            && index.bytes().all(|byte| byte.is_ascii_digit())
        {
            if name.contains("0x") {
                symbol = None;
                continue;
            }
            if let Some(previous) = symbol.replace(name.to_owned()) {
                frames.push(sanitize_frame(&previous));
                if frames.len() == 5 {
                    return frames;
                }
            }
        } else if let Some(location) = line.strip_prefix("at ")
            && let Some(symbol) = &mut symbol
        {
            let parts: Vec<&str> = location.rsplitn(3, ':').collect();
            let (file, line) = match parts.as_slice() {
                [_, line, file] => (*file, Some(*line)),
                [line, file] => (*file, Some(*line)),
                _ => (location, None),
            };
            if let Some(file) = std::path::Path::new(file).file_name() {
                symbol.push_str(" at ");
                symbol.push_str(&sanitize_frame(&file.to_string_lossy()));
                if let Some(line) = line {
                    symbol.push(':');
                    symbol.push_str(line);
                }
            }
        }
    }
    if let Some(symbol) = symbol
        && frames.len() < 5
    {
        frames.push(sanitize_frame(&symbol));
    }
    frames
}

fn sanitize_frame(value: &str) -> String {
    let mut value: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(512)
        .collect();
    if value.is_empty() {
        value.push_str("<unknown>");
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{
        backtrace_enabled_with, captured_frames, directive_filter, plain_directives, sanitize_frame,
    };

    #[test]
    fn plain_directives_use_the_stateless_filter() {
        assert!(plain_directives("info"));
        assert!(plain_directives("info,neha_space=debug,hyper=off"));
        assert!(!plain_directives("[span]=debug"));
        assert!(!plain_directives("info,,debug"));
        assert!(!plain_directives("=debug"));
    }

    #[test]
    fn a_directive_list_is_accepted_or_refused_as_a_whole() {
        assert!(directive_filter("info").is_ok());
        assert!(directive_filter("info,neha_space=debug").is_ok());
        assert!(directive_filter("[span]=debug").is_ok());
        assert!(directive_filter("info,").is_err());
        assert!(directive_filter("=debug").is_err());
        assert!(directive_filter("[span=debug").is_err());
    }

    #[test]
    fn a_backtrace_keeps_only_five_bounded_symbol_frames() {
        let frames = captured_frames();
        assert!(
            !frames.is_empty(),
            "the test runtime exposes backtrace symbols"
        );
        assert!(frames.len() <= 5);
        for frame in frames {
            assert!(frame.len() <= 512);
            assert!(!frame.contains("/"), "no absolute source path: {frame}");
            assert!(!frame.contains("0x"), "no frame address: {frame}");
        }
    }

    #[test]
    fn a_frame_drops_control_characters_and_bounds_its_text() {
        assert_eq!(sanitize_frame("neha::work\nsecret"), "neha::worksecret");
        assert_eq!(sanitize_frame("").len(), "<unknown>".len());
        assert_eq!(sanitize_frame(&"x".repeat(600)).len(), 512);
    }

    #[test]
    fn the_backtrace_switch_is_explicit_and_the_legacy_setting_is_only_a_fallback() {
        assert!(!backtrace_enabled_with(None, false));
        assert!(backtrace_enabled_with(None, true));
        assert!(backtrace_enabled_with(Some("1"), false));
        assert!(!backtrace_enabled_with(Some("0"), true));
        assert!(!backtrace_enabled_with(Some("yes"), true));
    }
}
