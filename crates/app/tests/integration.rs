mod common;
mod suites;

use common::run_suite;

#[tokio::test]
async fn integration_suite() {
    run_suite(|h| async move {
        suites::auth_and_account::run(&h).await;
        suites::catalog_and_pipeline::run(&h).await;
        suites::explore_and_admin::run(&h).await;
        suites::trips_and_routing::run(&h).await;
    })
    .await;
}
