use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use dropshot::{
    ConfigDropshot, HandlerTaskMode, HttpServer, HttpServerStarter,
};
use hyper::{Body, Client, Method, Request, StatusCode};
use serde_json::{json, Value};
use smartos_shared::{config::Config, executor_auth::ExecutorToken};
use smartos_ui_executor::endpoints::{api_description, Context};
use uuid::Uuid;

const ID: &str = "00000000-0000-0000-0000-000000000501";
const OTHER: &str = "00000000-0000-0000-0000-000000000502";
const TOKEN: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Fixture {
    root: PathBuf,
    server: HttpServer<Context>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join(format!("executor-settings-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir(root.join("vm")).unwrap();
        fs::write(root.join("token"), format!("{TOKEN}\n")).unwrap();
        fs::set_permissions(
            root.join("token"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::write(
            root.join("bin/vmadm"),
            include_str!("../../test/settings/vmadm.cjs"),
        )
        .unwrap();
        fs::set_permissions(
            root.join("bin/vmadm"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let config = Config {
            log_file: root.join("log").to_string_lossy().into_owned(),
            ui_bind_http_address: "127.0.0.1:0".into(),
            ui_bind_https_address: "127.0.0.1:0".into(),
            exec_bind_address: "127.0.0.1:0".into(),
            exec_auth_file: root.join("token").to_string_lossy().into_owned(),
            vminfo_bind_address: "127.0.0.1:0".into(),
            request_body_max_bytes: 4096,
            chroot: root.to_string_lossy().into_owned(),
            shadow_path: root.join("shadow").to_string_lossy().into_owned(),
            gz_config_path: root.join("config").to_string_lossy().into_owned(),
            login_user: "root".into(),
            exec_cache_seconds: 300,
            skip_privilege_drop: true,
            cert_file: String::new(),
            key_file: String::new(),
            builder_brand: false,
        };
        let context = Context::new(
            config,
            ExecutorToken::read(&root.join("token")).unwrap(),
        )
        .with_command_directory(root.join("bin"));
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let server = HttpServerStarter::new(
            &ConfigDropshot {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                request_body_max_bytes: 4096,
                default_handler_task_mode: HandlerTaskMode::Detached,
            },
            api_description().unwrap(),
            context,
            &log,
        )
        .unwrap()
        .start();
        let fixture = Self { root, server };
        for id in [ID, OTHER] {
            fixture.write_vm(id, json!({
                "uuid": id, "brand": "lx", "state": "running",
                "alias": "original", "autoboot": true, "cpu_cap": 317, "cpu_shares": 113,
                "customer_metadata": {"root_pw": "NEVER_ROUNDTRIP_THIS_SECRET"},
                "internal_metadata": {"password": "INTERNAL_SECRET"},
                "nics": [{"ip":"192.0.2.17"}], "quota": 12,
                "max_physical_memory":256,"max_locked_memory":128,"max_swap":512,
            }));
        }
        fixture
    }

    fn write_vm(&self, id: &str, value: Value) {
        fs::write(
            self.root.join("vm").join(format!("{id}.json")),
            value.to_string(),
        )
        .unwrap();
    }

    fn vm(&self, id: &str) -> Value {
        serde_json::from_slice(
            &fs::read(self.root.join("vm").join(format!("{id}.json"))).unwrap(),
        )
        .unwrap()
    }

    fn control(&self, value: Value) {
        fs::write(self.root.join("control.json"), value.to_string()).unwrap();
    }

    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn request(
        &self,
        method: Method,
        suffix: &str,
        body: Value,
        auth: bool,
    ) -> (StatusCode, Value) {
        self.request_path(
            method,
            &format!("/instance/{ID}/settings{suffix}"),
            body,
            auth,
        )
        .await
    }

    async fn request_path(
        &self,
        method: Method,
        path: &str,
        body: Value,
        auth: bool,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(format!("http://{}{path}", self.server.local_addr()))
            .header("Content-Type", "application/json");
        if auth {
            builder =
                builder.header("Authorization", format!("Bearer {TOKEN}"));
        }
        let response = Client::new()
            .request(builder.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        // Typed-body rejection is produced by Dropshot before our handler.
        if path.contains("/settings") && status != StatusCode::BAD_REQUEST {
            assert_eq!(response.headers()["cache-control"], "no-store");
        }
        let bytes = hyper::body::to_bytes(response.into_body()).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn snapshot(&self) -> Value {
        let (status, value) =
            self.request(Method::GET, "", Value::Null, true).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        value
    }

    async fn close(self) {
        self.server.close().await.unwrap();
        fs::remove_dir_all(self.root).unwrap();
    }
}

#[tokio::test]
async fn all_settings_routes_authenticate_before_native_commands() {
    let fixture = Fixture::new();
    let body = json!({"expected_token":"unknown", "changes":{"alias":"new"}});
    for (method, suffix) in
        [(Method::GET, ""), (Method::POST, ""), (Method::POST, "/preview")]
    {
        for auth_header in [None, Some("Bearer wrong"), Some("duplicate")] {
            let mut request = Request::builder()
                .method(method.clone())
                .uri(format!(
                    "http://{}/instance/{ID}/settings{suffix}",
                    fixture.server.local_addr()
                ))
                .header("Content-Type", "application/json");
            if let Some(header) = auth_header {
                if header == "duplicate" {
                    request = request
                        .header("Authorization", format!("Bearer {TOKEN}"))
                        .header("Authorization", format!("Bearer {TOKEN}"));
                } else {
                    request = request.header("Authorization", header);
                }
            }
            let response = Client::new()
                .request(request.body(Body::from(body.to_string())).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(response.headers()["cache-control"], "no-store");
        }
    }
    assert!(fixture.calls().is_empty());
    fixture.close().await;
}

#[tokio::test]
async fn native_projection_and_token_never_roundtrip_guest_secrets() {
    let fixture = Fixture::new();
    let first = fixture.snapshot().await;
    assert!(!first.to_string().contains("SECRET"));
    assert!(first["config"].get("customer_metadata").is_none());
    let mut vm = fixture.vm(ID);
    vm["customer_metadata"]["root_pw"] = json!("NEW_SECRET");
    fixture.write_vm(ID, vm);
    let second = fixture.snapshot().await;
    assert_eq!(first["token"], second["token"]);
    fixture.close().await;
}

#[tokio::test]
async fn preview_and_apply_validate_actual_brand_and_preserve_unedited_native_properties(
) {
    let fixture = Fixture::new();
    let before = fixture.vm(ID);
    let snapshot = fixture.snapshot().await;
    let body = json!({"expected_token":snapshot["token"], "changes":{"alias":"renamed"}});
    let (status, preview) =
        fixture.request(Method::POST, "/preview", body.clone(), true).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["before"]["config"]["values"]["alias"], "original");
    assert_eq!(preview["after"]["alias"], "renamed");
    assert_eq!(
        fixture.vm(ID),
        before,
        "preview must not mutate native configuration"
    );
    let (status, result) = fixture.request(Method::POST, "", body, true).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["current"]["config"]["values"]["alias"], "renamed");
    let after = fixture.vm(ID);
    for field in [
        "autoboot",
        "cpu_cap",
        "cpu_shares",
        "quota",
        "customer_metadata",
        "internal_metadata",
        "nics",
    ] {
        assert_eq!(before[field], after[field], "preserve {field}");
    }
    let calls = fixture.calls();
    let validation: Vec<_> =
        calls.iter().filter(|call| call["args"][0] == "validate").collect();
    assert_eq!(validation.len(), 2, "apply must validate again");
    for call in validation {
        assert_eq!(call["args"], json!(["validate", "update", "lx"]));
        assert_eq!(call["input"], json!({"alias":"renamed"}));
    }
    let update = calls.iter().find(|call| call["args"][0] == "update").unwrap();
    assert_eq!(update["input"], json!({"alias":"renamed"}));
    assert_eq!(calls.last().unwrap()["args"], json!(["get", ID]));
    fixture.close().await;
}

#[tokio::test]
async fn explicit_autoboot_false_preserves_alias_and_strips_redundant_fields() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot().await;
    let body = json!({"expected_token":snapshot["token"], "changes":{"alias":"original", "autoboot":false}});
    let (status, result) = fixture.request(Method::POST, "", body, true).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(fixture.vm(ID)["autoboot"], false);
    let calls = fixture.calls();
    let update = calls.iter().find(|call| call["args"][0] == "update").unwrap();
    assert_eq!(update["input"], json!({"autoboot":false}));
    fixture.close().await;
}

#[tokio::test]
async fn stale_edits_cover_both_editable_fields_and_native_brand_and_state() {
    let fixture = Fixture::new();
    for (field, replacement) in [
        ("alias", json!("external")),
        ("autoboot", json!(false)),
        ("cpu_cap", json!(400)),
        ("cpu_shares", json!(200)),
        ("brand", json!("bhyve")),
        ("state", json!("stopped")),
    ] {
        let snapshot = fixture.snapshot().await;
        let original = fixture.vm(ID);
        let mut changed = original.clone();
        changed[field] = replacement;
        fixture.write_vm(ID, changed.clone());
        let body = json!({"expected_token":snapshot["token"], "changes":{"alias":"from-stale-page"}});
        for suffix in ["/preview", ""] {
            let (status, error) =
                fixture.request(Method::POST, suffix, body.clone(), true).await;
            assert_eq!(status, StatusCode::CONFLICT, "{field}: {error}");
        }
        assert_eq!(fixture.vm(ID), changed);
        fixture.write_vm(ID, original);
    }
    assert!(!fixture.calls().iter().any(
        |call| call["args"][0] == "validate" || call["args"][0] == "update"
    ));
    fixture.close().await;
}

#[tokio::test]
async fn unknown_and_wrongly_typed_fields_never_reach_native_commands() {
    let fixture = Fixture::new();
    for changes in [
        json!({"disks":[]}),
        json!({"customer_metadata":{"root_pw":"secret"}}),
        json!({"autoboot":"false"}),
        json!({"alias":12}),
        json!({"cpu_cap":-1}),
        json!({"cpu_cap":1.5}),
        json!({"cpu_cap":"100"}),
        json!({"cpu_shares":-1}),
        json!({"cpu_shares":1.5}),
        json!({"cpu_shares":true}),
    ] {
        let body = json!({"expected_token":"untrusted", "changes":changes});
        let (status, _) = fixture.request(Method::POST, "", body, true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert!(fixture.calls().is_empty());
    fixture.close().await;
}

#[tokio::test]
async fn unchanged_settings_do_not_validate_or_mutate() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot().await;
    let body = json!({"expected_token":snapshot["token"], "changes":{"alias":"original", "autoboot":true}});
    let (status, result) = fixture.request(Method::POST, "", body, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["applied"], false);
    assert!(fixture.calls().iter().all(|call| call["args"][0] == "get"));
    fixture.close().await;
}

#[tokio::test]
async fn native_validation_and_update_errors_are_visible_and_release_ownership()
{
    let fixture = Fixture::new();
    let before = fixture.vm(ID);
    let snapshot = fixture.snapshot().await;
    let body =
        json!({"expected_token":snapshot["token"], "changes":{"alias":"new"}});
    for (control, expected) in [
        (json!({"validate_error":true}), "validation rejected"),
        (json!({"update_error":true}), "native update failed"),
    ] {
        fixture.control(control);
        let (status, error) =
            fixture.request(Method::POST, "", body.clone(), true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            error["message"].as_str().unwrap().contains(expected),
            "{error}"
        );
        assert_eq!(fixture.vm(ID), before);
        fixture.snapshot().await;
    }
    fixture.control(json!({}));
    assert_eq!(
        fixture.request(Method::POST, "", body, true).await.0,
        StatusCode::OK
    );
    fixture.close().await;
}

#[tokio::test]
async fn successful_update_with_failed_reread_is_not_reported_as_failed_update()
{
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot().await;
    fixture.control(json!({"get_after_update_error":true}));
    let body = json!({"expected_token":snapshot["token"], "changes":{"alias":"applied"}});
    let (status, result) = fixture.request(Method::POST, "", body, true).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["applied"], true);
    assert!(result["current"].is_null());
    assert!(result["message"].as_str().unwrap().contains("update succeeded"));
    assert_eq!(fixture.vm(ID)["alias"], "applied");
    fixture.close().await;
}

#[tokio::test]
async fn settings_holds_vm_exclusion_during_native_validation_without_blocking_other_vms(
) {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot().await;
    fixture.control(json!({"validate_gate":true}));
    let body = json!({"expected_token":snapshot["token"], "changes":{"alias":"owned"}});
    let update = fixture.request(Method::POST, "", body.clone(), true);
    let competing = async {
        let entered = fixture.root.join("validation-entered");
        let entered_result =
            tokio::time::timeout(Duration::from_secs(2), async {
                while !entered.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
        if entered_result.is_err() {
            fs::write(fixture.root.join("validation-release"), "").unwrap();
            panic!("native validation did not enter gate");
        }
        let settings = fixture.request(Method::POST, "", body, true).await.0;
        let stop = fixture
            .request_path(
                Method::POST,
                &format!("/instance/{ID}/stop"),
                Value::Null,
                true,
            )
            .await
            .0;
        let other = fixture
            .request_path(
                Method::GET,
                &format!("/instance/{OTHER}/settings"),
                Value::Null,
                true,
            )
            .await
            .0;
        fs::write(fixture.root.join("validation-release"), "").unwrap();
        (settings, stop, other)
    };
    let (updated, conflicts) = tokio::join!(update, competing);
    assert_eq!(
        conflicts,
        (StatusCode::CONFLICT, StatusCode::CONFLICT, StatusCode::OK)
    );
    assert_eq!(updated.0, StatusCode::OK, "{}", updated.1);
    fixture.snapshot().await;
    fixture.close().await;
}

#[tokio::test]
async fn cpu_updates_preserve_other_fields_and_validate_each_supported_brand() {
    for brand in ["joyent", "joyent-minimal", "builder", "lx", "bhyve", "kvm"] {
        let fixture = Fixture::new();
        let mut vm = fixture.vm(ID);
        vm["brand"] = json!(brand);
        fixture.write_vm(ID, vm.clone());
        let snapshot = fixture.snapshot().await;
        let body = json!({"expected_token":snapshot["token"],"changes":{"cpu_cap":0,"cpu_shares":0}});
        let (status, preview) =
            fixture.request(Method::POST, "/preview", body.clone(), true).await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        assert_eq!(fixture.vm(ID), vm);
        let (status, result) =
            fixture.request(Method::POST, "", body, true).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["current"]["config"]["values"]["cpu_cap"], 0);
        assert_eq!(result["current"]["config"]["values"]["cpu_shares"], 0);
        assert_eq!(
            fixture.vm(ID)["customer_metadata"],
            vm["customer_metadata"]
        );
        let calls = fixture.calls();
        let update =
            calls.iter().find(|call| call["args"][0] == "update").unwrap();
        assert_eq!(update["input"], json!({"cpu_cap":0,"cpu_shares":0}));
        for call in calls.iter().filter(|call| call["args"][0] == "validate") {
            assert_eq!(call["args"], json!(["validate", "update", brand]));
        }
        fixture.close().await;
    }
}

#[tokio::test]
async fn cpu_omission_preserves_absence_and_changes_invalidate_open_editors() {
    let fixture = Fixture::new();
    let mut vm = fixture.vm(ID);
    vm.as_object_mut().unwrap().remove("cpu_cap");
    vm.as_object_mut().unwrap().remove("cpu_shares");
    fixture.write_vm(ID, vm);
    let snapshot = fixture.snapshot().await;
    assert!(snapshot["config"]["values"]["cpu_cap"].is_null());
    let (status, _) = fixture
        .request(
            Method::POST,
            "",
            json!({
                "expected_token":snapshot["token"],"changes":{"alias":"renamed"}
            }),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(fixture.vm(ID).get("cpu_cap").is_none());
    for field in ["cpu_cap", "cpu_shares"] {
        let snapshot = fixture.snapshot().await;
        let mut vm = fixture.vm(ID);
        vm[field] = json!(200);
        fixture.write_vm(ID, vm);
        assert_eq!(fixture.request(Method::POST, "", json!({
            "expected_token":snapshot["token"],"changes":{"alias":"stale"}
        }), true).await.0, StatusCode::CONFLICT);
    }
    fixture.close().await;
}

#[tokio::test]
async fn invalid_cpu_types_and_unsupported_brand_never_update_vm() {
    let fixture = Fixture::new();
    for value in [json!(-1), json!(0.5), json!("100"), json!(true)] {
        assert_eq!(
            fixture
                .request(
                    Method::POST,
                    "",
                    json!({
                        "expected_token":"invalid","changes":{"cpu_cap":value}
                    }),
                    true
                )
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert!(fixture.calls().is_empty());
    let mut vm = fixture.vm(ID);
    vm["brand"] = json!("other");
    fixture.write_vm(ID, vm.clone());
    let snapshot = fixture.snapshot().await;
    assert_eq!(fixture.request(Method::POST, "", json!({
        "expected_token":snapshot["token"],"changes":{"cpu_shares":42}
    }), true).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(fixture.vm(ID), vm);
    fixture.close().await;
}

#[tokio::test]
async fn os_memory_and_quota_changes_validate_actual_brand_and_preserve_unedited_fields(
) {
    for brand in ["joyent", "joyent-minimal", "builder", "lx"] {
        let fixture = Fixture::new();
        let mut original = fixture.vm(ID);
        original["brand"] = json!(brand);
        fixture.write_vm(ID, original.clone());
        let snapshot = fixture.snapshot().await;
        let changes = json!({"max_physical_memory":512,"max_locked_memory":256,"max_swap":1024,"quota":20});
        let body =
            json!({"expected_token":snapshot["token"],"changes":changes});
        assert_eq!(
            fixture
                .request(Method::POST, "/preview", body.clone(), true)
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(fixture.vm(ID), original);
        let (status, result) =
            fixture.request(Method::POST, "", body, true).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(
            result["current"]["config"]["values"]["max_physical_memory"],
            512
        );
        assert_eq!(result["current"]["config"]["values"]["quota"], 20);
        assert_eq!(fixture.vm(ID)["cpu_cap"], original["cpu_cap"]);
        assert_eq!(
            fixture.vm(ID)["customer_metadata"],
            original["customer_metadata"]
        );
        assert_eq!(
            fixture
                .calls()
                .iter()
                .find(|call| call["args"][0] == "update")
                .unwrap()["input"],
            changes
        );
        fixture.close().await;
    }
}

#[tokio::test]
async fn quota_only_grows_and_unlimited_is_not_mistaken_for_zero_capacity() {
    for (current, desired, allowed) in [
        (Some(12), 20, true),
        (Some(12), 0, true),
        (Some(12), 11, false),
        (Some(0), 12, false),
        (None, 20, false),
    ] {
        let fixture = Fixture::new();
        let mut vm = fixture.vm(ID);
        vm["quota"] = json!(current);
        fixture.write_vm(ID, vm.clone());
        let snapshot = fixture.snapshot().await;
        let (status,_) = fixture.request(Method::POST, "",json!({
            "expected_token":snapshot["token"],"changes":{"quota":desired}
        }),true).await;
        assert_eq!(
            status,
            if allowed { StatusCode::OK } else { StatusCode::BAD_REQUEST }
        );
        if allowed {
            assert_eq!(fixture.vm(ID)["quota"], desired);
        } else {
            assert_eq!(fixture.vm(ID), vm);
            assert!(!fixture.calls().iter().any(|c| c["args"][0] == "update"));
        }
        fixture.close().await;
    }
}

#[tokio::test]
async fn os_limits_reject_hvm_brands_and_stale_or_invalid_values() {
    let fixture = Fixture::new();
    for brand in ["bhyve", "kvm"] {
        let mut vm = fixture.vm(ID);
        vm["brand"] = json!(brand);
        fixture.write_vm(ID, vm.clone());
        let snapshot = fixture.snapshot().await;
        for field in
            ["max_physical_memory", "max_locked_memory", "max_swap", "quota"]
        {
            assert_eq!(fixture.request(Method::POST,"",json!({
                "expected_token":snapshot["token"],"changes":{field:1024}
            }),true).await.0,StatusCode::BAD_REQUEST);
        }
        assert_eq!(fixture.vm(ID), vm);
    }
    let mut vm = fixture.vm(ID);
    vm["brand"] = json!("lx");
    fixture.write_vm(ID, vm);
    for field in
        ["max_physical_memory", "max_locked_memory", "max_swap", "quota"]
    {
        let snapshot = fixture.snapshot().await;
        let mut vm = fixture.vm(ID);
        vm[field] = json!(2048);
        fixture.write_vm(ID, vm);
        assert_eq!(fixture.request(Method::POST,"",json!({
            "expected_token":snapshot["token"],"changes":{"alias":"stale"}
        }),true).await.0,StatusCode::CONFLICT);
        for value in [json!(-1), json!(1.5), json!("256")] {
            assert_eq!(
                fixture
                    .request(
                        Method::POST,
                        "",
                        json!({
                            "expected_token":"invalid","changes":{field:value}
                        }),
                        true
                    )
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
    }
    fixture.close().await;
}

#[tokio::test]
async fn partial_memory_update_preserves_other_limits_and_surfaces_native_rejection(
) {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot().await;
    let body = json!({"expected_token":snapshot["token"],"changes":{"max_physical_memory":512}});
    fixture.control(json!({"validate_error":true}));
    assert_eq!(
        fixture.request(Method::POST, "", body.clone(), true).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(fixture.vm(ID)["max_physical_memory"], 256);
    fixture.control(json!({}));
    assert_eq!(
        fixture.request(Method::POST, "", body, true).await.0,
        StatusCode::OK
    );
    assert_eq!(fixture.vm(ID)["max_locked_memory"], 128);
    assert_eq!(fixture.vm(ID)["max_swap"], 512);
    fixture.close().await;
}

#[tokio::test]
async fn stopped_hvm_resource_update_preserves_disks_and_does_not_start_guest()
{
    for brand in ["bhyve", "kvm"] {
        let fixture = Fixture::new();
        let mut vm = fixture.vm(ID);
        vm["brand"] = json!(brand);
        vm["state"] = json!("stopped");
        vm["ram"] = json!(512);
        vm["vcpus"] = json!(1);
        vm["disks"] =
            json!([{"path":"/dev/zvol/rdsk/tank/disk0","size":20480}]);
        fixture.write_vm(ID, vm.clone());
        let snapshot = fixture.snapshot().await;
        let body = json!({"expected_token":snapshot["token"],"changes":{"ram":1024,"vcpus":2}});
        assert_eq!(
            fixture
                .request(Method::POST, "/preview", body.clone(), true)
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(fixture.vm(ID), vm);
        let (status, result) =
            fixture.request(Method::POST, "", body, true).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["current"]["config"]["state"], "stopped");
        assert_eq!(result["current"]["config"]["values"]["ram"], 1024);
        assert_eq!(fixture.vm(ID)["vcpus"], 2);
        assert_eq!(fixture.vm(ID)["disks"], vm["disks"]);
        assert_eq!(
            fixture.vm(ID)["max_physical_memory"],
            vm["max_physical_memory"]
        );
        let calls = fixture.calls();
        assert_eq!(
            calls.iter().find(|c| c["args"][0] == "update").unwrap()["input"],
            json!({"ram":1024,"vcpus":2})
        );
        assert!(!calls
            .iter()
            .any(|c| c["args"][0] == "start" || c["args"][0] == "reboot"));
        fixture.close().await;
    }
}

#[tokio::test]
async fn hvm_resource_changes_require_stopped_state_on_preview_and_apply() {
    for state in ["running", "provisioning", "stopping", "down"] {
        let fixture = Fixture::new();
        let mut vm = fixture.vm(ID);
        vm["brand"] = json!("bhyve");
        vm["state"] = json!(state);
        vm["ram"] = json!(512);
        vm["vcpus"] = json!(1);
        fixture.write_vm(ID, vm.clone());
        let snapshot = fixture.snapshot().await;
        for suffix in ["/preview", ""] {
            assert_eq!(fixture.request(Method::POST,suffix,json!({
                "expected_token":snapshot["token"],"changes":{"ram":1024}
            }),true).await.0,StatusCode::CONFLICT);
        }
        assert_eq!(fixture.vm(ID), vm);
        assert!(!fixture
            .calls()
            .iter()
            .any(|c| c["args"][0] == "validate" || c["args"][0] == "update"));
        // An unchanged RAM value must not prevent unrelated live alias editing.
        assert_eq!(fixture.request(Method::POST,"",json!({
            "expected_token":snapshot["token"],"changes":{"alias":"rename","ram":512}
        }),true).await.0,StatusCode::OK);
        fixture.close().await;
    }
}

#[tokio::test]
async fn hvm_resource_edits_reject_os_brands_stale_state_and_invalid_numbers() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot().await;
    assert_eq!(
        fixture
            .request(
                Method::POST,
                "",
                json!({
                    "expected_token":snapshot["token"],"changes":{"ram":1024}
                }),
                true
            )
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let mut vm = fixture.vm(ID);
    vm["brand"] = json!("kvm");
    vm["state"] = json!("stopped");
    vm["ram"] = json!(512);
    vm["vcpus"] = json!(1);
    fixture.write_vm(ID, vm);
    for field in ["ram", "vcpus", "state"] {
        let snapshot = fixture.snapshot().await;
        let mut vm = fixture.vm(ID);
        let original = vm.clone();
        vm[field] = if field == "state" { json!("running") } else { json!(4) };
        fixture.write_vm(ID, vm);
        assert_eq!(fixture.request(Method::POST,"",json!({
            "expected_token":snapshot["token"],"changes":{"ram":2048}
        }),true).await.0,StatusCode::CONFLICT);
        fixture.write_vm(ID, original);
    }
    let snapshot = fixture.snapshot().await;
    for value in [json!(-1), json!(1.5), json!("2"), json!(0)] {
        assert_eq!(fixture.request(Method::POST,"",json!({
            "expected_token":snapshot["token"],"changes":{"vcpus":value}
        }),true).await.0,StatusCode::BAD_REQUEST);
    }
    assert_eq!(fixture.vm(ID)["vcpus"], 1);
    assert_eq!(
        fixture
            .request(
                Method::POST,
                "",
                json!({
                    "expected_token":snapshot["token"],"changes":{"ram":1024}
                }),
                true
            )
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(fixture.vm(ID)["vcpus"], 1);
    fixture.close().await;
}
