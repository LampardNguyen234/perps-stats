use crate::arcus::ArcusClient;
use crate::aster::AsterClient;
use crate::binance::BinanceClient;
use crate::bitget::BitgetClient;
use crate::bulk::BulkClient;
use crate::bybit::BybitClient;
use crate::edgex::EdgexClient;
use crate::extended::ExtendedClient;
use crate::gravity::GravityClient;
use crate::hibachi::HibachiClient;
use crate::hotstuff::HotstuffClient;
use crate::hyperliquid::HyperliquidClient;
use crate::kucoin::KucoinClient;
use crate::lighter::LighterClient;
use crate::nado::NadoClient;
use crate::o1::O1Client;
use crate::ondo::OndoClient;
use crate::pacifica::PacificaClient;
use crate::paradex::ParadexClient;
use crate::phoenix::PhoenixClient;
use crate::qfex::QfexClient;
use crate::risex::RiseXClient;
use crate::standx::StandxClient;
use crate::tradexyz::TradexyzClient;
use crate::txflow::TxflowClient;
use perps_core::traits::IPerps;

/// Returns all supported exchange names. Single source of truth — keep in sync with
/// `all_exchanges()` and `get_exchange()`.
pub fn exchange_names() -> &'static [&'static str] {
    &[
        "01",
        "arcus",
        "aster",
        "binance",
        "bitget",
        "bulk",
        "bybit",
        "edgex",
        "extended",
        "gravity",
        "hibachi",
        "hotstuff",
        "hyperliquid",
        "kucoin",
        "lighter",
        "nado",
        "ondo",
        "pacifica",
        "paradex",
        "phoenix",
        "qfex",
        "risex",
        "standx",
        "tradexyz",
        "txflow",
    ]
}

