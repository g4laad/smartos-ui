/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

use serde_json::{json, Value};
use smartos_shared::image::Image;
use smartos_shared::instance::Brand;
use uuid::Uuid;

fn zvol_image() -> Value {
    json!({
        "manifest": {
            "v": 2,
            "uuid": "00000000-0000-0000-0000-000000000101",
            "name": "image-model-zvol",
            "version": "1.0.0",
            "type": "zvol",
            "os": "linux"
        }
    })
}

fn logger() -> slog::Logger {
    slog::Logger::root(slog::Discard, slog::o!())
}

#[test]
fn required_kvm_brand_rejects_bhyve_for_zvol() {
    let mut value = zvol_image();
    value["manifest"]["requirements"] = json!({ "brand": "kvm" });
    let image: Image = serde_json::from_value(value).unwrap();

    assert!(image.valid_brand(&Brand::KVM));
    assert!(!image.valid_brand(&Brand::Bhyve));
    assert_eq!(image.default_brand(), Brand::KVM);
}

#[test]
fn required_brand_overrides_inconsistent_image_type() {
    let mut value = zvol_image();
    value["manifest"]["requirements"] = json!({ "brand": "joyent" });
    let image: Image = serde_json::from_value(value).unwrap();

    assert!(image.valid_brand(&Brand::Joyent));
    assert!(!image.valid_brand(&Brand::Bhyve));
    assert!(!image.valid_brand(&Brand::KVM));
}

#[test]
fn zvol_without_requirements_allows_both_hvm_brands() {
    let image: Image = serde_json::from_value(zvol_image()).unwrap();

    assert!(image.valid_brand(&Brand::KVM));
    assert!(image.valid_brand(&Brand::Bhyve));
    assert!(!image.valid_brand(&Brand::Joyent));
}

#[test]
fn requirements_without_brand_keep_image_type_compatibility() {
    let mut value = zvol_image();
    value["manifest"]["requirements"] = json!({});
    let image: Image = serde_json::from_value(value).unwrap();

    assert!(image.valid_brand(&Brand::KVM));
    assert!(image.valid_brand(&Brand::Bhyve));
    assert!(!image.valid_brand(&Brand::Joyent));
}

#[test]
fn invalid_list_envelopes_return_errors() {
    let log = logger();
    for input in ["not json", "[{}", "{}", "null", "\"images\""] {
        assert!(
            Image::deserialize_list(input, &log).is_err(),
            "accepted invalid image-list envelope: {input}"
        );
    }
}

#[test]
fn mixed_image_list_skips_invalid_images_and_preserves_uuid_order() {
    let list = json!([
        null,
        zvol_image(),
        { "manifest": { "v": 2, "uuid": "not-a-uuid" } },
        "invalid image",
        {
            "manifest": {
                "v": 2,
                "uuid": "00000000-0000-0000-0000-000000000102",
                "name": "image-model-zone",
                "version": "2.0.0",
                "type": "zone-dataset",
                "os": "smartos"
            }
        },
        {}
    ]);

    let images = Image::deserialize_list(&list.to_string(), &logger()).unwrap();
    let uuids: Vec<_> =
        images.iter().map(|image| image.manifest.uuid).collect();
    assert_eq!(
        uuids,
        vec![
            Uuid::parse_str("00000000-0000-0000-0000-000000000101").unwrap(),
            Uuid::parse_str("00000000-0000-0000-0000-000000000102").unwrap(),
        ]
    );
}

#[test]
fn empty_image_list_is_successful() {
    let images = Image::deserialize_list("[]", &logger()).unwrap();

    assert!(images.is_empty());
}
