use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Response, Server, StatusCode};
use serde_json::{json, Value};

use super::*;
use crate::ui_regressions::RouteFixture;

const ID: &str = "00000000-0000-0000-0000-000000000501";

struct BackendState {
    current: SettingsSnapshot,
    calls: Vec<(String, Value)>,
    validation_error: bool,
    reread_error: bool,
}

fn snapshot(values: SettingsValues) -> SettingsSnapshot {
    let config = SettingsConfig {
        uuid: ID.parse().unwrap(),
        brand: "lx".into(),
        state: "running".into(),
        values,
    };
    let token = serde_json::to_string(&config).unwrap();
    SettingsSnapshot { config, token }
}

struct Fixture {
    ui: RouteFixture,
    state: Arc<Mutex<BackendState>>,
    backend: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn new() -> Self {
        let state = Arc::new(Mutex::new(BackendState {
            current: snapshot(SettingsValues {
                alias: Some("original".into()),
                autoboot: true,
                cpu_cap: Some(317),
                cpu_shares: Some(113),
                max_physical_memory: Some(256),
                max_locked_memory: Some(128),
                max_swap: Some(512),
                quota: Some(12),
                ..SettingsValues::default()
            }),
            calls: Vec::new(),
            validation_error: false,
            reread_error: false,
        }));
        let service_state = Arc::clone(&state);
        let backend = Server::bind(&"127.0.0.1:0".parse().unwrap());
        let address = backend.local_addr();
        let backend = tokio::spawn(async move {
            backend.serve(make_service_fn(move |_| {
                let state = Arc::clone(&service_state);
                async move {
                    Ok::<_, Infallible>(service_fn(move |request| {
                        let state = Arc::clone(&state);
                        async move {
                            let path = request.uri().path().to_owned();
                            let method = request.method().clone();
                            let body = hyper::body::to_bytes(request.into_body()).await.unwrap();
                            if path == "/auth/verify" {
                                return Ok::<_, Infallible>(Response::new(Body::from("{\"valid\":true}")));
                            }
                            if path == "/vms" || path == "/image" {
                                return Ok(Response::new(Body::from("[]")));
                            }
                            let body = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
                            let mut state = state.lock().unwrap();
                            state.calls.push((path.clone(), body.clone()));
                            let (status, response) = if method == hyper::Method::GET && path == format!("/instance/{ID}/settings") {
                                (StatusCode::OK, serde_json::to_value(&state.current).unwrap())
                            } else if path == format!("/instance/{ID}/settings/preview") || path == format!("/instance/{ID}/settings") {
                                let request: SettingsRequest = serde_json::from_value(body).unwrap();
                                if request.expected_token != state.current.token {
                                    (StatusCode::CONFLICT, json!({"message":"Settings changed since this edit began. Reload settings."}))
                                } else if state.validation_error {
                                    (StatusCode::BAD_REQUEST, json!({"message":"Native brand validation rejected alias"}))
                                } else {
                                    let after = request.changes.apply_to(&state.current.config.values);
                                    if path.ends_with("/preview") {
                                        (StatusCode::OK, serde_json::to_value(SettingsPreview {
                                            before: state.current.clone(), after,
                                            changes: request.changes,
                                            validation_message: "Native update validation succeeded".into(),
                                        }).unwrap())
                                    } else {
                                        state.current = snapshot(after);
                                        let current = if state.reread_error { None } else { Some(state.current.clone()) };
                                        (StatusCode::OK, json!({
                                            "applied": true, "current": current,
                                            "message": if state.reread_error { "Settings update succeeded, but authoritative configuration could not be re-read. Do not repeat this update." } else { "Settings updated. Authoritative configuration re-read." }
                                        }))
                                    }
                                }
                            } else {
                                (StatusCode::NOT_FOUND, json!({"message":"Unexpected backend route"}))
                            };
                            Ok(Response::builder().status(status).body(Body::from(response.to_string())).unwrap())
                        }
                    }))
                }
            })).await.unwrap();
        });
        let ui = RouteFixture::new(address).await;
        Self { ui, state, backend }
    }

