# Docker Compose Deployment Guide

This guide explains how to run the perps-stats service with a local PostgreSQL database using Docker Compose.

## Overview

The Docker Compose setup includes:
- **PostgreSQL with TimescaleDB**: Time-series database for market data storage
- **Database Migration Service**: One-time initialization of database schema
- **Perps-Stats Service**: Unified data collection and REST API server

## Prerequisites

- Docker 20.10+
- Docker Compose 2.0+
- At least 2GB of free RAM
- At least 10GB of free disk space

## Quick Start

### 1. Verify Configuration Files

Ensure `symbols.txt` and `exchanges.txt` exist in the project root:

```bash
# Check symbols file
cat symbols.txt
# Example: BTC,ETH,SOL,XRP,BNB,SUI,HYPE

# Check exchanges file
cat exchanges.txt
# Example: binance,hyperliquid,gravity,bybit
```

### 2. Start Services

```bash
# Build and start all services
docker-compose up -d

# View logs
docker-compose logs -f

# View logs for specific service
docker-compose logs -f perps-stats
```

### 3. Verify Services

```bash
# Check service status
docker-compose ps

# Check database health
docker-compose exec postgres pg_isready -U perps -d perps_stats

# Check API health
curl http://localhost:9999/api/v1/health

# View database statistics
docker-compose exec perps-stats /app/perps-stats db stats
```

### 4. Access Services

- **REST API**: http://localhost:9999/api/
- **API Documentation**: http://localhost:9999/api/
- **PostgreSQL**: localhost:5432 (user: `perps`, password: `perps_password`, database: `perps_stats`)

## Configuration

### Environment Variables

Edit `.env.docker` to customize default settings:

```bash
# Database credentials
POSTGRES_USER=perps
POSTGRES_PASSWORD=perps_password
POSTGRES_DB=perps_stats

# Application settings
RUST_LOG=info              # Log level: trace, debug, info, warn, error
API_PORT=9999              # REST API port
POOL_SIZE=100              # Database connection pool size
REPORT_INTERVAL=30         # Data collection interval (seconds)
```

### Custom Symbols and Exchanges

Edit the configuration files in the project root:

```bash
# Edit symbols
echo "BTC,ETH,SOL" > symbols.txt

# Edit exchanges
echo "binance,hyperliquid,gravity" > exchanges.txt

# Restart service to apply changes
docker-compose restart perps-stats
```

### Development Override

For local development with custom settings:

```bash
# Copy example override file
cp docker-compose.override.yml.example docker-compose.override.yml

# Edit override file
vim docker-compose.override.yml

# Apply changes
docker-compose up -d
```

## Common Operations

### Start Services

```bash
# Start in foreground (see logs)
docker-compose up

# Start in background
docker-compose up -d

# Start specific service
docker-compose up -d postgres
```

### Stop Services

```bash
# Stop all services
docker-compose down

# Stop and remove volumes (WARNING: deletes all data)
docker-compose down -v

# Stop specific service
docker-compose stop perps-stats
```

### View Logs

```bash
# All services
docker-compose logs -f

# Specific service
docker-compose logs -f perps-stats
docker-compose logs -f postgres

# Last 100 lines
docker-compose logs --tail=100 perps-stats
```

### Rebuild Services

```bash
# Rebuild all services
docker-compose build

# Rebuild specific service
docker-compose build perps-stats

# Rebuild and restart
docker-compose up -d --build
```

### Database Operations

```bash
# Run migrations manually
docker-compose exec perps-stats /app/perps-stats db migrate

# Show database statistics
docker-compose exec perps-stats /app/perps-stats db stats

# Clean old data (older than 30 days)
docker-compose exec perps-stats /app/perps-stats db clean --older-than 30

# Access PostgreSQL shell
docker-compose exec postgres psql -U perps -d perps_stats

# Backup database
docker-compose exec postgres pg_dump -U perps perps_stats > backup.sql

# Restore database
docker-compose exec -T postgres psql -U perps -d perps_stats < backup.sql
```

### Execute Commands in Container

```bash
# Run ticker command
docker-compose exec perps-stats /app/perps-stats ticker -s BTC,ETH --exchange binance

# Run liquidity command
docker-compose exec perps-stats /app/perps-stats liquidity -s BTC --exchange hyperliquid

# Run market command
docker-compose exec perps-stats /app/perps-stats market -s BTC --detailed
```

## Service Details

### PostgreSQL Service

- **Image**: `timescale/timescaledb:latest-pg17`
- **Port**: 5432 (mapped to host 5432)
- **Database**: `perps_stats`
- **User**: `perps`
- **Password**: `perps_password` (change in production!)
- **Data Volume**: `postgres_data` (persists across restarts)

### Migration Service

- **Purpose**: One-time database schema initialization
- **Runs**: Only once on first startup
- **Command**: `/app/perps-stats db migrate`
- **Depends on**: PostgreSQL health check

### Perps-Stats Service

