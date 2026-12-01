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
use serde::Deserialize;
use smartos_shared::http_server::to_internal_error;
use smartos_shared::storage::{
    Dataset, DatasetOrigin, DatasetReport, DatasetUsage, DatasetValue,
    DatasetVm,
};
use smartos_shared::storage::{Pool, PoolDiagnostics, PoolReport, StorageText};
use std::collections::HashMap;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use uuid::Uuid;

const DIAGNOSTIC_BYTES: usize = 64 * 1024;
const DATASET_PROPERTIES: &str = "used,available,referenced,quota,refquota,reservation,refreservation,usedbysnapshots,usedbydataset,usedbychildren,usedbyrefreservation,volsize,origin,mountpoint";
const LOGICAL_PROPERTIES: &str = "logicalused,logicalreferenced";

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

fn parse_datasets(output: &str) -> Result<Vec<Dataset>, String> {
    output
        .lines()
        .filter(|line| !line.is_empty())
        .enumerate()
        .map(|(index, line)| {
            let Some((name, kind)) = line.split_once('\t') else {
                return Err(format!(
                    "Invalid zfs list columns on line {}",
                    index + 1
                ));
            };
            if name.is_empty() || !matches!(kind, "filesystem" | "volume") {
                return Err(format!(
                    "Invalid zfs list columns on line {}",
                    index + 1
                ));
            }
            Ok(Dataset {
                name: name.to_owned(),
                kind: kind.to_owned(),
                mountpoint: None,
                origin: DatasetOrigin::Unavailable,
                usage: DatasetUsage::default(),
                vms: Vec::new(),
            })
        })
        .collect()
}

fn dataset_value(value: &str) -> Result<DatasetValue, ()> {
    match value {
        "-" => Ok(DatasetValue::Unavailable),
        "none" => Ok(DatasetValue::None),
        _ if !value.is_empty()
            && value.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            value.parse().map(DatasetValue::Bytes).map_err(|_| ())
        }
        _ => Err(()),
    }
}

fn apply_properties(datasets: &mut [Dataset], output: &str) -> Option<String> {
    let indices: HashMap<_, _> = datasets
        .iter()
        .enumerate()
        .map(|(index, dataset)| (dataset.name.clone(), index))
        .collect();
    let mut error = None;
    for line in output.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(name), Some(property), Some(value)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some(index) = indices.get(name) else { continue };
        let dataset = &mut datasets[*index];
        match property {
            "origin" => {
                dataset.origin = match value {
                    "-" => DatasetOrigin::None,
                    "" => DatasetOrigin::Unavailable,
                    snapshot => DatasetOrigin::Snapshot(snapshot.to_owned()),
                };
                continue;
            }
            "mountpoint" => {
                if value.starts_with('/') {
                    dataset.mountpoint = Some(value.to_owned());
                }
                continue;
            }
            _ => {}
        }
        let destination = match property {
            "used" => &mut dataset.usage.used,
            "available" => &mut dataset.usage.available,
            "referenced" => &mut dataset.usage.referenced,
            "logicalused" => &mut dataset.usage.logicalused,
            "logicalreferenced" => &mut dataset.usage.logicalreferenced,
            "quota" => &mut dataset.usage.quota,
            "refquota" => &mut dataset.usage.refquota,
            "reservation" => &mut dataset.usage.reservation,
            "refreservation" => &mut dataset.usage.refreservation,
            "usedbysnapshots" => &mut dataset.usage.usedbysnapshots,
            "usedbydataset" => &mut dataset.usage.usedbydataset,
            "usedbychildren" => &mut dataset.usage.usedbychildren,
            "usedbyrefreservation" => &mut dataset.usage.usedbyrefreservation,
            "volsize" => &mut dataset.usage.volsize,
            // User properties and unrelated native properties never leave the executor.
            _ => continue,
        };
        match dataset_value(value) {
            Ok(value) => *destination = value,
            Err(()) => {
                *destination = DatasetValue::Unavailable;
                if error.is_none() {
                    error = Some(format!("Invalid native byte value for {property}; affected values are unavailable"));
                }
            }
        }
    }
    error
}

