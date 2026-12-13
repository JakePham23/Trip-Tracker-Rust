pub mod admin;
pub mod api;
pub mod http;
pub mod mail;
pub mod services;
pub mod shared;
pub mod state;
pub mod ui;
pub mod worker;

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::middleware::{self, Next};

use crate::state::AppState;

pub fn web_router() -> Router {
    api::router().merge(ui::web::ssr_router())
}

pub fn admin_router() -> Router {
    admin::router()
}

pub fn web_router_with_state(state: Arc<AppState>) -> Router {
    web_router().layer(middleware::from_fn(move |req: Request, next: Next| {
        let state = state.clone();
        async move { state::scope_state(state, next.run(req)).await }
    }))
}

pub fn admin_router_with_state(state: Arc<AppState>) -> Router {
    admin_router().layer(middleware::from_fn(move |req: Request, next: Next| {
        let state = state.clone();
        async move { state::scope_state(state, next.run(req)).await }
    }))
}

pub fn build_app_router(state: Arc<AppState>) -> Router {
    web_router_with_state(state)
}

pub fn build_admin_router(state: Arc<AppState>) -> Router {
    admin_router_with_state(state)
}
