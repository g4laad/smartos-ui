/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

#[macro_use]
extern crate slog;

use smartos_shared::config::Config;
use smartos_shared::executor_auth::ExecutorToken;
use smartos_ui_executor::endpoints::{self, Context};

use dropshot::{
    ConfigDropshot, ConfigLogging, HandlerTaskMode, HttpServerStarter,
};

#[tokio::main]
async fn main() -> Result<(), String> {
    let name = option_env!("CARGO_PKG_NAME").unwrap_or("?");
    let version = option_env!("CARGO_PKG_VERSION").unwrap_or("v?");
    let config = Config::new(name);
    let bind_address = endpoints::loopback_address(&config.exec_bind_address)?;
    let token =
        ExecutorToken::read(std::path::Path::new(&config.exec_auth_file))
            .map_err(|error| {
                format!("Failed to load executor credential: {}", error)
            })?;

    let config_logging = ConfigLogging::File {
        level: dropshot::ConfigLoggingLevel::Debug,
        path: config.log_file.clone().into(),
        if_exists: dropshot::ConfigLoggingIfExists::Append,
    };

    let log = config_logging
        .to_logger(name)
        .map_err(|error| format!("Failed to create logger: {}", error))?;

    let api = endpoints::api_description()?;

    info!(log, "{} v{}", name, version);

    let server = HttpServerStarter::new(
        &ConfigDropshot {
            bind_address,
            request_body_max_bytes: config.request_body_max_bytes,
            default_handler_task_mode: HandlerTaskMode::Detached,
        },
        api,
        Context::new(config, token),
        &log,
    )
    .map_err(|error| format!("failed to start server: {}", error))?
    .start();

    server.await
}
