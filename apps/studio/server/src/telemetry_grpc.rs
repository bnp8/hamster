//! Standard OTLP/gRPC on Studio's origin; producer authentication stays in Signals.
use crate::AppState;
use axum::Router;
use opentelemetry_proto::tonic::collector::{
    logs::v1 as logs, metrics::v1 as metrics, trace::v1 as traces,
};
use std::time::Duration;
use tonic::{
    Request, Response, Status,
    codec::CompressionEncoding,
    transport::{Channel, Endpoint},
};

#[derive(Clone)]
struct Forwarder(Channel);
fn authenticated<T>(request: Request<T>) -> Result<Request<T>, Status> {
    let auth = request
        .metadata()
        .get("authorization")
        .cloned()
        .ok_or_else(|| Status::unauthenticated("Telemetry credential required"))?;
    if !auth.to_str().is_ok_and(|v| v.starts_with("Bearer ")) {
        return Err(Status::unauthenticated("Telemetry credential required"));
    }
    let mut downstream = Request::new(request.into_inner());
    downstream.metadata_mut().insert("authorization", auth);
    Ok(downstream)
}
#[tonic::async_trait]
impl logs::logs_service_server::LogsService for Forwarder {
    async fn export(
        &self,
        r: Request<logs::ExportLogsServiceRequest>,
    ) -> Result<Response<logs::ExportLogsServiceResponse>, Status> {
        logs::logs_service_client::LogsServiceClient::new(self.0.clone())
            .export(authenticated(r)?)
            .await
            .map_err(|e| Status::new(e.code(), "Telemetry export unavailable"))
    }
}
#[tonic::async_trait]
impl traces::trace_service_server::TraceService for Forwarder {
    async fn export(
        &self,
        r: Request<traces::ExportTraceServiceRequest>,
    ) -> Result<Response<traces::ExportTraceServiceResponse>, Status> {
        traces::trace_service_client::TraceServiceClient::new(self.0.clone())
            .export(authenticated(r)?)
            .await
            .map_err(|e| Status::new(e.code(), "Telemetry export unavailable"))
    }
}
#[tonic::async_trait]
impl metrics::metrics_service_server::MetricsService for Forwarder {
    async fn export(
        &self,
        r: Request<metrics::ExportMetricsServiceRequest>,
    ) -> Result<Response<metrics::ExportMetricsServiceResponse>, Status> {
        metrics::metrics_service_client::MetricsServiceClient::new(self.0.clone())
            .export(authenticated(r)?)
            .await
            .map_err(|e| Status::new(e.code(), "Telemetry export unavailable"))
    }
}
pub fn router() -> Router<AppState> {
    let configured = || -> Option<Forwarder> {
        let base = studio_core::env::var("STUDIO_SIGNALS_URL").ok()?;
        let url = url::Url::parse(&base).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let endpoint = Endpoint::from_shared(base)
            .ok()?
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15));
        Some(Forwarder(endpoint.connect_lazy()))
    };
    let Some(proxy) = configured() else {
        return Router::new();
    };
    services(proxy)
}

fn services<S: Clone + Send + Sync + 'static>(proxy: Forwarder) -> Router<S> {
    Router::new()
        .route_service(
            "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
            logs::logs_service_server::LogsServiceServer::new(proxy.clone())
                .accept_compressed(CompressionEncoding::Gzip)
                .max_decoding_message_size(4 * 1024 * 1024),
        )
        .route_service(
            "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
            traces::trace_service_server::TraceServiceServer::new(proxy.clone())
                .accept_compressed(CompressionEncoding::Gzip)
                .max_decoding_message_size(4 * 1024 * 1024),
        )
        .route_service(
            "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export",
            metrics::metrics_service_server::MetricsServiceServer::new(proxy)
                .accept_compressed(CompressionEncoding::Gzip)
                .max_decoding_message_size(4 * 1024 * 1024),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry_proto::tonic::trace::v1::{ResourceSpans, ScopeSpans, Span};
    use std::sync::{Arc, Mutex};
    use tonic::Code;

    #[derive(Clone, Default)]
    struct Signals(Arc<Mutex<Vec<traces::ExportTraceServiceRequest>>>);
    #[tonic::async_trait]
    impl traces::trace_service_server::TraceService for Signals {
        async fn export(
            &self,
            r: Request<traces::ExportTraceServiceRequest>,
        ) -> Result<Response<traces::ExportTraceServiceResponse>, Status> {
            self.0.lock().unwrap().push(r.into_inner());
            Ok(Response::new(Default::default()))
        }
    }

    async fn serve(router: Router) -> Channel {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Endpoint::from_shared(address).unwrap().connect_lazy()
    }

    /// What a standard Collector sends by default, and the size limit after it is unpacked.
    #[tokio::test]
    async fn gzip_batches_reach_signals_within_the_size_limit() {
        let signals = Signals::default();
        let upstream = serve(Router::new().route_service(
            "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
            traces::trace_service_server::TraceServiceServer::new(signals.clone()),
        ))
        .await;
        let studio = traces::trace_service_client::TraceServiceClient::new(
            serve(services(Forwarder(upstream))).await,
        );
        let mut plain = studio.clone();
        let mut collector = studio.send_compressed(CompressionEncoding::Gzip);
        let batch = |name: String| traces::ExportTraceServiceRequest {
            resource_spans: vec![ResourceSpans {
                scope_spans: vec![ScopeSpans {
                    spans: vec![Span {
                        name,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let mut send = async |name: String| {
            let mut request = Request::new(batch(name));
            request
                .metadata_mut()
                .insert("authorization", "Bearer key".parse().unwrap());
            collector.export(request).await
        };
        send("GET /orders".into())
            .await
            .expect("a gzip batch is accepted");
        assert_eq!(*signals.0.lock().unwrap(), [batch("GET /orders".into())]);
        let refused = send("a".repeat(5 * 1024 * 1024)).await.unwrap_err();
        assert_eq!(refused.code(), Code::ResourceExhausted);
        assert_eq!(signals.0.lock().unwrap().len(), 1);
        let mut request = Request::new(batch("GET /plain".into()));
        request
            .metadata_mut()
            .insert("authorization", "Bearer key".parse().unwrap());
        plain
            .export(request)
            .await
            .expect("an uncompressed batch is still accepted");
        assert_eq!(signals.0.lock().unwrap().len(), 2);
        let unsigned = plain.export(batch("GET /unsigned".into())).await;
        assert_eq!(unsigned.unwrap_err().code(), Code::Unauthenticated);
        assert_eq!(signals.0.lock().unwrap().len(), 2);
    }
}
