use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use memscope::procfs::ProcFs;
use memscope::{AppState, router};

/// Watch a Linux process's virtual address space in real time.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Args {
    /// Address to listen on. Memory layouts defeat ASLR, so think twice
    /// before binding to anything other than localhost.
    #[arg(short, long, default_value = "127.0.0.1:7878", env = "MEMSCOPE_BIND")]
    bind: SocketAddr,

    /// Default refresh interval for live streams, in milliseconds.
    #[arg(short, long, default_value_t = 500)]
    interval_ms: u64,

    /// Root of the proc filesystem.
    #[arg(long, default_value = "/proc", hide = true)]
    proc_root: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let state = AppState {
        procfs: ProcFs::new(&args.proc_root),
        default_interval: Duration::from_millis(args.interval_ms),
    };

    let listener = tokio::net::TcpListener::bind(args.bind)
        .await
        .with_context(|| format!("binding {}", args.bind))?;
    if !args.bind.ip().is_loopback() {
        tracing::warn!(
            "listening on a non-loopback address: anyone who can reach it can read process memory layouts"
        );
    }
    tracing::info!("memscope listening on http://{}", listener.local_addr()?);

    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