#[derive(Deserialize)]
struct NativeStorageVm {
    uuid: Uuid,
    alias: Option<String>,
    zfs_filesystem: Option<String>,
    zonepath: Option<String>,
    #[serde(default)]
    datasets: Vec<String>,
    #[serde(default)]
    disks: Vec<NativeStorageDisk>,
    #[serde(default)]
    filesystems: Vec<NativeStorageFilesystem>,
}

#[derive(Deserialize)]
struct NativeStorageDisk {
    path: Option<String>,
    zfs_filesystem: Option<String>,
}

#[derive(Deserialize)]
struct NativeStorageFilesystem {
    source: Option<String>,
}

fn path_contains(parent: &str, path: &str) -> bool {
    path == parent
        || path
            .strip_prefix(parent)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn associate_dataset(
    datasets: &mut [Dataset],
    vm: &NativeStorageVm,
    name: &str,
    evidence: &str,
    descendants: bool,
) {
    for dataset in datasets {
        if dataset.name == name
            || (descendants && path_contains(name, &dataset.name))
        {
            dataset.vms.push(DatasetVm {
                uuid: vm.uuid,
                alias: vm.alias.clone(),
                evidence: if dataset.name == name {
                    evidence.to_owned()
                } else {
                    format!("{evidence} (descendant)")
                },
            });
        }
    }
}

fn associate_path(
    datasets: &mut [Dataset],
    vm: &NativeStorageVm,
    path: &str,
    field: &str,
) {
    if let Some(name) = path
        .strip_prefix("/dev/zvol/rdsk/")
        .or_else(|| path.strip_prefix("/dev/zvol/dsk/"))
    {
        associate_dataset(
            datasets,
            vm,
            name,
            &format!("{field}: {path}"),
            false,
        );
        return;
    }
    if !path.starts_with('/') || path.starts_with("/dev/") {
        return;
    }
    // A file-backed disk or zonepath belongs to the most specific observed mount.
    let index = datasets
        .iter()
        .enumerate()
        .filter_map(|(index, dataset)| {
            let mountpoint =
                dataset.mountpoint.as_deref()?.trim_end_matches('/');
            if mountpoint.is_empty() || path_contains(mountpoint, path) {
                Some((index, mountpoint.len()))
            } else {
                None
            }
        })
        .max_by_key(|(_, length)| *length)
        .map(|(index, _)| index);
    if let Some(index) = index {
        datasets[index].vms.push(DatasetVm {
            uuid: vm.uuid,
            alias: vm.alias.clone(),
            evidence: format!("{field}: {path} (observed mountpoint)"),
        });
    }
}

fn associate_vms(datasets: &mut [Dataset], output: &str) -> Result<(), String> {
    let vms: Vec<NativeStorageVm> = serde_json::from_str(output)
        .map_err(|_| "Invalid native VM storage inventory".to_owned())?;
    for vm in &vms {
        if let Some(name) = vm.zfs_filesystem.as_deref() {
            associate_dataset(
                datasets,
                vm,
                name,
                &format!("zfs_filesystem: {name}"),
                true,
            );
        }
        if let Some(path) = vm.zonepath.as_deref() {
            associate_path(datasets, vm, path, "zonepath");
        }
        for name in &vm.datasets {
            associate_dataset(
                datasets,
                vm,
                name,
                &format!("delegated dataset: {name}"),
                true,
            );
        }
        for disk in &vm.disks {
            if let Some(name) = disk.zfs_filesystem.as_deref() {
                associate_dataset(
                    datasets,
                    vm,
                    name,
                    &format!("disk zfs_filesystem: {name}"),
                    false,
                );
            }
            if let Some(path) = disk.path.as_deref() {
                associate_path(datasets, vm, path, "disk path");
            }
        }
        for filesystem in &vm.filesystems {
            if let Some(path) = filesystem.source.as_deref() {
                associate_path(datasets, vm, path, "filesystem source");
            }
        }
    }
    Ok(())
}

async fn dataset_command(
    ctx: &RequestContext<Context>,
    program: &str,
    args: &[&str],
) -> Result<CommandOutput, String> {
    ctx.context()
        .runner
        .run(&ctx.context().program(program), args, None, CommandKind::Read)
        .await
        .map_err(|error| error.to_string())
}

fn dataset_output(
    result: Result<CommandOutput, String>,
    label: &str,
    stderr: &mut StorageText,
) -> Result<String, String> {
    let output = result?;
    *stderr = bounded_text(output.stderr);
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("{label} failed ({})", output.status))
    }
}

