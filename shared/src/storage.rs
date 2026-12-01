/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use serde::{Deserialize, Serialize};

/// One imported pool. Unavailable native capacity values remain absent.
#[derive(Debug, Deserialize, Serialize)]
pub struct Pool {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub allocated_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub health: String,
}

/// A UTF-8 diagnostic excerpt, with explicit loss reporting.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct StorageText {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PoolDiagnostics {
    pub stdout: StorageText,
    pub stderr: StorageText,
    pub error: Option<String>,
}

/// Fresh, read-only pool observations. Capacity and status can fail independently.
#[derive(Debug, Deserialize, Serialize)]
pub struct PoolReport {
    /// UTC RFC 3339 time at which this collection began, not an atomic snapshot.
    pub sampled_at: String,
    pub pools: Vec<Pool>,
    pub capacity_error: Option<String>,
    pub capacity_stderr: StorageText,
    pub diagnostics: PoolDiagnostics,
}

/// A native byte property, preserving the difference between none and unknown.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq,
)]
#[serde(tag = "state", content = "bytes", rename_all = "snake_case")]
pub enum DatasetValue {
    Bytes(u64),
    None,
    #[default]
    Unavailable,
}

impl std::fmt::Display for DatasetValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => write!(formatter, "{bytes} bytes"),
            Self::None => formatter.write_str("None"),
            Self::Unavailable => formatter.write_str("Unavailable"),
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct DatasetUsage {
    pub used: DatasetValue,
    pub available: DatasetValue,
    pub referenced: DatasetValue,
    pub logicalused: DatasetValue,
    pub logicalreferenced: DatasetValue,
    pub quota: DatasetValue,
    pub refquota: DatasetValue,
    pub reservation: DatasetValue,
    pub refreservation: DatasetValue,
    pub usedbysnapshots: DatasetValue,
    pub usedbydataset: DatasetValue,
    pub usedbychildren: DatasetValue,
    pub usedbyrefreservation: DatasetValue,
    pub volsize: DatasetValue,
}

impl DatasetUsage {
    pub fn values(&self) -> [(&'static str, DatasetValue); 14] {
        [
            ("ZFS-accounted used (includes descendants)", self.used),
            ("Available (shared pool / limits)", self.available),
            ("Referenced", self.referenced),
            ("Logical used (includes descendants)", self.logicalused),
            ("Logical referenced", self.logicalreferenced),
            ("Quota (dataset and descendants)", self.quota),
            ("Reference quota (this dataset)", self.refquota),
            ("Reservation", self.reservation),
            ("Reference reservation", self.refreservation),
            ("Used by snapshots", self.usedbysnapshots),
            ("Used by this dataset", self.usedbydataset),
            ("Used by children", self.usedbychildren),
            ("Used by reference reservation", self.usedbyrefreservation),
            ("Volume virtual capacity (not guest usage)", self.volsize),
        ]
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(tag = "state", content = "snapshot", rename_all = "snake_case")]
pub enum DatasetOrigin {
    Snapshot(String),
    None,
    #[default]
    Unavailable,
}

impl std::fmt::Display for DatasetOrigin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Snapshot(snapshot) => formatter.write_str(snapshot),
            Self::None => formatter.write_str("None (not a clone)"),
            Self::Unavailable => formatter.write_str("Unavailable"),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DatasetVm {
    pub uuid: uuid::Uuid,
    pub alias: Option<String>,
    /// The observed native field or path proving the association.
    pub evidence: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Dataset {
    pub name: String,
    pub kind: String,
    pub mountpoint: Option<String>,
    pub origin: DatasetOrigin,
    pub usage: DatasetUsage,
    pub vms: Vec<DatasetVm>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DatasetReport {
    pub sampled_at: String,
    pub datasets: Vec<Dataset>,
    pub inventory_error: Option<String>,
    pub properties_error: Option<String>,
    pub associations_error: Option<String>,
    pub inventory_stderr: StorageText,
    pub properties_stderr: StorageText,
    pub associations_stderr: StorageText,
}