- **Purpose**: Unified data collection and REST API
- **Port**: 9999 (mapped to host 9999)
- **Command**: `/app/perps-stats start --enable-api`
- **Depends on**: PostgreSQL + successful migration
- **Health check**: `curl http://localhost:9999/api/v1/health`

## Troubleshooting

### Services Won't Start

```bash
# Check Docker daemon
docker info

# Check logs for errors
docker-compose logs

# Check disk space
df -h

# Check port conflicts
lsof -i :5432
lsof -i :9999
```

### Database Connection Issues

```bash
# Check PostgreSQL health
docker-compose exec postgres pg_isready -U perps -d perps_stats

# Check database logs
docker-compose logs postgres

# Verify connection string
docker-compose exec perps-stats env | grep DATABASE_URL

# Test connection manually
docker-compose exec postgres psql -U perps -d perps_stats -c "SELECT 1"
```

### Migration Failures

```bash
# View migration logs
docker-compose logs migrate

# Re-run migrations manually
docker-compose exec perps-stats /app/perps-stats db migrate

# Check migration files
docker-compose exec postgres psql -U perps -d perps_stats -c "\dt"
```

### Perps-Stats Service Crashes

```bash
# Check service logs
docker-compose logs perps-stats

# Check health status
curl http://localhost:9999/api/v1/health

# Verify configuration files
docker-compose exec perps-stats cat /app/symbols.txt
docker-compose exec perps-stats cat /app/exchanges.txt

# Restart service
docker-compose restart perps-stats
```

### Insufficient Resources

```bash
# Check Docker resource usage
docker stats

# Reduce pool size in .env.docker
POOL_SIZE=30

# Increase report interval
REPORT_INTERVAL=60

# Restart services
docker-compose restart perps-stats
```

## Performance Tuning

### Database Optimization

Edit `docker-compose.yml` to add PostgreSQL tuning:

```yaml
services:
  postgres:
    environment:
      # Add custom PostgreSQL settings
      POSTGRES_INITDB_ARGS: "-E UTF8"
    command:
      - postgres
      - -c
      - shared_buffers=256MB
      - -c
      - max_connections=200
      - -c
      - effective_cache_size=1GB
```

### Application Optimization

Adjust in `.env.docker`:

```bash
# Increase pool size for high concurrency
POOL_SIZE=200

# Reduce report interval for faster updates
REPORT_INTERVAL=15

# Enable debug logging for troubleshooting
RUST_LOG=debug
```

## Production Deployment

### Security Checklist

- [ ] Change default PostgreSQL password
- [ ] Use strong passwords (20+ characters)
- [ ] Restrict PostgreSQL port (don't expose to 0.0.0.0)
- [ ] Use environment variables for secrets (don't commit to git)
- [ ] Enable SSL/TLS for PostgreSQL connections
- [ ] Run containers as non-root user (already configured)
- [ ] Use Docker secrets for sensitive data
- [ ] Set up firewall rules
- [ ] Enable Docker content trust

### Recommended Changes

```yaml
# docker-compose.prod.yml
services:
  postgres:
    # Don't expose PostgreSQL to host in production
    # Remove the ports mapping
    # ports:
    #   - "5432:5432"
    environment:
      POSTGRES_PASSWORD_FILE: /run/secrets/postgres_password
    secrets:
      - postgres_password

  perps-stats:
    environment:
      DATABASE_URL: postgres://perps:${POSTGRES_PASSWORD}@postgres:5432/perps_stats
      RUST_LOG: warn  # Less verbose in production

secrets:
  postgres_password:
    file: ./secrets/postgres_password.txt
```

### Backup Strategy

```bash
# Automated backup script
#!/bin/bash
BACKUP_DIR="/backups"
DATE=$(date +%Y%m%d_%H%M%S)
docker-compose exec -T postgres pg_dump -U perps perps_stats | gzip > "$BACKUP_DIR/backup_$DATE.sql.gz"

# Add to crontab for daily backups
# 0 2 * * * /path/to/backup_script.sh
```

## Monitoring

### Health Checks

```bash
# Check all services
docker-compose ps

# Check API health
curl http://localhost:9999/api/v1/health

# Check database stats
docker-compose exec perps-stats /app/perps-stats db stats --format json
```

### Logs

```bash
# Stream logs with timestamps
docker-compose logs -f --timestamps

# Export logs to file
docker-compose logs > perps-stats-$(date +%Y%m%d).log
```

## Cleanup

```bash
# Stop and remove containers (keeps data)
docker-compose down

# Stop and remove containers + volumes (deletes all data)
docker-compose down -v

# Remove unused Docker resources
docker system prune -a

# Remove specific volume
docker volume rm perps-stats_postgres_data
```

## Support

- **Documentation**: See [README.md](../README.md) and [CLAUDE.md](../CLAUDE.md)
- **Issues**: https://github.com/LampardNguyen234/perps-stats/issues
- **Logs**: Check `docker-compose logs` for error messages
