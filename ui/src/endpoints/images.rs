/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

use std::collections::HashSet;

use crate::endpoints::{
    filters, htmx_response, redirect_login, AsJson, Context, NotificationKind,
    NotificationTemplate, PathParams,
};
use crate::session;

use smartos_shared::{
    http_server::to_internal_error, http_server::GenericResponse, image::Image,
    image::ImageImportParams,
};

use askama::Template;
use dropshot::{endpoint, HttpError, Path, Query, RequestContext, TypedBody};
use http::StatusCode;
use hyper::{Body, Response};
use serde_json::json;
use slog::error;

#[derive(Template)]
#[template(path = "images.j2")]
pub struct ImagesTemplate<'a> {
    title: &'a str,
    images: Vec<Image>,
}

#[endpoint {
method = GET,
path = "/images"
}]
pub async fn get_index(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder();
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }

    let images = ctx
        .context()
        .executor
        .get_images(&ctx.log)
        .await
        .map_err(to_internal_error)?;

    let template = ImagesTemplate { title: "Images", images };
    let result = template.render().map_err(to_internal_error)?;

    htmx_response(response, "/images", result.into())
}

#[derive(Template)]
#[template(path = "image.j2")]
pub struct ImageTemplate {
    id: String,
    title: String,
    image: Option<Image>,
    json: Option<String>,
}

#[endpoint {
method = GET,
path = "/images/{id}"
}]
pub async fn get_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
    query_params: Query<AsJson>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder();
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }

    let id = path_params.into_inner().id;
    let image = match ctx.context().executor.get_image(&id).await {
        Ok(img) => Some(img),
        Err(error) => {
            error!(
                ctx.log,
                "Failed getting image details for {}: {}",
                id,
                error.to_string()
            );
            None
        }
    };

    let mut location = format!("/images/{}", id);
    let mut json_string = None;
    if let Some(as_json) = query_params.into_inner().json {
        if as_json {
            json_string = Some(
                ctx.context()
                    .executor
                    .get_image_json(&id)
                    .await
                    .map_err(to_internal_error)?,
            );
            location = format!("/images/{}?json=true", id)
        }
    }

    let title = match &image {
        Some(img) => format!("Image: {}", img.manifest.name),
        None => format!("Not Found: {}", &id),
    };

    let template =
        ImageTemplate { id: id.to_string(), title, image, json: json_string };
    let result = template.render().map_err(to_internal_error)?;

    htmx_response(response, &location, result.into())
}

#[endpoint {
method = DELETE,
path = "/images/{id}",
}]
pub async fn delete_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder();
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }
    let id = path_params.into_inner().id;
    let image = ctx
        .context()
        .executor
        .get_image(&id)
        .await
        .map_err(to_internal_error)?;
    let template = if ctx.context().executor.delete_image(&id).await.is_ok() {
        NotificationTemplate {
            id: ctx.request_id,
            entity_id: id.to_string(),
            kind: NotificationKind::Ok,
            subject: String::from("Image deleted"),
            message: format!(
                "Image {} ({}) successfully deleted",
                image.manifest.name, id
            ),
            timeout: Some(String::from("8s")),
            redirect: Some(String::from("/images")),
            created_at: format!("/images/{}", id),
        }
    } else {
        NotificationTemplate {
            id: ctx.request_id,
            entity_id: id.to_string(),
            kind: NotificationKind::Error,
            subject: String::from("Image could not be deleted"),
            message: format!(
                "Failed to delete image {} ({})",
                image.manifest.name, id
            ),
            timeout: Some(String::from("8s")),
            redirect: None,
            created_at: format!("/images/{}", id),
        }
    };

    let template_result = template.render().map_err(to_internal_error)?;

    response
        .status(StatusCode::OK)
        .body(template_result.into())
        .map_err(to_internal_error)
}

#[derive(Template)]
#[template(path = "import.j2")]
pub struct ImportTemplate {
    title: String,
    images: Vec<Image>,
}

