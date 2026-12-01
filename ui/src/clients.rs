/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

//! HTTP Clients that are accessible from the [dropshot::RequestContext] struct
//! provided to each endpoint handler.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use smartos_shared::auth::{VerifyPasswordRequest, VerifyPasswordResponse};
use smartos_shared::executor_auth::ExecutorToken;

use smartos_shared::{
    image::Image, image::ImageImportParams, image::Source, instance::Info,
    instance::Instance, instance::InstancePayload,
    instance::InstanceValidateResponse, instance::InstanceView, nictag::NicTag,
    sysinfo::Sysinfo,
};

use reqwest::{Client as HTTPClient, RequestBuilder, Response};
use slog::Logger;
use tokio::sync::Mutex;
use uuid::Uuid;

mod lifecycle;
mod settings;
mod storage;
pub use settings::SettingsError;

#[derive(Clone, Copy)]
struct ClientTimeouts {
    connect: Duration,
    read: Duration,
    validate: Duration,
    mutate: Duration,
    import: Duration,
}

impl Default for ClientTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            read: Duration::from_secs(35),
            validate: Duration::from_secs(65),
            mutate: Duration::from_secs(305),
            import: Duration::from_secs(3605),
        }
    }
}

/// A generic handler that consists of either an HTTP request error or a JSON
/// serialization or deserialization error.
#[derive(Debug)]
pub enum RequestError {
    ReqwestError(reqwest::Error),
    JsonError(serde_json::Error),
}

impl From<reqwest::Error> for RequestError {
    fn from(e: reqwest::Error) -> Self {
        RequestError::ReqwestError(e)
    }
}

impl From<serde_json::Error> for RequestError {
    fn from(e: serde_json::Error) -> Self {
        RequestError::JsonError(e)
    }
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RequestError::ReqwestError(e) => write!(f, "{}", e),
            RequestError::JsonError(e) => write!(f, "{}", e),
        }
    }
}

/// HTTP Client for interacting with vminfod
pub struct VMInfodClient {
    http: HTTPClient,
    url: String,
}

impl VMInfodClient {
    pub fn new(address: String) -> Result<Self, reqwest::Error> {
        Self::with_timeouts(address, ClientTimeouts::default())
    }

    fn with_timeouts(
        address: String,
        timeouts: ClientTimeouts,
    ) -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: HTTPClient::builder()
                .connect_timeout(timeouts.connect)
                .timeout(timeouts.read)
                .build()?,
            url: format!("http://{}", address),
        })
    }

    pub fn post(&self, path: &str) -> RequestBuilder {
        self.http.post(format!("{}/{path}", self.url))
    }

    pub fn get(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}/{path}", self.url))
    }

    pub async fn get_instances(
        &self,
    ) -> Result<Vec<InstanceView>, reqwest::Error> {
        let instances: Vec<Instance> =
            self.get("vms").send().await?.error_for_status()?.json().await?;
        Ok(instances.into_iter().map(InstanceView::from).collect())
    }

    pub async fn get_instance(
        &self,
        id: &Uuid,
    ) -> Result<Instance, reqwest::Error> {
        self.get(format!("vms/{}", &id.as_hyphenated()).as_str())
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }

    pub async fn get_instance_view(
        &self,
        id: &Uuid,
    ) -> Result<InstanceView, reqwest::Error> {
        Ok(self.get_instance(id).await?.into())
    }

    pub async fn get_instance_json(
        &self,
        id: &Uuid,
    ) -> Result<String, reqwest::Error> {
        self.get(format!("vms/{}", &id.as_hyphenated()).as_str())
            .send()
            .await?
            .error_for_status()?
            .text()
            .await
    }

    pub async fn ping(&self) -> Result<bool, reqwest::Error> {
        Ok(self
            .get("ping")
            .send()
            .await?
            .error_for_status()?
            .status()
            .is_success())
    }
}

/// An immutable provisioning snapshot shared by form renders.
pub struct ProvisionInventory {
    pub images: Vec<Image>,
    pub nictags: Vec<NicTag>,
}

