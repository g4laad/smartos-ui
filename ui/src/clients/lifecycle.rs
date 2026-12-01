/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use smartos_shared::lifecycle::RebootResult;
use uuid::Uuid;

use super::ExecutorClient;

impl ExecutorClient {
    pub async fn reboot_instance(
        &self,
        id: &Uuid,
    ) -> Result<RebootResult, String> {
        let response = self
            .post(&format!("instance/{id}/reboot"))
            .timeout(self.timeouts.mutate + self.timeouts.read * 2)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            #[derive(serde::Deserialize)]
            struct Failure {
                message: String,
            }
            let failure: Failure = response
                .json()
                .await
                .map_err(|_| format!("Executor returned {status}"))?;
            return Err(failure.message);
        }
        response.json().await.map_err(|error| error.to_string())
    }
}
