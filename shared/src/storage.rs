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
