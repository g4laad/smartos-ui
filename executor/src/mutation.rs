/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 *
 * Copyright 2026 MNX Cloud, Inc.
 */

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use dropshot::HttpError;
use hyper::StatusCode;
use uuid::Uuid;

/// Non-queuing ownership of mutations issued through this executor.
#[derive(Clone, Default)]
pub struct MutationSet(Arc<Mutex<HashSet<Uuid>>>);

impl MutationSet {
    pub fn acquire(&self, id: Uuid) -> Result<MutationGuard, HttpError> {
        let mut active = self.0.lock().map_err(|_| {
            HttpError::for_internal_error("VM mutation lock poisoned".into())
        })?;
        if !active.insert(id) {
            return Err(HttpError::for_client_error(
                None,
                StatusCode::CONFLICT,
                "Another operation is already changing this VM".into(),
            ));
        }
        Ok(MutationGuard { active: Arc::clone(&self.0), id })
    }
}

/// Keep alive through validation, mutation and the final native state read.
pub struct MutationGuard {
    active: Arc<Mutex<HashSet<Uuid>>>,
    id: Uuid,
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            active.remove(&self.id);
        }
    }
}
