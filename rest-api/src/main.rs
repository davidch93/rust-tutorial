use std::process::ExitCode;

use clap::Parser;
use tokio::net::TcpListener;

/// The people REST API.
#[derive(Debug, Parser)]
#[command(name = "rest-api", version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "0.0.0.0:8000")]
    addr: String,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let listener = match TcpListener::bind(&args.addr).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("listen failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    match listener.local_addr() {
        Ok(addr) => eprintln!("listening on {addr}"),
        Err(e) => eprintln!("listening on {}: {e}", args.addr),
    }
    let app = rest_api::app(rest_api::Store::default());
    match rest_api::serve(
        listener,
        app,
        rest_api::shutdown_signal(),
        rest_api::SHUTDOWN_GRACE,
        rest_api::Timeouts::default(),
    )
    .await
    {
        Ok(()) => {
            eprintln!("server stopped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("server failed: {e}");
            ExitCode::FAILURE
        }
    }
}
