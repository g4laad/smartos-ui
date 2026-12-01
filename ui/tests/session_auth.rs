use std::collections::HashMap;
use std::convert::Infallible;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dropshot::{
    ConfigDropshot, HandlerTaskMode, HttpServer, HttpServerStarter,
};
use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Response, Server, StatusCode};
use smartos_shared::{config::Config, executor_auth::ExecutorToken};
use smartos_ui::{
    auth::LoginLimiter,
    endpoints::{self, Context},
    session::Session,
};
use time::OffsetDateTime;

struct Fixture {
    server: HttpServer<Context>,
    backend: tokio::task::JoinHandle<()>,
    sessions: Arc<Mutex<HashMap<String, Session>>>,
    calls: Arc<AtomicUsize>,
    verify_status: Arc<AtomicUsize>,
    root: PathBuf,
    provision_status: Arc<AtomicUsize>,
    client: reqwest::Client,
    url: String,
}

impl Fixture {
    async fn new() -> Self {
        let calls = Arc::new(AtomicUsize::new(0));
        let verify_status = Arc::new(AtomicUsize::new(200));
        let service_calls = calls.clone();
        let provision_status = Arc::new(AtomicUsize::new(200));
        let service_provision_status = provision_status.clone();
        let service_status = verify_status.clone();
        let backend = Server::bind(&"127.0.0.1:0".parse().unwrap());
        let address = backend.local_addr();
        let backend = tokio::spawn(async move {
            backend.serve(make_service_fn(move |_| {
                let calls = service_calls.clone();
                let status = service_status.clone();
                let provision_status = service_provision_status.clone();
                async move {
                    Ok::<_, Infallible>(service_fn(move |request| {
                        let calls = calls.clone();
                        let status = status.clone();
                        let provision_status = provision_status.clone();
                        async move {
                            let mut response = if request.uri().path() == "/auth/verify" {
                                calls.fetch_add(1, Ordering::SeqCst);
                                assert!(request.headers().contains_key("authorization"));
                                let body = hyper::body::to_bytes(request.into_body()).await.unwrap();
                                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                                Response::builder()
                                    .status(status.load(Ordering::SeqCst) as u16)
                                    .header("Content-Type", "application/json")
                                    .body(Body::from(serde_json::json!({"valid": body["password"] == "correct"}).to_string())).unwrap()
                            } else if request.uri().path() == "/provision" {
                                let (mut sender, body) = Body::channel();
                                tokio::spawn(async move {
                                    sender.send_data("partial".into()).await.unwrap();
                                    tokio::time::sleep(Duration::from_millis(10)).await;
                                    sender.abort();
                                });
                                Response::builder()
                                    .status(provision_status.load(Ordering::SeqCst) as u16)
                                    .header("Content-Length", "100")
                                    .body(body).unwrap()
                            } else {
                                Response::new(Body::from("[]"))
                            };
                            response.headers_mut().insert("Connection", http::HeaderValue::from_static("close"));
                            Ok::<_, Infallible>(response)
                        }
                    }))
                }
            })).await.unwrap();
        });
        let root = std::env::temp_dir()
            .join(format!("smartos-ui-session-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let token_path = root.join("token");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&token_path)
            .unwrap();
        writeln!(file, "{}", "a".repeat(64)).unwrap();
        let token = ExecutorToken::read(&token_path).unwrap();
        let config = Config {
            log_file: root.join("ui.log").to_string_lossy().into_owned(),
            ui_bind_http_address: "127.0.0.1:0".into(),
            ui_bind_https_address: "127.0.0.1:0".into(),
            exec_bind_address: address.to_string(),
            exec_auth_file: token_path.to_string_lossy().into_owned(),
            vminfo_bind_address: address.to_string(),
            request_body_max_bytes: 4096,
            chroot: root.to_string_lossy().into_owned(),
            shadow_path: root
                .join("unused-shadow")
                .to_string_lossy()
                .into_owned(),
            gz_config_path: root
                .join("unused-config")
                .to_string_lossy()
                .into_owned(),
            login_user: "root".into(),
            exec_cache_seconds: 0,
            skip_privilege_drop: true,
            cert_file: String::new(),
            key_file: String::new(),
            builder_brand: false,
        };
        let context = Context::new(config, &token).unwrap();
        let sessions = context.sessions.clone();
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let server = HttpServerStarter::new(
            &ConfigDropshot {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                request_body_max_bytes: 4096,
                default_handler_task_mode: HandlerTaskMode::CancelOnDisconnect,
            },
            endpoints::api_description().unwrap(),
            context,
            &log,
        )
        .unwrap()
        .start();
        let url = format!("http://{}", server.local_addr());
        Self {
            server,
            backend,
            sessions,
            calls,
            verify_status,
            provision_status,
            root,
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            url,
        }
    }

    async fn login(&self, user: &str, password: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/login", self.url))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(format!("user={user}&password={password}"))
            .send()
            .await
            .unwrap()
    }

    async fn close(self) {
        self.server.close().await.unwrap();
        self.backend.abort();
        fs::remove_dir_all(self.root).unwrap();
    }
}
#[tokio::test]
async fn provisioning_body_errors_never_report_success() {
    let fixture = Fixture::new().await;
    let response = fixture.login("root", "correct").await;
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    for status in [200, 400] {
        fixture.provision_status.store(status, Ordering::SeqCst);
        let response = fixture.client.post(format!("{}/provision", fixture.url))
            .header("Cookie", &cookie)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body("payload=%7B%22uuid%22%3A%2200000000-0000-0000-0000-000000000101%22%7D")
            .send().await.unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!response
            .text()
            .await
            .unwrap()
            .contains("Provision successful"));
    }
    fixture.close().await;
}

#[tokio::test]
async fn provisioning_unavailable_executor_returns_internal_error() {
    let mut fixture = Fixture::new().await;
    let response = fixture.login("root", "correct").await;
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    fixture.backend.abort();
    let _ = (&mut fixture.backend).await;
    let response = fixture.client.post(format!("{}/provision", fixture.url))
        .header("Cookie", &cookie)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("payload=%7B%22uuid%22%3A%2200000000-0000-0000-0000-000000000101%22%7D")
        .send().await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!response.text().await.unwrap().contains("Provision successful"));
    fixture.close().await;
}