#[endpoint {
method = GET,
path = "/storage/datasets",
}]
pub async fn get_datasets(
    ctx: RequestContext<Context>,
) -> Result<Response<Body>, HttpError> {
    require_auth(&ctx)?;
    let sampled_at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(to_internal_error)?;
    let (inventory, properties, logical, vms) = tokio::join!(
        dataset_command(
            &ctx,
            "zfs",
            &["list", "-Hp", "-t", "filesystem,volume", "-o", "name,type"]
        ),
        dataset_command(
            &ctx,
            "zfs",
            &[
                "get",
                "-Hp",
                "-o",
                "name,property,value",
                "-t",
                "filesystem,volume",
                DATASET_PROPERTIES
            ]
        ),
        // Optional logical accounting fails independently on older platforms.
        // Never request user-defined properties: their values are arbitrary text.
        dataset_command(
            &ctx,
            "zfs",
            &[
                "get",
                "-Hp",
                "-o",
                "name,property,value",
                "-t",
                "filesystem,volume",
                LOGICAL_PROPERTIES
            ]
        ),
        dataset_command(
            &ctx,
            "vmadm",
            &[
                "lookup",
                "-j",
                "-o",
                "uuid,alias,zfs_filesystem,zonepath,datasets,disks,filesystems"
            ]
        )
    );
    let mut report = DatasetReport {
        sampled_at,
        datasets: Vec::new(),
        inventory_error: None,
        properties_error: None,
        associations_error: None,
        inventory_stderr: StorageText::default(),
        properties_stderr: StorageText::default(),
        associations_stderr: StorageText::default(),
    };
    match dataset_output(inventory, "zfs list", &mut report.inventory_stderr)
        .and_then(|output| parse_datasets(&output))
    {
        Ok(datasets) => report.datasets = datasets,
        Err(error) => report.inventory_error = Some(error),
    }
    match dataset_output(properties, "zfs get", &mut report.properties_stderr) {
        Ok(output) => {
            report.properties_error =
                apply_properties(&mut report.datasets, &output)
        }
        Err(error) => report.properties_error = Some(error),
    }
    let mut logical_stderr = StorageText::default();
    let logical_error = match dataset_output(
        logical,
        "zfs get logical accounting",
        &mut logical_stderr,
    ) {
        Ok(output) => apply_properties(&mut report.datasets, &output),
        Err(error) => Some(error),
    };
    if let Some(error) = logical_error {
        match report.properties_error.as_mut() {
            Some(existing) => {
                existing.push_str("; ");
                existing.push_str(&error);
            }
            None => report.properties_error = Some(error),
        }
    }
    let truncated =
        report.properties_stderr.truncated || logical_stderr.truncated;
    report.properties_stderr.text.push_str(&logical_stderr.text);
    report.properties_stderr = bounded_text(report.properties_stderr.text);
    report.properties_stderr.truncated |= truncated;
    match dataset_output(vms, "vmadm lookup", &mut report.associations_stderr) {
        Ok(output) => {
            if let Err(error) = associate_vms(&mut report.datasets, &output) {
                report.associations_error = Some(error);
            }
        }
        Err(error) => report.associations_error = Some(error),
    }
    Response::builder()
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .body(serde_json::to_string(&report).map_err(to_internal_error)?.into())
        .map_err(to_internal_error)
}
