//! Logging and tracing setup.
//!
//! Logs always go to stdout (fmt layer, `RUST_LOG`, default `info`). When
//! `OTEL_EXPORTER_OTLP_ENDPOINT` is set, spans are also exported over OTLP/gRPC
//! (cluster: Tempo at tempo.monitoring.svc.cluster.local:4317) under
//! `OTEL_SERVICE_NAME` (default `crosswords`). Unset, nothing is exported and
//! nothing is dialled.

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::SdkTracerProvider;
use opentelemetry_sdk::Resource;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

/// Where and as what to export spans; `None` when export is off.
#[derive(Debug, PartialEq, Eq)]
pub struct OtlpConfig {
    pub endpoint: String,
    pub service_name: String,
}

impl OtlpConfig {
    /// Read the standard OpenTelemetry variables through `get`.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let endpoint = get("OTEL_EXPORTER_OTLP_ENDPOINT")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())?;
        let service_name = get("OTEL_SERVICE_NAME")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "crosswords".to_owned());
        Some(Self {
            endpoint,
            service_name,
        })
    }
}

/// Install the global subscriber. Returns the tracer provider when spans are
/// exported, so the caller keeps it alive (dropping it stops export).
pub fn init() -> anyhow::Result<Option<SdkTracerProvider>> {
    let filter = EnvFilter::new(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()));
    let Some(config) = OtlpConfig::from_vars(|k| std::env::var(k).ok()) else {
        tracing_subscriber::registry()
            .with(filter)
            .with(fmt::layer())
            .init();
        return Ok(None);
    };
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .with_endpoint(&config.endpoint)
        .build()?;
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(
            Resource::builder()
                .with_service_name(config.service_name.clone())
                .build(),
        )
        .build();
    let tracer = provider.tracer("crossword-server");
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer())
        .with(tracing_opentelemetry::layer().with_tracer(tracer))
        .init();
    tracing::info!(
        "exporting traces to {} as {}",
        config.endpoint,
        config.service_name
    );
    Ok(Some(provider))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn export_is_off_without_an_endpoint() {
        assert_eq!(OtlpConfig::from_vars(vars(&[])), None);
        assert_eq!(
            OtlpConfig::from_vars(vars(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "  ")])),
            None
        );
        assert_eq!(
            OtlpConfig::from_vars(vars(&[("OTEL_SERVICE_NAME", "x")])),
            None,
            "a service name alone does not turn export on"
        );
    }

    #[test]
    fn the_service_name_defaults_and_can_be_overridden() {
        let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://tempo:4317");
        assert_eq!(
            OtlpConfig::from_vars(vars(&[endpoint])),
            Some(OtlpConfig {
                endpoint: "http://tempo:4317".into(),
                service_name: "crosswords".into()
            })
        );
        assert_eq!(
            OtlpConfig::from_vars(vars(&[
                endpoint,
                ("OTEL_SERVICE_NAME", "crosswords-staging")
            ]))
            .map(|c| c.service_name),
            Some("crosswords-staging".into())
        );
    }
}
