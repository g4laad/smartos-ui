/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use askama::Template;
use dropshot::{endpoint, HttpError, Path, RequestContext};
use hyper::{Body, Response, StatusCode};
use smartos_shared::http_server::to_internal_error;

use super::{
    redirect_login, Context, NotificationKind, NotificationTemplate, PathParams,
};
use crate::session;

#[endpoint { method = POST, path = "/instances/{id}/reboot" }]
pub async fn post_reboot(
    ctx: RequestContext<Context>,
    params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder();
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }
    let id = params.into_inner().id;
    let (kind, subject, message, redirect) = match ctx.context().executor.reboot_instance(&id).await {
        Ok(result) => (NotificationKind::Ok, "Reboot command completed", format!(
            "VM {}: observed state {}. Application readiness has not been checked.", id, result.state
        ), Some(format!("/instances/{id}"))),
        Err(error) => (NotificationKind::Error, "Reboot not confirmed", format!(
            "VM {}: {}. Inspect its current state before retrying.", id, error
        ), None),
    };
    let template = NotificationTemplate {
        id: ctx.request_id,
        entity_id: id.to_string(),
        kind,
        subject: subject.into(),
        message,
        timeout: None,
        redirect,
        created_at: format!("/instances/{id}"),
    };
    response
        .status(StatusCode::OK)
        .header("Cache-Control", "no-store")
        .header("Content-Type", "text/html")
        .body(template.render().map_err(to_internal_error)?.into())
        .map_err(to_internal_error)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::{Arc, Mutex};

    use hyper::service::{make_service_fn, service_fn};
    use hyper::{Body, Response, Server};
    use serde_json::json;

    use crate::ui_regressions::RouteFixture;

    #[tokio::test]
    async fn reboot_shows_observed_state_and_native_failure_without_retry() {
        for fail in [false, true] {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let seen = calls.clone();
            let backend = Server::bind(&"127.0.0.1:0".parse().unwrap());
            let address = backend.local_addr();
            let server = tokio::spawn(backend.serve(make_service_fn(move |_| {
                let calls = seen.clone();
                async move {
                    Ok::<_, Infallible>(service_fn(move |request| {
                        let calls = calls.clone();
                        async move {
                            let path = request.uri().path();
                            let (status, body) = if path == "/auth/verify" {
                                (200, json!({"valid":true}).to_string())
                            } else if path == "/sysinfo" {
                                (200, json!({"CPU Count":4,"MiB of Memory":8192,"Zpool Size in GiB":100}).to_string())
                            } else if path == "/image" || path == "/vms" {
                                (200, "[]".to_string())
                            } else {
                                calls.lock().unwrap().push(path.to_string());
                                if fail {
                                    (400, json!({"message":"native <shutdown> failed"}).to_string())
                                } else {
                                    (200, json!({"state":"stopped"}).to_string())
                                }
                            };
                            Ok::<_, Infallible>(Response::builder().status(status)
                                .body(Body::from(body)).unwrap())
                        }
                    }))
                }
            })));
            let fixture = RouteFixture::new(address).await;
            let response = fixture
                .post(
                    "/instances/00000000-0000-0000-0000-000000000101/reboot",
                    "",
                )
                .await;
            assert_eq!(response.headers()["cache-control"], "no-store");
            let body = response.text().await.unwrap();
            if fail {
                assert!(body.contains("native &lt;shutdown&gt; failed"));
                assert!(!body.contains("Reboot command completed"));
            } else {
                assert!(body.contains("observed state stopped"));
                assert!(
                    body.contains("Application readiness has not been checked")
                );
            }
            assert_eq!(
                *calls.lock().unwrap(),
                vec!["/instance/00000000-0000-0000-0000-000000000101/reboot"]
            );
            fixture.close().await;
            server.abort();
        }
    }
}
