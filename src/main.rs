mod cli;
mod commands;

use anyhow::Result;
use clap::Parser;
use cli::{Cli, Commands, DbCommands, StatsCommands};
use perps_exchanges::init_aliases;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() -> Result<()> {
    // Load environment variables from .env file (if it exists)
    // This is done before any other initialization to ensure all components can access env vars
    if let Err(e) = dotenvy::dotenv() {
        // Only log if the error is NOT "file not found" - it's okay if .env doesn't exist
        if !e.to_string().contains("not found") {
            eprintln!("Warning: Failed to load .env file: {}", e);
        }
    }

    // Initialize tracing
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "perps_stats=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    init_aliases(std::path::Path::new("symbol_aliases.toml"));

    let cli = Cli::parse();

    match cli.command {
        Commands::Backfill(args) => {
            commands::backfill::execute(args).await?;
        }
        Commands::Stream(args) => {
            commands::stream::execute(args).await?;
        }
        Commands::Start(args) => {
            commands::start::execute(args).await?;
        }
        Commands::Serve { host, port } => {
            commands::serve::execute(host, port).await?;
        }
        Commands::Run {
            symbols_file,
            exchanges,
            interval,
            output_dir,
            max_snapshots,
        } => {
            commands::run::execute(commands::run::RunArgs {
                symbols_file,
                exchanges,
                interval,
                output_dir,
                max_snapshots,
            })
            .await?;
        }
        Commands::Db {
            command,
            database_url,
        } => match command {
            DbCommands::Migrate => commands::db::migrate(database_url).await?,
            DbCommands::Clean {
                older_than,
                drop_partitions_older_than,
                truncate,
            } => {
                commands::db::clean(
                    database_url,
                    older_than,
                    drop_partitions_older_than,
                    truncate,
                )
                .await?
            }
            DbCommands::Stats { format } => commands::db::stats(database_url, &format).await?,
            DbCommands::UpdateFees {
                exchange,
                maker,
                taker,
            } => commands::db::update_fees(database_url, &exchange, maker, taker).await?,
        },
        Commands::Markets {
            exchanges,
            symbols,
            format,
        } => {
            commands::markets::execute(commands::markets::MarketsArgs {
                exchanges,
                symbols,
                format,
            })
            .await?;
        }
        Commands::TopMarkets {
            exchange,
            limit,
            by,
            vol_method,
            interval,
            range,
            format,
        } => {
            commands::top_markets::execute(commands::top_markets::TopMarketsArgs {
                exchange,
                limit,
                by,
                vol_method,
                interval,
                range,
                format,
            })
            .await?;
        }
        Commands::Market {
            exchange,
            symbols,
            format,
            detailed,
            timeframe,
        } => {
            commands::market::execute(commands::market::MarketArgs {
                exchange,
                symbols,
                format,
                detailed,
                timeframe,
            })
            .await?;
        }
        Commands::Liquidity {
            exchange,
            symbols,
            format,
            output,
            output_dir,
            interval,
            max_snapshots,
            database_url,
            exclude_fees,
            override_fee,
        } => {
            commands::liquidity::execute(commands::liquidity::LiquidityArgs {
                exchange,
                symbols,
                format,
                output,
                output_dir,
                interval,
                max_snapshots,
                database_url,
                exclude_fees,
                override_fee,
            })
            .await?;
        }
        Commands::Ticker {
            exchange,
            symbols,
            format,
            output,
            output_dir,
            interval,
            max_snapshots,
            database_url,
        } => {
            commands::ticker::execute(commands::ticker::TickerArgs {
                exchange,
                symbols,
                format,
                output,
                output_dir,
                interval,
                max_snapshots,
                database_url,
            })
            .await?;
        }
        Commands::FundingHistory(args) => {
            commands::funding::execute(args).await?;
        }
        Commands::FundingCompare(args) => {
            commands::funding::execute_compare(args).await?;
        }
        Commands::Export(args) => {
            commands::export::execute(args).await?;
        }
        Commands::Import(args) => {
            commands::import::execute(args).await?;
        }
        Commands::Orderbook(args) => {
            commands::orderbook::execute(args).await?;
        }
        Commands::Report(args) => {
            commands::report::execute(args).await?;
        }
        Commands::Trend(args) => {
            commands::trend::execute(args).await?;
        }
        Commands::Stats { command } => match command {
            StatsCommands::OiRate(args) => commands::stats::execute_oi_rate(args).await?,
            StatsCommands::Summary(args) => commands::stats::execute_summary(args).await?,
            StatsCommands::Chart(args) => commands::stats::execute_chart(args).await?,
            StatsCommands::Hist(args) => commands::stats::execute_hist(args).await?,
            StatsCommands::PriceDev(args) => commands::stats::execute_price_dev(args).await?,
            StatsCommands::Volatility(args) => commands::volatility::execute(args).await?,
        },
        Commands::LiqDist {
            exchange,
            symbols,
            bps,
            side,
            format,
        } => {
            commands::liq_dist::execute(commands::liq_dist::LiqDistArgs {
                exchange,
                symbols,
                bps,
                side,
                format,
            })
            .await?;
        }
    }

    Ok(())
}
