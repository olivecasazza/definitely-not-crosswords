//! Spans reach an OTLP/gRPC collector through `telemetry::init`.
//!
//!   OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4317 \
//!     cargo test -p crossword-server --test otlp_export -- --ignored
//! with a collector listening there (e.g. otel/opentelemetry-collector's
//! default config, whose debug exporter logs every received span).

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires an OTLP collector at OTEL_EXPORTER_OTLP_ENDPOINT"]
async fn a_span_is_exported() {
    std::env::set_var("OTEL_SERVICE_NAME", "crosswords-otlp-test");
    let provider = crossword_server::telemetry::init()
        .expect("telemetry initialises")
        .expect("export is on when the endpoint is set");
    {
        let span = tracing::info_span!("otlp_export_probe", probe = "ok");
        let _entered = span.enter();
        tracing::info!("inside the probe span");
    }
    provider
        .force_flush()
        .expect("the collector accepts the batch");
    provider.shutdown().expect("clean shutdown");
}
