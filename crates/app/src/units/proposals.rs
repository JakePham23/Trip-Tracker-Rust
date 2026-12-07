use std::collections::HashMap;

use axum::extract::Request;
use axum::response::Response;

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let full_key = if route_key.starts_with('/') {
        format!("{} {}", req.method(), route_key)
    } else {
        route_key.to_string()
    };
    crate::api::trips_itinerary::handle(&full_key, params, req).await
}
