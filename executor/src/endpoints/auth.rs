/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

use crate::endpoints::{require_auth, Context};
use dropshot::{
    endpoint, HttpError, HttpResponseOk, RequestContext, TypedBody,
};
use hyper::StatusCode;
use smartos_shared::auth::{VerifyPasswordRequest, VerifyPasswordResponse};
use smartos_shared::http_server::to_internal_error;

#[endpoint {
method = POST,
path = "/auth/verify",
}]
pub async fn post_verify(
    ctx: RequestContext<Context>,
    body: TypedBody<VerifyPasswordRequest>,
) -> Result<HttpResponseOk<VerifyPasswordResponse>, HttpError> {
    require_auth(&ctx)?;
    let context = ctx.context();
    let permit =
        context.hash_permits.clone().try_acquire_owned().map_err(|_| {
            HttpError::for_status(None, StatusCode::TOO_MANY_REQUESTS)
        })?;
    let shadow_path = context.config.shadow_path.clone();
    let VerifyPasswordRequest { password } = body.into_inner();
    let valid = tokio::task::spawn_blocking(move || {
        // The worker retains admission even when the requesting task is cancelled.
        let _permit = permit;
        let shadow = std::fs::read_to_string(shadow_path)?;
        let hash = shadow.lines().find_map(|line| {
            let (name, rest) = line.split_once(':')?;
            (name == "root").then(|| rest.split(':').next().unwrap_or_default())
        });
        Ok::<bool, std::io::Error>(match hash {
            Some(hash)
                if !hash.is_empty()
                    && !hash.starts_with('!')
                    && !hash.starts_with('*') =>
            {
                pwhash::unix::verify(&password, hash)
            }
            _ => false,
        })
    })
    .await
    .map_err(to_internal_error)?
    .map_err(to_internal_error)?;
    Ok(HttpResponseOk(VerifyPasswordResponse { valid }))
}
