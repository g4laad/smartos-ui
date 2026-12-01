/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

use crate::command::CommandKind;
use crate::endpoints::{
    command_error, exec, exec_and_cache, require_auth, Context, PathParams,
};

use smartos_shared::http_server::{
    empty_ok, to_bad_request, to_internal_error, GenericResponse,
};
use smartos_shared::image::{Image, ImageImportParams, ImportStatus, Manifest};

use dropshot::{endpoint, HttpError, Path, RequestContext, TypedBody};
use hyper::{Body, Response, StatusCode};
use slog::{debug, error, info};

#[endpoint {
method = GET,
path = "/image",
}]
pub async fn get_index(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let response = Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json");
    let key = "imgadm list -j";

    let (stdout, cached) = match ctx.context().get_cache(key) {
        Some(cache) => {
            debug!(ctx.log, "Cache hit for \"{key}\"");
            (cache, true)
        }
        None => {
            debug!(ctx.log, "Cache miss for \"{key}\"");
            let (stdout, _) =
                exec(&ctx, "imgadm", &["list", "-j"], CommandKind::Read)
                    .await?;
            (stdout, false)
        }
    };

    let import_queue = ctx.context().import_queue.clone();
    if let Ok(mut queue) = import_queue.lock() {
        // If there are images in the import queue parse the imgadm output
        // and append any queued images to the list.
        if !queue.is_empty() {
            let mut images: Vec<Image> =
                Image::deserialize_list(stdout.as_str(), &ctx.log)
                    .map_err(to_internal_error)?;
            let mut found = Vec::new();
            for (id, image) in queue.iter() {
                if !images.iter().any(|i| i.manifest.uuid == *id) {
                    images.push(image.clone());
                } else {
                    found.push(*id);
                }
            }
            for k in found {
                queue.remove(&k);
            }
            let response_body =
                serde_json::to_string(&images).map_err(to_internal_error)?;

            if !cached {
                debug!(ctx.log, "Caching output");
                ctx.context().set_cache(key, stdout);
            }

            return response
                .body(response_body.into())
                .map_err(to_internal_error);
        }

        if !cached {
            debug!(ctx.log, "Caching output");
            ctx.context().set_cache("imgadm list -j", stdout.clone());
        }

        // happy path, just return the raw output from imgadm
        return response
            .status(StatusCode::OK)
            .body(stdout.into())
            .map_err(to_internal_error);
    }

    Err(to_internal_error("Failed to lock image import queue"))
}

#[endpoint {
method = GET,
path = "/image/{id}",
}]
pub async fn get_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let id = path_params.into_inner().id;
    exec_and_cache(ctx, "imgadm", &["get", &id.to_string()]).await
}

#[endpoint {
method = DELETE,
path = "/image/{id}",
}]
pub async fn delete_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let id = path_params.into_inner().id;

    exec(&ctx, "imgadm", &["delete", &id.to_string()], CommandKind::Mutate)
        .await?;

    ctx.context()
        .remove_cache(format!("imgadm {:?}", ["get", &id.to_string()]));

    ctx.context().remove_cache("imgadm list -j");

    // TODO: Sometimes after invoking a delete, the image will still show up
    // in imgadm list, this very slight delay appears to resolve it but is
    // a hack.
    tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;

    empty_ok()
}

#[endpoint {
method = POST,
path = "/import/{id}",
}]
pub async fn post_import_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
    request_body: TypedBody<ImageImportParams>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let id = path_params.into_inner().id;
    let req = request_body.into_inner();
    let image_import_queue = ctx.context().import_queue.clone();

    // Check the queue to ensure this image isn't already being imported
    if let Ok(mut queue) = image_import_queue.lock() {
        if let Some(entry) = queue.get(&id) {
            match &entry.import_status {
                Some(ImportStatus::Failed(msg)) => {
                    info!(
                        ctx.log,
                        "Attempting to re-import failed image: {} {}", id, msg
                    );
                }
                Some(ImportStatus::Importing) => {
                    return Err(to_bad_request(format!(
                        "Image is still being imported: {}",
                        id
                    )));
                }
                None => {
                    return Err(to_internal_error(format!(
                        "Encountered image in queue with no status: {}",
                        id
                    )));
                }
            }
        }

        debug!(ctx.log, "Inserting {} into import queue", id);
        queue.insert(
            id,
            Image {
                manifest: Manifest::new_for_import(
                    id,
                    req.name,
                    req.version,
                    req.r#type,
                    req.os,
                ),
                source: Some(req.url.clone()),
                import_status: Some(ImportStatus::Importing),
            },
        );
        drop(queue);
    } else {
        return Err(to_internal_error("Unable to get image import queue"));
    }

    let id_string = id.to_string();
    let args = ["import", "-q", "-S", req.url.as_ref(), &id_string];
    let result = ctx
        .context()
        .runner
        .run(&ctx.context().program("imgadm"), &args, None, CommandKind::Import)
        .await;
    let out = match result {
        Ok(out) => out,
        Err(error) => {
            if let Ok(mut queue) = image_import_queue.lock() {
                if let Some(image) = queue.get_mut(&id) {
                    image.import_status = Some(ImportStatus::Failed(
                        "Image import command failed".to_string(),
                    ));
                }
            }
            return Err(command_error(&ctx.log, error));
        }
    };

    if !out.status.success() {
        error!(ctx.log, "Image {} import failed: {}", id, out.stderr);
        let mut queue = image_import_queue.lock().map_err(|_| {
            to_internal_error("Failed to get image import queue")
        })?;
        if let Some(image) = queue.get_mut(&id) {
            image.import_status =
                Some(ImportStatus::Failed(out.stderr.clone()));
        }
        return Err(to_bad_request(format!(
            "Import failed for {}: {}",
            id, out.stderr
        )));
    }

    image_import_queue
        .lock()
        .map_err(|_| to_internal_error("Failed to get image import queue"))?
        .remove(&id);
    ctx.context().remove_cache("imgadm list -j");
    let resp = GenericResponse {
        request_id: ctx.request_id,
        message: format!("Image {} has been imported and is ready to use.", id),
        detail: out.stdout,
    };
    Response::builder()
        .status(StatusCode::OK)
        .body(serde_json::to_string(&resp).map_err(to_internal_error)?.into())
        .map_err(to_internal_error)
}