/// Returns a vector of all available exchange clients.
/// For Aster, Binance, Extended, and KuCoin, automatically enables WebSocket streaming if DATABASE_URL is set.
/// This function is async because Aster, Binance, Extended, and KuCoin client initialization requires async operations.
pub async fn all_exchanges() -> Vec<(String, Box<dyn IPerps + Send + Sync>)> {
    let mut exchanges = vec![
        (
            "arcus".to_string(),
            Box::new(ArcusClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "bitget".to_string(),
            Box::new(BitgetClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "bulk".to_string(),
            Box::new(BulkClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "bybit".to_string(),
            Box::new(BybitClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "edgex".to_string(),
            Box::new(EdgexClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "gravity".to_string(),
            Box::new(GravityClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "hibachi".to_string(),
            Box::new(HibachiClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "qfex".to_string(),
            Box::new(QfexClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "risex".to_string(),
            Box::new(RiseXClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "hotstuff".to_string(),
            Box::new(HotstuffClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "hyperliquid".to_string(),
            Box::new(HyperliquidClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "tradexyz".to_string(),
            Box::new(TradexyzClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "lighter".to_string(),
            Box::new(LighterClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "nado".to_string(),
            Box::new(NadoClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "txflow".to_string(),
            Box::new(TxflowClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "phoenix".to_string(),
            Box::new(PhoenixClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "ondo".to_string(),
            Box::new(OndoClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "01".to_string(),
            Box::new(O1Client::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "pacifica".to_string(),
            Box::new(PacificaClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "paradex".to_string(),
            Box::new(ParadexClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
        (
            "standx".to_string(),
            Box::new(StandxClient::new()) as Box<dyn IPerps + Send + Sync>,
        ),
    ];

    // Aster requires async initialization
    if let Ok(aster_client) = AsterClient::new().await {
        exchanges.push((
            "aster".to_string(),
            Box::new(aster_client) as Box<dyn IPerps + Send + Sync>,
        ));
    }

    // Binance requires async initialization
    if let Ok(binance_client) = BinanceClient::new().await {
        exchanges.push((
            "binance".to_string(),
            Box::new(binance_client) as Box<dyn IPerps + Send + Sync>,
        ));
    }

    // Extended requires async initialization
    if let Ok(extended_client) = ExtendedClient::new().await {
        exchanges.push((
            "extended".to_string(),
            Box::new(extended_client) as Box<dyn IPerps + Send + Sync>,
        ));
    }

    // KuCoin requires async initialization
    if let Ok(kucoin_client) = KucoinClient::new().await {
        exchanges.push((
            "kucoin".to_string(),
            Box::new(kucoin_client) as Box<dyn IPerps + Send + Sync>,
        ));
    }

    exchanges
}

/// Returns a single exchange client by name.
/// For Aster, Binance, Extended, Pacifica, and KuCoin, WebSocket streaming is disabled by default.
///
/// Environment variables (Aster, Binance, Extended, Pacifica, KuCoin):
/// - `DATABASE_URL`: PostgreSQL connection string (required for streaming)
/// - `ENABLE_ORDERBOOK_STREAMING`: Set to "true" to enable streaming (default: false)
pub async fn get_exchange(name: &str) -> anyhow::Result<Box<dyn IPerps + Send + Sync>> {
    match name.to_lowercase().as_str() {
        "arcus" => Ok(Box::new(ArcusClient::new())),
        "aster" => {
            let client = AsterClient::new().await?;
            Ok(Box::new(client))
        }
        "binance" => {
            let client = BinanceClient::new().await?;
            Ok(Box::new(client))
        }
        "bitget" => Ok(Box::new(BitgetClient::new())),
        "bulk" => Ok(Box::new(BulkClient::new())),
        "bybit" => Ok(Box::new(BybitClient::new())),
        "edgex" => Ok(Box::new(EdgexClient::new())),
        "extended" => {
            let client = ExtendedClient::new().await?;
            Ok(Box::new(client))
        }
        "gravity" => Ok(Box::new(GravityClient::new())),
        "hibachi" => Ok(Box::new(HibachiClient::new())),
        "hotstuff" => Ok(Box::new(HotstuffClient::new())),
        "hyperliquid" => Ok(Box::new(HyperliquidClient::new())),
        "kucoin" => {
            let client = KucoinClient::new().await?;
            Ok(Box::new(client))
        }
        "lighter" => Ok(Box::new(LighterClient::new())),
        "nado" => Ok(Box::new(NadoClient::new())),
        "01" => Ok(Box::new(O1Client::new())),
        "ondo" => Ok(Box::new(OndoClient::new())),
        "txflow" => Ok(Box::new(TxflowClient::new())),
        "pacifica" => Ok(Box::new(PacificaClient::new())),
        "paradex" => Ok(Box::new(ParadexClient::new())),
        "phoenix" => Ok(Box::new(PhoenixClient::new())),
        "qfex" => Ok(Box::new(QfexClient::new())),
        "risex" => Ok(Box::new(RiseXClient::new())),
        "standx" => Ok(Box::new(StandxClient::new())),
        "tradexyz" => Ok(Box::new(TradexyzClient::new())),
        _ => anyhow::bail!("Unsupported exchange: {}. Currently supported: 01, arcus, aster, binance, bitget, bulk, bybit, edgex, extended, gravity, hibachi, hotstuff, hyperliquid, kucoin, lighter, nado, ondo, pacifica, paradex, phoenix, qfex, risex, standx, tradexyz, txflow", name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test that Arcus exchange can be created via factory
    #[tokio::test]
    async fn test_get_exchange_arcus() {
        let result = get_exchange("arcus").await;
        assert!(result.is_ok(), "get_exchange(\"arcus\") should succeed");
        assert_eq!(result.unwrap().get_name(), "arcus");
    }

    /// Test that Arcus exchange respects case-insensitive exchange names
    #[tokio::test]
    async fn test_get_exchange_arcus_case_insensitive() {
        assert!(get_exchange("ARCUS").await.is_ok());
        assert!(get_exchange("Arcus").await.is_ok());
    }

    /// Test that Arcus is included in all_exchanges()
    #[tokio::test]
    async fn test_all_exchanges_includes_arcus() {
        let exchanges = all_exchanges().await;
        assert!(
            exchanges.iter().any(|(name, _)| name == "arcus"),
            "arcus missing from all_exchanges()"
        );
    }

    /// Test that Gravity exchange can be created via factory
    #[tokio::test]
    async fn test_get_exchange_gravity() {
        let result = get_exchange("gravity").await;
        assert!(result.is_ok(), "get_exchange(\"gravity\") should succeed");

        let client = result.unwrap();
        assert_eq!(client.get_name(), "gravity");
    }

    /// Test that Gravity exchange respects case-insensitive exchange names
    #[tokio::test]
    async fn test_get_exchange_gravity_case_insensitive() {
        let lowercase = get_exchange("gravity").await;
        let uppercase = get_exchange("GRAVITY").await;
        let mixedcase = get_exchange("Gravity").await;

        assert!(lowercase.is_ok(), "lowercase 'gravity' should work");
        assert!(uppercase.is_ok(), "uppercase 'GRAVITY' should work");
        assert!(mixedcase.is_ok(), "mixedcase 'Gravity' should work");

        assert_eq!(lowercase.unwrap().get_name(), "gravity");
        assert_eq!(uppercase.unwrap().get_name(), "gravity");
        assert_eq!(mixedcase.unwrap().get_name(), "gravity");
    }

    /// Test that Gravity is included in all_exchanges()
    #[tokio::test]
    async fn test_all_exchanges_includes_gravity() {
        let exchanges = all_exchanges().await;
        let gravity_found = exchanges.iter().any(|(name, _)| name == "gravity");
        assert!(
            gravity_found,
            "Gravity should be included in all_exchanges()"
        );
    }

    /// Test that Gravity in all_exchanges has correct name
    #[tokio::test]
    async fn test_gravity_in_all_exchanges_has_correct_name() {
        let exchanges = all_exchanges().await;
        for (name, client) in exchanges {
            if name == "gravity" {
                assert_eq!(client.get_name(), "gravity");
                return;
            }
        }
        panic!("Gravity not found in all_exchanges()");
    }

    #[tokio::test]
    async fn test_get_exchange_risex() {
        let result = get_exchange("risex").await;
        assert!(result.is_ok(), "get_exchange(\"risex\") should succeed");
        assert_eq!(result.unwrap().get_name(), "risex");
    }

    #[tokio::test]
    async fn test_get_exchange_risex_case_insensitive() {
        assert!(get_exchange("RISEX").await.is_ok());
        assert!(get_exchange("RiseX").await.is_ok());
    }

    #[tokio::test]
    async fn test_all_exchanges_includes_risex() {
        let exchanges = all_exchanges().await;
        assert!(
            exchanges.iter().any(|(name, _)| name == "risex"),
            "risex missing from all_exchanges()"
        );
    }

    /// Test that EdgeX exchange can be created via factory
    #[tokio::test]
    async fn test_get_exchange_edgex() {
        let result = get_exchange("edgex").await;
        assert!(result.is_ok(), "get_exchange(\"edgex\") should succeed");
        assert_eq!(result.unwrap().get_name(), "edgex");
    }

    /// Test that EdgeX exchange respects case-insensitive exchange names
    #[tokio::test]
    async fn test_get_exchange_edgex_case_insensitive() {
        assert!(get_exchange("EDGEX").await.is_ok());
        assert!(get_exchange("EdgeX").await.is_ok());
    }

    /// Test that EdgeX is included in all_exchanges()
    #[tokio::test]
    async fn test_all_exchanges_includes_edgex() {
        let exchanges = all_exchanges().await;
        assert!(
            exchanges.iter().any(|(name, _)| name == "edgex"),
            "edgex missing from all_exchanges()"
        );
    }

    /// Test that StandX exchange can be created via factory
    #[tokio::test]
    async fn test_get_exchange_standx() {
        let result = get_exchange("standx").await;
        assert!(result.is_ok(), "get_exchange(\"standx\") should succeed");
        assert_eq!(result.unwrap().get_name(), "standx");
    }

    /// Test that StandX exchange respects case-insensitive exchange names
    #[tokio::test]
    async fn test_get_exchange_standx_case_insensitive() {
        assert!(get_exchange("STANDX").await.is_ok());
        assert!(get_exchange("StandX").await.is_ok());
    }

    /// Test that StandX is included in all_exchanges()
    #[tokio::test]
    async fn test_all_exchanges_includes_standx() {
        let exchanges = all_exchanges().await;
        assert!(
            exchanges.iter().any(|(name, _)| name == "standx"),
            "standx missing from all_exchanges()"
        );
    }

    /// Test that Bulk exchange can be created via factory, ignoring case
    #[tokio::test]
    async fn test_get_exchange_bulk() {
        for name in ["bulk", "BULK", "Bulk"] {
            assert_eq!(get_exchange(name).await.unwrap().get_name(), "bulk");
        }
    }

    /// Test that Bulk is registered everywhere
    #[tokio::test]
    async fn test_all_exchanges_includes_bulk() {
        assert!(exchange_names().contains(&"bulk"));
        assert!(
            all_exchanges().await.iter().any(|(name, _)| name == "bulk"),
            "bulk missing from all_exchanges()"
        );
    }

    /// Test that Ondo is registered everywhere and matched ignoring case
    #[tokio::test]
    async fn test_ondo_is_registered() {
        for name in ["ondo", "ONDO"] {
            assert_eq!(get_exchange(name).await.unwrap().get_name(), "ondo");
        }
        assert!(exchange_names().contains(&"ondo"));
        assert!(all_exchanges().await.iter().any(|(name, _)| name == "ondo"));
    }

    /// Test that TxFlow is registered everywhere and matched ignoring case
    #[tokio::test]
    async fn test_txflow_is_registered() {
        for name in ["txflow", "TXFLOW"] {
            assert_eq!(get_exchange(name).await.unwrap().get_name(), "txflow");
        }
        assert!(exchange_names().contains(&"txflow"));
        assert!(all_exchanges()
            .await
            .iter()
            .any(|(name, _)| name == "txflow"));
    }

    /// Test that Phoenix is registered everywhere and matched ignoring case
    #[tokio::test]
    async fn test_phoenix_is_registered() {
        for name in ["phoenix", "PHOENIX"] {
            assert_eq!(get_exchange(name).await.unwrap().get_name(), "phoenix");
        }
        assert!(exchange_names().contains(&"phoenix"));
        assert!(all_exchanges()
            .await
            .iter()
            .any(|(name, _)| name == "phoenix"));
    }

    /// Test that unknown exchange returns error
    #[tokio::test]
    async fn test_get_exchange_unknown() {
        let result = get_exchange("nonexistent_exchange_xyz").await;
        assert!(result.is_err(), "Unknown exchange should return error");
    }

    /// Test that at least one exchange is available
    #[tokio::test]
    async fn test_all_exchanges_not_empty() {
        let exchanges = all_exchanges().await;
        assert!(
            !exchanges.is_empty(),
            "all_exchanges() should return at least one exchange"
        );
    }

    /// Test that factory has Bybit and Gravity as guaranteed exchanges
    #[tokio::test]
    async fn test_guaranteed_exchanges_present() {
        let exchanges = all_exchanges().await;
        let names: Vec<_> = exchanges.iter().map(|(n, _)| n.as_str()).collect();

        assert!(
            names.contains(&"bybit"),
            "bybit should be in all_exchanges()"
        );
        assert!(
            names.contains(&"gravity"),
            "gravity should be in all_exchanges()"
        );
        assert!(
            names.contains(&"bitget"),
            "bitget should be in all_exchanges()"
        );
    }

    /// Test that Bitget exchange can be created via factory
    #[tokio::test]
    async fn test_get_exchange_bitget() {
        let result = get_exchange("bitget").await;
        assert!(result.is_ok(), "get_exchange(\"bitget\") should succeed");
        assert_eq!(result.unwrap().get_name(), "bitget");
    }

    /// Test that Bitget exchange respects case-insensitive exchange names
    #[tokio::test]
    async fn test_get_exchange_bitget_case_insensitive() {
        assert!(get_exchange("BITGET").await.is_ok());
        assert!(get_exchange("Bitget").await.is_ok());
    }

    /// Test that Bitget is included in all_exchanges()
    #[tokio::test]
    async fn test_all_exchanges_includes_bitget() {
        let exchanges = all_exchanges().await;
        assert!(
            exchanges.iter().any(|(name, _)| name == "bitget"),
            "bitget missing from all_exchanges()"
        );
    }

    /// Test that QFEX exchange can be created via factory
    #[tokio::test]
    async fn test_get_exchange_qfex() {
        let result = get_exchange("qfex").await;
        assert!(result.is_ok(), "get_exchange(\"qfex\") should succeed");
        let client = result.unwrap();
        assert_eq!(client.get_name(), "qfex");
    }

    /// Test that QFEX exchange respects case-insensitive exchange names
    #[tokio::test]
    async fn test_get_exchange_qfex_case_insensitive() {
        let lowercase = get_exchange("qfex").await;
        let uppercase = get_exchange("QFEX").await;
        assert!(lowercase.is_ok());
        assert!(uppercase.is_ok());
        assert_eq!(lowercase.unwrap().get_name(), "qfex");
        assert_eq!(uppercase.unwrap().get_name(), "qfex");
    }

    /// Test that QFEX is included in all_exchanges()
    #[tokio::test]
    async fn test_all_exchanges_includes_qfex() {
        let exchanges = all_exchanges().await;
        let qfex_found = exchanges.iter().any(|(name, _)| name == "qfex");
        assert!(qfex_found, "QFEX should be included in all_exchanges()");
    }
}