    fn form(&self, alias: &str, autoboot: bool) -> String {
        let state = self.state.lock().unwrap();
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("expected_token", &state.current.token)
            .append_pair("alias", alias)
            .append_pair("autoboot", if autoboot { "true" } else { "false" })
            .finish()
    }

    async fn close(self) {
        self.ui.close().await;
        self.backend.abort();
    }
}

#[tokio::test]
async fn settings_page_uses_only_executor_projection_and_disables_history_storage(
) {
    let fixture = Fixture::new().await;
    let response = fixture.ui.get(&format!("/instances/{ID}/settings")).await;
    assert_eq!(response.headers()["cache-control"], "no-store");
    let html = response.text().await.unwrap();
    assert!(html.contains("data-hx-history=\"false\""));
    assert!(html.contains("value=\"original\""));
    assert!(html.contains("Preview changes"));
    assert!(!html.contains("Apply settings"));
    {
        let state = fixture.state.lock().unwrap();
        assert_eq!(state.calls.len(), 1);
        assert_eq!(state.calls[0].0, format!("/instance/{ID}/settings"));
    }
    fixture.close().await;
}

#[tokio::test]
async fn settings_preview_sends_only_changed_fields_and_renders_before_and_after_without_mutation(
) {
    let fixture = Fixture::new().await;
    let form = fixture.form("renamed<&>", true);
    let response = fixture
        .ui
        .post(&format!("/instances/{ID}/settings/preview"), &form)
        .await;
    assert_eq!(response.headers()["cache-control"], "no-store");
    let html = response.text().await.unwrap();
    assert!(html.contains("Before / after preview"));
    assert!(html.contains("original"));
    assert!(html.contains("renamed&lt;&amp;&gt;"));
    assert!(!html.contains("renamed<&>"));
    assert!(html.contains("Apply settings"));
    {
        let state = fixture.state.lock().unwrap();
        assert_eq!(
            state.current.config.values.alias.as_deref(),
            Some("original")
        );
        assert_eq!(state.calls[0].1["changes"], json!({"alias":"renamed<&>"}));
    }
    fixture.close().await;
}

#[tokio::test]
async fn applying_autoboot_false_renders_authoritative_result_and_preserves_omitted_alias(
) {
    let fixture = Fixture::new().await;
    let form = fixture.form("original", false);
    let response =
        fixture.ui.post(&format!("/instances/{ID}/settings"), &form).await;
    assert_eq!(response.headers()["cache-control"], "no-store");
    let html = response.text().await.unwrap();
    assert!(html.contains("Authoritative configuration re-read"));
    assert!(html.contains("value=\"false\" selected"));
    assert!(html.contains("value=\"original\""));
    assert_eq!(
        fixture.state.lock().unwrap().calls[0].1["changes"],
        json!({"autoboot":false})
    );
    fixture.close().await;
}

#[tokio::test]
async fn settings_native_and_stale_errors_remain_visible_in_swappable_html() {
    let fixture = Fixture::new().await;
    let stale = fixture.form("new", true);
    fixture.state.lock().unwrap().current = snapshot(SettingsValues {
        alias: Some("external".into()),
        autoboot: true,
        cpu_cap: Some(317),
        cpu_shares: Some(113),
        ..SettingsValues::default()
    });
    let response = fixture
        .ui
        .post(&format!("/instances/{ID}/settings/preview"), &stale)
        .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let html = response.text().await.unwrap();
    assert!(html.contains("role=\"alert\""));
    assert!(html.contains("Settings changed since this edit began"));
    assert!(!html.contains("Apply settings"));
    fixture.state.lock().unwrap().validation_error = true;
    let current = fixture.form("invalid", true);
    let response = fixture
        .ui
        .post(&format!("/instances/{ID}/settings/preview"), &current)
        .await;
    assert!(response
        .text()
        .await
        .unwrap()
        .contains("Native brand validation rejected alias"));
    fixture.close().await;
}

