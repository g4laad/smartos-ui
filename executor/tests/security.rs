use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dropshot::{
    ConfigDropshot, HandlerTaskMode, HttpServer, HttpServerStarter,
};
use hyper::{Body, Client, Method, Request, StatusCode};
use smartos_shared::config::Config;
use smartos_shared::executor_auth::ExecutorToken;
use smartos_shared::image::ImportStatus;
use smartos_ui_executor::endpoints::{
    api_description, loopback_address, Context,
};
use uuid::Uuid;

const TOKEN: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ROOT_HASH: &str =
    "$5$GKhgbVFT$V6CfywlkA1mYkdTX.2/FdsXNi8Js7uwDAyQSem8AS3.";
const ID: &str = "00000000-0000-0000-0000-000000000101";

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join(format!("executor-security-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        fs::write(root.join("token"), format!("{TOKEN}\n")).unwrap();
        fs::set_permissions(
            root.join("token"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::write(root.join("shadow"), format!("root:{ROOT_HASH}:0::::::\n"))
            .unwrap();
        fs::write(root.join("config"), "admin_nic=admin\n").unwrap();
        let fixture = Self { root };
        fixture.script("sysinfo", "printf '%s' '{\"Live Image\":\"fixture\",\"CPU Count\":4,\"MiB of Memory\":\"8192\",\"Zpool Size in GiB\":64,\"Boot Parameters\":{\"root_shadow\":\"PRIVATE_ROOT_HASH\"}}'");
        fixture.script("imgadm", "printf '[]'");
        fixture.script("nictagadm", "printf 'admin,aa:bb,net0,normal\\n'");
        fixture.script("vmadm", "case \"$1\" in create|validate) /bin/cat >/dev/null;; esac\nprintf '{}' ");
        fixture
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.root.join("bin").join(name);
        fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s\\n' '{name}' >> '{}'\n{body}\n",
                self.root.join("calls").display()
            ),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn config(&self) -> Config {
        Config {
            log_file: self
                .root
                .join("executor.log")
                .to_string_lossy()
                .into_owned(),
            ui_bind_http_address: "127.0.0.1:0".into(),
            ui_bind_https_address: "127.0.0.1:0".into(),
            exec_bind_address: "127.0.0.1:0".into(),
            exec_auth_file: self
                .root
                .join("token")
                .to_string_lossy()
                .into_owned(),
            vminfo_bind_address: "127.0.0.1:0".into(),
            request_body_max_bytes: 8 * 1024 * 1024,
            chroot: self.root.to_string_lossy().into_owned(),
            shadow_path: self
                .root
                .join("shadow")
                .to_string_lossy()
                .into_owned(),
            gz_config_path: self
                .root
                .join("config")
                .to_string_lossy()
                .into_owned(),
            login_user: "root".into(),
            exec_cache_seconds: 300,
            skip_privilege_drop: true,
            cert_file: self.root.join("cert").to_string_lossy().into_owned(),
            key_file: self.root.join("key").to_string_lossy().into_owned(),
            builder_brand: false,
        }
    }

    fn context(&self) -> Context {
        Context::new(
            self.config(),
            ExecutorToken::read(&self.root.join("token")).unwrap(),
        )
        .with_command_directory(self.root.join("bin"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[derive(Clone)]
struct CapturedLogs(Arc<Mutex<String>>);

struct LogFields<'a>(&'a mut String);
impl slog::Serializer for LogFields<'_> {
    fn emit_arguments(
        &mut self,
        key: slog::Key,
        value: &std::fmt::Arguments<'_>,
    ) -> slog::Result {
        use std::fmt::Write;
        write!(self.0, " {key}={value}").unwrap();
        Ok(())
    }
}

impl slog::Drain for CapturedLogs {
    type Ok = ();
    type Err = std::convert::Infallible;
    fn log(
        &self,
        record: &slog::Record<'_>,
        values: &slog::OwnedKVList,
    ) -> Result<(), Self::Err> {
        use slog::KV;
        use std::fmt::Write;
        let mut logs = self.0.lock().unwrap();
        writeln!(logs, "{}", record.msg()).unwrap();
        record.kv().serialize(record, &mut LogFields(&mut logs)).unwrap();
        values.serialize(record, &mut LogFields(&mut logs)).unwrap();
        Ok(())
    }
}

fn serve(context: Context) -> (HttpServer<Context>, Arc<Mutex<String>>) {
    use slog::Drain;
    let logs = Arc::new(Mutex::new(String::new()));
    let logger =
        slog::Logger::root(CapturedLogs(logs.clone()).fuse(), slog::o!());
    let server = HttpServerStarter::new(
        &ConfigDropshot {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            request_body_max_bytes: 8 * 1024 * 1024,
            default_handler_task_mode: HandlerTaskMode::Detached,
        },
        api_description().unwrap(),
        context,
        &logger,
    )
    .unwrap()
    .start();
    (server, logs)
}

async fn request(
    address: SocketAddr,
    method: Method,
    path: &str,
    payload: &str,
    credentials: &[&str],
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("http://{address}{path}"))
        .header("Content-Type", "application/json");
    for credential in credentials {
        builder = builder.header("Authorization", *credential);
    }
    let response = Client::new()
        .request(builder.body(Body::from(payload.to_owned())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = hyper::body::to_bytes(response.into_body()).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn routes() -> Vec<(Method, String, String)> {
    let instance =
        serde_json::json!({"payload": format!("{{\"uuid\":\"{ID}\"}}")})
            .to_string();
    let import = serde_json::json!({"url":"https://fixture.invalid", "name":"fixture", "version":"1", "type":"zvol", "os":"linux"}).to_string();
    vec![
        (Method::GET, "/sysinfo".into(), "".into()),
        (
            Method::POST,
            "/auth/verify".into(),
            "{\"password\":\"wrong\"}".into(),
        ),
        (Method::GET, "/image".into(), "".into()),
        (Method::GET, format!("/image/{ID}"), "".into()),
        (Method::DELETE, format!("/image/{ID}"), "".into()),
        (Method::GET, "/source".into(), "".into()),
        (Method::POST, format!("/import/{ID}"), import),
        (Method::GET, "/avail".into(), "".into()),
        (Method::POST, "/provision".into(), instance.clone()),
        (Method::POST, "/validate/create".into(), instance),
        (Method::DELETE, format!("/instance/{ID}"), "".into()),
        (Method::POST, format!("/instance/{ID}/stop"), "".into()),
        (Method::POST, format!("/instance/{ID}/start"), "".into()),
        (Method::GET, format!("/info/{ID}"), "".into()),
        (Method::GET, "/nictag".into(), "".into()),
        (Method::GET, "/ping".into(), "".into()),
        (Method::GET, "/config/gz".into(), "".into()),
        (Method::GET, "/storage/pools".into(), "".into()),
        (Method::GET, "/storage/datasets".into(), "".into()),
    ]
}

#[tokio::test]
async fn every_registered_route_requires_one_matching_credential_before_side_effects(
) {
    let fixture = Fixture::new();
    let context = fixture.context();
    let cache = context.cache.clone();
    let queue = context.import_queue.clone();
    fs::remove_file(fixture.root.join("shadow")).unwrap();
    fs::remove_file(fixture.root.join("config")).unwrap();
    let (server, _) = serve(context);
    let good = format!("Bearer {TOKEN}");
    for (method, path, body) in routes() {
        for credentials in
            [vec![], vec!["Bearer wrong"], vec![good.as_str(), good.as_str()]]
        {
            assert_eq!(
                request(
                    server.local_addr(),
                    method.clone(),
                    &path,
                    &body,
                    &credentials
                )
                .await
                .0,
                StatusCode::UNAUTHORIZED,
                "{method} {path}"
            );
        }
    }
    assert!(!fixture.root.join("calls").exists());
    assert!(cache.lock().unwrap().is_empty());
    assert!(queue.lock().unwrap().is_empty());
    server.close().await.unwrap();
}

#[tokio::test]
async fn matching_credential_reaches_all_real_handlers_and_old_hash_route_is_gone(
) {
    let fixture = Fixture::new();
    let (server, logs) = serve(fixture.context());
    let good = format!("Bearer {TOKEN}");
    for (method, path, body) in routes() {
        let (status, response) = request(
            server.local_addr(),
            method.clone(),
            &path,
            &body,
            &[&good],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {response}");
        assert!(!response.contains(ROOT_HASH));
        assert!(!response.contains("PRIVATE_ROOT_HASH"));
    }
    assert_eq!(
        request(server.local_addr(), Method::GET, "/pwhash", "", &[&good])
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(!logs.lock().unwrap().contains(ROOT_HASH));
    assert!(!logs.lock().unwrap().contains(TOKEN));
    server.close().await.unwrap();
}

#[tokio::test]
async fn sysinfo_cold_and_cached_responses_exclude_hash_bearing_boot_parameters(
) {
    let fixture = Fixture::new();
    let context = fixture.context();
    let cache = context.cache.clone();
    let (server, logs) = serve(context);
    let good = format!("Bearer {TOKEN}");
    let expected = serde_json::json!({"Live Image":"fixture", "CPU Count":4, "MiB of Memory":8192, "Zpool Size in GiB":64});
    for _ in 0..2 {
        let (status, body) =
            request(server.local_addr(), Method::GET, "/sysinfo", "", &[&good])
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            expected
        );
        fs::remove_file(fixture.root.join("bin/sysinfo")).ok();
    }
    assert!(!cache.lock().unwrap()["sysinfo []"]
        .content
        .contains("Boot Parameters"));
    assert!(!logs.lock().unwrap().contains("PRIVATE_ROOT_HASH"));
    server.close().await.unwrap();
}

#[tokio::test]
async fn password_verification_returns_only_validity_and_handles_shadow_failures(
) {
    let fixture = Fixture::new();
    let (server, _) = serve(fixture.context());
    let good = format!("Bearer {TOKEN}");
    for (shadow, password, valid) in [
        (format!("root:{ROOT_HASH}:0::::::"), "root", true),
        (format!("root:{ROOT_HASH}:0::::::"), "wrong", false),
        ("root:!:0::::::".into(), "root", false),
        ("root:*LK*:0::::::".into(), "root", false),
        ("root::0::::::".into(), "root", false),
        ("nobody:NP:0::::::".into(), "root", false),
    ] {
        fs::write(fixture.root.join("shadow"), shadow).unwrap();
        let body = serde_json::json!({"password":password}).to_string();
        let (status, response) = request(
            server.local_addr(),
            Method::POST,
            "/auth/verify",
            &body,
            &[&good],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&response).unwrap(),
            serde_json::json!({"valid":valid})
        );
    }
    fs::remove_file(fixture.root.join("shadow")).unwrap();
    assert_eq!(
        request(
            server.local_addr(),
            Method::POST,
            "/auth/verify",
            "{\"password\":\"root\"}",
            &[&good]
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn occupied_hash_workers_reject_instead_of_queueing() {
    let fixture = Fixture::new();
    let context = fixture.context();
    let permits = context.hash_permits.clone();
    let first = permits.clone().try_acquire_owned().unwrap();
    let second = permits.clone().try_acquire_owned().unwrap();
    fs::remove_file(fixture.root.join("shadow")).unwrap();
    let (server, _) = serve(context);
    let good = format!("Bearer {TOKEN}");
    assert_eq!(
        request(
            server.local_addr(),
            Method::POST,
            "/auth/verify",
            "{\"password\":\"root\"}",
            &[&good]
        )
        .await
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(permits.available_permits(), 0);
    drop((first, second));
    server.close().await.unwrap();
}

#[tokio::test]
async fn import_runner_failure_marks_failed_and_same_uuid_can_retry() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.root.join("bin/imgadm")).unwrap();
    let context = fixture.context();
    let queue = context.import_queue.clone();
    let (server, _) = serve(context);
    let good = format!("Bearer {TOKEN}");
    let (_, path, body) = routes()
        .into_iter()
        .find(|(_, path, _)| path.starts_with("/import/"))
        .unwrap();
    assert_eq!(
        request(server.local_addr(), Method::POST, &path, &body, &[&good])
            .await
            .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(matches!(
        queue.lock().unwrap()[&Uuid::parse_str(ID).unwrap()].import_status,
        Some(ImportStatus::Failed(_))
    ));
    fixture.script("imgadm", "printf 'imported'");
    assert_eq!(
        request(server.local_addr(), Method::POST, &path, &body, &[&good])
            .await
            .0,
        StatusCode::OK
    );
    assert!(queue.lock().unwrap().is_empty());
    server.close().await.unwrap();
}

#[tokio::test]
async fn nonzero_commands_preserve_validation_creation_import_and_read_semantics(
) {
    let fixture = Fixture::new();
    fixture.script(
        "vmadm",
        "/bin/cat >/dev/null\nprintf 'invalid fixture' >&2\nexit 1",
    );
    fixture.script("imgadm", "printf 'invalid fixture' >&2\nexit 1");
    let (server, _) = serve(fixture.context());
    let good = format!("Bearer {TOKEN}");
    for (method, path, body) in routes().into_iter().filter(|(_, path, _)| {
        matches!(path.as_str(), "/validate/create" | "/provision" | "/image")
            || path.starts_with("/import/")
    }) {
        let (status, response) =
            request(server.local_addr(), method, &path, &body, &[&good]).await;
        let expected = match path.as_str() {
            "/validate/create" => {
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&response)
                        .unwrap(),
                    serde_json::json!({"success":false, "message":"invalid fixture"})
                );
                StatusCode::OK
            }
            "/image" => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        };
        assert_eq!(status, expected, "{path}: {response}");
    }
    server.close().await.unwrap();
}

#[test]
fn startup_rejects_non_numeric_or_non_loopback_bind_addresses() {
    for address in
        ["0.0.0.0:8881", "192.0.2.1:8881", "[::]:8881", "localhost:8881"]
    {
        assert!(loopback_address(address).is_err());
        let fixture = Fixture::new();
        let output = std::process::Command::new(env!(
            "CARGO_BIN_EXE_smartos_ui_executor"
        ))
        .env("EXEC_BIND_ADDRESS", address)
        .env("EXEC_AUTH_FILE", fixture.root.join("token"))
        .env("LOG_FILE", fixture.root.join("log"))
        .output()
        .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr)
            .contains("EXEC_BIND_ADDRESS"));
    }
    assert!(loopback_address("127.0.0.1:0").is_ok());
    assert!(loopback_address("[::1]:0").is_ok());
}

#[test]
fn startup_rejects_missing_malformed_or_unsafe_credentials() {
    for case in ["missing", "malformed", "unsafe", "symlink"] {
        let fixture = Fixture::new();
        let token = fixture.root.join("token");
        match case {
            "missing" => fs::remove_file(&token).unwrap(),
            "malformed" => fs::write(&token, "not-a-token").unwrap(),
            "unsafe" => {
                fs::set_permissions(&token, fs::Permissions::from_mode(0o640))
                    .unwrap()
            }
            "symlink" => {
                fs::rename(&token, fixture.root.join("original")).unwrap();
                std::os::unix::fs::symlink(
                    fixture.root.join("original"),
                    &token,
                )
                .unwrap();
            }
            _ => unreachable!(),
        }
        let output = std::process::Command::new(env!(
            "CARGO_BIN_EXE_smartos_ui_executor"
        ))
        .env("EXEC_BIND_ADDRESS", "127.0.0.1:0")
        .env("EXEC_AUTH_FILE", token)
        .env("LOG_FILE", fixture.root.join("log"))
        .output()
        .unwrap();
        assert!(!output.status.success(), "{case}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Failed to load executor credential"),
            "{case}: {stderr}"
        );
        assert!(!stderr.contains(TOKEN));
    }
}

#[tokio::test]
async fn conflicting_vm_mutations_are_rejected_without_commands() {
    let fixture = Fixture::new();
    let context = fixture.context();
    let mutations = context.mutations.clone();
    let guard = mutations.acquire(ID.parse().unwrap()).unwrap();
    let (server, _) = serve(context);
    let good = format!("Bearer {TOKEN}");
    for (method, path, body) in [
        (
            Method::POST,
            "/provision".to_owned(),
            serde_json::json!({"payload":format!("{{\"uuid\":\"{ID}\"}}")})
                .to_string(),
        ),
        (Method::DELETE, format!("/instance/{ID}"), String::new()),
        (Method::POST, format!("/instance/{ID}/start"), String::new()),
        (Method::POST, format!("/instance/{ID}/stop"), String::new()),
    ] {
        assert_eq!(
            request(server.local_addr(), method, &path, &body, &[&good])
                .await
                .0,
            StatusCode::CONFLICT,
            "{path}"
        );
    }
    assert!(!fixture.root.join("calls").exists());
    assert_eq!(
        request(
            server.local_addr(),
            Method::POST,
            "/instance/00000000-0000-0000-0000-000000000102/start",
            "",
            &[&good]
        )
        .await
        .0,
        StatusCode::OK
    );
    drop(guard);
    assert_eq!(
        request(
            server.local_addr(),
            Method::POST,
            &format!("/instance/{ID}/start"),
            "",
            &[&good]
        )
        .await
        .0,
        StatusCode::OK
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn failed_mutations_release_vm_ownership() {
    let fixture = Fixture::new();
    fixture.script("vmadm", "printf 'native failure' >&2; exit 1");
    let (server, _) = serve(fixture.context());
    let good = format!("Bearer {TOKEN}");
    for _ in 0..2 {
        let (status, _) = request(
            server.local_addr(),
            Method::POST,
            &format!("/instance/{ID}/start"),
            "",
            &[&good],
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    server.close().await.unwrap();
}

#[tokio::test]
async fn reboot_requires_auth_running_state_and_reports_observed_state() {
    let fixture = Fixture::new();
    fixture.script("vmadm", &format!(
        "case \"$1\" in get) printf '%s' '{{\"uuid\":\"{ID}\",\"state\":\"running\"}}';; reboot) :;; *) exit 9;; esac"
    ));
    let context = fixture.context();
    let mutations = context.mutations.clone();
    let (server, _) = serve(context);
    let path = format!("/instance/{ID}/reboot");
    let good = format!("Bearer {TOKEN}");
    for credentials in
        [vec![], vec!["Bearer wrong"], vec![good.as_str(), good.as_str()]]
    {
        assert_eq!(
            request(server.local_addr(), Method::POST, &path, "", &credentials)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert!(!fixture.root.join("calls").exists());
    let guard = mutations.acquire(ID.parse().unwrap()).unwrap();
    assert_eq!(
        request(server.local_addr(), Method::POST, &path, "", &[&good]).await.0,
        StatusCode::CONFLICT
    );
    assert!(!fixture.root.join("calls").exists());
    drop(guard);
    let (status, body) =
        request(server.local_addr(), Method::POST, &path, "", &[&good]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"state":"running"})
    );
    assert_eq!(
        fs::read_to_string(fixture.root.join("calls")).unwrap().lines().count(),
        3
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn reboot_rejects_stopped_and_transitional_states_without_mutation() {
    for state in ["stopped", "provisioning", "stopping"] {
        let fixture = Fixture::new();
        fixture.script("vmadm", &format!(
            "case \"$1\" in get) printf '%s' '{{\"uuid\":\"{ID}\",\"state\":\"{state}\"}}';; *) exit 9;; esac"
        ));
        let (server, _) = serve(fixture.context());
        assert_eq!(
            request(
                server.local_addr(),
                Method::POST,
                &format!("/instance/{ID}/reboot"),
                "",
                &[&format!("Bearer {TOKEN}")]
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            fs::read_to_string(fixture.root.join("calls"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        server.close().await.unwrap();
    }
}

#[tokio::test]
async fn reboot_reports_native_failure_and_does_not_retry_or_force() {
    let fixture = Fixture::new();
    fixture.script("vmadm", &format!(
        "case \"$1\" in get) printf '%s' '{{\"uuid\":\"{ID}\",\"state\":\"running\"}}';; reboot) printf 'guest refused shutdown' >&2; exit 1;; *) exit 9;; esac"
    ));
    let (server, _) = serve(fixture.context());
    let (status, body) = request(
        server.local_addr(),
        Method::POST,
        &format!("/instance/{ID}/reboot"),
        "",
        &[&format!("Bearer {TOKEN}")],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("guest refused shutdown"));
    assert_eq!(
        fs::read_to_string(fixture.root.join("calls")).unwrap().lines().count(),
        2
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn reboot_reports_actual_post_state_and_uncertain_readback_without_retry()
{
    for readback_failure in [false, true] {
        let fixture = Fixture::new();
        let marker = fixture.root.join("rebooted");
        let after = if readback_failure {
            "exit 1".to_string()
        } else {
            format!("printf '%s' '{{\"uuid\":\"{ID}\",\"state\":\"stopped\"}}'")
        };
        fixture.script("vmadm", &format!(
            "case \"$1\" in get) if test -f '{}'; then {after}; else printf '%s' '{{\"uuid\":\"{ID}\",\"state\":\"running\"}}'; fi;; reboot) touch '{}';; *) exit 9;; esac",
            marker.display(), marker.display()
        ));
        let (server, _) = serve(fixture.context());
        let (status, body) = request(
            server.local_addr(),
            Method::POST,
            &format!("/instance/{ID}/reboot"),
            "",
            &[&format!("Bearer {TOKEN}")],
        )
        .await;
        if readback_failure {
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        } else {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&body).unwrap(),
                serde_json::json!({"state":"stopped"})
            );
        }
        assert_eq!(
            fs::read_to_string(fixture.root.join("calls"))
                .unwrap()
                .lines()
                .count(),
            3
        );
        server.close().await.unwrap();
    }
}
