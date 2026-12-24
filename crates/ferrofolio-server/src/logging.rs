//! What reaches the server's log. It must not tell who uses the server, what
//! they own or how to sign in as them; `tests/logs.rs` checks that.

use axum::extract::MatchedPath;
use axum::http::Request;
use tracing::{Level, Metadata, Span, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;

use crate::Config;

/// Modules that may write below `info`. Libraries put request values there.
const VERBOSE: [&str; 2] = ["ferrofolio", "tower_http::trace"];
/// Quotes the passkeys it rejects, even in errors.
const SILENT: &str = "webauthn_rs";

fn vetted(event: &Metadata<'_>) -> bool {
    let from = |module| event.target().starts_with(module);
    !from(SILENT) && (*event.level() <= Level::INFO || VERBOSE.into_iter().any(from))
}

/// The log as `FERROFOLIO_LOG` and `FERROFOLIO_LOG_FORMAT` ask for it.
pub fn subscriber<W>(config: &Config, writer: W) -> Box<dyn Subscriber + Send + Sync>
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let filter = EnvFilter::try_new(&config.log).unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer);
    if config.log_json {
        Box::new(builder.json().finish().with(filter_fn(vetted)))
    } else {
        Box::new(builder.finish().with(filter_fn(vetted)))
    }
}

/// Names the route instead of the address, which carries login codes,
/// invitations and search terms.
pub fn request_span<B>(req: &Request<B>) -> Span {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or("unknown", MatchedPath::as_str);
    tracing::debug_span!(target: "tower_http::trace", "request", method = %req.method(), route)
}
