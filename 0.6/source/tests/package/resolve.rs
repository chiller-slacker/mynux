//! 依赖解析集成测试：最高兼容版本、精确版本、传递依赖、缺版本/冲突/闭环负测。
mod common;

use common::*;
use mynux_package::{LocalRegistry, PackageError, ProjectManifest};
use std::collections::BTreeMap;

fn deps(map: &[(&str, &str)]) -> BTreeMap<String, String> {
    map.iter()
        .map(|(n, r)| (n.to_string(), r.to_string()))
        .collect()
}

#[test]
fn highest_compatible_version_is_selected() {
    let root = tmp_dir("resolve-highest");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "x", "1.0.0", &[], &[("lib/x.mynux", b"v1.0.0")]);
    publish(&reg, "x", "1.1.0", &[], &[("lib/x.mynux", b"v1.1.0")]);
    publish(&reg, "x", "2.0.0", &[], &[("lib/x.mynux", b"v2.0.0")]);

    let registry = LocalRegistry::open(&root.join("registry")).unwrap();
    let resolution = resolve_helper(&registry, deps(&[("x", "^1.0.0")]));
    let by_name = resolution.by_name();
    let x = by_name.get("x").unwrap();
    assert_eq!(x.version, "1.1.0");
}

#[test]
fn exact_version_is_selected() {
    let root = tmp_dir("resolve-exact");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "x", "1.0.0", &[], &[("lib/x.mynux", b"a")]);
    publish(&reg, "x", "1.1.0", &[], &[("lib/x.mynux", b"b")]);

    let registry = LocalRegistry::open(&root.join("registry")).unwrap();
    let resolution = resolve_helper(&registry, deps(&[("x", "=1.0.0")]));
    let by_name = resolution.by_name();
    assert_eq!(by_name.get("x").unwrap().version, "1.0.0");
}

#[test]
fn transitive_dependency_is_resolved() {
    let root = tmp_dir("resolve-transitive");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "b", "0.9.0", &[], &[("lib/b.mynux", b"b0.9.0")]);
    publish(&reg, "b", "0.9.1", &[], &[("lib/b.mynux", b"b0.9.1")]);
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^0.9.0")],
        &[("lib/a.mynux", b"a1.0.0")],
    );

    let registry = LocalRegistry::open(&root.join("registry")).unwrap();
    let resolution = resolve_helper(&registry, deps(&[("a", "^1.0.0")]));
    let by_name = resolution.by_name();
    assert_eq!(by_name.get("a").unwrap().version, "1.0.0");
    assert_eq!(by_name.get("b").unwrap().version, "0.9.1");
}

#[test]
fn missing_package_is_reported() {
    let root = tmp_dir("resolve-missing");
    publisher(&root.join("registry"));
    let registry = LocalRegistry::open(&root.join("registry")).unwrap();
    let err = resolve_helper_result(&registry, deps(&[("nope", "^1.0.0")])).unwrap_err();
    match err {
        PackageError::MissingPackage { name, .. } => assert_eq!(name, "nope"),
        other => panic!("期望 MissingPackage，得到 {:?}", other),
    }
}

#[test]
fn conflict_is_reported() {
    // 根直接要求 b ^0.9.0，而 a 要求 b ^1.0.0；无共同兼容版本。
    let root = tmp_dir("resolve-conflict");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "b", "0.9.1", &[], &[("lib/b.mynux", b"b0.9.1")]);
    publish(&reg, "b", "1.0.0", &[], &[("lib/b.mynux", b"b1.0.0")]);
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", "^1.0.0")],
        &[("lib/a.mynux", b"a")],
    );

    let registry = LocalRegistry::open(&root.join("registry")).unwrap();
    let err =
        resolve_helper_result(&registry, deps(&[("a", "^1.0.0"), ("b", "^0.9.0")])).unwrap_err();
    match err {
        PackageError::Conflict { name, .. } => assert_eq!(name, "b"),
        other => panic!("期望 Conflict，得到 {:?}", other),
    }
}

#[test]
fn cycle_is_reported() {
    let root = tmp_dir("resolve-cycle");
    let reg = publisher(&root.join("registry"));
    publish(
        &reg,
        "x",
        "1.0.0",
        &[("y", "^1.0.0")],
        &[("lib/x.mynux", b"x")],
    );
    publish(
        &reg,
        "y",
        "1.0.0",
        &[("x", "^1.0.0")],
        &[("lib/y.mynux", b"y")],
    );

    let registry = LocalRegistry::open(&root.join("registry")).unwrap();
    let err = resolve_helper_result(&registry, deps(&[("x", "^1.0.0")])).unwrap_err();
    match err {
        PackageError::Cycle { path } => {
            assert_eq!(
                path,
                vec!["x".to_string(), "y".to_string(), "x".to_string()]
            );
        }
        other => panic!("期望 Cycle，得到 {:?}", other),
    }
}

#[test]
fn coalescing_picks_common_compatible_version() {
    // 首访宽松约束会选最高版，但合流后存在共同兼容版本：不得误报冲突。
    // B 1.0.0/1.1.0/1.2.0；A 要求 B >=1.0.0，C 要求 B <1.2.0；共同解为 1.1.0。
    let root = tmp_dir("resolve-coalesce");
    let reg = publisher(&root.join("registry"));
    publish(&reg, "b", "1.0.0", &[], &[("lib/b.mynux", b"b1.0.0")]);
    publish(&reg, "b", "1.1.0", &[], &[("lib/b.mynux", b"b1.1.0")]);
    publish(&reg, "b", "1.2.0", &[], &[("lib/b.mynux", b"b1.2.0")]);
    publish(
        &reg,
        "a",
        "1.0.0",
        &[("b", ">=1.0.0")],
        &[("lib/a.mynux", b"a")],
    );
    publish(
        &reg,
        "c",
        "1.0.0",
        &[("b", "<1.2.0")],
        &[("lib/c.mynux", b"c")],
    );

    let registry = LocalRegistry::open(&root.join("registry")).unwrap();
    let resolution = resolve_helper(&registry, deps(&[("a", "^1.0.0"), ("c", "^1.0.0")]));
    let by_name = resolution.by_name();
    assert_eq!(by_name.get("a").unwrap().version, "1.0.0");
    assert_eq!(by_name.get("c").unwrap().version, "1.0.0");
    assert_eq!(by_name.get("b").unwrap().version, "1.1.0");
}

#[test]
fn manifest_roundtrips() {
    let root = tmp_dir("manifest-roundtrip");
    let mut manifest = ProjectManifest::new("my-app", "0.2.1");
    manifest.add_dependency("a", "^1.0.0");
    manifest.add_dependency("b", "~1.2");
    let path = root.join("mynux-package.json");
    manifest.to_path(&path).unwrap();
    let loaded = ProjectManifest::from_path(&path).unwrap();
    assert_eq!(manifest, loaded);
}

fn resolve_helper(
    registry: &LocalRegistry,
    deps: BTreeMap<String, String>,
) -> mynux_package::Resolution {
    resolve_helper_result(registry, deps).unwrap()
}

fn resolve_helper_result(
    registry: &LocalRegistry,
    deps: BTreeMap<String, String>,
) -> Result<mynux_package::Resolution, PackageError> {
    mynux_package::resolve(registry, &deps, None)
}
