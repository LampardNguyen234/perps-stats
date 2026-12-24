# Deploying perps-stats to Fly.io

This guide covers deploying the `perps-stats` service (Rust backend + TimescaleDB) to Fly.io.

---

## Prerequisites

- [flyctl](https://fly.io/docs/hands-on/install-flyctl/) installed and authenticated (`fly auth login`)
- A Fly.io account with billing set up (Postgres volumes require a paid plan)
- Docker installed locally (for building the image)

---

## Architecture on Fly.io

```
[Fly App: perps-stats]         [Fly Postgres: perps-stats-db]
  - Rust binary (port 9999)  →  - TimescaleDB on top of Postgres
  - REST API (/api/v1/*)        - Managed by Fly Postgres addon
  - Data collection service
```

> **Note:** Fly.io's managed Postgres does not include the TimescaleDB extension by default. See [TimescaleDB setup](#timescaledb-setup) below.

---

## Step 1 — Create the Fly App

```bash
# Initialize the app (do NOT deploy yet)
fly launch --name perps-stats --no-deploy --region sin
```

This generates a `fly.toml` in the project root. The suggested configuration is shown in [Step 3](#step-3--configure-flytoml).

---

## Step 2 — Provision a Postgres Database

### Option A: Fly Managed Postgres (simpler, no TimescaleDB)

```bash
fly postgres create \
  --name perps-stats-db \
  --region sin \
  --vm-size shared-cpu-1x \
  --volume-size 10

# Attach to the app (sets DATABASE_URL secret automatically)
fly postgres attach perps-stats-db --app perps-stats
```

### Option B: External TimescaleDB (recommended for production)

Use [Timescale Cloud](https://cloud.timescale.com) or a self-hosted TimescaleDB instance, then set the secret manually:

```bash
fly secrets set DATABASE_URL="postgresql://user:password@host:5432/perps_stats?sslmode=require" \
  --app perps-stats
```

### TimescaleDB Setup

If using Fly Managed Postgres, SSH into the Postgres machine and enable the extension:

```bash
fly ssh console --app perps-stats-db --command "psql -U postgres -d perps_stats -c 'CREATE EXTENSION IF NOT EXISTS timescaledb;'"
```

---

## Step 3 — Configure fly.toml

Create or replace `fly.toml` in the project root:

```toml
app = "perps-stats"
primary_region = "sin"

[build]
  dockerfile = "Dockerfile"

[env]
  RUST_LOG        = "info"
  SYMBOLS_FILE    = "/app/symbols_equity.txt"
  EXCHANGES_FILE  = "/app/exchanges_equity.txt"
  API_PORT        = "9999"
  API_HOST        = "0.0.0.0"
  POOL_SIZE       = "20"
  REPORT_INTERVAL = "30"
  ENABLE_BACKFILL = "false"

[[services]]
  internal_port = 9999
  protocol      = "tcp"

  [[services.ports]]
    port     = 443
    handlers = ["tls", "http"]

  [[services.ports]]
    port     = 80
    handlers = ["http"]

  [services.http_checks]
    interval     = 30000
    timeout      = 5000
    grace_period = "60s"
    method       = "GET"
    path         = "/api/v1/health"

[[vm]]
  cpu_kind = "shared"
  cpus     = 1
  memory   = "1gb"
```

> Adjust `memory` and `cpus` based on the number of exchanges and symbols being tracked. A larger symbol set will require more memory.

---

## Step 4 — Set Secrets

Set any sensitive values as Fly secrets (never commit these):

```bash
# If not already set by fly postgres attach
fly secrets set DATABASE_URL="postgresql://..." --app perps-stats

# Optional: set log level to debug during initial deployment
fly secrets set RUST_LOG="info,perps_stats=debug" --app perps-stats
```

---

## Step 5 — Run Database Migrations

Before deploying the main service, run migrations against the database:

```bash
# Run migrations as a one-off command using the built image
fly deploy --app perps-stats --build-only  # build image first
fly run --app perps-stats /app/perps-stats db migrate
```

Alternatively, add a release command to `fly.toml` so migrations run automatically before each deploy:

```toml
[deploy]
  release_command = "/app/perps-stats db migrate"
```

> The release command runs in a temporary VM with access to all secrets (including `DATABASE_URL`). It must exit 0 for the deploy to proceed.

---

## Step 6 — Deploy

```bash
fly deploy --app perps-stats
```

Fly will:
1. Build the Docker image using your `Dockerfile`
2. Run the `release_command` (migrations) if configured
3. Start the service and route traffic to port 9999

---

## Step 7 — Verify

```bash
# Check app status
fly status --app perps-stats

# Tail logs
fly logs --app perps-stats

# Check health endpoint
curl https://perps-stats.fly.dev/api/v1/health

# SSH into the machine
fly ssh console --app perps-stats
```

---

## Customizing Symbols and Exchanges

The `symbols_equity.txt` and `exchanges_equity.txt` files are baked into the Docker image at build time (see `Dockerfile`). To update them without rebuilding:

1. Edit the files locally
2. Re-deploy: `fly deploy --app perps-stats`

Or mount them as volumes if you need to update them at runtime without redeploying.

---

## Scaling

```bash
# Scale to 2 machines for redundancy
fly scale count 2 --app perps-stats

# Increase VM size if OOM
fly scale vm shared-cpu-2x --memory 2048 --app perps-stats
```

> For the data collection service (`start` command), running more than one instance will result in duplicate data writes. Set count to 1 unless you shard by exchange.

---

## Useful Commands Reference

| Task | Command |
|------|---------|
| View logs | `fly logs --app perps-stats` |
| Open shell | `fly ssh console --app perps-stats` |
| Run migration | `fly run --app perps-stats /app/perps-stats db migrate` |
| View secrets | `fly secrets list --app perps-stats` |
| Restart app | `fly restart --app perps-stats` |
| View metrics | `fly dashboard --app perps-stats` |
| DB stats | `fly run --app perps-stats /app/perps-stats db stats` |

---

## Troubleshooting

**`DATABASE_URL` not set / connection refused**
- Verify with `fly secrets list --app perps-stats`
- Ensure Postgres is in the same region as the app

**Migrations fail with `timescaledb` extension error**
- Enable TimescaleDB extension manually (see [TimescaleDB setup](#timescaledb-setup))
- Or switch to an external TimescaleDB provider

**OOM / app killed**
- Increase VM memory: `fly scale vm shared-cpu-1x --memory 2048 --app perps-stats`
- Reduce `POOL_SIZE` to lower DB connection overhead

**Health check failing on deploy**
- Increase `grace_period` in `fly.toml` (the service takes ~10-30s to start collecting data)
- Check logs: `fly logs --app perps-stats`

**Duplicate data when running multiple instances**
- Scale to 1 machine: `fly scale count 1 --app perps-stats`
- The `start` command does not coordinate across replicas
