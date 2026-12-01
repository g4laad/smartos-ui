/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

use dropshot::{endpoint, HttpError, Path, RequestContext, TypedBody};
use hyper::{Body, Response, StatusCode};
use serde::{Deserialize, Serialize};
use smartos_shared::http_server::{to_bad_request, to_internal_error};
use smartos_shared::settings::{
    SettingsConfig, SettingsPreview, SettingsRequest, SettingsSnapshot,
    SettingsUpdateResult, SettingsValues,
};
use uuid::Uuid;

use crate::command::CommandKind;
use crate::endpoints::{command_error, require_auth, Context, PathParams};

// Deserialize only this projection: native guest metadata never leaves executor.
#[derive(Deserialize)]
struct NativeConfig {
    uuid: Uuid,
    brand: String,
    state: String,
    alias: Option<String>,
    autoboot: bool,
    cpu_cap: Option<u64>,
    cpu_shares: Option<u64>,
    max_physical_memory: Option<u64>,
    max_locked_memory: Option<u64>,
    max_swap: Option<u64>,
    quota: Option<u64>,
    ram: Option<u64>,
    vcpus: Option<u64>,
}

async fn read_settings(
    ctx: &RequestContext<Context>,
    id: Uuid,
) -> Result<SettingsSnapshot, HttpError> {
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
        return Err(to_bad_request(format!(
            "Unable to read native VM configuration: {}",
            out.stderr
        )));
    }
    let native: NativeConfig =
        serde_json::from_str(&out.stdout).map_err(|_| {
            to_internal_error("Invalid native VM settings configuration")
        })?;
    if native.uuid != id {
        return Err(to_internal_error(
            "Native VM configuration UUID does not match request",
        ));
    }
    let config = SettingsConfig {
        uuid: native.uuid,
        brand: native.brand,
        state: native.state,
        values: SettingsValues {
            alias: native.alias,
            autoboot: native.autoboot,
            cpu_cap: native.cpu_cap,
            cpu_shares: native.cpu_shares,
            max_physical_memory: native.max_physical_memory,
            max_locked_memory: native.max_locked_memory,
            max_swap: native.max_swap,
            quota: native.quota,
            ram: native.ram,
            vcpus: native.vcpus,
        },
    };
    // A canonical, non-secret expected baseline; not an authorization credential.
    let token = serde_json::to_string(&config).map_err(to_internal_error)?;
    Ok(SettingsSnapshot { config, token })
}

async fn prepare(
    ctx: &RequestContext<Context>,
    id: Uuid,
    request: SettingsRequest,
) -> Result<SettingsPreview, HttpError> {
    let before = read_settings(ctx, id).await?;
    if request.expected_token != before.token {
        return Err(HttpError::for_client_error(
            None,
            StatusCode::CONFLICT,
            "Settings or VM state changed since this edit began. Reload settings and preview again.".into(),
        ));
    }
    if (request.changes.cpu_cap.is_some()
        || request.changes.cpu_shares.is_some())
        && !before.config.supports_cpu_settings()
    {
        return Err(to_bad_request(format!(
            "CPU settings are not supported for native brand {}.",
            before.config.brand
        )));
    }
    let after = request.changes.apply_to(&before.config.values);
    let changes = before.config.values.changes_to(&after);
    if changes.has_os_changes() && !before.config.supports_os_settings() {
        return Err(to_bad_request("OS-zone memory and quota settings are not supported for this brand."));
    }
    if changes.has_hvm_changes() {
        if !before.config.supports_hvm_settings() {
            return Err(to_bad_request(
                "Guest RAM and vCPUs can only be edited for bhyve/KVM.",
            ));
        }
        if before.config.state != "stopped" {
            return Err(HttpError::for_client_error(None, StatusCode::CONFLICT,
                "Stop the VM before changing guest RAM or vCPUs. No automatic restart is performed.".into()));
        }
    }
    if let Some(quota) = changes.quota {
        let current = before.config.values.quota.ok_or_else(|| {
            to_bad_request(
                "Current quota is unavailable; cannot verify quota growth.",
            )
        })?;
        if quota != 0 && (current == 0 || quota < current) {
            return Err(to_bad_request(
                "Quota reduction is not supported. Zero means no limit.",
            ));
        }
    }
    let validation_message = if changes.is_empty() {
        "No settings changed.".into()
    } else {
        let payload =
            serde_json::to_vec(&changes).map_err(to_internal_error)?;
        let out = ctx
            .context()
            .runner
            .run(
                &ctx.context().program("vmadm"),
                &["validate", "update", &before.config.brand],
                Some(payload),
                CommandKind::Validate,
            )
            .await
            .map_err(|error| command_error(&ctx.log, error))?;
        if !out.status.success() {
            return Err(to_bad_request(format!(
                "Native settings validation failed: {}",
                out.stderr
            )));
        }
        out.stderr
    };
    Ok(SettingsPreview { before, after, changes, validation_message })
}

