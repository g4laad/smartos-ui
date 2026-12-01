use std::convert::Infallible;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::SocketAddr;
use std::ops::Deref;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dropshot::{
    ConfigDropshot, HandlerTaskMode, HttpServer, HttpServerStarter,
};
use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Response, Server};
use serde_json::{json, Value};
use smartos_shared::{config::Config, executor_auth::ExecutorToken};

use crate::endpoints::{self, Context};

const IMAGE_UUID: &str = "00000000-0000-0000-0000-000000000101";

pub(crate) struct RouteFixture {
    server: HttpServer<Context>,
    root: PathBuf,
    client: reqwest::Client,
    url: String,
    cookie: String,
}

impl RouteFixture {
    pub(crate) async fn new(address: SocketAddr) -> Self {
        Self::with_options(address, 60, false).await
    }

    async fn with_options(
        address: SocketAddr,
        cache_seconds: i64,
        builder: bool,
    ) -> Self {
        let root = std::env::temp_dir()
            .join(format!("ui-render-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let token_path = root.join("token");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&token_path)
            .unwrap();
        writeln!(file, "{}", "a".repeat(64)).unwrap();
        let token = ExecutorToken::read(&token_path).unwrap();
        let config = Config {
            log_file: root.join("log").to_string_lossy().into_owned(),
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
            exec_cache_seconds: cache_seconds,
            skip_privilege_drop: true,
            cert_file: String::new(),
            key_file: String::new(),
            builder_brand: builder,
        };
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let server = HttpServerStarter::new(
            &ConfigDropshot {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                request_body_max_bytes: 4096,
                default_handler_task_mode: HandlerTaskMode::CancelOnDisconnect,
            },
            endpoints::api_description().unwrap(),
            Context::new(config, &token).unwrap(),
            &log,
        )
        .unwrap()
        .start();
        let url = format!("http://{}", server.local_addr());
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let response = client
            .post(format!("{url}/login"))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body("user=root&password=fixture")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
        let cookie = response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        Self { server, root, client, url, cookie }
    }

    pub(crate) async fn get(&self, path: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.url))
            .header("Cookie", &self.cookie)
            .send()
            .await
            .unwrap()
    }

    pub(crate) async fn post(
        &self,
        path: &str,
        body: &str,
    ) -> reqwest::Response {
        self.client
            .post(format!("{}{path}", self.url))
            .header("Cookie", &self.cookie)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.to_owned())
            .send()
            .await
            .unwrap()
    }

    pub(crate) async fn close(self) {
        self.server.close().await.unwrap();
        fs::remove_dir_all(self.root).unwrap();
    }
}

pub(crate) struct Fixture {
    route: RouteFixture,
    backend: tokio::task::JoinHandle<()>,
    pub(crate) images: Arc<Mutex<String>>,
}

impl Deref for Fixture {
    type Target = RouteFixture;

    fn deref(&self) -> &Self::Target {
        &self.route
    }
}

impl Fixture {
    async fn new(
        kind: &str,
        required_brand: Option<&str>,
        builder: bool,
    ) -> Self {
        let mut manifest = json!({
            "v": 2, "uuid": IMAGE_UUID, "name": "ui-regression", "version": "1",
            "type": kind, "os": "smartos", "state": "active"
        });
        if let Some(brand) = required_brand {
            manifest["requirements"] = json!({"brand":brand});
        }
        Self::with_inventory(
            vec![json!({"manifest": manifest})],
            Vec::new(),
            0,
            builder,
        )
        .await
    }

    pub(crate) async fn with_inventory(
        images: Vec<Value>,
        instances: Vec<Value>,
        cache_seconds: i64,
        builder: bool,
    ) -> Self {
        let images =
            Arc::new(Mutex::new(serde_json::to_string(&images).unwrap()));
        let service_images = images.clone();
        let instances = serde_json::to_string(&instances).unwrap();
        let backend = Server::bind(&"127.0.0.1:0".parse().unwrap());
        let address = backend.local_addr();
        let backend = tokio::spawn(async move {
            backend
                .serve(make_service_fn(move |_| {
                    let images = service_images.clone();
                    let instances = instances.clone();
                    async move {
                        Ok::<_, Infallible>(service_fn(move |request| {
                            let images = images.clone();
                            let instances = instances.clone();
                            async move {
                                let body = match request.uri().path() {
                                    "/auth/verify" => {
                                        json!({"valid": true}).to_string()
                                    }
                                    "/image" => images.lock().unwrap().clone(),
                                    "/vms" => instances,
                                    "/sysinfo" => json!({
                                        "Live Image": "fixture",
                                        "CPU Count": 4,
                                        "MiB of Memory": 1024,
                                        "Zpool Size in GiB": 100
                                    })
                                    .to_string(),
                                    "/nictag" => {
                                        json!([{"name":"admin"}]).to_string()
                                    }
                                    "/validate/create" => json!({
                                        "success": true, "message": "valid"
                                    })
                                    .to_string(),
                                    "/provision" => "created".to_string(),
                                    _ => "[]".to_string(),
                                };
                                Ok::<_, Infallible>(Response::new(Body::from(
                                    body,
                                )))
                            }
                        }))
                    }
                }))
                .await
                .unwrap();
        });
        let route =
            RouteFixture::with_options(address, cache_seconds, builder).await;
        Self { route, backend, images }
    }