#[tokio::test]
async fn settings_applied_but_unreadable_result_does_not_offer_duplicate_submission(
) {
    let fixture = Fixture::new().await;
    fixture.state.lock().unwrap().reread_error = true;
    let form = fixture.form("new", true);
    let response =
        fixture.ui.post(&format!("/instances/{ID}/settings"), &form).await;
    let html = response.text().await.unwrap();
    assert!(html.contains("update succeeded"));
    assert!(html.contains("Do not repeat this update"));
    assert!(!html.contains("Apply settings"));
    assert!(!html.contains("Preview changes"));
    fixture.close().await;
}

#[tokio::test]
async fn settings_routes_require_session_before_backend_calls() {
    let fixture = Fixture::new().await;
    let form = fixture.form("new", true);
    fixture.ui.get("/logout").await;
    for suffix in ["", "/preview"] {
        let response = fixture
            .ui
            .post(&format!("/instances/{ID}/settings{suffix}"), &form)
            .await;
        assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
    let response = fixture.ui.get(&format!("/instances/{ID}/settings")).await;
    assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
    assert!(fixture.state.lock().unwrap().calls.is_empty());
    fixture.close().await;
}

#[tokio::test]
async fn empty_alias_input_preserves_absent_alias_without_sending_a_change() {
    let fixture = Fixture::new().await;
    fixture.state.lock().unwrap().current = snapshot(SettingsValues {
        alias: None,
        autoboot: true,
        cpu_cap: None,
        cpu_shares: None,
        ..SettingsValues::default()
    });
    let form = fixture.form("", true);
    let response = fixture
        .ui
        .post(&format!("/instances/{ID}/settings/preview"), &form)
        .await;
    let html = response.text().await.unwrap();
    assert!(html.contains("Not set"));
    assert!(!html.contains("Apply settings"));
    assert_eq!(fixture.state.lock().unwrap().calls[0].1["changes"], json!({}));
    fixture.close().await;
}

#[tokio::test]
async fn malformed_or_wrong_vm_baselines_are_visible_without_backend_mutation()
{
    let fixture = Fixture::new().await;
    let mut other = fixture.state.lock().unwrap().current.config.clone();
    other.uuid = "00000000-0000-0000-0000-000000000999".parse().unwrap();
    for token in
        ["not-json".to_string(), serde_json::to_string(&other).unwrap()]
    {
        let mut serializer =
            url::form_urlencoded::Serializer::new(String::new());
        serializer.append_pair("expected_token", &token);
        serializer.append_pair("alias", "new");
        serializer.append_pair("autoboot", "true");
        let response = fixture
            .ui
            .post(&format!("/instances/{ID}/settings"), &serializer.finish())
            .await;
        assert_eq!(response.headers()["cache-control"], "no-store");
        let html = response.text().await.unwrap();
        assert!(html.contains("role=\"alert\""));
        assert!(html.contains("Reload settings"));
        assert!(!html.contains("Apply settings"));
    }
    assert!(fixture.state.lock().unwrap().calls.is_empty());
    fixture.close().await;
}

#[tokio::test]
async fn cpu_form_previews_explicit_zero_and_keeps_blank_fields_unchanged() {
    let fixture = Fixture::new().await;
    let html = fixture
        .ui
        .get(&format!("/instances/{ID}/settings"))
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("percent of one CPU"));
    assert!(html.contains("relative contention weight"));
    let form =
        format!("{}&cpu_cap=0&cpu_shares=", fixture.form("original", true));
    let html = fixture
        .ui
        .post(&format!("/instances/{ID}/settings/preview"), &form)
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("No cap (unlimited)"));
    assert_eq!(
        fixture.state.lock().unwrap().calls.last().unwrap().1["changes"],
        json!({"cpu_cap":0})
    );
    fixture.close().await;
}