#[tokio::test]
async fn sessions_accept_only_unique_exact_tokens_and_expire() {
    let fixture = Fixture::new().await;
    let response = fixture.login("root", "correct").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let set_cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(set_cookie
        .contains("HttpOnly; SameSite=Strict; Secure; Path=/; Expires="));
    let cookie = set_cookie.split(';').next().unwrap();
    let token = cookie.strip_prefix("__Host-ID=").unwrap();
    assert_eq!(token.len(), 64);
    {
        let sessions = fixture.sessions.lock().unwrap();
        let session = sessions.get(token).unwrap();
        let remaining = session.expires - OffsetDateTime::now_utc();

        assert!(remaining > time::Duration::hours(7));
        assert!(remaining <= time::Duration::hours(8));
    }
    let response = fixture
        .client
        .get(&fixture.url)
        .header("Cookie", format!("other=1; {cookie}; third=2"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["location"], "/dashboard");
    for value in [
        format!("{cookie}; {cookie}"),
        format!("__Host-ID={token}="),
        "__Host-ID=short".to_string(),
        format!("not__Host-ID={token}"),
        "__Host-ID".into(),
    ] {
        let response = fixture
            .client
            .get(&fixture.url)
            .header("Cookie", value)
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["location"], "/login");
    }
    let response = fixture
        .client
        .get(&fixture.url)
        .header("Cookie", cookie)
        .header("Cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["location"], "/login");
    fixture.sessions.lock().unwrap().get_mut(token).unwrap().expires =
        OffsetDateTime::now_utc() - time::Duration::seconds(1);
    let response = fixture
        .client
        .get(&fixture.url)
        .header("Cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["location"], "/login");
    assert!(!fixture.sessions.lock().unwrap().contains_key(token));
    fixture.close().await;
}

#[tokio::test]
async fn logout_revokes_and_always_expires_without_echoing_input() {
    let fixture = Fixture::new().await;
    let response = fixture.login("root", "correct").await;
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    for value in [
        Some(format!("untrusted=value; {cookie}")),
        Some(cookie.clone()),
        None,
        Some("__Host-ID=malformed; injected=stuff".into()),
    ] {
        let mut request = fixture.client.get(format!("{}/logout", fixture.url));
        if let Some(value) = value {
            request = request.header("Cookie", value);
        }
        let response = request.send().await.unwrap();
        assert_eq!(
            response.headers()["set-cookie"],
            "__Host-ID=; HttpOnly; SameSite=Strict; Secure; Path=/; Max-Age=0"
        );
        assert_eq!(response.headers()["location"], "/login");
        assert!(fixture.sessions.lock().unwrap().is_empty());
    }
    fixture.close().await;
}

#[tokio::test]
async fn wrong_users_skip_verification_and_credentials_have_the_same_failure() {
    let fixture = Fixture::new().await;
    let wrong_user = fixture.login("nobody", "correct").await;
    assert_eq!(wrong_user.status(), StatusCode::FORBIDDEN);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);
    let wrong_user = wrong_user.text().await.unwrap();
    let wrong_password = fixture.login("root", "incorrect").await;
    assert_eq!(wrong_password.status(), StatusCode::FORBIDDEN);
    assert_eq!(wrong_user, wrong_password.text().await.unwrap());
    assert!(wrong_user.contains("Invalid username or password"));
    fixture.close().await;
}

#[tokio::test]
async fn executor_saturation_is_a_generic_public_429() {
    let fixture = Fixture::new().await;
    fixture.verify_status.store(429, Ordering::SeqCst);
    let response = fixture.login("root", "correct").await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(response.text().await.unwrap().contains("Too many login attempts"));
    fixture.close().await;
}

#[tokio::test]
async fn successful_logins_count_and_forwarded_addresses_cannot_bypass_limits()
{
    let fixture = Fixture::new().await;
    for _ in 0..10 {
        assert_eq!(
            fixture.login("root", "correct").await.status(),
            StatusCode::SEE_OTHER
        );
    }
    let response = fixture
        .client
        .post(format!("{}/login", fixture.url))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("X-Forwarded-For", "192.0.2.123")
        .body("user=root&password=correct")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 10);
    fixture.close().await;
}

