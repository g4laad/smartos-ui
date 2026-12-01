/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

use crate::command::CommandKind;
use crate::endpoints::{exec, require_auth, Context};

use dropshot::{endpoint, HttpError, RequestContext};
use hyper::{Body, Response};
use smartos_shared::http_server::to_internal_error;
use smartos_shared::sysinfo::Sysinfo;

#[endpoint {
method = GET,
path = "/sysinfo",
}]
pub async fn get_index(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let key = "sysinfo []";
    let sanitized = match ctx.context().get_cache(key) {
        Some(content) => content,
        None => {
            let (stdout, _) =
                exec(&ctx, "sysinfo", &[], CommandKind::Read).await?;
            let sysinfo: Sysinfo =
                serde_json::from_str(&stdout).map_err(to_internal_error)?;
            let content =
                serde_json::to_string(&sysinfo).map_err(to_internal_error)?;
            ctx.context().set_cache(key, content.clone());
            content
        }
    };
    Response::builder()
        .header("Content-Type", "application/json")
        .body(sanitized.into())
        .map_err(to_internal_error)
}
