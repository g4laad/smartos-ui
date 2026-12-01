/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use crate::endpoints::{htmx_response, redirect_login, Context};
use crate::session;

use askama::Template;
use dropshot::{endpoint, HttpError, RequestContext};
use hyper::{Body, Response};
use smartos_shared::http_server::to_internal_error;
use smartos_shared::storage::{DatasetReport, PoolReport};

#[derive(Template)]
#[template(path = "storage.j2", escape = "html")]
pub struct StorageTemplate {
    title: &'static str,
    report: Option<PoolReport>,
    load_error: Option<String>,
    datasets: Option<DatasetReport>,
    datasets_load_error: Option<String>,
}

#[endpoint {
method = GET,
path = "/storage",
}]
pub async fn get_index(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder().header("Cache-Control", "no-store");
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }
    let (report, load_error) = match ctx.context().executor.get_pools().await {
        Ok(report) => (Some(report), None),
        Err(error) => (None, Some(error.to_string())),
    };
    // Keep this page's reads within the executor's four-command capacity:
    // pools use two permits, followed by four dataset reads.
    let (datasets, datasets_load_error) =
        match ctx.context().executor.get_datasets().await {
            Ok(report) => (Some(report), None),
            Err(error) => (None, Some(error.to_string())),
        };
    let template = StorageTemplate {
        title: "Storage",
        report,
        load_error,
        datasets,
        datasets_load_error,
    };
    let html = template.render().map_err(to_internal_error)?;
    htmx_response(response, "/storage", html.into())
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use hyper::service::{make_service_fn, service_fn};
    use hyper::{Body, Response, Server, StatusCode};
    use serde_json::{json, Value};

    use crate::ui_regressions::RouteFixture;

    struct Fixture {
        route: RouteFixture,
        backend: tokio::task::JoinHandle<()>,
        report: Arc<Mutex<Value>>,
        calls: Arc<AtomicUsize>,
        fail: Arc<AtomicBool>,
        datasets: Arc<Mutex<Value>>,
        dataset_calls: Arc<AtomicUsize>,
        fail_datasets: Arc<AtomicBool>,
    }

    fn sample() -> Value {
        json!({
            "sampled_at": "2026-12-01T10:11:12Z",
            "pools": [
                {"name": "tank", "size_bytes": 9007199254740993_u64,
                 "allocated_bytes": 123, "free_bytes": 9007199254740870_u64,
                 "health": "ONLINE"},
                {"name": "archive", "size_bytes": null,
                 "allocated_bytes": null, "free_bytes": null,
                 "health": "FAULTED"}
            ],
            "capacity_error": null,
            "capacity_stderr": {"text": "", "truncated": false},
            "diagnostics": {
                "stdout": {"text": "scan: resilver in progress\nc1t1d0 UNAVAIL 0 2 7\nerrors: Permanent errors", "truncated": false},
                "stderr": {"text": "", "truncated": false},
                "error": null
            }
        })
    }

    fn sample_datasets() -> Value {
        let mut usage = smartos_shared::storage::DatasetUsage::default();
        use smartos_shared::storage::DatasetValue::Bytes;
        usage.used = Bytes(9_007_199_254_740_993);
        usage.available = Bytes(4096);
        usage.referenced = Bytes(1024);
        usage.logicalused = Bytes(18_014_398_509_481_986);
        usage.logicalreferenced = Bytes(2048);
        usage.usedbysnapshots = Bytes(256);
        usage.usedbydataset = Bytes(1024);
        usage.usedbychildren = Bytes(2048);
        usage.usedbyrefreservation = Bytes(512);
        usage.quota = Bytes(0);
        usage.refquota = Bytes(0);
        usage.reservation = Bytes(0);
        usage.refreservation = Bytes(512);
        json!({
            "sampled_at": "2026-12-01T10:12:13Z",
            "datasets": [{
                "name": "tank/custom-root", "kind": "filesystem",
                "mountpoint": "/srv/custom-root",
                "origin": {"state": "snapshot", "snapshot": "backup/image@final"},
                "usage": usage,
                "vms": [{
                    "uuid": "00000000-0000-0000-0000-000000000201",
                    "alias": "actual-vm", "evidence": "zfs_filesystem: tank/custom-root"
                }]
            }, {
                "name": "archive/unmapped-volume", "kind": "volume",
                "mountpoint": null, "origin": {"state": "unavailable"},
                "usage": smartos_shared::storage::DatasetUsage::default(),
                "vms": []
            }],
            "inventory_error": null, "properties_error": null,
            "associations_error": null,
            "inventory_stderr": {"text": "", "truncated": false},
            "properties_stderr": {"text": "", "truncated": false},
            "associations_stderr": {"text": "", "truncated": false}
        })
    }

    impl Fixture {
        async fn new(report: Value) -> Self {
            let report = Arc::new(Mutex::new(report));
            let calls = Arc::new(AtomicUsize::new(0));
            let fail = Arc::new(AtomicBool::new(false));
            let datasets = Arc::new(Mutex::new(sample_datasets()));
            let dataset_calls = Arc::new(AtomicUsize::new(0));
            let fail_datasets = Arc::new(AtomicBool::new(false));
            let service_datasets = Arc::clone(&datasets);
            let service_dataset_calls = Arc::clone(&dataset_calls);
            let service_fail_datasets = Arc::clone(&fail_datasets);
            let service_report = Arc::clone(&report);
            let service_calls = Arc::clone(&calls);
            let service_fail = Arc::clone(&fail);
            let backend = Server::bind(&"127.0.0.1:0".parse().unwrap());
            let address = backend.local_addr();
            let backend = tokio::spawn(async move {
                backend
                    .serve(make_service_fn(move |_| {
                        let report = Arc::clone(&service_report);
                        let calls = Arc::clone(&service_calls);
                        let fail = Arc::clone(&service_fail);
                        let datasets = Arc::clone(&service_datasets);
                        let dataset_calls = Arc::clone(&service_dataset_calls);
                        let fail_datasets = Arc::clone(&service_fail_datasets);
                        async move {
                            Ok::<_, Infallible>(service_fn(move |request| {
                                let report = Arc::clone(&report);
                                let calls = Arc::clone(&calls);
                                let fail = Arc::clone(&fail);
                                let datasets = Arc::clone(&datasets);
                                let dataset_calls = Arc::clone(&dataset_calls);
                                let fail_datasets = Arc::clone(&fail_datasets);
                                async move {
                                    if request.uri().path() != "/vms"
                                        && request.headers().get("authorization")
                                            .and_then(|value| value.to_str().ok())
                                            != Some(format!("Bearer {}", "a".repeat(64)).as_str())
                                    {
                                        return Ok::<_, Infallible>(
                                            Response::builder()
                                                .status(StatusCode::UNAUTHORIZED)
                                                .body(Body::empty())
                                                .unwrap(),
                                        );
                                    }
                                    let response = match request.uri().path() {
                                        "/auth/verify" => Response::new(
                                            Body::from("{\"valid\":true}"),
                                        ),
                                        "/image" | "/vms" => Response::new(
                                            Body::from("[]"),
                                        ),
                                        "/sysinfo" => Response::new(Body::from(
                                            json!({
                                                "Live Image": "storage-fixture",
                                                "CPU Count": 4,
                                                "MiB of Memory": 8192,
                                                "Zpool Size in GiB": 256
                                            }).to_string(),
                                        )),
                                        "/storage/pools" => {
                                            calls.fetch_add(1, Ordering::SeqCst);
                                            if fail.load(Ordering::SeqCst) {
                                                Response::builder()
                                                    .status(StatusCode::SERVICE_UNAVAILABLE)
                                                    .body(Body::from("executor unavailable"))
                                                    .unwrap()
                                            } else {
                                                Response::new(Body::from(
                                                    report.lock().unwrap().to_string(),
                                                ))
                                            }
                                        }
                                        "/storage/datasets" => {
                                            dataset_calls.fetch_add(1, Ordering::SeqCst);
                                            if fail_datasets.load(Ordering::SeqCst) {
                                                Response::builder()
                                                    .status(StatusCode::SERVICE_UNAVAILABLE)
                                                    .body(Body::empty())
                                                    .unwrap()
                                            } else {
                                                Response::new(Body::from(datasets.lock().unwrap().to_string()))
                                            }
                                        }
                                        _ => Response::builder()
                                            .status(StatusCode::NOT_FOUND)
                                            .body(Body::empty())
                                            .unwrap(),
                                    };
                                    Ok(response)
                                }
                            }))
                        }
                    }))
                    .await
                    .unwrap();
            });
            let route = RouteFixture::new(address).await;
            Self {
                route,
                backend,
                report,
                calls,
                fail,
                datasets,
                dataset_calls,
                fail_datasets,
            }
        }

        async fn close(self) {
            self.route.close().await;
            self.backend.abort();
        }
    }

    #[tokio::test]
    async fn storage_page_renders_exact_capacity_health_time_and_native_errors()
    {
        let fixture = Fixture::new(sample()).await;
        let response = fixture.route.get("/storage").await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["hx-push-url"], "/storage");
        let html = response.text().await.unwrap();
        for expected in [
            "tank",
            "archive",
            "FAULTED",
            "9007199254740993",
            "Capacity (bytes)",
            "Allocated (bytes)",
            "Free (bytes)",
            "Unavailable",
            "2026-12-01T10:11:12Z",
            "UTC",
            "resilver in progress",
            "UNAVAIL 0 2 7",
            "Permanent errors",
            "href=\"/storage\"",
            "Refresh storage",
            "Read-only",
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
        assert!(!html.contains("<form"));
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_escapes_native_names_health_errors_and_diagnostics() {
        let mut report = sample();
        report["pools"][0]["name"] = json!("<script>pool()</script>");
        report["pools"][0]["health"] = json!("<img src=x onerror=health()>");
        report["capacity_stderr"]["text"] =
            json!("<script>capacity()</script>");
        report["diagnostics"]["stdout"]["text"] =
            json!("<script>status()</script>");
        report["diagnostics"]["stderr"]["text"] =
            json!("<script>stderr()</script>");
        report["diagnostics"]["error"] = json!("<script>error()</script>");
        let fixture = Fixture::new(report).await;
        let html = fixture.route.get("/storage").await.text().await.unwrap();
        for name in ["pool", "capacity", "status", "stderr", "error"] {
            assert!(!html.contains(&format!("<script>{name}()")));
            assert!(html.contains(&format!("&lt;script&gt;{name}()")));
        }
        assert!(!html.contains("<img src=x"));
        assert!(html.contains("&lt;img src=x onerror=health()&gt;"));
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_distinguishes_empty_pools_from_capacity_failure() {
        let mut report = sample();
        report["pools"] = json!([]);
        let fixture = Fixture::new(report).await;
        let empty = fixture.route.get("/storage").await.text().await.unwrap();
        assert!(empty.contains("No imported pools were found."));
        fixture.report.lock().unwrap()["capacity_error"] =
            json!("zpool list failed: native I/O error");
        let failed = fixture.route.get("/storage").await.text().await.unwrap();
        assert!(failed.contains("Pool capacity unavailable"));
        assert!(failed.contains("native I/O error"));
        assert!(!failed.contains("No imported pools were found."));
        assert!(failed.contains("Permanent errors"));
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_exposes_truncation_and_independent_status_failure() {
        let mut report = sample();
        report["diagnostics"]["error"] = json!("zpool status failed");
        report["diagnostics"]["stdout"]["truncated"] = json!(true);
        report["diagnostics"]["stderr"] =
            json!({"text": "native status I/O error", "truncated": true});
        report["capacity_stderr"] =
            json!({"text": "native capacity warning", "truncated": true});
        let fixture = Fixture::new(report).await;
        let html = fixture.route.get("/storage").await.text().await.unwrap();
        for expected in [
            "tank",
            "9007199254740993",
            "Pool diagnostics unavailable or incomplete",
            "Native status output truncated at 64 KiB",
            "Native status messages truncated at 64 KiB",
            "Capacity messages truncated at 64 KiB",
            "native status I/O error",
            "native capacity warning",
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_executor_failure_is_explicit_and_never_looks_empty() {
        let fixture = Fixture::new(sample()).await;
        fixture.fail.store(true, Ordering::SeqCst);
        let response = fixture.route.get("/storage").await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let html = response.text().await.unwrap();
        assert!(html.contains("Storage unavailable"));
        assert!(!html.contains("No imported pools were found."));
        assert!(!html.contains("Capacity (bytes)"));
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_rejects_missing_session_before_backend_reads() {
        let fixture = Fixture::new(sample()).await;
        let mut url = fixture.route.get("/login").await.url().clone();
        url.set_path("/storage");
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let response = client.get(url.clone()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
        assert_eq!(response.headers()["location"], "/login");
        let response =
            client.get(url).header("HX-Request", "true").send().await.unwrap();
        assert_eq!(response.headers()["hx-refresh"], "true");
        assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.dataset_calls.load(Ordering::SeqCst), 0);
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_shows_dataset_accounting_without_recursive_totals_or_guest_claims(
    ) {
        let fixture = Fixture::new(sample()).await;
        let html = fixture.route.get("/storage").await.text().await.unwrap();
        for expected in [
            "tank/custom-root (filesystem)",
            "archive/unmapped-volume (volume)",
            "9007199254740993 bytes",
            "18014398509481986 bytes",
            "4096 bytes",
            "Used by snapshots",
            "Used by this dataset",
            "Used by children",
            "Used by reference reservation",
            "Logical referenced",
            "Reference quota",
            "Reservation",
            "Volume virtual capacity (not guest usage)",
            "backup/image@final",
            "/srv/custom-root",
            "2026-12-01T10:12:13Z",
            "actual-vm",
            "zfs_filesystem: tank/custom-root",
            "No observed VM association. This dataset remains visible.",
            "Parent and child rows overlap; do not sum them.",
            "ZFS-accounted usage is not guest filesystem usage.",
            "Missing or unsupported properties are unavailable",
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
        assert_eq!(fixture.dataset_calls.load(Ordering::SeqCst), 1);
        fixture.datasets.lock().unwrap()["datasets"][0]["usage"]["used"] =
            json!({"state": "bytes", "bytes": 456});
        let refreshed =
            fixture.route.get("/storage").await.text().await.unwrap();
        assert!(refreshed.contains("456 bytes"));
        assert_eq!(fixture.dataset_calls.load(Ordering::SeqCst), 2);
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_escapes_dataset_names_origins_vm_aliases_evidence_and_native_errors(
    ) {
        let fixture = Fixture::new(sample()).await;
        {
            let mut datasets = fixture.datasets.lock().unwrap();
            datasets["datasets"][0]["name"] =
                json!("<script>dataset()</script>");
            datasets["datasets"][0]["origin"]["snapshot"] =
                json!("<script>origin()</script>");
            datasets["datasets"][0]["vms"][0]["alias"] =
                json!("<script>alias()</script>");
            datasets["datasets"][0]["vms"][0]["evidence"] =
                json!("<script>path()</script>");
            datasets["properties_error"] = json!("<script>property()</script>");
            datasets["associations_stderr"]["text"] =
                json!("<script>native()</script>");
        }
        let html = fixture.route.get("/storage").await.text().await.unwrap();
        for value in
            ["dataset", "origin", "alias", "path", "property", "native"]
        {
            assert!(!html.contains(&format!("<script>{value}()")));
            assert!(html.contains(&format!("&lt;script&gt;{value}()")));
        }
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_distinguishes_empty_datasets_from_inventory_and_association_failures(
    ) {
        let fixture = Fixture::new(sample()).await;
        fixture.datasets.lock().unwrap()["datasets"] = json!([]);
        let empty = fixture.route.get("/storage").await.text().await.unwrap();
        assert!(empty.contains("No filesystems or volumes were found."));
        {
            let mut datasets = fixture.datasets.lock().unwrap();
            datasets["inventory_error"] = json!("zfs list failed");
            datasets["properties_error"] = json!("zfs get failed");
            datasets["associations_error"] = json!("vmadm lookup failed");
        }
        let failed = fixture.route.get("/storage").await.text().await.unwrap();
        assert!(failed.contains("Dataset inventory unavailable"));
        assert!(failed.contains("Dataset properties unavailable or incomplete"));
        assert!(failed.contains("VM associations unavailable"));
        assert!(!failed.contains("No filesystems or volumes were found."));
        assert!(failed.contains("Permanent errors"));
        fixture.close().await;
    }

    #[tokio::test]
    async fn storage_page_dataset_transport_failure_does_not_hide_pool_health()
    {
        let fixture = Fixture::new(sample()).await;
        fixture.fail_datasets.store(true, Ordering::SeqCst);
        let html = fixture.route.get("/storage").await.text().await.unwrap();
        assert!(html.contains("Dataset inventory unavailable"));
        assert!(html.contains("Permanent errors"));
        assert!(!html.contains("No filesystems or volumes were found."));
        fixture.close().await;
    }
}
