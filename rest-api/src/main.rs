use std::process::ExitCode;

use clap::Parser;
use tokio::net::TcpListener;

/// The people REST API.
#[derive(Debug, Parser)]
#[command(name = "rest-api", version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8000")]
    addr: String,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let token = match std::env::var("REST_API_TOKEN") {
        // A client can only send a token made of visible ASCII, without spaces.
        Ok(token) if !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()) => token,
        _ => {
            eprintln!(
                "REST_API_TOKEN must be set to the token clients send as a Bearer token, \
                 using visible ASCII characters without spaces"
            );
            return ExitCode::FAILURE;
        }
    };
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
    let app = rest_api::app(rest_api::Store::default(), &token);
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