    pub(crate) async fn close(self) {
        self.route.close().await;
        self.backend.abort();
    }
}

fn brand_options(html: &str) -> &str {
    html.split("id=\"brand\"")
        .nth(1)
        .unwrap()
        .split("</select>")
        .next()
        .unwrap()
}

#[tokio::test]
async fn required_brand_is_the_only_guided_choice_even_when_type_or_builder_visibility_disagrees(
) {
    for (kind, brand) in
        [("zvol", "kvm"), ("zvol", "lx"), ("zone-dataset", "builder")]
    {
        let fixture = Fixture::new(kind, Some(brand), false).await;
        let response = fixture
            .post(
                "/provision/form",
                &format!("image_uuid={IMAGE_UUID}&brand=bhyve"),
            )
            .await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let html = response.text().await.unwrap();
        let options = brand_options(&html);
        assert_eq!(options.matches("<option").count(), 1);
        assert!(
            options.contains(&format!("selected value=\"{brand}\"")),
            "{options}"
        );
        fixture.close().await;
    }
}

#[tokio::test]
async fn images_without_requirements_keep_existing_type_choices_and_builder_gating(
) {
    for (kind, builder, expected) in [
        ("zvol", false, vec!["bhyve", "kvm"]),
        ("zone-dataset", false, vec!["joyent", "joyent-minimal"]),
        ("zone-dataset", true, vec!["joyent", "joyent-minimal", "builder"]),
    ] {
        let fixture = Fixture::new(kind, None, builder).await;
        let response =
            fixture.get(&format!("/provision?image_uuid={IMAGE_UUID}")).await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let html = response.text().await.unwrap();
        let options = brand_options(&html);
        assert_eq!(options.matches("<option").count(), expected.len());
        for brand in expected {
            assert!(
                options.contains(&format!("value=\"{brand}\"")),
                "{options}"
            );
        }
        fixture.close().await;
    }
}

fn select_options<'a>(html: &'a str, id: &str) -> &'a str {
    html.split(&format!("id=\"{id}\""))
        .nth(1)
        .unwrap()
        .split("</select>")
        .next()
        .unwrap()
}

#[tokio::test]
async fn provision_get_ignores_secret_and_guided_query_values() {
    let fixture = Fixture::new("zvol", None, false).await;
    for path in [
        "/provision".to_owned(),
        format!("/provision?image_uuid={IMAGE_UUID}&alias=query-alias&root_pw=query-secret&root_authorized_keys=query-key&user_script=query-script&cloudinit_data=query-cloud"),
    ] {
        let response = fixture.get(&path).await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["hx-push-url"], "/provision");
        let html = response.text().await.unwrap();
        for value in ["query-alias", "query-secret", "query-key", "query-script", "query-cloud"] {
            assert!(!html.contains(value), "{value} leaked from GET");
        }
        assert!(html.contains("id=\"content\" data-provision-root data-hx-history=\"false\""));
        assert!(html.contains("<form id=\"provision\" class=\"mx-auto\">"));
        assert!(html.find("id=\"additional-tab\"").unwrap() < html.find("<form").unwrap());
        assert!(html.find("id=\"final-tab\"").unwrap() < html.find("<form").unwrap());
    }
    fixture.close().await;
}

