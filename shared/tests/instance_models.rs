/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/.
 */

/*
 * Copyright 2026 MNX Cloud, Inc.
 */

use serde_json::{json, Value};
use smartos_shared::instance::{
    Bhyve, Brand, Builder, Generic, Instance, InstanceView, Joyent,
    JoyentMinimal, HVM, KVM, LX,
};
use uuid::Uuid;

fn generic_fixture() -> Value {
    json!({
        "v": 1,
        "uuid": "00000000-0000-0000-0000-000000000001",
        "alias": "model-regression",
        "state": "running",
        "hvm": false,
        "quota": 7,
        "max_physical_memory": 1536,
        "cpu_shares": 100,
        "firewall_enabled": false,
        "autoboot": true,
        "billing_id": "00000000-0000-0000-0000-000000000002",
        "owner_uuid": "00000000-0000-0000-0000-000000000003",
        "limit_priv": "default",
        "max_lwps": 2000,
        "max_swap": 3072,
        "zfs_filesystem": "zones/00000000-0000-0000-0000-000000000001",
        "zfs_io_priority": 100,
        "zonepath": "/zones/00000000-0000-0000-0000-000000000001",
        "create_timestamp": "2026-01-01T00:00:00.000Z",
        "last_modified": "2026-01-02T00:00:00.000Z",
        "platform_buildstamp": "20260101T000000Z",
        "nics": [{"primary": true, "ips": ["192.0.2.10/24"]}],
        "cpu_cap": 150
    })
}

fn native_fixture() -> Value {
    let mut value = generic_fixture();
    value["image_uuid"] = json!("00000000-0000-0000-0000-00000000000b");
    value["tmpfs"] = json!(768);
    value["kernel_version"] = json!("4.4.0");
    value
}

fn hvm_fixture() -> Value {
    let mut value = generic_fixture();
    value["hvm"] = json!(true);
    value["ram"] = json!(4096);
    value["vcpus"] = json!(2);
    value["cpu_cap"] = json!(350);
    value["disks"] = json!([{
        "boot": true,
        "image_uuid": "00000000-0000-0000-0000-00000000000b",
        "size": 40960,
        "image_size": 10240
    }]);
    value["com1"] = json!("/dev/zconsole");
    value["com2"] = json!("socket,/tmp/vm.com2");
    value["zlog_mode"] = json!("gt");
    value["zlog_name"] = json!("platform");
    value
}

fn expected_native_view(brand: &str) -> Value {
    json!({
        "uuid": "00000000-0000-0000-0000-000000000001",
        "alias": "model-regression",
        "brand": brand,
        "state": "running",
        "ram": 1536,
        "disk_usage": 7168,
        "hvm": false,
        "image_uuid": "00000000-0000-0000-0000-00000000000b",
        "cpu": 1.5,
        "primary_ip": "192.0.2.10/24"
    })
}

fn expected_hvm_view(brand: &str) -> Value {
    json!({
        "uuid": "00000000-0000-0000-0000-000000000001",
        "alias": "model-regression",
        "brand": brand,
        "state": "running",
        "ram": 4096,
        "disk_usage": 40960,
        "hvm": true,
        "image_uuid": "00000000-0000-0000-0000-00000000000b",
        "cpu": 3.5,
        "primary_ip": "192.0.2.10/24"
    })
}

#[test]
fn boot_image_skips_explicitly_false_disks() {
    let hvm: HVM = serde_json::from_value(json!({"disks": [
        {"boot": false, "image_uuid": "00000000-0000-0000-0000-00000000000a"},
        {"boot": true, "image_uuid": "00000000-0000-0000-0000-00000000000b"}
    ]}))
    .unwrap();

    assert_eq!(hvm.get_boot_image_uuid(), Uuid::from_u128(11));
}

#[test]
fn boot_image_is_nil_when_no_disk_is_explicitly_bootable() {
    let hvm: HVM = serde_json::from_value(json!({"disks": [
        {"boot": false, "image_uuid": "00000000-0000-0000-0000-00000000000a"},
        {"image_uuid": "00000000-0000-0000-0000-00000000000b"}
    ]}))
    .unwrap();

    assert_eq!(hvm.get_boot_image_uuid(), Uuid::nil());
}

#[test]
fn boot_image_does_not_skip_first_boot_disk_without_an_image() {
    let hvm: HVM = serde_json::from_value(json!({"disks": [
        {"boot": true},
        {"boot": true, "image_uuid": "00000000-0000-0000-0000-00000000000b"}
    ]}))
    .unwrap();

    assert_eq!(hvm.get_boot_image_uuid(), Uuid::nil());
}

#[test]
fn disk_allocation_counts_configured_sizes_and_legacy_image_fallback() {
    let hvm: HVM = serde_json::from_value(json!({"disks": [
        {"size": 40960, "image_size": 10240},
        {"size": "20480"},
        {"image_size": 5120}
    ]}))
    .unwrap();

    assert_eq!(hvm.get_disk_usage(), 66560);
    assert_eq!(hvm.disks[0].image_size, 10240);
    assert_eq!(hvm.disks[1].size, Some(20480));
    assert_eq!(hvm.disks[2].size, None);
}

