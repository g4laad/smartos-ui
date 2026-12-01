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
use smartos_shared::storage::{
    DatasetOrigin, DatasetReport, DatasetValue, PoolReport,
};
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

const DATASET_LIST: &str = "tank\tfilesystem\ntank/guestroot\tfilesystem\ntank/guestroot/data\tfilesystem\ntank/guestroot-other\tfilesystem\narchive/custom-disk\tvolume\narchive/00000000-0000-0000-0000-000000000201\tfilesystem\narchive/file-store\tfilesystem\narchive/file-store2\tfilesystem\narchive/delegated\tfilesystem\narchive/delegated/child\tfilesystem\n";
const VM_ID: &str = "00000000-0000-0000-0000-000000000201";
const DATASET_PROPERTIES: &str = "used,available,referenced,quota,refquota,reservation,refreservation,usedbysnapshots,usedbydataset,usedbychildren,usedbyrefreservation,volsize,origin,mountpoint";

impl Fixture {
    fn storage_script(&self, name: &str, body: &str) {
        let path = self.root.join("bin").join(name);
        fs::write(
            &path,
            format!(
            "#!/bin/sh\nprintf '%s %s\\n' '{name}' \"$*\" >> '{}'\n{body}\n",
            self.root.join("dataset-calls").display()
        ),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn datasets(&self, list: &str, properties: &str, vms: &str) {
        fs::write(self.root.join("dataset-list"), list).unwrap();
        let mut base = String::new();
        let mut logical = String::new();
        for line in properties.lines() {
            let property = line.split('\t').nth(1).unwrap_or("");
            let destination =
                if matches!(property, "logicalused" | "logicalreferenced") {
                    &mut logical
                } else if DATASET_PROPERTIES
                    .split(',')
                    .any(|allowed| allowed == property)
                {
                    &mut base
                } else {
                    continue;
                };
            destination.push_str(line);
            destination.push('\n');
        }
        fs::write(self.root.join("dataset-properties"), base).unwrap();
        fs::write(self.root.join("dataset-logical"), logical).unwrap();
        fs::write(self.root.join("dataset-vms"), vms).unwrap();
        self.storage_script("zfs", &format!(
            "case \"$*\" in\n'list -Hp -t filesystem,volume -o name,type') /bin/cat '{}' ;;\n'get -Hp -o name,property,value -t filesystem,volume {DATASET_PROPERTIES}') /bin/cat '{}' ;;\n'get -Hp -o name,property,value -t filesystem,volume logicalused,logicalreferenced') /bin/cat '{}' ;;\n*) echo 'forbidden command' >&2; exit 99;;\nesac",
            self.root.join("dataset-list").display(),
            self.root.join("dataset-properties").display(),
            self.root.join("dataset-logical").display()
        ));
        self.storage_script("vmadm", &format!(
            "if [ \"$*\" != 'lookup -j -o uuid,alias,zfs_filesystem,zonepath,datasets,disks,filesystems' ]; then echo 'forbidden command' >&2; exit 99; fi\n/bin/cat '{}'",
            self.root.join("dataset-vms").display()
        ));
    }
}

async fn dataset_request(
    address: SocketAddr,
    method: Method,
    credentials: &[&str],
) -> hyper::Response<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("http://{address}/storage/datasets"));
    for credential in credentials {
        request = request.header("Authorization", *credential);
    }
    Client::new().request(request.body(Body::empty()).unwrap()).await.unwrap()
}

