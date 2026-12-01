/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

use std::borrow::Cow;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::command::{CommandError, CommandKind, CommandRunner};
use smartos_shared::config::Config;
use smartos_shared::executor_auth::ExecutorToken;
use time::{Duration, OffsetDateTime};

use dropshot::{endpoint, ApiDescription, HttpError, RequestContext};
use hyper::{Body, Response, StatusCode};
use schemars::JsonSchema;
use serde::Deserialize;
use slog::{debug, error};
use smartos_shared::http_server::{empty_ok, to_internal_error};
use smartos_shared::image::Image;
use tokio::sync::Semaphore;
use uuid::Uuid;

pub mod auth;
pub mod config;
pub mod image;
pub mod instance;
pub mod lifecycle;
pub mod nictag;
pub mod settings;
pub mod storage;
pub mod sysinfo;

#[derive(Debug)]
pub struct CacheEntry {
    pub expiry: OffsetDateTime,
    pub content: String,
}

pub struct Context {
    pub config: Config,
    pub cache: Arc<Mutex<HashMap<String, CacheEntry>>>,
    pub import_queue: Arc<Mutex<HashMap<Uuid, Image>>>,
    pub hash_permits: Arc<Semaphore>,
    pub runner: CommandRunner,
    pub mutations: crate::mutation::MutationSet,
    token: ExecutorToken,
    command_directory: Option<PathBuf>,
}

impl Context {
    #[must_use]
    pub fn new(config: Config, token: ExecutorToken) -> Self {
        Self {
            config,
            token,
            cache: Arc::new(Mutex::new(HashMap::new())),
            import_queue: Arc::new(Mutex::new(HashMap::new())),
            hash_permits: Arc::new(Semaphore::new(2)),
            runner: CommandRunner::new(),
            mutations: crate::mutation::MutationSet::default(),
            command_directory: None,
        }
    }

    /// Supplies isolated executable dependencies for route integration tests.
    #[must_use]
    pub fn with_command_directory(mut self, directory: PathBuf) -> Self {
        self.command_directory = Some(directory);
        self
    }

    fn program<'a>(&self, name: &'a str) -> Cow<'a, str> {
        match &self.command_directory {
            Some(directory) => {
                Cow::Owned(directory.join(name).to_string_lossy().into_owned())
            }
            None => Cow::Borrowed(name),
        }
    }

    pub fn get_cache<S: Into<String>>(&self, key: S) -> Option<String> {
        if let Ok(cache) = self.cache.lock() {
            if let Some(entry) = cache.get(&key.into()) {
                if entry.expiry > OffsetDateTime::now_utc() {
                    return Some(entry.content.clone());
                }
            }
        }
        None
    }

    pub fn set_cache<S: Into<String>>(
        &self,
        key: S,
        content: String,
    ) -> Option<CacheEntry> {
        if let Ok(mut cache) = self.cache.lock() {
            let expiry = OffsetDateTime::now_utc()
                + Duration::new(self.config.exec_cache_seconds, 0);
            return cache.insert(key.into(), CacheEntry { expiry, content });
        }
        None
    }

    pub fn remove_cache<S: Into<String>>(&self, key: S) -> Option<CacheEntry> {
        self.cache.lock().ok()?.remove(&key.into())
    }
}

pub fn loopback_address(value: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = value.parse().map_err(|_| {
        "EXEC_BIND_ADDRESS must be a numeric socket address".to_string()
    })?;
    if !address.ip().is_loopback() {
        return Err("EXEC_BIND_ADDRESS must use a loopback address".to_string());
    }
    Ok(address)
}

pub fn api_description() -> Result<ApiDescription<Context>, String> {
    let mut api = ApiDescription::new();
    api.register(sysinfo::get_index)?;
    api.register(auth::post_verify)?;
    api.register(image::get_index)?;
    api.register(image::get_by_id)?;
    api.register(image::delete_by_id)?;
    api.register(image::get_source_index)?;
    api.register(image::post_import_by_id)?;
    api.register(image::get_avail)?;
    api.register(instance::post_provision_index)?;
    api.register(instance::post_validate_create)?;
    api.register(instance::delete_by_id)?;
    api.register(instance::stop_by_id)?;
    api.register(instance::start_by_id)?;
    api.register(instance::info_by_id)?;
    api.register(lifecycle::post_reboot)?;
    api.register(storage::get_pools)?;
    api.register(storage::get_datasets)?;
    api.register(settings::get_by_id)?;
    api.register(settings::preview_by_id)?;
    api.register(settings::update_by_id)?;
    api.register(nictag::get_index)?;
    api.register(get_ping)?;
    api.register(config::get_gz_index)?;
    Ok(api)
}

pub fn require_auth(ctx: &RequestContext<Context>) -> Result<(), HttpError> {
    if ctx.context().token.authorizes(ctx.request.headers()) {
        Ok(())
    } else {
        Err(HttpError::for_status(None, StatusCode::UNAUTHORIZED))
    }
}

pub fn command_error(log: &slog::Logger, error: CommandError) -> HttpError {
    error!(log, "Command runner failed: {}", error);
    match error {
        CommandError::Busy
        | CommandError::Timeout
        | CommandError::OutputLimit => {
            HttpError::for_status(None, StatusCode::SERVICE_UNAVAILABLE)
        }
        CommandError::Io(error) => to_internal_error(error),
        CommandError::InvalidUtf8 => {
            to_internal_error("Invalid command output")
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PathParams {
    id: Uuid,
}

pub async fn exec(
    ctx: &RequestContext<Context>,
    cmd: &str,
    args: &[&str],
    kind: CommandKind,
) -> Result<(String, String), HttpError> {
    let out = ctx
        .context()
        .runner
        .run(&ctx.context().program(cmd), args, None, kind)
        .await
        .map_err(|error| command_error(&ctx.log, error))?;
    if !out.status.success() {
        error!(ctx.log, "Exec failed {}: {}", cmd, out.stderr);
        return Err(HttpError::for_internal_error(out.stderr));
    }
    Ok((out.stdout, out.stderr))
}

pub async fn exec_and_cache(
    ctx: RequestContext<Context>,
    cmd: &str,
    args: &[&str],
) -> Result<Response<Body>, HttpError> {
    let key = format!("{} {:?}", cmd, args);
    let content = match ctx.context().get_cache(&key) {
        Some(cache) => {
            debug!(ctx.log, "Cache hit for \"{key}\"");
            cache
        }
        None => {
            let (stdout, _) = exec(&ctx, cmd, args, CommandKind::Read).await?;
            ctx.context().set_cache(key, stdout.clone());
            stdout
        }
    };
    Response::builder()
        .header("Content-Type", "application/json")
        .body(content.into())
        .map_err(to_internal_error)
}

#[endpoint {
method = GET,
path = "/ping"
}]
pub async fn get_ping(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    empty_ok()
}
