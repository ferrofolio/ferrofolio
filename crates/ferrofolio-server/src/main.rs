use anyhow::Context;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use ferrofolio_server::{Config, app, db};

/// ferrofolio backend. Configured through FERROFOLIO_* environment variables.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP server (default).
    Serve,
    /// Apply database migrations and exit.
    Migrate,
    /// Print the effective configuration with secrets hidden.
    Config,
    /// Exit 0 if the local server answers /healthz (for Docker HEALTHCHECK).
    Healthcheck,
    /// Seed the demo into a fresh database and write the API answers the web
    /// UI needs as JSON, for the static Cloudflare demo
    /// (deploy/cloudflare). Uses FERROFOLIO_DATABASE_URL, by default an
    /// in-memory database.
    DemoSnapshot {
        /// Output file; `-` for stdout.
        #[arg(long, default_value = "-")]
        out: String,
    },
    /// Create a sign-up invitation and print its token, e.g.
    /// `docker compose exec backend ferrofolio invite --admin`.
    Invite {
        /// The new user becomes an admin.
        #[arg(long)]
        admin: bool,
        /// Days until the invitation expires (1 to 90).
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// Free-text note, e.g. who it is for.
        #[arg(long)]
        note: Option<String>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let config = Config::from_env().context("invalid configuration")?;
    init_tracing(&config);

    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(config).await,
        Command::Migrate => {
            db::connect(&config).await?;
            tracing::info!("migrations applied");
            Ok(())
        }
        Command::Config => {
            println!("{}", serde_json::to_string_pretty(&config.redacted())?);
            Ok(())
        }
        Command::DemoSnapshot { out } => {
            let mut config = config;
            config.enable_demo();
            config.demo_reset = None;
            if std::env::var_os("FERROFOLIO_DATABASE_URL").is_none() {
                config.database_url = Some("sqlite::memory:".into());
            }
            let pool = db::connect(&config).await?;
            let state = app::state(config, pool)?;
            let snapshot = ferrofolio_server::demo::snapshot(&state).await?;
            let json = serde_json::to_string_pretty(&snapshot)?;
            if out == "-" {
                println!("{json}");
            } else {
                std::fs::write(&out, json + "\n").with_context(|| format!("cannot write {out}"))?;
                eprintln!("demo snapshot written to {out}");
            }
            Ok(())
        }
        Command::Healthcheck => app::healthcheck(config.listen).await,
        Command::Invite { admin, days, note } => {
            let pool = db::connect(&config).await?;
            let request = ferrofolio_types::auth::CreateInvitationRequest {
                expires_in_days: Some(days),
                admin,
                note,
            };
            let invitation = ferrofolio_server::auth::invitations::create(&pool, None, request)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", invitation.token.unwrap_or_default());
            eprintln!(
                "Invitation valid until {}{}.",
                invitation.expires_at.format("%Y-%m-%d %H:%M UTC"),
                if admin { " (admin)" } else { "" }
            );
            Ok(())
        }
    }
}

async fn serve(config: Config) -> anyhow::Result<()> {
    let pool = db::connect(&config).await?;
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.listen))?;
    tracing::info!(address = %config.listen, admin_dashboard = config.admin_dashboard, "ferrofolio listening");
    let state = app::state(config, pool)?;
    if state.config.demo {
        // Start from a clean demo every time, so nothing a visitor added
        // (e.g. a passkey) survives a restart, even with resets off. Refuses
        // a database with other accounts.
        ferrofolio_server::demo::reset_at_start(&state)
            .await
            .context("cannot seed the demo data")?;
        ferrofolio_server::demo::spawn_resets(state.clone());
    }
    if let Err(e) = ferrofolio_server::enable_banking::backfill_history(&state.db).await {
        tracing::error!(error = %e, "working out earlier bank balances failed");
    }
    ferrofolio_server::market::spawn_scheduler(state.clone());
    ferrofolio_server::update::spawn_checker(state.clone());
    ferrofolio_server::bookings::spawn_scheduler(state.clone());
    ferrofolio_server::enable_banking::spawn_scheduler(state.clone());
    axum::serve(listener, app::router_with(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn init_tracing(config: &Config) {
    let filter = EnvFilter::try_new(&config.log).unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if config.log_json {
        builder.json().init();
    } else {
        builder.init();
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}
