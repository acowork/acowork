//! The embedding backend in force, as the Gateway arbitrates it.
//!
//! The Gateway owns the local-ONNX-vs-cloud decision and publishes the winner
//! on `acowork/global/embedding_models` (see `AvailableEmbeddingModels` in
//! `acowork-core/proto/mqtt_payload.proto`). Doc reads that verdict from the
//! same `GET /api/global-resources` snapshot the memory service pulls — it
//! never picks a backend itself, and never falls back to a hard-coded
//! `127.0.0.1:18080`.
//!
//! Read is cached for [`CACHE_TTL`]: a provider switch has to take effect
//! within seconds, but not cost a Gateway round-trip per embed batch.

use std::time::{Duration, Instant};

use parking_lot::Mutex;

use acowork_core::mqtt_proto::{AvailableEmbeddingModels, DataEnvelope, data_envelope};
use base64::Engine as _;
use prost::Message as _;

use crate::state::GatewayEndpoint;

/// Topic carrying `AvailableEmbeddingModels`.
const TOPIC_EMBEDDING_MODELS: &str = "acowork/global/embedding_models";

/// How long a resolved target is trusted before re-reading the Gateway.
const CACHE_TTL: Duration = Duration::from_secs(5);

/// One embedding backend, fully resolved: everything needed to POST
/// `/embeddings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedTarget {
    /// OpenAI-compatible base URL without the `/embeddings` suffix.
    pub base_url: String,
    /// Model id for the request body (`""` = the endpoint's default).
    pub model_id: String,
    /// Vector width the backend emits (0 = unknown).
    pub dimension: usize,
    /// Decrypted API key; `None` for the local ONNX sidecar.
    pub api_key: Option<String>,
}

impl EmbedTarget {
    /// Identity of the backend without its credential. Stored next to the
    /// vectors: a mismatch means the stored rows were built by another model
    /// and cannot be mixed with new ones.
    pub fn fingerprint(&self) -> String {
        format!("{}|{}|{}", self.base_url, self.model_id, self.dimension)
    }
}

/// Reads (and briefly caches) the Gateway's effective embedding target.
pub struct EmbedTargetResolver {
    gateway: GatewayEndpoint,
    cache: Mutex<Option<(Instant, Option<EmbedTarget>)>>,
}

impl EmbedTargetResolver {
    pub fn new(gateway: GatewayEndpoint) -> Self {
        Self {
            gateway,
            cache: Mutex::new(None),
        }
    }

    /// The backend in force, or `None` when the Gateway says none is (no
    /// embedding topic / `effective` absent / Gateway unreachable).
    pub async fn current(&self) -> Option<EmbedTarget> {
        if let Some((at, cached)) = self.cache.lock().as_ref()
            && at.elapsed() < CACHE_TTL
        {
            return cached.clone();
        }
        // Fetch outside the lock — the HTTP call must not serialise readers.
        let fetched = self.fetch().await;
        *self.cache.lock() = Some((Instant::now(), fetched.clone()));
        fetched
    }

    async fn fetch(&self) -> Option<EmbedTarget> {
        let url = format!("{}/api/global-resources", self.gateway.url);
        let mut call = self
            .gateway
            .client
            .get(&url)
            .timeout(Duration::from_secs(5));
        if let Some(token) = &self.gateway.token {
            call = call.bearer_auth(token);
        }
        let body: serde_json::Value = match call.send().await {
            Ok(resp) if resp.status().is_success() => match resp.json().await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(error = %e, "global-resources body did not parse");
                    return None;
                }
            },
            // 503 = Gateway not ready yet; not an error worth shouting about.
            Ok(_) => return None,
            Err(e) => {
                tracing::warn!(error = %e, url = %url, "global-resources pull failed");
                return None;
            }
        };
        let encoded = body["topics"][TOPIC_EMBEDDING_MODELS].as_str()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        let envelope = DataEnvelope::decode(&bytes[..]).ok()?;
        let Some(data_envelope::Payload::AvailableEmbeddingModels(AvailableEmbeddingModels {
            effective: Some(effective),
            ..
        })) = envelope.payload
        else {
            return None;
        };
        if effective.base_url.is_empty() {
            return None;
        }
        Some(EmbedTarget {
            base_url: effective.base_url,
            model_id: effective.model_id,
            dimension: effective.dimension as usize,
            api_key: (!effective.api_key.is_empty()).then_some(effective.api_key),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_changes_with_model_and_dimension() {
        let base = EmbedTarget {
            base_url: "http://127.0.0.1:18080/v1".into(),
            model_id: "bge-m3".into(),
            dimension: 1024,
            api_key: None,
        };
        assert_eq!(
            base.fingerprint(),
            base.clone().fingerprint(),
            "same backend, same fingerprint"
        );
        let other_model = EmbedTarget {
            model_id: "bge-small-zh-v1.5".into(),
            ..base.clone()
        };
        assert_ne!(base.fingerprint(), other_model.fingerprint());
        let other_dim = EmbedTarget {
            dimension: 512,
            ..base.clone()
        };
        assert_ne!(base.fingerprint(), other_dim.fingerprint());
    }
}