#[endpoint {
method = GET,
path = "/import",
}]
pub async fn get_import_index(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder();
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }

    let mut images = ctx
        .context()
        .executor
        .get_available_images(&ctx.log)
        .await
        .map_err(to_internal_error)?;

    let installed_images = ctx
        .context()
        .executor
        .get_images(&ctx.log)
        .await
        .map_err(to_internal_error)?;

    let installed_uuids: HashSet<_> = installed_images
        .into_iter()
        .map(|installed| installed.manifest.uuid)
        .collect();
    images.retain(|available| {
        !installed_uuids.contains(&available.manifest.uuid)
    });

    images.reverse();

    let template =
        ImportTemplate { title: "Available Images".to_string(), images };

    let result = template.render().map_err(to_internal_error)?;
    htmx_response(response, "/import", result.into())
}

#[endpoint {
method = POST,
path = "/import/{id}",
content_type = "application/x-www-form-urlencoded"
}]
pub async fn post_import_index(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
    request_body: TypedBody<ImageImportParams>,
) -> Result<Response<Body>, HttpError> {
    let response = Response::builder();
    if !session::is_valid(&ctx) {
        return redirect_login(response, &ctx);
    }

    let id = &path_params.into_inner().id;

    let template_result;
    let mut event_data = String::new();

    if let Ok(result) = ctx
        .context()
        .executor
        .import_image(id, &request_body.into_inner())
        .await
    {
        let kind = (&result).try_into().unwrap_or_default();
        let import_response: GenericResponse =
            result.json().await.map_err(to_internal_error)?;

        let subject = match kind {
            NotificationKind::Ok => String::from("Image Import Complete"),
            NotificationKind::Error => String::from("Image Import Failed"),
        };

        if kind == NotificationKind::Ok {
            event_data = json!({
                "removeElement": {
                    "id": format!("image-{}", id)
                }
            })
            .to_string();
        }

        let template = NotificationTemplate {
            id: ctx.request_id,
            entity_id: id.to_string(),
            kind,
            subject,
            message: import_response.message,
            timeout: Some(String::from("8s")),
            redirect: None,
            created_at: format!("/import/{}", id),
        };
        template_result = template.render().map_err(to_internal_error)?;
    } else {
        let template = NotificationTemplate {
            id: ctx.request_id,
            entity_id: id.to_string(),
            kind: NotificationKind::Error,
            subject: String::from("Import failed"),
            message: format!("Failed to import image: {}", id),
            timeout: Some(String::from("8s")),
            redirect: None,
            created_at: format!("/import/{}", id),
        };
        template_result = template.render().map_err(to_internal_error)?;
    }

    response
        .status(StatusCode::OK)
        .header("HX-Trigger", event_data)
        .body(template_result.into())
        .map_err(to_internal_error)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use hyper::service::{make_service_fn, service_fn};
    use hyper::{Body, Response, Server};
    use serde_json::{json, Value};

    use crate::ui_regressions::RouteFixture;

    const INSTALLED_UUID: &str = "00000000-0000-0000-0000-000000000101";
    const DUPLICATE_UUID: &str = "00000000-0000-0000-0000-000000000102";
    const MIDDLE_UUID: &str = "00000000-0000-0000-0000-000000000103";
    const LAST_UUID: &str = "00000000-0000-0000-0000-000000000104";

    struct Inventory {
        installed: String,
        available: String,
    }

    fn image(uuid: &str, name: &str) -> Value {
        json!({
            "manifest": {
                "v": 2, "uuid": uuid, "name": name, "version": "1",
                "type": "zone-dataset", "os": "smartos", "state": "active"
            }
        })
    }

    fn backend(
        inventory: Arc<Mutex<Inventory>>,
    ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let server = Server::bind(&"127.0.0.1:0".parse().unwrap());
        let address = server.local_addr();
        let task = tokio::spawn(async move {
            server
                .serve(make_service_fn(move |_| {
                    let inventory = Arc::clone(&inventory);
                    async move {
                        Ok::<_, Infallible>(service_fn(move |request| {
                            let inventory = Arc::clone(&inventory);
                            async move {
                                let inventory = inventory.lock().unwrap();
                                let body = match request.uri().path() {
                                    "/auth/verify" => {
                                        json!({"valid": true}).to_string()
                                    }
                                    "/image" => inventory.installed.clone(),
                                    "/avail" => inventory.available.clone(),
                                    "/vms" => "[]".into(),
                                    _ => {
                                        return Ok::<_, Infallible>(
                                            Response::builder()
                                                .status(404)
                                                .body(Body::empty())
                                                .unwrap(),
                                        );
                                    }
                                };
                                Ok(Response::new(Body::from(body)))
                            }
                        }))
                    }
                }))
                .await
                .unwrap();
        });
        (address, task)
    }

    #[tokio::test]
    async fn import_filters_installed_uuids_without_deduplicating_or_reordering_available_images(
    ) {
        let inventory = Arc::new(Mutex::new(Inventory {
            installed: json!([
                image(INSTALLED_UUID, "installed-first"),
                image(INSTALLED_UUID, "installed-duplicate")
            ])
            .to_string(),
            available: json!([
                image(INSTALLED_UUID, "excluded-first"),
                image(DUPLICATE_UUID, "duplicate-first"),
                image(MIDDLE_UUID, "middle"),
                image(INSTALLED_UUID, "excluded-second"),
                image(DUPLICATE_UUID, "duplicate-second"),
                image(LAST_UUID, "last")
            ])
            .to_string(),
        }));
        let (address, backend) = backend(inventory);
        let fixture = RouteFixture::new(address).await;

        let response = fixture.get("/import").await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let html = response.text().await.unwrap();
        let table = html
            .split("<tbody id=\"available-images\"")
            .nth(1)
            .unwrap()
            .split("</tbody>")
            .next()
            .unwrap();
        let names: Vec<_> = table
            .split("<tr")
            .skip(1)
            .map(|row| {
                row.split("filter-subject\">")
                    .nth(1)
                    .unwrap()
                    .split("</div>")
                    .next()
                    .unwrap()
            })
            .collect();
        assert_eq!(
            names,
            ["last", "duplicate-second", "middle", "duplicate-first"]
        );

        fixture.close().await;
        backend.abort();
    }

    #[tokio::test]
    async fn malformed_installed_or_available_inventory_returns_an_error_page()
    {
        let inventory = Arc::new(Mutex::new(Inventory {
            installed: "[]".into(),
            available: "[]".into(),
        }));
        let (address, backend) = backend(Arc::clone(&inventory));
        let fixture = RouteFixture::new(address).await;

        for (path, installed, available) in [
            ("/images", "[", "[]"),
            ("/import", "[", "[]"),
            ("/import", "[]", "["),
        ] {
            {
                let mut inventory = inventory.lock().unwrap();
                inventory.installed = installed.into();
                inventory.available = available.into();
            }
            let response = fixture.get(path).await;
            assert_eq!(
                response.status(),
                reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                "{path}: installed={installed}, available={available}"
            );
        }

        fixture.close().await;
        backend.abort();
    }

    #[tokio::test]
    async fn image_lists_refetch_inventory_instead_of_using_the_provision_cache(
    ) {
        let inventory = Arc::new(Mutex::new(Inventory {
            installed: json!([image(INSTALLED_UUID, "before-refresh")])
                .to_string(),
            available: "[]".into(),
        }));
        let (address, backend) = backend(Arc::clone(&inventory));
        let fixture = RouteFixture::new(address).await;

        let response = fixture.get("/images").await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert!(response.text().await.unwrap().contains("before-refresh"));
        inventory.lock().unwrap().installed =
            json!([image(LAST_UUID, "after-refresh")]).to_string();
        let response = fixture.get("/images").await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let html = response.text().await.unwrap();
        assert!(html.contains("after-refresh"));
        assert!(!html.contains("before-refresh"));

        fixture.close().await;
        backend.abort();
    }
}