#[tokio::test]
async fn cpu_form_rejects_negative_fractional_and_overflow_without_backend_call(
) {
    let fixture = Fixture::new().await;
    for value in ["-1", "1.5", "18446744073709551616"] {
        let form =
            format!("{}&cpu_shares={value}", fixture.form("original", true));
        let html = fixture
            .ui
            .post(&format!("/instances/{ID}/settings/preview"), &form)
            .await
            .text()
            .await
            .unwrap();
        assert!(html.contains("non-negative integer"));
    }
    assert!(fixture.state.lock().unwrap().calls.is_empty());
    fixture.close().await;
}

#[tokio::test]
async fn os_form_previews_only_changed_limits_and_roundtrips_units() {
    let fixture = Fixture::new().await;
    let form = format!(
        "{}&max_physical_memory=512&quota=20",
        fixture.form("original", true)
    );
    let html = fixture
        .ui
        .post(&format!("/instances/{ID}/settings/preview"), &form)
        .await
        .text()
        .await
        .unwrap();
    for text in [
        "Physical memory limit (MiB)",
        "Zone filesystem quota (GiB",
        "value=\"512\"",
        "value=\"20\"",
    ] {
        assert!(html.contains(text), "{text}");
    }
    assert_eq!(
        fixture.state.lock().unwrap().calls[0].1["changes"],
        json!({"max_physical_memory":512,"quota":20})
    );
    fixture.close().await;
}

#[tokio::test]
async fn os_form_is_brand_gated_and_invalid_numbers_do_not_reach_executor() {
    let fixture = Fixture::new().await;
    for value in ["-1", "1.5", "18446744073709551616"] {
        let form = format!("{}&quota={value}", fixture.form("original", true));
        let html = fixture
            .ui
            .post(&format!("/instances/{ID}/settings/preview"), &form)
            .await
            .text()
            .await
            .unwrap();
        assert!(html.contains("non-negative integer"));
    }
    assert!(fixture.state.lock().unwrap().calls.is_empty());
    {
        let mut state = fixture.state.lock().unwrap();
        state.current.config.brand = "bhyve".into();
    }
    let html = fixture
        .ui
        .get(&format!("/instances/{ID}/settings"))
        .await
        .text()
        .await
        .unwrap();
    assert!(!html.contains("id=\"settings-physical\""));
    assert!(!html.contains("id=\"settings-quota\""));
    fixture.close().await;
}

#[tokio::test]
async fn hvm_form_exposes_stopped_guest_capacity_and_disables_running_edits() {
    let fixture = Fixture::new().await;
    for brand in ["bhyve", "kvm"] {
        {
            let mut state = fixture.state.lock().unwrap();
            state.current.config.brand = brand.into();
            state.current.config.state = "stopped".into();
            state.current.config.values.ram = Some(512);
            state.current.config.values.vcpus = Some(1);
            state.current.token =
                serde_json::to_string(&state.current.config).unwrap();
        }
        let html = fixture
            .ui
            .get(&format!("/instances/{ID}/settings"))
            .await
            .text()
            .await
            .unwrap();
        assert!(html.contains("Guest RAM (MiB)"));
        assert!(!html.contains("id=\"settings-quota\""));
        let form =
            format!("{}&ram=1024&vcpus=2", fixture.form("original", true));
        let html = fixture
            .ui
            .post(&format!("/instances/{ID}/settings/preview"), &form)
            .await
            .text()
            .await
            .unwrap();
        assert!(html.contains("Guest vCPUs (count)"));
        assert!(html.contains("value=\"1024\""));
        assert_eq!(
            fixture.state.lock().unwrap().calls.last().unwrap().1["changes"],
            json!({"ram":1024,"vcpus":2})
        );
        fixture.state.lock().unwrap().current.config.state = "running".into();
        let html = fixture
            .ui
            .get(&format!("/instances/{ID}/settings"))
            .await
            .text()
            .await
            .unwrap();
        assert!(html.contains("disabled until the VM is stopped"));
        for id in ["settings-ram", "settings-vcpus"] {
            let input = html
                .split(&format!("id=\"{id}\""))
                .nth(1)
                .unwrap()
                .split('>')
                .next()
                .unwrap();
            assert!(input.contains("disabled"));
        }
    }
    fixture.close().await;
}
