use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use dropshot::{
    ConfigDropshot, HandlerTaskMode, HttpServer, HttpServerStarter,
};
use hyper::{Body, Client, Method, Request, StatusCode};
use smartos_shared::config::Config;
use smartos_shared::executor_auth::ExecutorToken;
use smartos_shared::storage::PoolReport;
use smartos_ui_executor::endpoints::{api_description, Context};
use uuid::Uuid;

const TOKEN: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const POOLS: &str = "tank\t9007199254740993\t123\t9007199254740870\tONLINE\narchive\t2048\t1536\t512\tDEGRADED\n";

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join(format!("executor-storage-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        fs::write(root.join("token"), format!("{TOKEN}\n")).unwrap();
        fs::set_permissions(
            root.join("token"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let fixture = Self { root };
        fixture.commands(
            &format!("printf '%s' '{POOLS}'"),
            "printf '%s' 'pool: archive\nstate: DEGRADED\nscan: resilver in progress\nNAME STATE READ WRITE CKSUM\nc1t1d0 UNAVAIL 0 2 7\nerrors: Permanent errors: archive/file'",
        );
        fixture
    }

    fn commands(&self, list: &str, status: &str) {
        let path = self.root.join("bin/zpool");
        fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in\n'list -Hp -o name,size,alloc,free,health') {list};;\n'status -v') {status};;\n*) echo 'forbidden command' >&2; exit 99;;\nesac\n",
                self.root.join("calls").display()
            ),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn context(&self) -> Context {
        let config = Config {
            log_file: self.root.join("log").to_string_lossy().into_owned(),
            ui_bind_http_address: "127.0.0.1:0".into(),
            ui_bind_https_address: "127.0.0.1:0".into(),
            exec_bind_address: "127.0.0.1:0".into(),
            exec_auth_file: self
                .root
                .join("token")
                .to_string_lossy()
                .into_owned(),
            vminfo_bind_address: "127.0.0.1:0".into(),
            request_body_max_bytes: 4096,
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
            cert_file: String::new(),
            key_file: String::new(),
            builder_brand: false,
        };
        Context::new(
            config,
            ExecutorToken::read(&self.root.join("token")).unwrap(),
        )
        .with_command_directory(self.root.join("bin"))
    }

    fn serve(&self) -> HttpServer<Context> {
        HttpServerStarter::new(
            &ConfigDropshot {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                request_body_max_bytes: 4096,
                default_handler_task_mode: HandlerTaskMode::CancelOnDisconnect,
            },
            api_description().unwrap(),
            self.context(),
            &slog::Logger::root(slog::Discard, slog::o!()),
        )
        .unwrap()
        .start()
    }

    fn calls(&self) -> Vec<String> {
        let mut calls: Vec<_> = fs::read_to_string(self.root.join("calls"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        calls.sort();
        calls
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

async fn request(
    address: SocketAddr,
    method: Method,
    credentials: &[&str],
) -> hyper::Response<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("http://{address}/storage/pools"));
    for credential in credentials {
        request = request.header("Authorization", *credential);
    }
    Client::new().request(request.body(Body::empty()).unwrap()).await.unwrap()
}

async fn report(address: SocketAddr) -> PoolReport {
    let authorization = format!("Bearer {TOKEN}");
    let response = request(address, Method::GET, &[&authorization]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body = hyper::body::to_bytes(response.into_body()).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn storage_requires_exactly_one_valid_credential_before_commands() {
    let fixture = Fixture::new();
    let server = fixture.serve();
    let good = format!("Bearer {TOKEN}");
    for credentials in
        [vec![], vec!["Bearer wrong"], vec![good.as_str(), good.as_str()]]
    {
        let response =
            request(server.local_addr(), Method::GET, &credentials).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    assert!(!fixture.root.join("calls").exists());
    server.close().await.unwrap();
}

#[tokio::test]
async fn storage_discovers_nondefault_pools_with_exact_byte_capacity_and_raw_errors(
) {
    let fixture = Fixture::new();
    let server = fixture.serve();
    let sample = report(server.local_addr()).await;
    assert!(sample.capacity_error.is_none());
    assert_eq!(sample.pools[0].name, "tank");
    assert_eq!(sample.pools[0].size_bytes, Some(9_007_199_254_740_993));
    assert_eq!(sample.pools[0].allocated_bytes, Some(123));
    assert_eq!(sample.pools[0].free_bytes, Some(9_007_199_254_740_870));
    assert_eq!(sample.pools[1].name, "archive");
    assert_eq!(sample.pools[1].health, "DEGRADED");
    assert!(sample.diagnostics.stdout.text.contains("UNAVAIL 0 2 7"));
    assert!(sample.diagnostics.stdout.text.contains("resilver in progress"));
    assert!(sample.diagnostics.stdout.text.contains("Permanent errors"));
    time::OffsetDateTime::parse(
        &sample.sampled_at,
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    assert_eq!(
        fixture.calls(),
        ["list -Hp -o name,size,alloc,free,health", "status -v"]
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn storage_empty_pool_inventory_is_not_a_command_failure() {
    let fixture = Fixture::new();
    fixture.commands(":", "echo 'no pools available' >&2");
    let server = fixture.serve();
    let sample = report(server.local_addr()).await;
    assert!(sample.pools.is_empty());
    assert!(sample.capacity_error.is_none());
    assert!(sample.diagnostics.error.is_none());
    assert_eq!(sample.diagnostics.stderr.text, "no pools available\n");
    server.close().await.unwrap();
}

#[tokio::test]
async fn storage_unavailable_native_capacity_is_not_fabricated_zero() {
    let fixture = Fixture::new();
    fixture.commands("printf 'lost\\t-\\t-\\t-\\tFAULTED\\n'", ":");
    let server = fixture.serve();
    let sample = report(server.local_addr()).await;
    assert!(sample.capacity_error.is_none());
    assert_eq!(sample.pools[0].health, "FAULTED");
    assert_eq!(sample.pools[0].size_bytes, None);
    assert_eq!(sample.pools[0].allocated_bytes, None);
    assert_eq!(sample.pools[0].free_bytes, None);
    server.close().await.unwrap();
}

#[tokio::test]
async fn storage_rejects_non_numeric_overflowing_and_malformed_capacity() {
    for output in [
        "tank\t1T\t1\t1\tONLINE\n",
        "tank\t18446744073709551616\t1\t1\tONLINE\n",
        "tank\t1024\t1\t1\n",
        "tank\t1024\t1\t1\tONLINE\textra\n",
    ] {
        let fixture = Fixture::new();
        fixture.commands(
            &format!("printf '%s' '{output}'"),
            "echo 'raw unknown native format'",
        );
        let server = fixture.serve();
        let sample = report(server.local_addr()).await;
        assert!(sample.capacity_error.is_some());
        assert!(sample.pools.is_empty());
        assert_eq!(
            sample.diagnostics.stdout.text,
            "raw unknown native format\n"
        );
        server.close().await.unwrap();
    }
}

#[tokio::test]
async fn storage_preserves_native_failures_and_partial_status_without_zero_capacity(
) {
    let fixture = Fixture::new();
    fixture.commands(
        "echo 'cannot open pools: native I/O error' >&2; exit 1",
        "echo 'partial device diagnostics'; echo 'status failed: native I/O error' >&2; exit 2",
    );
    let server = fixture.serve();
    let sample = report(server.local_addr()).await;
    assert!(sample.capacity_error.unwrap().contains("zpool list failed"));
    assert!(sample.pools.is_empty());
    assert!(sample.capacity_stderr.text.contains("native I/O error"));
    assert!(sample.diagnostics.error.unwrap().contains("zpool status failed"));
    assert_eq!(sample.diagnostics.stdout.text, "partial device diagnostics\n");
    assert!(sample.diagnostics.stderr.text.contains("native I/O error"));
    server.close().await.unwrap();
}

#[tokio::test]
async fn storage_missing_program_is_explicitly_unavailable() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.root.join("bin/zpool")).unwrap();
    let server = fixture.serve();
    let sample = report(server.local_addr()).await;
    assert!(sample.capacity_error.unwrap().contains("command IO error"));
    assert!(sample.diagnostics.error.unwrap().contains("command IO error"));
    assert!(sample.pools.is_empty());
    server.close().await.unwrap();
}

#[tokio::test]
async fn storage_refresh_reads_again_and_exposes_no_mutating_method() {
    let fixture = Fixture::new();
    let server = fixture.serve();
    report(server.local_addr()).await;
    fixture.commands("printf 'newpool\\t100\\t40\\t60\\tONLINE\\n'", ":");
    let sample = report(server.local_addr()).await;
    assert_eq!(sample.pools[0].name, "newpool");
    let authorization = format!("Bearer {TOKEN}");
    for method in [Method::POST, Method::PUT, Method::DELETE] {
        let response =
            request(server.local_addr(), method, &[&authorization]).await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
    assert_eq!(
        fixture.calls(),
        [
            "list -Hp -o name,size,alloc,free,health",
            "list -Hp -o name,size,alloc,free,health",
            "status -v",
            "status -v",
        ]
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn storage_bounds_native_diagnostics_on_utf8_character_boundaries() {
    let fixture = Fixture::new();
    fs::write(fixture.root.join("large-status"), "€".repeat(30_000)).unwrap();
    fixture.commands(
        ":",
        &format!("/bin/cat '{}'", fixture.root.join("large-status").display()),
    );
    let server = fixture.serve();
    let sample = report(server.local_addr()).await;
    assert!(sample.diagnostics.stdout.truncated);
    assert_eq!(sample.diagnostics.stdout.text, "€".repeat(21_845));
    server.close().await.unwrap();
}
