use super::types::{Envelope, Instrument, PerpMeta};
use anyhow::{anyhow, bail, Context, Result};
use perps_core::{execute_with_retry, RateLimiter, RetryConfig};
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const INFO_URL: &str = "https://rpc.txflow.com/info";
/// Without this header responses come unwrapped, in a shape the docs do not describe.
const API_VERSION: &str = "2026-08-16";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Market ids do not change; refreshing only picks up new and delisted markets.
const MARKETS_TTL: Duration = Duration::from_secs(600);

/// Live markets keyed by TxFlow name (`BTC-USDC`).
pub type Instruments = HashMap<String, Instrument>;

/// `POST /info` access and the name-to-id lookup, shared by the REST and WebSocket clients.
pub struct Api {
    http: reqwest::Client,
    rate_limiter: RateLimiter,
    /// The lock is held across the fetch, so concurrent callers wait for one request instead
    /// of each sending their own.
    markets: Mutex<Option<(Instant, Arc<Instruments>)>>,
}

impl Api {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
            rate_limiter: RateLimiter::txflow(),
            markets: Mutex::new(None),
        }
    }

    pub async fn info<T: DeserializeOwned>(&self, request: serde_json::Value) -> Result<T> {
        let body = execute_with_retry(&RetryConfig::default(), || {
            self.rate_limiter.execute(|| async {
                tracing::trace!(%request, "TxFlow POST /info");
                let response = self
                    .http
                    .post(INFO_URL)
                    .header("x-api-version", API_VERSION)
                    .json(&request)
                    .timeout(REQUEST_TIMEOUT)
                    .send()
                    .await
                    .context("TxFlow request failed")?;
                let status = response.status();
                let body = response.text().await?;
                if !status.is_success() {
                    // `execute_with_retry` recognises rate limiting by the "429" in this text.
                    bail!(
                        "TxFlow API returned HTTP {status} for {request}: {}",
                        body.trim()
                    );
                }
                Ok(body)
            })
        })
        .await?;
        let envelope: Envelope<T> = serde_json::from_str(&body)
            .with_context(|| format!("unexpected TxFlow response to {request}"))?;
        match envelope {
            Envelope {
                success: true,
                data: Some(data),
                ..
            } => Ok(data),
            Envelope { message, .. } => bail!(
                "TxFlow API rejected {request}: {}",
                message.unwrap_or_default()
            ),
        }
    }

    /// Markets open for trading, at most `max_age` old.
    pub async fn instruments(&self, max_age: Duration) -> Result<Arc<Instruments>> {
        let mut cache = self.markets.lock().await;
        if let Some((fetched_at, markets)) = cache.as_ref() {
            if fetched_at.elapsed() < max_age {
                return Ok(markets.clone());
            }
        }
        let request = serde_json::json!({"type": "perpMeta", "includeDelisted": false});
        let meta: PerpMeta = self.info(request).await?;
        let markets: Arc<Instruments> = Arc::new(
            meta.universe
                .into_iter()
                .filter(|i| !i.delisted && !i.halt_trading)
                .map(|i| (i.name.clone(), i))
                .collect(),
        );
        *cache = Some((Instant::now(), markets.clone()));
        Ok(markets)
    }

    pub async fn cached_instruments(&self) -> Result<Arc<Instruments>> {
        self.instruments(MARKETS_TTL).await
    }

    /// Id of a market given by its TxFlow name.
    pub async fn market_id(&self, market: &str) -> Result<u32> {
        self.cached_instruments()
            .await?
            .get(market)
            .map(|i| i.index)
            .ok_or_else(|| anyhow!("market {market} is not trading on TxFlow"))
    }
}