/// HTTP Client for interacting with the executor service which executes
/// programs on behalf of the UI process.
pub struct ExecutorClient {
    http: HTTPClient,
    url: String,
    timeouts: ClientTimeouts,
    provision_inventory: Mutex<Option<(Instant, Arc<ProvisionInventory>)>>,
}

impl ExecutorClient {
    pub fn new(
        address: String,
        token: &ExecutorToken,
    ) -> Result<Self, reqwest::Error> {
        Self::with_timeouts(address, token, ClientTimeouts::default())
    }

    fn with_timeouts(
        address: String,
        token: &ExecutorToken,
        timeouts: ClientTimeouts,
    ) -> Result<Self, reqwest::Error> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            token.authorization_value(),
        );
        Ok(Self {
            http: HTTPClient::builder()
                .default_headers(headers)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(timeouts.connect)
                .timeout(timeouts.read)
                .build()?,
            url: format!("http://{}", address),
            timeouts,
            provision_inventory: Mutex::new(None),
        })
    }

    pub fn post(&self, path: &str) -> RequestBuilder {
        self.http.post(format!("{}/{path}", self.url))
    }

    pub fn get(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}/{path}", self.url))
    }

    pub fn delete(&self, path: &str) -> RequestBuilder {
        self.http.delete(format!("{}/{path}", self.url))
    }

    pub async fn get_sysinfo(&self) -> Result<Sysinfo, reqwest::Error> {
        self.get("sysinfo").send().await?.error_for_status()?.json().await
    }

    pub async fn get_images(
        &self,
        log: &Logger,
    ) -> Result<Vec<Image>, RequestError> {
        let response =
            self.get("image").send().await?.error_for_status()?.text().await?;
        Ok(Image::deserialize_list(response.as_str(), log)?)
    }

    /// Fetches a complete snapshot, reusing it for at most `max_age`.
    /// A zero duration disables caching. Failed refreshes return their error,
    /// never expired inventory.
    pub async fn get_provision_inventory(
        &self,
        log: &Logger,
        max_age: Duration,
    ) -> Result<Arc<ProvisionInventory>, RequestError> {
        // Keep the lock across both reads so concurrent misses share one refresh.
        let mut cache = self.provision_inventory.lock().await;
        if !max_age.is_zero() {
            if let Some((updated, inventory)) = cache.as_ref() {
                if updated.elapsed() < max_age {
                    return Ok(Arc::clone(inventory));
                }
            }
        }
        *cache = None;
        let (images, nictags) =
            tokio::try_join!(self.get_images(log), async {
                Ok::<_, RequestError>(self.get_nictags().await?)
            })?;
        let inventory = Arc::new(ProvisionInventory { images, nictags });
        if !max_age.is_zero() {
            *cache = Some((Instant::now(), Arc::clone(&inventory)));
        }
        Ok(inventory)
    }

    async fn invalidate_provision_inventory(&self) {
        *self.provision_inventory.lock().await = None;
    }

    pub async fn get_image(&self, id: &Uuid) -> Result<Image, reqwest::Error> {
        self.get(format!("image/{}", &id.as_hyphenated()).as_str())
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }

    pub async fn get_image_json(
        &self,
        id: &Uuid,
    ) -> Result<String, reqwest::Error> {
        self.get(format!("image/{}", &id.as_hyphenated()).as_str())
            .send()
            .await?
            .error_for_status()?
            .text()
            .await
    }

    pub async fn get_available_images(
        &self,
        log: &Logger,
    ) -> Result<Vec<Image>, RequestError> {
        let response =
            self.get("avail").send().await?.error_for_status()?.text().await?;
        Ok(Image::deserialize_list(response.as_str(), log)?)
    }

    pub async fn delete_image(&self, id: &Uuid) -> Result<(), reqwest::Error> {
        self.delete(format!("image/{}", id.as_hyphenated()).as_str())
            .timeout(self.timeouts.mutate)
            .send()
            .await?
            .error_for_status()?;
        self.invalidate_provision_inventory().await;
        Ok(())
    }

    pub async fn import_image(
        &self,
        id: &Uuid,
        params: &ImageImportParams,
    ) -> Result<Response, RequestError> {
        let req = serde_json::to_string(&params)?;
        let response = self
            .post(format!("import/{}", id.as_hyphenated()).as_str())
            .timeout(self.timeouts.import)
            .body(req)
            .send()
            .await?;
        if response.status().is_success() {
            self.invalidate_provision_inventory().await;
        }
        Ok(response)
    }

    pub async fn get_sources(&self) -> Result<Vec<Source>, reqwest::Error> {
        self.get("source").send().await?.error_for_status()?.json().await
    }

    pub async fn provision(
        &self,
        payload: InstancePayload,
    ) -> Result<Response, RequestError> {
        let req = serde_json::to_string(&payload)?;
        Ok(self
            .post("provision")
            .timeout(self.timeouts.mutate)
            .body(req)
            .send()
            .await?)
    }

    pub async fn validate_create(
        &self,
        payload: InstancePayload,
    ) -> Result<InstanceValidateResponse, RequestError> {
        let req = serde_json::to_string(&payload)?;
        Ok(self
            .post("validate/create")
            .timeout(self.timeouts.validate)
            .body(req)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    pub async fn delete_instance(
        &self,
        id: &Uuid,
    ) -> Result<String, reqwest::Error> {
        self.delete(format!("instance/{}", id.as_hyphenated()).as_str())
            .timeout(self.timeouts.mutate)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await
    }

    pub async fn start_instance(
        &self,
        id: &Uuid,
    ) -> Result<String, reqwest::Error> {
        self.post(format!("instance/{}/start", id.as_hyphenated()).as_str())
            .timeout(self.timeouts.mutate)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await
    }

    pub async fn stop_instance(
        &self,
        id: &Uuid,
    ) -> Result<String, reqwest::Error> {
        self.post(format!("instance/{}/stop", id.as_hyphenated()).as_str())
            .timeout(self.timeouts.mutate)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await
    }

    pub async fn get_nictags(&self) -> Result<Vec<NicTag>, reqwest::Error> {
        self.get("nictag").send().await?.error_for_status()?.json().await
    }

    pub async fn verify_password(
        &self,
        password: &str,
    ) -> Result<bool, reqwest::Error> {
        let response: VerifyPasswordResponse = self
            .post("auth/verify")
            .json(&VerifyPasswordRequest { password: password.to_owned() })
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(response.valid)
    }

    pub async fn ping(&self) -> Result<bool, reqwest::Error> {
        Ok(self
            .get("ping")
            .send()
            .await?
            .error_for_status()?
            .status()
            .is_success())
    }

    pub async fn info(&self, id: &Uuid) -> Result<Info, reqwest::Error> {
        self.get(format!("info/{}", id.as_hyphenated()).as_str())
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }

    pub async fn get_gz_config(
        &self,
    ) -> Result<Vec<(String, String)>, reqwest::Error> {
        self.get("config/gz").send().await?.error_for_status()?.json().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::service::{make_service_fn, service_fn};
    use hyper::{Body, Request, Response as HttpResponse, Server};
    use std::convert::Infallible;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use tokio::sync::{mpsc, oneshot};

    struct Backend {
        address: String,
        requests: mpsc::UnboundedReceiver<(http::HeaderMap, Vec<u8>)>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn backend(
        delay: Duration,
        status: u16,
        body: &str,
        location: Option<String>,
    ) -> Backend {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (sender, requests) = mpsc::unbounded_channel();
        let body = body.to_owned();
        let service = make_service_fn(move |_| {
            let sender = sender.clone();
            let body = body.clone();
            let location = location.clone();
            async move {
                Ok::<_, Infallible>(service_fn(
                    move |request: Request<Body>| {
                        let sender = sender.clone();
                        let body = body.clone();
                        let location = location.clone();
                        async move {
                            let (parts, payload) = request.into_parts();
                            let payload =
                                hyper::body::to_bytes(payload).await.unwrap();
                            sender
                                .send((parts.headers, payload.to_vec()))
                                .unwrap();
                            tokio::time::sleep(delay).await;
                            let mut response =
                                HttpResponse::builder().status(status);
                            if let Some(location) = location {
                                response =
                                    response.header("location", location);
                            }
                            Ok::<_, Infallible>(
                                response.body(Body::from(body)).unwrap(),
                            )
                        }
                    },
                ))
            }
        });
        let server = Server::from_tcp(listener).unwrap().serve(service);
        let task = tokio::spawn(async move { server.await.unwrap() });
        Backend { address, requests, task }
    }

    fn token() -> ExecutorToken {
        let path = std::env::temp_dir()
            .join(format!("ui-client-token-{}", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all("a".repeat(64).as_bytes()).unwrap();
        let token = ExecutorToken::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        token
    }

    struct InventoryRequest {
        method: http::Method,
        path: String,
        response: oneshot::Sender<(u16, String)>,
    }

    impl InventoryRequest {
        fn respond(self, status: u16, body: &str) {
            self.response.send((status, body.to_owned())).unwrap();
        }
    }

    struct InventoryBackend {
        address: String,
        requests: mpsc::UnboundedReceiver<InventoryRequest>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for InventoryBackend {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl InventoryBackend {
        fn new() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let (sender, requests) = mpsc::unbounded_channel();
            let service = make_service_fn(move |_| {
                let sender = sender.clone();
                async move {
                    Ok::<_, Infallible>(service_fn(
                        move |request: Request<Body>| {
                            let sender = sender.clone();
                            async move {
                                let (response, receive) = oneshot::channel();
                                let pending = InventoryRequest {
                                    method: request.method().clone(),
                                    path: request.uri().path().to_owned(),
                                    response,
                                };
                                hyper::body::to_bytes(request.into_body())
                                    .await
                                    .unwrap();
                                sender.send(pending).unwrap_or_else(|_| {
                                    panic!("inventory request receiver closed")
                                });
                                let (status, body) = receive.await.unwrap();
                                Ok::<_, Infallible>(
                                    HttpResponse::builder()
                                        .status(status)
                                        .header(
                                            "content-type",
                                            "application/json",
                                        )
                                        .body(Body::from(body))
                                        .unwrap(),
                                )
                            }
                        },
                    ))
                }
            });
            let server = Server::from_tcp(listener).unwrap().serve(service);
            let task = tokio::spawn(async move { server.await.unwrap() });
            Self { address, requests, task }
        }

        async fn next(&mut self) -> InventoryRequest {
            tokio::time::timeout(Duration::from_secs(2), self.requests.recv())
                .await
                .expect("backend request did not arrive")
                .expect("backend stopped")
        }

        async fn inventory(
            &mut self,
            image_status: u16,
            images: &str,
            nictags: &str,
        ) -> Instant {
            // Neither response is released until both independent reads arrive.
            let first = self.next().await;
            let second = self.next().await;
            assert_eq!(first.method, http::Method::GET);
            assert_eq!(second.method, http::Method::GET);
            assert_ne!(first.path, second.path);
            let released = Instant::now();
            for request in [first, second] {
                match request.path.as_str() {
                    "/image" => request.respond(image_status, images),
                    "/nictag" => request.respond(200, nictags),
                    path => panic!("unexpected inventory path {path}"),
                }
            }
            released
        }
    }

    fn inventory_images(name: &str) -> String {
        serde_json::json!([{
            "manifest": {
                "v": 2,
                "uuid": "00000000-0000-0000-0000-000000000101",
                "name": name,
                "version": "1",
                "type": "zvol",
                "os": "linux"
            }
        }])
        .to_string()
    }

    async fn load_inventory(
        backend: &mut InventoryBackend,
        client: &ExecutorClient,
        max_age: Duration,
        name: &str,
    ) -> Arc<ProvisionInventory> {
        let images = inventory_images(name);
        let nictags = serde_json::json!([{"name": name}]).to_string();
        let log = Logger::root(slog::Discard, slog::o!());
        let (inventory, _) = tokio::join!(
            client.get_provision_inventory(&log, max_age),
            backend.inventory(200, &images, &nictags)
        );
        let inventory = inventory.unwrap();
        assert_eq!(inventory.images[0].manifest.name, name);
        assert_eq!(inventory.nictags[0].name, name);
        inventory
    }

    async fn cached_inventory(
        client: &ExecutorClient,
    ) -> Arc<ProvisionInventory> {
        let log = Logger::root(slog::Discard, slog::o!());
        tokio::time::timeout(
            Duration::from_secs(2),
            client.get_provision_inventory(&log, Duration::from_secs(60)),
        )
        .await
        .expect("fresh cache hit contacted the backend")
        .unwrap()
    }

    fn short_timeouts() -> ClientTimeouts {
        ClientTimeouts {
            connect: Duration::from_millis(100),
            read: Duration::from_millis(30),
            validate: Duration::from_millis(300),
            mutate: Duration::from_millis(300),
            import: Duration::from_millis(300),
        }
    }

    #[tokio::test]
    async fn executor_authenticates_json_password_verification() {
        let mut backend =
            backend(Duration::ZERO, 200, r#"{"valid":true}"#, None);
        let token = token();
        let client =
            ExecutorClient::new(backend.address.clone(), &token).unwrap();
        assert!(client.verify_password("secret").await.unwrap());
        let (headers, body) = backend.requests.recv().await.unwrap();
        assert_eq!(headers["authorization"], token.authorization_value());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"password":"secret"})
        );
    }

    #[tokio::test]
    async fn vminfod_never_receives_executor_authorization() {
        let mut backend = backend(Duration::ZERO, 200, "", None);
        let client = VMInfodClient::new(backend.address.clone()).unwrap();
        assert!(client.ping().await.unwrap());
        assert!(!backend
            .requests
            .recv()
            .await
            .unwrap()
            .0
            .contains_key("authorization"));
    }

    #[tokio::test]
    async fn executor_does_not_follow_redirect_or_disclose_token() {
        let mut target = backend(Duration::ZERO, 200, "", None);
        let mut source = backend(
            Duration::ZERO,
            302,
            "",
            Some(format!("http://{}/ping", target.address)),
        );
        let client =
            ExecutorClient::new(source.address.clone(), &token()).unwrap();
        assert_eq!(client.get("ping").send().await.unwrap().status(), 302);
        assert!(source
            .requests
            .recv()
            .await
            .unwrap()
            .0
            .contains_key("authorization"));
        assert!(tokio::time::timeout(
            Duration::from_millis(80),
            target.requests.recv()
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn stalled_backends_timeout_and_mutations_are_not_retried() {
        let mut backend = backend(Duration::from_secs(2), 200, "", None);
        let mut limits = short_timeouts();
        limits.mutate = limits.read;
        let executor = ExecutorClient::with_timeouts(
            backend.address.clone(),
            &token(),
            limits,
        )
        .unwrap();
        assert!(executor
            .start_instance(&Uuid::nil())
            .await
            .unwrap_err()
            .is_timeout());
        backend.requests.recv().await.unwrap();
        assert!(tokio::time::timeout(
            Duration::from_millis(80),
            backend.requests.recv()
        )
        .await
        .is_err());
        let vminfod =
            VMInfodClient::with_timeouts(backend.address.clone(), limits)
                .unwrap();
        assert!(vminfod.ping().await.unwrap_err().is_timeout());
    }

    #[tokio::test]
    async fn operation_deadlines_override_read_deadline_over_http() {
        let mut backend = backend(
            Duration::from_millis(80),
            200,
            r#"{"success":true,"message":""}"#,
            None,
        );
        let client = ExecutorClient::with_timeouts(
            backend.address.clone(),
            &token(),
            short_timeouts(),
        )
        .unwrap();
        assert!(client.ping().await.unwrap_err().is_timeout());
        let payload = || InstancePayload { payload: "{}".to_owned() };
        assert!(client.validate_create(payload()).await.unwrap().success);
        assert!(client
            .provision(payload())
            .await
            .unwrap()
            .status()
            .is_success());
        client.delete_image(&Uuid::nil()).await.unwrap();
        client.delete_instance(&Uuid::nil()).await.unwrap();
        client.start_instance(&Uuid::nil()).await.unwrap();
        client.stop_instance(&Uuid::nil()).await.unwrap();
        let params = ImageImportParams {
            url: "https://example.invalid/image".parse().unwrap(),
            name: "fixture".to_owned(),
            version: "1".to_owned(),
            r#type: "zvol".to_owned(),
            os: "linux".to_owned(),
        };
        assert!(client
            .import_image(&Uuid::nil(), &params)
            .await
            .unwrap()
            .status()
            .is_success());
        // Keep the receiver alive until every completed request has been observed.
        for _ in 0..8 {
            backend.requests.recv().await.unwrap();
        }
    }

    #[tokio::test]
    async fn password_verification_preserves_rate_limit_status() {
        let backend = backend(Duration::ZERO, 429, "", None);
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        assert_eq!(
            client.verify_password("secret").await.unwrap_err().status(),
            Some(reqwest::StatusCode::TOO_MANY_REQUESTS)
        );
    }

    #[tokio::test]
    async fn malformed_inventory_envelopes_return_json_errors() {
        let log = Logger::root(slog::Discard, slog::o!());
        for body in ["{", "{}", "null", r#""inventory unavailable""#] {
            let backend = backend(Duration::ZERO, 200, body, None);
            let client =
                ExecutorClient::new(backend.address.clone(), &token()).unwrap();
            assert!(
                matches!(
                    client.get_images(&log).await,
                    Err(RequestError::JsonError(_))
                ),
                "installed inventory accepted {body}"
            );
            assert!(
                matches!(
                    client.get_available_images(&log).await,
                    Err(RequestError::JsonError(_))
                ),
                "available inventory accepted {body}"
            );
        }
    }

    #[tokio::test]
    async fn mixed_inventory_elements_preserve_valid_image_order() {
        let first = "00000000-0000-0000-0000-000000000102";
        let second = "00000000-0000-0000-0000-000000000101";
        let image = |id| {
            serde_json::json!({
                "manifest": {
                    "v": 2,
                    "uuid": id,
                    "name": "fixture",
                    "version": "1",
                    "type": "zvol",
                    "os": "linux"
                }
            })
        };
        let body = serde_json::json!([
            image(first),
            {"manifest": {}},
            null,
            image(second),
            image(first)
        ])
        .to_string();
        let backend = backend(Duration::ZERO, 200, &body, None);
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let log = Logger::root(slog::Discard, slog::o!());
        let expected = vec![
            Uuid::parse_str(first).unwrap(),
            Uuid::parse_str(second).unwrap(),
            Uuid::parse_str(first).unwrap(),
        ];
        let installed = client.get_images(&log).await.unwrap();
        assert_eq!(
            installed
                .iter()
                .map(|image| image.manifest.uuid)
                .collect::<Vec<_>>(),
            expected
        );
        let available = client.get_available_images(&log).await.unwrap();
        assert_eq!(
            available
                .iter()
                .map(|image| image.manifest.uuid)
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[tokio::test]
    async fn empty_inventory_arrays_succeed() {
        let backend = backend(Duration::ZERO, 200, "[]", None);
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let log = Logger::root(slog::Discard, slog::o!());
        assert!(client.get_images(&log).await.unwrap().is_empty());
        assert!(client.get_available_images(&log).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn provisioning_hit_preserves_snapshot_while_general_lists_refetch() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let original = load_inventory(
            &mut backend,
            &client,
            Duration::from_secs(60),
            "original",
        )
        .await;
        let log = Logger::root(slog::Discard, slog::o!());
        let changed = inventory_images("changed");
        let ((images, nictags), _) = tokio::join!(
            async {
                tokio::join!(client.get_images(&log), client.get_nictags())
            },
            backend.inventory(200, &changed, r#"[{"name":"changed"}]"#)
        );
        assert_eq!(images.unwrap()[0].manifest.name, "changed");
        assert_eq!(nictags.unwrap()[0].name, "changed");
        for _ in 0..2 {
            let (available, _) =
                tokio::join!(client.get_available_images(&log), async {
                    let request = backend.next().await;
                    assert_eq!(request.path, "/avail");
                    request.respond(200, &changed);
                });
            assert_eq!(available.unwrap()[0].manifest.name, "changed");
        }
        let hit = cached_inventory(&client).await;
        assert!(Arc::ptr_eq(&original, &hit));
        assert_eq!(hit.images[0].manifest.name, "original");
        assert_eq!(hit.nictags[0].name, "original");
        assert!(backend.requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn concurrent_provisioning_misses_share_one_complete_refresh() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let log = Logger::root(slog::Discard, slog::o!());
        let images = inventory_images("shared");
        let ttl = Duration::from_secs(60);
        let (first, second, third, released) =
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(
                    client.get_provision_inventory(&log, ttl),
                    client.get_provision_inventory(&log, ttl),
                    client.get_provision_inventory(&log, ttl),
                    backend.inventory(200, &images, r#"[{"name":"shared"}]"#)
                )
            })
            .await
            .expect("concurrent misses did not share the gated refresh");
        let first = first.unwrap();
        assert!(Arc::ptr_eq(&first, &second.unwrap()));
        assert!(Arc::ptr_eq(&first, &third.unwrap()));
        assert_eq!(first.images[0].manifest.name, "shared");
        assert_eq!(first.nictags[0].name, "shared");
        assert!(
            client.provision_inventory.lock().await.as_ref().unwrap().0
                >= released
        );
        assert!(backend.requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn provisioning_cache_belongs_to_each_client() {
        let mut backend = InventoryBackend::new();
        let first =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let second =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let ttl = Duration::from_secs(60);
        let original = load_inventory(&mut backend, &first, ttl, "first").await;
        let changed =
            load_inventory(&mut backend, &second, ttl, "second").await;
        assert!(!Arc::ptr_eq(&original, &changed));
        assert!(Arc::ptr_eq(&original, &cached_inventory(&first).await));
    }

    #[tokio::test]
    async fn zero_provisioning_ttl_refetches_without_retaining_a_snapshot() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        load_inventory(
            &mut backend,
            &client,
            Duration::from_secs(60),
            "cached",
        )
        .await;
        let first =
            load_inventory(&mut backend, &client, Duration::ZERO, "first")
                .await;
        let second =
            load_inventory(&mut backend, &client, Duration::ZERO, "second")
                .await;
        assert!(!Arc::ptr_eq(&first, &second));
        load_inventory(
            &mut backend,
            &client,
            Duration::from_secs(60),
            "enabled",
        )
        .await;
    }

    #[tokio::test]
    async fn expired_refresh_errors_never_return_stale_or_empty_success() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let log = Logger::root(slog::Discard, slog::o!());
        let ttl = Duration::from_secs(60);
        let valid_images = inventory_images("valid");
        for (status, images, nictags) in [
            (503, "[]", "[]"),
            (200, "{", "[]"),
            (200, "{}", "[]"),
            (200, "null", "[]"),
            (200, r#""unavailable""#, "[]"),
            (200, valid_images.as_str(), "{}"),
        ] {
            let original =
                load_inventory(&mut backend, &client, ttl, "original").await;
            client.provision_inventory.lock().await.as_mut().unwrap().0 =
                Instant::now() - Duration::from_secs(120);
            for _ in 0..2 {
                let (result, _) = tokio::join!(
                    client.get_provision_inventory(&log, ttl),
                    backend.inventory(status, images, nictags)
                );
                match (status, images, result) {
                    (503, _, Err(RequestError::ReqwestError(error))) => {
                        assert_eq!(
                            error.status(),
                            Some(reqwest::StatusCode::SERVICE_UNAVAILABLE)
                        );
                    }
                    (_, _, Err(RequestError::JsonError(_)))
                        if nictags == "[]" => {}
                    (_, _, Err(RequestError::ReqwestError(error)))
                        if nictags == "{}" =>
                    {
                        assert!(error.is_decode());
                    }
                    _ => panic!("failed inventory refresh was not propagated"),
                }
            }
            let recovered =
                load_inventory(&mut backend, &client, ttl, "recovered").await;
            assert!(!Arc::ptr_eq(&original, &recovered));
            client.invalidate_provision_inventory().await;
        }
    }

    #[tokio::test]
    async fn successful_image_delete_invalidates_provisioning_inventory() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let ttl = Duration::from_secs(60);
        let original =
            load_inventory(&mut backend, &client, ttl, "original").await;
        let id = Uuid::nil();
        let (deleted, _) = tokio::join!(client.delete_image(&id), async {
            let request = backend.next().await;
            assert_eq!(request.method, http::Method::DELETE);
            assert_eq!(request.path, format!("/image/{}", Uuid::nil()));
            request.respond(200, "{");
        });
        deleted.unwrap();
        let changed =
            load_inventory(&mut backend, &client, ttl, "deleted").await;
        assert!(!Arc::ptr_eq(&original, &changed));
    }

    #[tokio::test]
    async fn failed_image_delete_preserves_provisioning_inventory() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let original = load_inventory(
            &mut backend,
            &client,
            Duration::from_secs(60),
            "original",
        )
        .await;
        let id = Uuid::nil();
        let (deleted, _) = tokio::join!(client.delete_image(&id), async {
            let request = backend.next().await;
            assert_eq!(request.method, http::Method::DELETE);
            request.respond(500, "{}");
        });
        assert_eq!(
            deleted.unwrap_err().status(),
            Some(reqwest::StatusCode::INTERNAL_SERVER_ERROR)
        );
        assert!(Arc::ptr_eq(&original, &cached_inventory(&client).await));
        assert!(backend.requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn successful_import_invalidates_before_response_parsing() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let ttl = Duration::from_secs(60);
        let params = ImageImportParams {
            url: "https://example.invalid/image".parse().unwrap(),
            name: "fixture".to_owned(),
            version: "1".to_owned(),
            r#type: "zvol".to_owned(),
            os: "linux".to_owned(),
        };
        let id = Uuid::nil();
        for body in [r#"{"message":"imported"}"#, "{"] {
            let original =
                load_inventory(&mut backend, &client, ttl, "original").await;
            let (response, _) =
                tokio::join!(client.import_image(&id, &params), async {
                    let request = backend.next().await;
                    assert_eq!(request.method, http::Method::POST);
                    assert_eq!(
                        request.path,
                        format!("/import/{}", Uuid::nil())
                    );
                    request.respond(200, body);
                });
            let response = response.unwrap();
            assert!(response.status().is_success());
            let changed =
                load_inventory(&mut backend, &client, ttl, "imported").await;
            assert!(!Arc::ptr_eq(&original, &changed));
            let parsed = response.json::<serde_json::Value>().await;
            if body == "{" {
                assert!(parsed.unwrap_err().is_decode());
            } else {
                assert_eq!(parsed.unwrap()["message"], "imported");
            }
            client.invalidate_provision_inventory().await;
        }
    }

    #[tokio::test]
    async fn failed_import_preserves_status_body_and_provisioning_inventory() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let original = load_inventory(
            &mut backend,
            &client,
            Duration::from_secs(60),
            "original",
        )
        .await;
        let params = ImageImportParams {
            url: "https://example.invalid/image".parse().unwrap(),
            name: "fixture".to_owned(),
            version: "1".to_owned(),
            r#type: "zvol".to_owned(),
            os: "linux".to_owned(),
        };
        let id = Uuid::nil();
        let (response, _) =
            tokio::join!(client.import_image(&id, &params), async {
                let request = backend.next().await;
                assert_eq!(request.method, http::Method::POST);
                request.respond(400, r#"{"message":"import failed"}"#);
            });
        let response = response.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["message"],
            "import failed"
        );
        assert!(Arc::ptr_eq(&original, &cached_inventory(&client).await));
        assert!(backend.requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn empty_provisioning_inventory_is_a_valid_cached_snapshot() {
        let mut backend = InventoryBackend::new();
        let client =
            ExecutorClient::new(backend.address.clone(), &token()).unwrap();
        let log = Logger::root(slog::Discard, slog::o!());
        let (inventory, _) = tokio::join!(
            client.get_provision_inventory(&log, Duration::from_secs(60)),
            backend.inventory(200, "[]", "[]")
        );
        let inventory = inventory.unwrap();
        assert!(inventory.images.is_empty());
        assert!(inventory.nictags.is_empty());
        assert!(Arc::ptr_eq(&inventory, &cached_inventory(&client).await));
    }
}