#[test]
fn explicit_zero_disk_size_does_not_fall_back_to_image_size() {
    let hvm: HVM = serde_json::from_value(json!({"disks": [
        {"size": 0, "image_size": 10240}
    ]}))
    .unwrap();

    assert_eq!(hvm.get_disk_usage(), 0);
}

#[test]
fn primary_ip_prefers_explicit_primary_nics_in_original_order() {
    let mut value = generic_fixture();
    value["nics"] = json!([
        {"ips": ["192.0.2.1/24"]},
        {"primary": true, "ips": ["192.0.2.2/24", "2001:db8::2/64"]},
        {"primary": true, "ips": ["192.0.2.3/24"]}
    ]);
    let generic: Generic = serde_json::from_value(value).unwrap();

    assert_eq!(generic.primary_ip().as_deref(), Some("192.0.2.2/24"));
}

#[test]
fn primary_ip_skips_missing_and_empty_primary_addresses_before_fallback() {
    let mut value = generic_fixture();
    value["nics"] = json!([
        {"primary": true},
        {"primary": true, "ips": []},
        {"primary": false, "ips": ["192.0.2.9/24"]},
        {},
        {"ips": []},
        {"ips": ["192.0.2.1/24", "2001:db8::1/64"]},
        {"ips": ["192.0.2.2/24"]}
    ]);
    let generic: Generic = serde_json::from_value(value).unwrap();

    assert_eq!(generic.primary_ip().as_deref(), Some("192.0.2.1/24"));
}

#[test]
fn primary_ip_never_uses_explicitly_nonprimary_nics() {
    let mut value = generic_fixture();
    value["nics"] = json!([
        {"primary": false, "ips": ["192.0.2.9/24"]}
    ]);
    let generic: Generic = serde_json::from_value(value).unwrap();

    assert_eq!(generic.primary_ip(), None);
}

#[test]
fn other_brand_parses_as_other() {
    assert_eq!("other".parse::<Brand>().unwrap(), Brand::Other);
}

#[test]
fn unknown_brand_remains_an_error() {
    assert!("not-a-brand".parse::<Brand>().is_err());
}

#[test]
fn kvm_view_preserves_allocation_and_identity() {
    let mut value = hvm_fixture();
    value["vcpus"] = json!(4);
    let kvm: KVM = serde_json::from_value(value).unwrap();
    let view = InstanceView::from(kvm);
    let mut expected = expected_hvm_view("kvm");
    expected["cpu"] = json!(4.0);

    assert_eq!(serde_json::to_value(view).unwrap(), expected);
}

#[test]
fn bhyve_view_preserves_allocation_and_identity() {
    let bhyve: Bhyve = serde_json::from_value(hvm_fixture()).unwrap();
    let view = InstanceView::from(bhyve);

    assert_eq!(serde_json::to_value(view).unwrap(), expected_hvm_view("bhyve"));
}

#[test]
fn builder_view_preserves_allocation_and_identity() {
    let builder: Builder = serde_json::from_value(native_fixture()).unwrap();
    let view = InstanceView::from(builder);

    assert_eq!(
        serde_json::to_value(view).unwrap(),
        expected_native_view("builder")
    );
}

#[test]
fn joyent_minimal_view_preserves_allocation_and_identity() {
    let joyent: JoyentMinimal =
        serde_json::from_value(native_fixture()).unwrap();
    let view = InstanceView::from(joyent);

    assert_eq!(
        serde_json::to_value(view).unwrap(),
        expected_native_view("joyent-minimal")
    );
}

#[test]
fn joyent_view_preserves_allocation_and_identity() {
    let joyent: Joyent = serde_json::from_value(native_fixture()).unwrap();
    let view = InstanceView::from(joyent);

    assert_eq!(
        serde_json::to_value(view).unwrap(),
        expected_native_view("joyent")
    );
}

#[test]
fn lx_view_preserves_allocation_and_identity() {
    let lx: LX = serde_json::from_value(native_fixture()).unwrap();
    let view = InstanceView::from(lx);

    assert_eq!(serde_json::to_value(view).unwrap(), expected_native_view("lx"));
}

#[test]
fn instance_view_dispatch_preserves_each_brands_allocation_and_identity() {
    for (brand, mut value, expected) in [
        ("kvm", hvm_fixture(), expected_hvm_view("kvm")),
        ("bhyve", hvm_fixture(), expected_hvm_view("bhyve")),
        ("builder", native_fixture(), expected_native_view("builder")),
        (
            "joyent-minimal",
            native_fixture(),
            expected_native_view("joyent-minimal"),
        ),
        ("joyent", native_fixture(), expected_native_view("joyent")),
        ("lx", native_fixture(), expected_native_view("lx")),
    ] {
        value["brand"] = json!(brand);
        let instance: Instance = serde_json::from_value(value).unwrap();
        let view = InstanceView::from(instance);

        assert_eq!(serde_json::to_value(view).unwrap(), expected, "{brand}");
    }
}