fn json_response<T: Serialize>(
    result: Result<T, HttpError>,
) -> Result<Response<Body>, HttpError> {
    let (status, body) = match result {
        Ok(value) => (
            StatusCode::OK,
            serde_json::to_string(&value).map_err(to_internal_error)?,
        ),
        Err(error) => (
            error.status_code,
            serde_json::json!({"message": error.external_message}).to_string(),
        ),
    };
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .body(body.into())
        .map_err(to_internal_error)
}

#[endpoint {
method = GET,
path = "/instance/{id}/settings",
}]
pub async fn get_by_id(
    ctx: RequestContext<Context>,
    path: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    let result = async {
        require_auth(&ctx)?;
        let id = path.into_inner().id;
        let _guard = ctx.context().mutations.acquire(id)?;
        read_settings(&ctx, id).await
    }
    .await;
    json_response(result)
}

#[endpoint {
method = POST,
path = "/instance/{id}/settings/preview",
}]
pub async fn preview_by_id(
    ctx: RequestContext<Context>,
    path: Path<PathParams>,
    body: TypedBody<SettingsRequest>,
) -> Result<Response<Body>, HttpError> {
    let result = async {
        require_auth(&ctx)?;
        let id = path.into_inner().id;
        let _guard = ctx.context().mutations.acquire(id)?;
        prepare(&ctx, id, body.into_inner()).await
    }
    .await;
    json_response(result)
}

#[endpoint {
method = POST,
path = "/instance/{id}/settings",
}]
pub async fn update_by_id(
    ctx: RequestContext<Context>,
    path: Path<PathParams>,
    body: TypedBody<SettingsRequest>,
) -> Result<Response<Body>, HttpError> {
    let result = async {
        require_auth(&ctx)?;
        let id = path.into_inner().id;
        let _guard = ctx.context().mutations.acquire(id)?;
        let preview = prepare(&ctx, id, body.into_inner()).await?;
        if preview.changes.is_empty() {
            return Ok(SettingsUpdateResult {
                applied: false,
                current: Some(preview.before),
                message: "No settings changed.".into(),
            });
        }
        let payload = serde_json::to_vec(&preview.changes).map_err(to_internal_error)?;
        let out = ctx.context().runner.run(
            &ctx.context().program("vmadm"),
            &["update", &id.to_string()],
            Some(payload),
            CommandKind::Mutate,
        ).await.map_err(|error| HttpError::for_client_error(
            None,
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Settings update outcome is unknown: {error}. Reload the native configuration before another attempt; do not retry blindly."),
        ))?;
        if !out.status.success() {
            return Err(to_bad_request(format!("Native settings update failed: {}. Reload settings before another attempt.", out.stderr)));
        }
        match read_settings(&ctx, id).await {
            Ok(current) => Ok(SettingsUpdateResult {
                applied: true,
                current: Some(current),
                message: "Settings updated. Displaying the authoritative configuration read after the update.".into(),
            }),
            Err(error) => Ok(SettingsUpdateResult {
                applied: true,
                current: None,
                message: format!("Settings update succeeded, but the authoritative configuration could not be re-read: {}. Reload settings to inspect the result; do not repeat this update.", error.external_message),
            }),
        }
    }.await;
    json_response(result)
}
