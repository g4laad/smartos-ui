/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use dropshot::{endpoint, HttpError, HttpResponseOk, Path, RequestContext};
use hyper::StatusCode;
use serde::Deserialize;
use smartos_shared::http_server::{to_bad_request, to_internal_error};
use smartos_shared::lifecycle::RebootResult;
use uuid::Uuid;

use super::{command_error, require_auth, Context, PathParams};
use crate::command::CommandKind;

#[derive(Deserialize)]
struct NativeState {
    uuid: Uuid,
    state: String,
}

async fn read_state(
    ctx: &RequestContext<Context>,
    id: Uuid,
) -> Result<String, HttpError> {
    let out = ctx
        .context()
        .runner
        .run(
            &ctx.context().program("vmadm"),
            &["get", &id.to_string()],
            None,
            CommandKind::Read,
        )
        .await
        .map_err(|error| command_error(&ctx.log, error))?;
    if !out.status.success() {
        return Err(to_bad_request(out.stderr));
    }
    let native: NativeState =
        serde_json::from_str(&out.stdout).map_err(to_internal_error)?;
    if native.uuid != id {
        return Err(to_internal_error(
            "Native VM identity does not match request",
        ));
    }
    Ok(native.state)
}

#[endpoint { method = POST, path = "/instance/{id}/reboot" }]
pub async fn post_reboot(
    ctx: RequestContext<Context>,
    params: Path<PathParams>,
) -> Result<HttpResponseOk<RebootResult>, HttpError> {
    require_auth(&ctx)?;
    let id = params.into_inner().id;
    let _mutation = ctx.context().mutations.acquire(id)?;
    if read_state(&ctx, id).await? != "running" {
        return Err(HttpError::for_client_error(
            None,
            StatusCode::CONFLICT,
            "Only a running VM can be rebooted".into(),
        ));
    }
    let out = ctx
        .context()
        .runner
        .run(
            &ctx.context().program("vmadm"),
            &["reboot", &id.to_string()],
            None,
            CommandKind::Mutate,
        )
        .await
        .map_err(|error| command_error(&ctx.log, error))?;
    if !out.status.success() {
        return Err(to_bad_request(out.stderr));
    }
    let state = read_state(&ctx, id).await.map_err(|_| to_internal_error(
        "Reboot command completed, but the resulting VM state could not be read; inspect the VM before retrying"))?;
    Ok(HttpResponseOk(RebootResult { state }))
}
