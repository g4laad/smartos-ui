/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use smartos_shared::storage::{DatasetReport, PoolReport};

impl super::ExecutorClient {
    pub async fn get_pools(&self) -> Result<PoolReport, reqwest::Error> {
        self.get("storage/pools").send().await?.error_for_status()?.json().await
    }

    pub async fn get_datasets(&self) -> Result<DatasetReport, reqwest::Error> {
        self.get("storage/datasets")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }
}
