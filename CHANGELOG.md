# Changelog

All notable changes to Ferrofolio are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- A fresh start as Ferrofolio, forked from Finanze and versioned from 0.1.0. The database schema is new, and there is
  no upgrade path from Finanze: Ferrofolio cannot open Finanze data.
- Supported integrations: open banking through Enable Banking and GoCardless, Trade Republic, crypto wallets, Binance,
  commodities, manual data and real estate.
- The Rust gateway is the entry point of the server. It serves the first routes itself (the loan and savings
  calculators, settings, labels, labeling rules, periodic and pending flows, contributions) and forwards all others to
  the Python backend.
- The web app is a PWA: a service worker caches the app shell and offers to reload after an update. It is the only
  client in this repository.

### Fixed

- Instrument prices quoted in pounds (`GBP`) are no longer divided by 100 as if they were in pence.
- The ETF search reaches extraETF again: its search URL had a double slash and always failed with 404.

### Removed

- All other connectors, among them ING Spain, DEGIRO, IBKR, Trading 212, MyInvestor and Mintos.
- The Google Sheets integration, Polymarket and the market forecasts.
- The region restriction.
- The desktop and mobile apps.
- The Financial Times as an instrument search provider: it refused every request with 403.
