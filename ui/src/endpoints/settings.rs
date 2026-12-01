/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

use askama::Template;
use dropshot::{endpoint, HttpError, Path, RequestContext, TypedBody};
use hyper::{Body, Response};
use schemars::JsonSchema;
use serde::Deserialize;
use smartos_shared::http_server::{to_bad_request, to_internal_error};
use smartos_shared::settings::{
    SettingsConfig, SettingsPreview, SettingsRequest, SettingsSnapshot,
    SettingsValues,
};
use uuid::Uuid;

use super::{htmx_response, redirect_login, Context, PathParams};
use crate::session;

#[derive(Template)]
#[template(path = "settings.j2")]
struct SettingsTemplate {
    title: &'static str,
    id: Uuid,
    snapshot: Option<SettingsSnapshot>,
    preview: Option<SettingsPreview>,
    alias: String,
    autoboot: bool,
    cpu_cap: String,
    cpu_shares: String,
    max_physical_memory: String,
    max_locked_memory: String,
    max_swap: String,
    quota: String,
    ram: String,
    vcpus: String,
    message: Option<String>,
    error: Option<String>,
}

impl SettingsTemplate {
    fn new(id: Uuid) -> Self {
        Self {
            title: "Instance Settings",
            id,
            snapshot: None,
            preview: None,
            alias: String::new(),
            autoboot: false,
            cpu_cap: String::new(),
            cpu_shares: String::new(),
            max_physical_memory: String::new(),
            max_locked_memory: String::new(),
            max_swap: String::new(),
            quota: String::new(),
            ram: String::new(),
            vcpus: String::new(),
            message: None,
            error: None,
        }
    }

    fn set_snapshot(&mut self, snapshot: SettingsSnapshot) {
        self.set_values(&snapshot.config.values);
        self.snapshot = Some(snapshot);
    }

    fn set_values(&mut self, values: &SettingsValues) {
        self.alias = values.alias.clone().unwrap_or_default();
        self.autoboot = values.autoboot;
        self.cpu_cap =
            values.cpu_cap.map(|v| v.to_string()).unwrap_or_default();
        self.cpu_shares =
            values.cpu_shares.map(|v| v.to_string()).unwrap_or_default();
        self.max_physical_memory = values
            .max_physical_memory
            .map(|v| v.to_string())
            .unwrap_or_default();
        self.max_locked_memory =
            values.max_locked_memory.map(|v| v.to_string()).unwrap_or_default();
        self.max_swap =
            values.max_swap.map(|v| v.to_string()).unwrap_or_default();
        self.quota = values.quota.map(|v| v.to_string()).unwrap_or_default();
        self.ram = values.ram.map(|v| v.to_string()).unwrap_or_default();
        self.vcpus = values.vcpus.map(|v| v.to_string()).unwrap_or_default();
    }

