//! VansRouter's gateway: answers model requests itself and runs the Node server
//! behind it for everything else.

use axum::serve::ListenerExt;
use axum::Router;
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use vr_core::js;
use vr_gateway::node::{take_env_files, Launch, Node, ENV_FILES};
use vr_gateway::pages::Pages;
use vr_gateway::server::{answer, Server};
use vr_gateway::log;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn port() -> u16 {
    let args: Vec<String> = std::env::args().collect();
    let given = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1).cloned());
    [given, js::env("PORT")].into_iter().flatten().find_map(|p| p.trim().parse().ok().filter(|p| *p > 0)).unwrap_or(20128)
}

/// Waits for Ctrl+C or a request to end.
async fn asked_to_end() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
            return std::future::pending().await;
        };
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

async fn run() -> i32 {
    let Some(mut launch) = Launch::find() else {
        log::err("[Gateway] custom-server.js not found; set VANSROUTER_NODE_SERVER to its path");
        return 1;
    };
    let (host, port) = (js::env("HOSTNAME").filter(|h| !h.is_empty()).unwrap_or_else(|| "0.0.0.0".into()), port());
    let listener = match TcpListener::bind((host.trim_matches(['[', ']']), port)).await {
        Ok(l) => l.tap_io(|s| drop(s.set_nodelay(true))),
        Err(e) => {
            log::err(&format!("[Gateway] cannot listen on {host}:{port}: {e}"));
            return 1;
        }
    };
    log::out(&format!("[Gateway] VansRouter {} listening on http://{host}:{port}", env!("CARGO_PKG_VERSION")));

    launch.data_dir = js::env("DATA_DIR").filter(|d| !d.is_empty()).map(|_| vr_store::data_dir());
    // Otherwise Node tells, once it runs.
    let env_files = std::env::var(ENV_FILES).ok().and_then(|found| js::parse(&found).ok());
    env_files.iter().for_each(take_env_files);
    launch.idle = Launch::idle_time();
    let node = Node::default();
    let server = Arc::new(Server::new(node.clone(), Pages::find(&launch.script)));
    if env_files.is_some() && launch.idle.is_some() {
        server.open_alone();
    }
    let quit = CancellationToken::new();
    tokio::spawn({
        let quit = quit.clone();
        async move {
            asked_to_end().await;
            quit.cancel();
        }
    });
    let routes = Router::new().fallback(answer).with_state(server.clone());
    let serving = axum::serve(listener, routes.into_make_service_with_connect_info::<SocketAddr>()).into_future();
    let code = tokio::select! {
        code = node.run(launch, quit, || server.needs_node(), || server.is_open()) => code,
        _ = serving => 1,
    };
    if let Some(app) = server.app() {
        app.live.flush();
        app.db.checkpoint();
    }
    code
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("vansrouter {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    std::panic::set_hook(Box::new(|info| {
        log::err(&format!("[Gateway] {info}"));
        log::finish();
    }));
    // More helper threads would only wait for the same database lock.
    let runtime = tokio::runtime::Builder::new_multi_thread().max_blocking_threads(16).enable_all().build().expect("an async runtime");
    let code = runtime.block_on(run());
    log::finish();
    std::process::exit(code);
}