#[endpoint {
method = GET,
path = "/source",
}]
pub async fn get_source_index(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    exec_and_cache(ctx, "imgadm", &["sources", "-j"]).await
}

#[endpoint {
method = GET,
path = "/avail",
}]
pub async fn get_avail(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    exec_and_cache(ctx, "imgadm", &["avail", "-j"]).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoints::api_description;
    use dropshot::{ConfigDropshot, HandlerTaskMode, HttpServerStarter};
    use smartos_shared::config::Config;
    use smartos_shared::executor_auth::ExecutorToken;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use uuid::Uuid;

    #[tokio::test]
    async fn malformed_inventory_preserves_queued_imports() {
        let path = std::env::temp_dir()
            .join(format!("image-queue-token-{}", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all("a".repeat(64).as_bytes()).unwrap();
        drop(file);
        let token = ExecutorToken::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let authorization = token.authorization_value();
        let config = Config {
            log_file: String::new(),
            ui_bind_http_address: "127.0.0.1:0".into(),
            ui_bind_https_address: "127.0.0.1:0".into(),
            exec_bind_address: "127.0.0.1:0".into(),
            exec_auth_file: path.to_string_lossy().into_owned(),
            vminfo_bind_address: "127.0.0.1:0".into(),
            request_body_max_bytes: 1024,
            chroot: String::new(),
            shadow_path: String::new(),
            gz_config_path: String::new(),
            login_user: "root".into(),
            exec_cache_seconds: 300,
            skip_privilege_drop: true,
            cert_file: String::new(),
            key_file: String::new(),
            builder_brand: false,
        };
        let context = Context::new(config, token).with_command_directory(path);
        let queue = context.import_queue.clone();
        for (id, status) in [
            ("00000000-0000-0000-0000-000000000101", ImportStatus::Importing),
            (
                "00000000-0000-0000-0000-000000000102",
                ImportStatus::Failed("fixture failure".into()),
            ),
        ] {
            let id = Uuid::parse_str(id).unwrap();
            queue.lock().unwrap().insert(
                id,
                Image {
                    manifest: Manifest::new_for_import(
                        id,
                        "fixture".into(),
                        "1".into(),
                        "zvol".into(),
                        "linux".into(),
                    ),
                    source: None,
                    import_status: Some(status),
                },
            );
        }
        let before = serde_json::to_value(&*queue.lock().unwrap()).unwrap();
        context.set_cache("imgadm list -j", "{".to_string());
        let cache = context.cache.clone();
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let server = HttpServerStarter::new(
            &ConfigDropshot {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                request_body_max_bytes: 1024,
                default_handler_task_mode: HandlerTaskMode::Detached,
            },
            api_description().unwrap(),
            context,
            &log,
        )
        .unwrap()
        .start();
        let client = hyper::Client::new();
        for envelope in ["{", "{}", "null", r#""inventory unavailable""#] {
            cache.lock().unwrap().get_mut("imgadm list -j").unwrap().content =
                envelope.into();
            let request = hyper::Request::builder()
                .uri(format!("http://{}/image", server.local_addr()))
                .header("Authorization", authorization.clone())
                .body(Body::empty())
                .unwrap();
            let response = client.request(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                serde_json::to_value(&*queue.lock().unwrap()).unwrap(),
                before,
                "queue changed after malformed inventory {envelope}"
            );
        }
        server.close().await.unwrap();
    }
}