async fn dataset_report(address: SocketAddr) -> DatasetReport {
    let authorization = format!("Bearer {TOKEN}");
    let response =
        dataset_request(address, Method::GET, &[&authorization]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body = hyper::body::to_bytes(response.into_body()).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn datasets_require_authentication_before_any_native_read() {
    let fixture = Fixture::new();
    fixture.datasets(DATASET_LIST, "", "[]");
    let server = fixture.serve();
    let good = format!("Bearer {TOKEN}");
    for credentials in
        [vec![], vec!["Bearer wrong"], vec![good.as_str(), good.as_str()]]
    {
        let response =
            dataset_request(server.local_addr(), Method::GET, &credentials)
                .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    assert!(!fixture.root.join("dataset-calls").exists());
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_preserve_accounting_breakdown_origin_and_missing_properties()
{
    let fixture = Fixture::new();
    let properties = "tank/guestroot\tused\t9007199254740993\ntank/guestroot\tavailable\t4096\ntank/guestroot\treferenced\t1024\ntank/guestroot\tlogicalused\t18014398509481986\ntank/guestroot\tlogicalreferenced\t2048\ntank/guestroot\tquota\t0\ntank/guestroot\trefquota\tnone\ntank/guestroot\treservation\t0\ntank/guestroot\trefreservation\t512\ntank/guestroot\tusedbysnapshots\t256\ntank/guestroot\tusedbydataset\t1024\ntank/guestroot\tusedbychildren\t2048\ntank/guestroot\tusedbyrefreservation\t512\ntank/guestroot\tvolsize\t-\ntank/guestroot\torigin\tbackup/image@final\ntank/guestroot\tmountpoint\t/srv/root\ntank/guestroot/data\tused\t2048\narchive/custom-disk\tvolsize\t21474836480\narchive/custom-disk\torigin\t-\ntank\torg:secret\tPRIVATE_USER_PROPERTY\n";
    fixture.datasets(DATASET_LIST, properties, "[]");
    let server = fixture.serve();
    let sample = dataset_report(server.local_addr()).await;
    assert!(sample.inventory_error.is_none());
    assert!(sample.properties_error.is_none());
    assert!(sample.associations_error.is_none());
    let root = sample
        .datasets
        .iter()
        .find(|dataset| dataset.name == "tank/guestroot")
        .unwrap();
    assert_eq!(root.usage.used, DatasetValue::Bytes(9_007_199_254_740_993));
    assert_eq!(
        root.usage.logicalused,
        DatasetValue::Bytes(18_014_398_509_481_986)
    );
    assert_eq!(root.usage.usedbychildren, DatasetValue::Bytes(2048));
    assert_eq!(root.usage.usedbysnapshots, DatasetValue::Bytes(256));
    assert_eq!(root.usage.usedbydataset, DatasetValue::Bytes(1024));
    assert_eq!(root.usage.usedbyrefreservation, DatasetValue::Bytes(512));
    assert_eq!(root.usage.available, DatasetValue::Bytes(4096));
    assert_eq!(root.usage.referenced, DatasetValue::Bytes(1024));
    assert_eq!(root.usage.logicalreferenced, DatasetValue::Bytes(2048));
    assert_eq!(root.usage.quota, DatasetValue::Bytes(0));
    assert_eq!(root.usage.refquota, DatasetValue::None);
    assert_eq!(root.usage.reservation, DatasetValue::Bytes(0));
    assert_eq!(root.usage.refreservation, DatasetValue::Bytes(512));
    assert_eq!(root.usage.volsize, DatasetValue::Unavailable);
    assert!(
        matches!(&root.origin, DatasetOrigin::Snapshot(snapshot) if snapshot == "backup/image@final")
    );
    let volume = sample
        .datasets
        .iter()
        .find(|dataset| dataset.name == "archive/custom-disk")
        .unwrap();
    assert_eq!(volume.kind, "volume");
    assert_eq!(volume.usage.volsize, DatasetValue::Bytes(21_474_836_480));
    assert_eq!(volume.usage.logicalused, DatasetValue::Unavailable);
    assert!(matches!(volume.origin, DatasetOrigin::None));
    assert!(!serde_json::to_string(&sample)
        .unwrap()
        .contains("PRIVATE_USER_PROPERTY"));
    let calls = fs::read_to_string(fixture.root.join("dataset-calls")).unwrap();
    assert!(calls
        .lines()
        .any(|line| line == "zfs list -Hp -t filesystem,volume -o name,type"));
    assert!(calls.lines().any(|line| line == format!("zfs get -Hp -o name,property,value -t filesystem,volume {DATASET_PROPERTIES}")));
    assert!(calls.lines().any(|line| line == "zfs get -Hp -o name,property,value -t filesystem,volume logicalused,logicalreferenced"));
    assert!(calls.lines().any(|line| line == "vmadm lookup -j -o uuid,alias,zfs_filesystem,zonepath,datasets,disks,filesystems"));
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_associate_actual_roots_delegations_and_cross_pool_disk_paths_not_uuids(
) {
    let fixture = Fixture::new();
    let properties = "tank/guestroot\tmountpoint\t/srv/real-zone\narchive/file-store\tmountpoint\t/vmimages\narchive/file-store2\tmountpoint\t/vmimages-other\narchive/delegated\tmountpoint\t/delegated\n";
    let vms = serde_json::json!([{
        "uuid": VM_ID, "alias": "actual-vm",
        "zfs_filesystem": "tank/guestroot", "zonepath": "/srv/real-zone",
        "datasets": ["archive/delegated"],
        "disks": [
            {"path": "/dev/zvol/rdsk/archive/custom-disk"},
            {"path": "/dev/zvol/dsk/archive/custom-disk"},
            {"path": "/vmimages/guest.raw"},
            {"path": "/dev/dsk/c0t0d0"}
        ],
        "filesystems": [{"source": "/delegated/shared"}],
        "internal_metadata": {"password": "PRIVATE_VM_METADATA"}
    }]);
    fixture.datasets(DATASET_LIST, properties, &vms.to_string());
    let server = fixture.serve();
    let sample = dataset_report(server.local_addr()).await;
    for name in [
        "tank/guestroot",
        "tank/guestroot/data",
        "archive/custom-disk",
        "archive/file-store",
        "archive/delegated",
        "archive/delegated/child",
    ] {
        let dataset = sample
            .datasets
            .iter()
            .find(|dataset| dataset.name == name)
            .unwrap();
        assert!(
            dataset.vms.iter().any(|vm| vm.uuid.to_string() == VM_ID),
            "{name}"
        );
    }
    for name in [
        "tank",
        "tank/guestroot-other",
        "archive/file-store2",
        "archive/00000000-0000-0000-0000-000000000201",
    ] {
        let dataset = sample
            .datasets
            .iter()
            .find(|dataset| dataset.name == name)
            .unwrap();
        assert!(dataset.vms.is_empty(), "false association for {name}");
    }
    assert!(!serde_json::to_string(&sample)
        .unwrap()
        .contains("PRIVATE_VM_METADATA"));
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_invalid_optional_numbers_are_unavailable_without_hiding_other_usage(
) {
    let fixture = Fixture::new();
    fixture.datasets(DATASET_LIST, "tank\tused\t123\ntank\tlogicalused\t1G\ntank\tavailable\t18446744073709551616\n", "[]");
    let server = fixture.serve();
    let sample = dataset_report(server.local_addr()).await;
    assert!(sample.properties_error.is_some());
    assert_eq!(sample.datasets[0].usage.used, DatasetValue::Bytes(123));
    assert_eq!(sample.datasets[0].usage.logicalused, DatasetValue::Unavailable);
    assert_eq!(sample.datasets[0].usage.available, DatasetValue::Unavailable);
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_property_and_vm_failures_retain_unmapped_inventory_and_native_errors(
) {
    let fixture = Fixture::new();
    fixture.datasets(DATASET_LIST, "", "[]");
    fixture.storage_script("zfs", &format!(
        "case \"$1\" in list) /bin/cat '{}' ;; get) echo 'unsupported native read' >&2; exit 1 ;; esac",
        fixture.root.join("dataset-list").display()
    ));
    fixture
        .storage_script("vmadm", "echo 'native VM lookup failed' >&2; exit 2");
    let server = fixture.serve();
    let sample = dataset_report(server.local_addr()).await;
    assert!(sample.inventory_error.is_none());
    assert!(sample.properties_error.unwrap().contains("zfs get failed"));
    assert!(sample.associations_error.unwrap().contains("vmadm lookup failed"));
    assert!(sample.properties_stderr.text.contains("unsupported native read"));
    assert!(sample
        .associations_stderr
        .text
        .contains("native VM lookup failed"));
    assert!(sample.datasets.iter().all(|dataset| dataset.vms.is_empty()
        && dataset.usage.used == DatasetValue::Unavailable));
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_empty_inventory_is_distinct_from_missing_zfs() {
    let fixture = Fixture::new();
    fixture.datasets("", "", "[]");
    let server = fixture.serve();
    let empty = dataset_report(server.local_addr()).await;
    assert!(empty.datasets.is_empty());
    assert!(empty.inventory_error.is_none());
    fs::remove_file(fixture.root.join("bin/zfs")).unwrap();
    let missing = dataset_report(server.local_addr()).await;
    assert!(missing.inventory_error.unwrap().contains("command IO error"));
    assert!(missing.properties_error.unwrap().contains("command IO error"));
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_refresh_observes_new_native_properties_and_has_no_write_methods(
) {
    let fixture = Fixture::new();
    fixture.datasets("tank\tfilesystem\n", "tank\tused\t123\n", "[]");
    let server = fixture.serve();
    let first = dataset_report(server.local_addr()).await;
    assert_eq!(first.datasets[0].usage.used, DatasetValue::Bytes(123));
    fs::write(fixture.root.join("dataset-properties"), "tank\tused\t456\n")
        .unwrap();
    let second = dataset_report(server.local_addr()).await;
    assert_eq!(second.datasets[0].usage.used, DatasetValue::Bytes(456));
    let authorization = format!("Bearer {TOKEN}");
    for method in [Method::POST, Method::PUT, Method::DELETE] {
        assert_eq!(
            dataset_request(server.local_addr(), method, &[&authorization])
                .await
                .status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
    }
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_over_budget_properties_are_unavailable_not_a_partial_sample()
{
    let fixture = Fixture::new();
    fixture.datasets("tank\tfilesystem\n", "", "[]");
    let mut output = String::from("tank\tused\t123\n");
    output.extend(std::iter::repeat('x').take(17 * 1024 * 1024));
    fs::write(fixture.root.join("dataset-properties"), output).unwrap();
    let server = fixture.serve();
    let sample = dataset_report(server.local_addr()).await;
    assert!(sample.inventory_error.is_none());
    assert!(sample.properties_error.unwrap().contains("output limit exceeded"));
    assert_eq!(sample.datasets[0].usage.used, DatasetValue::Unavailable);
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_optional_logical_failure_preserves_base_native_properties() {
    let fixture = Fixture::new();
    fixture.datasets("tank\tfilesystem\n", "tank\tused\t123\n", "[]");
    fixture.storage_script("zfs", &format!(
        "case \"$*\" in\n'list -Hp -t filesystem,volume -o name,type') /bin/cat '{}' ;;\n'get -Hp -o name,property,value -t filesystem,volume {DATASET_PROPERTIES}') /bin/cat '{}' ;;\n'get -Hp -o name,property,value -t filesystem,volume logicalused,logicalreferenced') echo 'invalid property: logicalused' >&2; exit 1 ;;\n*) exit 99;;\nesac",
        fixture.root.join("dataset-list").display(),
        fixture.root.join("dataset-properties").display()
    ));
    let server = fixture.serve();
    let sample = dataset_report(server.local_addr()).await;
    assert_eq!(sample.datasets[0].usage.used, DatasetValue::Bytes(123));
    assert_eq!(sample.datasets[0].usage.logicalused, DatasetValue::Unavailable);
    assert!(sample.properties_error.unwrap().contains("logical accounting"));
    assert!(sample.properties_stderr.text.contains("invalid property"));
    server.close().await.unwrap();
}

#[tokio::test]
async fn datasets_never_request_user_properties_that_can_forge_accounting_rows()
{
    let fixture = Fixture::new();
    fixture.datasets("tank\tfilesystem\n", "tank\tused\t123\n", "[]");
    fixture.storage_script("zfs", &format!(
        "case \"$*\" in\n'list -Hp -t filesystem,volume -o name,type') /bin/cat '{}' ;;\n'get -Hp -o name,property,value -t filesystem,volume {DATASET_PROPERTIES}') /bin/cat '{}' ;;\n'get -Hp -o name,property,value -t filesystem,volume logicalused,logicalreferenced') : ;;\n'get -Hp -o name,property,value -t filesystem,volume all') printf 'tank\\tused\\t123\\ntank\\torg:secret\\tPRIVATE_USER_VALUE\\ntank\\tused\\t0\\n' ;;\n*) exit 99;;\nesac",
        fixture.root.join("dataset-list").display(),
        fixture.root.join("dataset-properties").display()
    ));
    let server = fixture.serve();
    let sample = dataset_report(server.local_addr()).await;
    assert_eq!(sample.datasets[0].usage.used, DatasetValue::Bytes(123));
    assert!(sample.properties_error.is_none());
    assert!(!serde_json::to_string(&sample)
        .unwrap()
        .contains("PRIVATE_USER_VALUE"));
    let calls = fs::read_to_string(fixture.root.join("dataset-calls")).unwrap();
    assert!(!calls.lines().any(|line| line.ends_with(" all")));
    server.close().await.unwrap();
}