#[test]
fn fixed_windows_reset_at_sixty_seconds_and_enforce_both_caps() {
    let now = Instant::now();
    let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut limiter = LoginLimiter::default();
    for _ in 0..10 {
        assert!(limiter.check_at(ip, now));
    }
    assert!(!limiter.check_at(ip, now + Duration::from_secs(59)));
    assert!(limiter.check_at(ip, now + Duration::from_secs(60)));
    let mut limiter = LoginLimiter::default();
    for octet in 1..=10 {
        for _ in 0..10 {
            assert!(
                limiter.check_at(Ipv4Addr::new(192, 0, 2, octet).into(), now)
            );
        }
    }
    for octet in 11..=250 {
        assert!(!limiter.check_at(Ipv4Addr::new(192, 0, 2, octet).into(), now));
    }
    assert!(limiter.check_at(ip, now + Duration::from_secs(60)));
}

#[test]
fn startup_rejects_non_numeric_or_remote_executor_addresses_before_serving() {
    for address in
        ["0.0.0.0:8881", "192.0.2.1:8881", "[::]:8881", "localhost:8881"]
    {
        let output =
            std::process::Command::new(env!("CARGO_BIN_EXE_smartos_ui"))
                .env_clear()
                .env("EXEC_BIND_ADDRESS", address)
                .output()
                .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr)
            .contains("EXEC_BIND_ADDRESS"));
    }
}

#[test]
fn startup_rejects_missing_malformed_and_unsafe_credentials_before_serving() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir()
        .join(format!("smartos-ui-startup-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let token = root.join("token");
    for case in 0..3 {
        if case == 1 {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&token)
                .unwrap();
            file.write_all(b"malformed\n").unwrap();
        } else if case == 2 {
            fs::write(&token, format!("{}\n", "a".repeat(64))).unwrap();
            fs::set_permissions(&token, fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        let output =
            std::process::Command::new(env!("CARGO_BIN_EXE_smartos_ui"))
                .env_clear()
                .env("EXEC_BIND_ADDRESS", "127.0.0.1:8881")
                .env("EXEC_AUTH_FILE", &token)
                .output()
                .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr)
            .contains("Failed reading executor credential"));
    }
    fs::remove_dir_all(root).unwrap();
}
