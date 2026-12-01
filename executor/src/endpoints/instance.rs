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
    command_error, exec, require_auth, Context, PathParams,
};
use dropshot::{
    endpoint, HttpError, HttpResponseOk, Path, RequestContext, TypedBody,
};
use hyper::{Body, Response, StatusCode};
use slog::{error, info};
use smartos_shared::http_server::{
    empty_ok, to_bad_request, to_internal_error,
};
use smartos_shared::instance::{
    InstancePayload, InstanceValidateResponse, PayloadContainer,
};

#[endpoint {
method = POST,
path = "/provision",
}]
pub async fn post_provision_index(
    ctx: RequestContext<Context>,
    request_body: TypedBody<InstancePayload>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let req = request_body.into_inner();
    let PayloadContainer { uuid } =
        serde_json::from_str(&req.payload).map_err(to_bad_request)?;
    let _mutation = ctx.context().mutations.acquire(uuid)?;
    let out = ctx
        .context()
        .runner
        .run(
            &ctx.context().program("vmadm"),
            &["create"],
            Some(req.payload.into_bytes()),
            CommandKind::Mutate,
        )
        .await
        .map_err(|error| command_error(&ctx.log, error))?;
    if out.status.success() {
        info!(ctx.log, "Instance {} create success: {}", uuid, out.stdout);
        return empty_ok();
    }
    error!(ctx.log, "Instance {} create failed: {}", uuid, out.stderr);
    Err(to_bad_request(out.stderr))
}

#[endpoint {
method = POST,
path = "/validate/create",
}]
pub async fn post_validate_create(
    ctx: RequestContext<Context>,
    request_body: TypedBody<InstancePayload>,
) -> Result<HttpResponseOk<InstanceValidateResponse>, HttpError> {
    require_auth(&ctx)?;
    let InstancePayload { payload } = request_body.into_inner();
    let out = ctx
        .context()
        .runner
        .run(
            &ctx.context().program("vmadm"),
            &["validate", "create"],
            Some(payload.into_bytes()),
            CommandKind::Validate,
        )
        .await
        .map_err(|error| command_error(&ctx.log, error))?;
    Ok(HttpResponseOk(InstanceValidateResponse {
        message: out.stderr,
        success: out.status.success(),
    }))
}

#[endpoint {
method = DELETE,
path = "/instance/{id}",
}]
pub async fn delete_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let req = path_params.into_inner();
    let _mutation = ctx.context().mutations.acquire(req.id)?;
    let (_, stderr) = exec(
        &ctx,
        "vmadm",
        &["delete", &req.id.to_string()],
        CommandKind::Mutate,
    )
    .await?;
    Response::builder()
        .status(StatusCode::OK)
        .body(stderr.into())
        .map_err(to_internal_error)
}

#[endpoint {
method = POST,
path = "/instance/{id}/stop",
}]
pub async fn stop_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let req = path_params.into_inner();
    let _mutation = ctx.context().mutations.acquire(req.id)?;
    let (_, stderr) = exec(
        &ctx,
        "vmadm",
        &["stop", &req.id.to_string()],
        CommandKind::Mutate,
    )
    .await?;
    Response::builder()
        .status(StatusCode::OK)
        .body(stderr.into())
        .map_err(to_internal_error)
}

#[endpoint {
method = POST,
path = "/instance/{id}/start",
}]
pub async fn start_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let req = path_params.into_inner();
    let _mutation = ctx.context().mutations.acquire(req.id)?;
    let (_, stderr) = exec(
        &ctx,
        "vmadm",
        &["start", &req.id.to_string()],
        CommandKind::Mutate,
    )
    .await?;
    Response::builder()
        .status(StatusCode::OK)
        .body(stderr.into())
        .map_err(to_internal_error)
}

#[endpoint {
method = GET,
path = "/info/{id}",
}]
pub async fn info_by_id(
    ctx: RequestContext<Context>,
    path_params: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let req = path_params.into_inner();
    let (stdout, _) = exec(
        &ctx,
        "vmadm",
        &["info", &req.id.to_string(), "vnc"],
        CommandKind::Read,
    )
    .await?;
    Response::builder()
        .status(StatusCode::OK)
        .body(stdout.into())
        .map_err(to_internal_error)
}
