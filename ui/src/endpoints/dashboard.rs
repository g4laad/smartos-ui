/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

use crate::endpoints::{filters, htmx_response, redirect_login, Context};
use crate::session;

use smartos_shared::{http_server::to_internal_error, sysinfo::Sysinfo};

use askama::Template;
use dropshot::{endpoint, HttpError, RequestContext};
use hyper::{Body, Response};

#[derive(Template)]
#[template(path = "dashboard.j2")]
pub struct DashboardTemplate<'a> {
    title: &'a str,
    sysinfo: Sysinfo,
    image_count: usize,
    instance_count: usize,
}

#[endpoint {
method = GET,
path = "/dashboard"
}]
pub async fn get_index(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder();
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }

    let (sysinfo, images, instances) = tokio::try_join!(
        async {
            ctx.context()
                .executor
                .get_sysinfo()
                .await
                .map_err(to_internal_error)
        },
        async {
            ctx.context()
                .executor
                .get_images(&ctx.log)
                .await
                .map_err(to_internal_error)
        },
        async {
            ctx.context()
                .vminfod
                .get_instances()
                .await
                .map_err(to_internal_error)
        },
    )?;

    let template = DashboardTemplate {
        title: "Dashboard",
        sysinfo,
        image_count: images.len(),
        instance_count: instances.len(),
    };
    let result = template.render().map_err(to_internal_error)?;
    htmx_response(response, "/dashboard", result.into())
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use hyper::service::{make_service_fn, service_fn};
    use hyper::{Body, Response, Server};
    use serde_json::json;
    use tokio::sync::{mpsc, watch};

    use crate::ui_regressions::RouteFixture;

    #[tokio::test]
    async fn dashboard_requests_all_inventory_before_any_backend_response() {
        let (arrivals, mut arrived) = mpsc::unbounded_channel();
        let (release, responses_released) = watch::channel(false);
        let gates_armed = Arc::new(AtomicBool::new(false));
        let backend_gates_armed = Arc::clone(&gates_armed);
        let backend = Server::bind(&"127.0.0.1:0".parse().unwrap());
        let address = backend.local_addr();
        let backend = tokio::spawn(async move {
            backend
                .serve(make_service_fn(move |_| {
                    let arrivals = arrivals.clone();
                    let responses_released = responses_released.clone();
                    let gates_armed = Arc::clone(&backend_gates_armed);
                    async move {
                        Ok::<_, Infallible>(service_fn(move |request| {
                            let arrivals = arrivals.clone();
                            let gates_armed = Arc::clone(&gates_armed);
                            let mut responses_released =
                                responses_released.clone();
                            async move {
                                let path = request.uri().path();
                                let body = match path {
                                    "/auth/verify" => {
                                        return Ok::<_, Infallible>(
                                            Response::new(Body::from(
                                                json!({"valid": true})
                                                    .to_string(),
                                            )),
                                        );
                                    }
                                    "/sysinfo" => json!({
                                        "Live Image": "dashboard-gated-platform",
                                        "CPU Count": 17,
                                        "MiB of Memory": 8192,
                                        "Zpool Size in GiB": 256
                                    }),
                                    "/image" => json!([{
                                        "manifest": {
                                            "v": 2,
                                            "uuid": "00000000-0000-0000-0000-000000000101",
                                            "name": "dashboard-image",
                                            "version": "1",
                                            "type": "zone-dataset",
                                            "os": "smartos"
                                        }
                                    }]),
                                    "/vms" => json!([]),
                                    _ => {
                                        return Ok(Response::builder()
                                            .status(404)
                                            .body(Body::empty())
                                            .unwrap());
                                    }
                                };
                                if gates_armed.load(Ordering::SeqCst) {
                                    arrivals.send(path.to_owned()).unwrap();
                                    responses_released
                                        .wait_for(|released| *released)
                                        .await
                                        .unwrap();
                                }
                                Ok(Response::new(Body::from(body.to_string())))
                            }
                        }))
                    }
                }))
                .await
                .unwrap();
        });
        let fixture = RouteFixture::new(address).await;
        gates_armed.store(true, Ordering::SeqCst);

        let request = fixture.get("/dashboard");
        let gate = async {
            let requests =
                tokio::time::timeout(Duration::from_secs(2), async {
                    let mut requests = Vec::new();
                    for _ in 0..3 {
                        requests.push(arrived.recv().await.unwrap());
                    }
                    requests.sort();
                    requests
                })
                .await;
            // Release even on failure so a sequential regression can finish.
            release.send(true).unwrap();
            requests
        };
        let (response, requests) = tokio::join!(request, gate);
        assert_eq!(
            requests.expect("all three requests must arrive before responses"),
            ["/image", "/sysinfo", "/vms"]
        );
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let html = response.text().await.unwrap();
        assert!(html.contains("dashboard-gated-platform"));
        assert!(html.contains(">17</span>"));
        assert!(html.contains("No instances have been created"));
        assert!(!html.contains("No images are installed"));

        fixture.close().await;
        backend.abort();
    }
}
