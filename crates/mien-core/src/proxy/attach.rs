//! Production [`ProxyAttach`] over the shared Xray engine.
//!
//! The engine owns one Xray process per host. Each supervised runtime gets its
//! own loopback HTTP inbound and route rule, while the outbound is shared by
//! `outbound_key`. Credentials stay inside the in-memory `OutboundSpec` and the
//! gRPC request body; nothing is written to disk or argv.
//!
//! A host registers the engine binary so an exit can be rebuilt on the same API
//! port with bounded backoff (REQ-PROXY-022). [`GatewayAttach::spawn_exit_watch`]
//! is the production detector: one task probes the shared child and calls
//! [`GatewayAttach::recover`], and the caller tears down the runtimes an
//! exhausted window names.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::error::{CoreError, ErrorCode};
use crate::runtime::{ProxyAttach, ProxyAttachment};

use super::api::XrayApi;
use super::engine::{EngineBinary, EngineController, EngineExit, EngineProcess, RuntimeBinding};
use super::keys::{OutboundKey, OutboundSpec};

/// Interval between shared-engine exit probes.
///
/// One shared child per host, so a single poller is enough; the interval only
/// bounds how long a crash can go unnoticed.
pub const ENGINE_EXIT_POLL: Duration = Duration::from_millis(250);

/// Adapter that binds one runtime to the shared engine.
pub struct GatewayAttach<A: XrayApi> {
    controller: Arc<EngineController<A>>,
    /// The profile outbound. `None` on the engine-wide recovery handle, which
    /// only releases bindings and drives recovery.
    spec: Option<OutboundSpec>,
}

impl<A: XrayApi> GatewayAttach<A> {
    /// Creates the adapter for one proxy configuration.
    pub fn new(controller: Arc<EngineController<A>>, spec: OutboundSpec) -> Self {
        Self {
            controller,
            spec: Some(spec),
        }
    }

    /// Engine-wide handle over the shared controller (REQ-PROXY-022).
    ///
    /// Production keeps exactly one of these per engine: the exit watcher and
    /// the failure teardown need a [`ProxyAttach`] that belongs to no profile, so
    /// it must not keep any profile's credentials alive.
    pub fn recovery(controller: Arc<EngineController<A>>) -> Self {
        Self {
            controller,
            spec: None,
        }
    }

    /// The shared outbound key the adapter reuses.
    pub fn outbound_key(&self) -> Option<&OutboundKey> {
        self.spec.as_ref().map(|spec| &spec.key)
    }

    /// Registers the binary every rebuild spawns, and the API port to keep.
    pub fn register_engine(&self, binary: EngineBinary) {
        self.controller.register_binary(binary);
    }

    /// Tells the controller which runtime owns a freshly started engine.
    pub async fn adopt_holder(&self, process: EngineProcess, runtime_id: &str) {
        self.controller.adopt_engine(process, runtime_id).await;
    }

    /// Takes over an engine started for this runtime, unless one is already live.
    pub async fn claim_slot(&self, runtime_id: &str) {
        if let Some(process) = self.controller.detach_engine(runtime_id).await {
            self.adopt_holder(process, runtime_id).await;
        }
    }

    /// Handles a live-engine exit: fail closed, then rebuild within the bounded
    /// window on the original ports. A successful rebuild leaves bound kernels
    /// running; an exhausted window names the runtimes to tear down. `None` when
    /// no live process was there to take.
    pub async fn recover(&self) -> Option<EngineExit> {
        self.controller.recover().await
    }
}

impl<A: XrayApi + 'static> GatewayAttach<A> {
    /// Spawns the production exit watcher for the shared engine.
    ///
    /// One watcher per engine is enough: the host owns a single Xray child, and
    /// polling `try_wait` keeps that child owned by the controller so `stop` and
    /// `Drop` still reach it. The task holds only a weak handle and ends with the
    /// engine; every detected exit yields one [`EngineExit`] on the returned
    /// receiver.
    pub fn spawn_exit_watch(self: &Arc<Self>) -> mpsc::UnboundedReceiver<EngineExit> {
        let (tx, rx) = mpsc::unbounded_channel();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(ENGINE_EXIT_POLL).await;
                let Some(attach) = weak.upgrade() else {
                    break;
                };
                if !attach.controller.engine_exited().await {
                    continue;
                }
                let Some(outcome) = attach.recover().await else {
                    continue;
                };
                if tx.send(outcome).is_err() {
                    break;
                }
            }
        });
        rx
    }
}

impl<A: XrayApi + 'static> ProxyAttach for GatewayAttach<A> {
    fn attach(&self, runtime_id: &str) -> Result<ProxyAttachment, CoreError> {
        let Some(spec) = &self.spec else {
            return Err(CoreError::validation(
                ErrorCode::ProxyEngineNotReady,
                "the shared engine recovery handle cannot bind a runtime",
            ));
        };
        let port = free_loopback_port()?;
        let binding = RuntimeBinding {
            runtime_id: runtime_id.to_owned(),
            outbound_key: spec.key.clone(),
            inbound_tag: super::gateway::inbound_tag(runtime_id),
            rule_tag: super::gateway::rule_tag(runtime_id),
            proxy_port: port,
        };
        self.controller.acquire(binding, spec)?;
        Ok(ProxyAttachment {
            port,
            // The durable `proxy_outbounds` key is the shared outbound's key,
            // not the runtime id: two profiles with the same node/credentials
            // must land on one row.
            outbound_key: spec.key.to_string(),
        })
    }

    fn detach(&self, runtime_id: &str) -> Result<(), CoreError> {
        self.controller.release(runtime_id).map(|_| ())
    }
}

fn free_loopback_port() -> Result<u16, CoreError> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| {
        CoreError::validation(
            ErrorCode::ProxyInboundConflict,
            "no loopback port available",
        )
    })?;
    listener
        .local_addr()
        .map(|address| address.port())
        .map_err(|_| CoreError::validation(ErrorCode::ProxyInboundConflict, "no loopback port"))
}
