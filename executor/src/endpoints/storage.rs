/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use crate::command::{CommandKind, CommandOutput};
use crate::endpoints::{require_auth, Context};

use dropshot::{endpoint, HttpError, RequestContext};
use hyper::{Body, Response};
use smartos_shared::http_server::to_internal_error;
use smartos_shared::storage::{Pool, PoolDiagnostics, PoolReport, StorageText};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

const DIAGNOSTIC_BYTES: usize = 64 * 1024;

fn bounded_text(mut text: String) -> StorageText {
    let truncated = text.len() > DIAGNOSTIC_BYTES;
    if truncated {
        let mut end = DIAGNOSTIC_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    StorageText { text, truncated }
}

fn parse_pools(output: &str) -> Result<Vec<Pool>, String> {
    let mut pools = Vec::new();
    for (index, line) in output.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let mut next = || {
            fields.next().filter(|value| !value.is_empty()).ok_or_else(|| {
                format!("Invalid zpool list columns on line {}", index + 1)
            })
        };
        let name = next()?.to_owned();
        let size_bytes = parse_bytes(next()?, index)?;
        let allocated_bytes = parse_bytes(next()?, index)?;
        let free_bytes = parse_bytes(next()?, index)?;
        let health = next()?.to_owned();
        if fields.next().is_some() {
            return Err(format!(
                "Invalid zpool list columns on line {}",
                index + 1
            ));
        }
        pools.push(Pool {
            name,
            size_bytes,
            allocated_bytes,
            free_bytes,
            health,
        });
    }
    Ok(pools)
}

fn parse_bytes(value: &str, index: usize) -> Result<Option<u64>, String> {
    if value == "-" {
        return Ok(None);
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "Invalid zpool byte capacity on line {}",
            index + 1
        ));
    }
    value.parse().map(Some).map_err(|_| {
        format!("Invalid zpool byte capacity on line {}", index + 1)
    })
}

async fn read_zpool(
    ctx: &RequestContext<Context>,
    args: &[&str],
) -> Result<CommandOutput, String> {
    ctx.context()
        .runner
        .run(&ctx.context().program("zpool"), args, None, CommandKind::Read)
        .await
        .map_err(|error| error.to_string())
}

#[endpoint {
method = GET,
path = "/storage/pools",
}]
pub async fn get_pools(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let sampled_at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(to_internal_error)?;
    // Fixed all-pool reads run together within the runner's read deadline.
    let (capacity, status) = tokio::join!(
        read_zpool(&ctx, &["list", "-Hp", "-o", "name,size,alloc,free,health"]),
        read_zpool(&ctx, &["status", "-v"])
    );
    let mut report = PoolReport {
        sampled_at,
        pools: Vec::new(),
        capacity_error: None,
        capacity_stderr: StorageText::default(),
        diagnostics: PoolDiagnostics {
            stdout: StorageText::default(),
            stderr: StorageText::default(),
            error: None,
        },
    };
    match capacity {
        Ok(output) => {
            report.capacity_stderr = bounded_text(output.stderr);
            if output.status.success() {
                match parse_pools(&output.stdout) {
                    Ok(pools) => report.pools = pools,
                    Err(error) => report.capacity_error = Some(error),
                }
            } else {
                report.capacity_error =
                    Some(format!("zpool list failed ({})", output.status));
            }
        }
        Err(error) => report.capacity_error = Some(error),
    }
    match status {
        Ok(output) => {
            report.diagnostics.stdout = bounded_text(output.stdout);
            report.diagnostics.stderr = bounded_text(output.stderr);
            if !output.status.success() {
                report.diagnostics.error =
                    Some(format!("zpool status failed ({})", output.status));
            }
        }
        Err(error) => report.diagnostics.error = Some(error),
    }
    Response::builder()
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .body(serde_json::to_string(&report).map_err(to_internal_error)?.into())
        .map_err(to_internal_error)
}
