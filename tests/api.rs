use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use memscope::{AppState, router};

async fn get(uri: &str) -> (StatusCode, Vec<u8>) {
    let res = router(AppState::default())
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    (
        status,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

async fn get_json(uri: &str) -> (StatusCode, serde_json::Value) {
    let (status, body) = get(uri).await;
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn health_check() {
    assert_eq!(get("/healthz").await, (StatusCode::OK, b"ok".to_vec()));
}

#[tokio::test]
async fn serves_the_ui() {
    let (status, body) = get("/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("<title>memscope</title>")
    );
}

#[tokio::test]
async fn lists_this_process() {
    let (status, json) = get_json("/api/processes").await;
    assert_eq!(status, StatusCode::OK);
    let me = std::process::id();
    let entry = json
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["pid"] == me)
        .expect("own pid in process list");
    assert_eq!(entry["readable"], true);
}

#[tokio::test]
async fn snapshots_this_process() {
    let (status, json) = get_json(&format!("/api/processes/{}", std::process::id())).await;
    assert_eq!(status, StatusCode::OK);
    let regions = json["regions"].as_array().unwrap();
    assert!(regions.iter().any(|r| r["kind"] == "stack"));
    assert!(regions[0]["start"].as_str().unwrap().starts_with("0x"));
}

#[tokio::test]
async fn unknown_pid_is_404() {
    // PIDs are capped well below u32::MAX by /proc/sys/kernel/pid_max.
    let (status, json) = get_json(&format!("/api/processes/{}", u32::MAX)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["error"], "no such process");
}

#[tokio::test]
async fn stream_of_unknown_pid_is_404() {
    let (status, _) = get(&format!("/api/processes/{}/stream", u32::MAX)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stream_sends_snapshot_events() {
    let res = router(AppState::default())
        .oneshot(
            Request::get(format!("/api/processes/{}/stream", std::process::id()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let mut body = res.into_body();
    let frame = body.frame().await.unwrap().unwrap().into_data().unwrap();
    let text = String::from_utf8(frame.to_vec()).unwrap();
    assert!(text.starts_with("event: snapshot\n"), "{text}");
}
