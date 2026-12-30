use anyhow::Context;
use clap::{Parser, Subcommand};
use tracing_subscriber::util::SubscriberInitExt;

use ferrofolio_server::{Config, app, backup, db, logging};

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
    /// Back up the database, and check or restore backups.
    Backup {
        #[command(subcommand)]
        command: BackupCommand,
    },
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

#[derive(Subcommand)]
enum BackupCommand {
    /// Back up the database now, also while the server runs. These backups
    /// are never deleted automatically.
    Create,
    /// List the backups, newest first.
    List,
    /// Check that a backup is intact.
    Verify {
        /// A name from `backup list`, or the path of a file.
        backup: String,
    },
    /// Replace the database with a backup. The server must be stopped; the
    /// replaced database is kept.
    Restore {
        /// A name from `backup list`, or the path of a file.
        backup: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let config = Config::from_env().context("invalid configuration")?;
    logging::subscriber(&config, std::io::stdout).init();

    let command = cli.command.unwrap_or(Command::Serve);
    let _lock = match &command {
        Command::Serve
        | Command::Migrate
        | Command::Invite { .. }
        | Command::Backup {
            command: BackupCommand::Create,
        } => db::lock_for_use(&config)?,
        Command::DemoSnapshot { .. } if std::env::var_os("FERROFOLIO_DATABASE_URL").is_some() => {
            db::lock_for_use(&config)?
        }
        Command::DemoSnapshot { .. } | Command::Backup { .. } | Command::Config | Command::Healthcheck => {
            None
        }
    };
    match command {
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
        Command::Backup { command } => run_backup(command, &config).await,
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

async fn run_backup(command: BackupCommand, config: &Config) -> anyhow::Result<()> {
    match command {
        BackupCommand::Create => {
            let pool = backup::open_source(config).await?;
            let created = backup::create(&pool, config, backup::Kind::Manual).await;
            pool.close().await;
            println!("{}", created?.name());
        }
        BackupCommand::List => {
            let backups = backup::list(config)?;
            if backups.is_empty() {
                eprintln!("No backups in {}.", backup::dir(config).display());
            }
            for b in backups {
                println!(
                    "{}  {:>9.1} MiB  {}",
                    b.created.format("%Y-%m-%d %H:%M UTC"),
                    b.size as f64 / f64::from(1 << 20),
                    b.name()
                );
            }
        }
        BackupCommand::Verify { backup } => {
            let path = backup::find(config, &backup);
            let version = backup::verify(&path)
                .await
                .with_context(|| format!("{} is not a usable backup", path.display()))?;
            println!("{} is intact (database version {version}).", path.display());
        }
        BackupCommand::Restore { backup } => {
            let path = backup::find(config, &backup);
            let replaced = backup::restore(config, &path).await?;
            println!("Restored {}.", path.display());
            if let Some(replaced) = replaced {
                println!("The replaced database is kept as {}.", replaced.display());
            }
        }
    }
    Ok(())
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
    backup::spawn_scheduler(state.clone());
    ferrofolio_server::update::spawn_checker(state.clone());
    ferrofolio_server::bookings::spawn_scheduler(state.clone());
    ferrofolio_server::enable_banking::spawn_scheduler(state.clone());
    axum::serve(listener, app::router_with(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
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
