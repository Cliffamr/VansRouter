//! The dashboard's calls: who may make them, and who answers. Most are answered
//! in `api`. After a change that makes something here outdated, it is forgotten.

use crate::guard::Door;
use crate::reply::Reply;
use crate::state::{blocking, App};
use crate::{api, guard};
use axum::extract::Request;
use axum::http::Method;
use axum::response::Response;
use std::sync::Arc;
use vr_core::obj;

pub async fn answer(app: Arc<App>, request: Request) -> Response {
    if request.uri().path().starts_with("/api/") {
        match blocking(|| guard::dashboard(&app, request.method(), request.uri().path(), request.headers())) {
            Door::Open => {}
            Door::Shut(refusal) => return refusal.into_response(Default::default()),
            Door::Unknown => return app.node.forward(request).await,
        }
    }
    // What changes something is finished even when the client leaves.
    let asked = if request.method() == Method::GET {
        api::answer(&app, request).await
    } else {
        let app = app.clone();
        match tokio::spawn(async move { api::answer(&app, request).await }).await {
            Ok(asked) => asked,
            Err(_) => return Reply::plain(500, &obj! { "error": "Internal server error" }).into_response(Default::default()),
        }
    };
    let request = match asked {
        Ok(answer) => return answer,
        Err(request) => request,
    };
    let (method, path) = (request.method().clone(), request.uri().path().to_owned());
    let answer = app.node.forward(request).await;
    if answer.status().is_success() {
        // Those that Node had to decide on.
        if method == Method::PATCH && path == "/api/settings" {
            app.rotations.reset(None);
        } else if matches!(method, Method::POST | Method::PUT | Method::DELETE) && (path == "/api/combos" || path.starts_with("/api/combos/")) {
            app.rotations.reset(None);
            app.models.forget();
        }
    }
    answer
}