    fn render_response(&self) -> Result<Response<Body>, HttpError> {
        htmx_response(
            Response::builder().header("Cache-Control", "no-store"),
            &format!("/instances/{}/settings", self.id),
            self.render().map_err(to_internal_error)?.into(),
        )
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsForm {
    expected_token: String,
    alias: String,
    autoboot: bool,
    #[serde(default)]
    cpu_cap: String,
    #[serde(default)]
    cpu_shares: String,
    #[serde(default)]
    max_physical_memory: String,
    #[serde(default)]
    max_locked_memory: String,
    #[serde(default)]
    max_swap: String,
    #[serde(default)]
    quota: String,
    #[serde(default)]
    ram: String,
    #[serde(default)]
    vcpus: String,
}

impl SettingsForm {
    fn into_request(self, id: Uuid) -> Result<SettingsRequest, HttpError> {
        let baseline: SettingsConfig =
            serde_json::from_str(&self.expected_token).map_err(|_| {
                to_bad_request("Invalid settings baseline. Reload settings.")
            })?;
        if baseline.uuid != id {
            return Err(to_bad_request(
                "Settings baseline belongs to another VM. Reload settings.",
            ));
        }
        let alias =
            if self.alias == baseline.values.alias.as_deref().unwrap_or("") {
                baseline.values.alias.clone()
            } else {
                Some(self.alias)
            };
        let desired = SettingsValues {
            alias,
            autoboot: self.autoboot,
            cpu_cap: parse_setting_input(
                &self.cpu_cap,
                baseline.values.cpu_cap,
                "CPU cap",
            )?,
            cpu_shares: parse_setting_input(
                &self.cpu_shares,
                baseline.values.cpu_shares,
                "CPU shares",
            )?,
            max_physical_memory: parse_setting_input(
                &self.max_physical_memory,
                baseline.values.max_physical_memory,
                "Physical memory (MiB)",
            )?,
            max_locked_memory: parse_setting_input(
                &self.max_locked_memory,
                baseline.values.max_locked_memory,
                "Locked memory (MiB)",
            )?,
            max_swap: parse_setting_input(
                &self.max_swap,
                baseline.values.max_swap,
                "Swap limit (MiB)",
            )?,
            quota: parse_setting_input(
                &self.quota,
                baseline.values.quota,
                "Quota (GiB)",
            )?,
            ram: parse_setting_input(
                &self.ram,
                baseline.values.ram,
                "Guest RAM (MiB)",
            )?,
            vcpus: parse_setting_input(
                &self.vcpus,
                baseline.values.vcpus,
                "Guest vCPUs",
            )?,
        };
        Ok(SettingsRequest {
            expected_token: self.expected_token,
            changes: baseline.values.changes_to(&desired),
        })
    }
}

fn parse_setting_input(
    input: &str,
    current: Option<u64>,
    field: &str,
) -> Result<Option<u64>, HttpError> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(current);
    }
    input.parse().map(Some).map_err(|_| {
        to_bad_request(format!(
            "{field} must be a non-negative integer. Leave blank to keep the current value."
        ))
    })
}

#[endpoint {
method = GET,
path = "/instances/{id}/settings",
}]
pub async fn get_by_id(
    ctx: RequestContext<Context>,
    path: Path<PathParams>,
) -> Result<Response<Body>, HttpError> {
    if !session::is_valid(&ctx) {
        return redirect_login(
            Response::builder().header("Cache-Control", "no-store"),
            &ctx,
        );
    }
    let id = path.into_inner().id;
    let mut template = SettingsTemplate::new(id);
    match ctx.context().executor.get_settings(&id).await {
        Ok(snapshot) => template.set_snapshot(snapshot),
        Err(error) => template.error = Some(error.message),
    }
    template.render_response()
}

#[endpoint {
method = POST,
path = "/instances/{id}/settings/preview",
content_type = "application/x-www-form-urlencoded"
}]
pub async fn preview_by_id(
    ctx: RequestContext<Context>,
    path: Path<PathParams>,
    body: TypedBody<SettingsForm>,
) -> Result<Response<Body>, HttpError> {
    if !session::is_valid(&ctx) {
        return redirect_login(
            Response::builder().header("Cache-Control", "no-store"),
            &ctx,
        );
    }
    let id = path.into_inner().id;
    let mut template = SettingsTemplate::new(id);
    match body.into_inner().into_request(id) {
        Ok(request) => {
            match ctx.context().executor.preview_settings(&id, &request).await {
                Ok(preview) => {
                    template.set_values(&preview.after);
                    template.preview = Some(preview);
                }
                Err(error) => template.error = Some(error.message),
            }
        }
        Err(error) => template.error = Some(error.external_message),
    }
    template.render_response()
}

#[endpoint {
method = POST,
path = "/instances/{id}/settings",
content_type = "application/x-www-form-urlencoded"
}]
pub async fn update_by_id(
    ctx: RequestContext<Context>,
    path: Path<PathParams>,
    body: TypedBody<SettingsForm>,
) -> Result<Response<Body>, HttpError> {
    if !session::is_valid(&ctx) {
        return redirect_login(
            Response::builder().header("Cache-Control", "no-store"),
            &ctx,
        );
    }
    let id = path.into_inner().id;
    let mut template = SettingsTemplate::new(id);
    match body.into_inner().into_request(id) {
        Ok(request) => {
            match ctx.context().executor.update_settings(&id, &request).await {
                Ok(result) => {
                    template.message = Some(result.message);
                    if let Some(snapshot) = result.current {
                        template.set_snapshot(snapshot);
                    }
                }
                Err(error) => template.error = Some(error.message),
            }
        }
        Err(error) => template.error = Some(error.external_message),
    }
    template.render_response()
}

#[cfg(test)]
mod tests;