#[tokio::test]
async fn provision_form_post_retains_guided_values_and_never_pushes_history() {
    for kind in ["zvol", "zone-dataset"] {
        let fixture = Fixture::new(kind, None, false).await;
        let brand = if kind == "zvol" { "bhyve" } else { "joyent-minimal" };
        let body = format!(
            "image_uuid={IMAGE_UUID}&brand={brand}&alias=post-alias&ram=2048&quota=37&nic_tag=admin&ipv4_setup=static&ipv4_ip=192.0.2.10&ipv4_prefix=32&ipv4_gateway=192.0.2.1&ipv6_setup=static&ipv6_ip=2001%3Adb8%3A%3A10&ipv6_prefix=128&resolvers=1.1.1.1&vcpus=3&primary_disk_size=42&root_authorized_keys=post-key&delegate_dataset=on&root_pw=post-secret&bootrom=bios&cpu_cap=300&user_script=post-script&cloudinit_data=post-cloud&dns_domain=post.example"
        );
        let response = fixture.post("/provision/form", &body).await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["content-type"], "text/html");
        assert!(response.headers().get("hx-push-url").is_none());
        let html = response.text().await.unwrap();
        for value in [
            "post-alias",
            "2048",
            "192.0.2.10",
            "192.0.2.1",
            "2001:db8::10",
            "1.1.1.1",
            "post-key",
            "300",
            "post-script",
        ] {
            assert!(html.contains(value), "missing {value}");
        }
        assert!(brand_options(&html).contains(&format!("value=\"{brand}\"")));
        assert!(select_options(&html, "ipv4_prefix")
            .contains("<option selected>32</option>"));
        assert!(select_options(&html, "ipv6_prefix")
            .contains("<option selected>128</option>"));
        assert!(select_options(&html, "image_uuid").contains(IMAGE_UUID));
        assert!(select_options(&html, "nic_tag").contains("value=\"admin\""));
        assert!(
            select_options(&html, "ipv4_setup").contains("value=\"static\"")
        );
        assert!(
            select_options(&html, "ipv6_setup").contains("value=\"static\"")
        );
        if kind == "zvol" {
            for value in [
                "value=\"3\"",
                "value=\"42\"",
                "post-secret",
                "post-cloud",
                "for=\"vcpus\"",
                "for=\"root_pw\"",
            ] {
                assert!(html.contains(value), "missing {value}");
            }
            assert!(select_options(&html, "bootrom")
                .contains("<option selected>bios</option>"));
        } else {
            for value in ["value=\"37\"", "post.example"] {
                assert!(html.contains(value), "missing {value}");
            }
            let checkbox = html
                .split("id=\"delegate_dataset\"")
                .nth(1)
                .unwrap()
                .split('>')
                .next()
                .unwrap();
            assert!(checkbox.contains("checked"));
        }
        fixture.close().await;
    }
}

#[tokio::test]
async fn provision_static_prefixes_include_zero_and_default_to_24_and_64() {
    let fixture = Fixture::new("zone-dataset", None, false).await;
    for (suffix, v4, v6) in
        [("", "24", "64"), ("&ipv4_prefix=0&ipv6_prefix=0", "0", "0")]
    {
        let response = fixture.post("/provision/form", &format!(
            "image_uuid={IMAGE_UUID}&nic_tag=admin&ipv4_setup=static&ipv6_setup=static{suffix}"
        )).await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let html = response.text().await.unwrap();
        assert!(select_options(&html, "ipv4_prefix")
            .contains(&format!("<option selected>{v4}</option>")));
        assert!(select_options(&html, "ipv6_prefix")
            .contains(&format!("<option selected>{v6}</option>")));
    }
    fixture.close().await;
}

#[tokio::test]
async fn provision_actions_and_auth_redirects_are_not_stored() {
    let fixture = Fixture::new("zvol", None, false).await;
    for path in ["/provision", "/provision/validate"] {
        let response = fixture.post(path, "payload=%7B%22uuid%22%3A%2200000000-0000-0000-0000-000000000201%22%7D").await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert!(response.headers().get("hx-push-url").is_none());
    }
    for (method, path) in [
        (reqwest::Method::GET, "/provision"),
        (reqwest::Method::POST, "/provision/form"),
        (reqwest::Method::POST, "/provision"),
        (reqwest::Method::POST, "/provision/validate"),
    ] {
        for htmx in [false, true] {
            let mut request = fixture
                .client
                .request(method.clone(), format!("{}{path}", fixture.url))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(
                    if path == "/provision/form"
                        || method == reqwest::Method::GET
                    {
                        ""
                    } else {
                        "payload=%7B%7D"
                    },
                );
            if htmx {
                request = request.header("HX-Request", "true");
            }
            let response = request.send().await.unwrap();
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert!(response.headers().get("hx-push-url").is_none());
            if htmx {
                assert_eq!(response.status(), reqwest::StatusCode::OK);
                assert_eq!(response.headers()["hx-refresh"], "true");
            } else {
                assert_eq!(response.status(), reqwest::StatusCode::SEE_OTHER);
                assert_eq!(response.headers()["location"], "/login");
            }
        }
    }
    fixture.close().await;
}
