//! 依赖图解析：传递依赖、最高兼容版本选择、冲突与闭环检测。
//!
//! 两阶段合流：
//! 1. **约束收集**：从根依赖沿依赖闭包 DFS，把每个包收到的全部约束汇总起来，
//!    期间检测闭环；不在收集阶段钉定版本。
//! 2. **版本选择**：对每个包，在收集到的全部约束下过滤候选版本，锁定版本优先，
//!    否则取最高兼容版本。
//!
//! 这样避免了“首访选高版本、后续到达更紧约束即误报冲突”的问题：只有在全部约束
//! 合流后仍无共同兼容版本，才判定为 `Conflict`。
//!
//! 错误分类：注册表完全无版本 → `MissingPackage`；有版本但无共同兼容 → `Conflict`；
//! 依赖闭环 → `Cycle`。

use crate::error::{PackageError, PackageResult};
use crate::lockfile::{LockedPackage, Lockfile};
use crate::manifest::PackageMetadata;
use crate::registry::RegistrySource;
use crate::version::{parse_req, parse_version};
use std::collections::{BTreeMap, BTreeSet};

/// 解析结果：全部被选中的包（含根依赖的传递依赖）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub packages: Vec<PackageMetadata>,
}

impl Resolution {
    /// 按包名索引。
    pub fn by_name(&self) -> BTreeMap<String, &PackageMetadata> {
        self.packages.iter().map(|p| (p.name.clone(), p)).collect()
    }
}

/// 执行依赖解析。
pub fn resolve(
    registry: &dyn RegistrySource,
    deps: &BTreeMap<String, String>,
    locked: Option<&Lockfile>,
) -> PackageResult<Resolution> {
    let locked_map: BTreeMap<String, LockedPackage> = match locked {
        Some(l) => l.by_name(),
        None => BTreeMap::new(),
    };

    // 阶段 1：收集全部约束与可达闭包。
    let mut collected: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut discovered: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = Vec::new();

    let mut root_names: Vec<&String> = deps.keys().collect();
    root_names.sort();
    for name in root_names {
        discover(
            registry,
            name,
            &deps[name.as_str()],
            &mut collected,
            &mut discovered,
            &mut stack,
        )?;
    }

    // 阶段 2：在合流后的全部约束下选择版本。
    let mut chosen: BTreeMap<String, PackageMetadata> = BTreeMap::new();
    for name in collected.keys() {
        let versions = registry.list_versions(name)?;
        let mut matching: Vec<PackageMetadata> = versions
            .into_iter()
            .filter(|m| satisfies_all(m, &collected[name]))
            .collect();
        if matching.is_empty() {
            return Err(classify_no_candidate(registry, name, &collected[name]));
        }
        matching.reverse(); // 注册表返回升序，反转为最高在前

        let picked = if let Some(lock) = locked_map.get(name) {
            match matching.iter().position(|m| m.version == lock.version) {
                Some(pos) => matching.remove(pos),
                None => matching.swap_remove(0),
            }
        } else {
            matching.swap_remove(0)
        };
        chosen.insert(name.clone(), picked);
    }

    let mut packages: Vec<PackageMetadata> = chosen.into_values().collect();
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Resolution { packages })
}

/// DFS 收集可达包与其全部约束；检测闭环。
fn discover(
    registry: &dyn RegistrySource,
    name: &str,
    req: &str,
    collected: &mut BTreeMap<String, Vec<String>>,
    discovered: &mut BTreeSet<String>,
    stack: &mut Vec<String>,
) -> PackageResult<()> {
    if stack.iter().any(|s| s == name) {
        let mut path = stack.clone();
        path.push(name.to_string());
        return Err(PackageError::Cycle { path });
    }

    collected
        .entry(name.to_string())
        .or_default()
        .push(req.to_string());

    if discovered.contains(name) {
        return Ok(());
    }

    let versions = registry.list_versions(name)?;
    if versions.is_empty() {
        return Err(PackageError::MissingPackage {
            name: name.to_string(),
            requirement: req.to_string(),
        });
    }

    // 以最新版本作为代表读取其声明依赖，用于展开依赖闭包。
    let representative = versions.last().expect("versions 非空");
    stack.push(name.to_string());
    for (dep, dep_req) in &representative.dependencies {
        discover(registry, dep, dep_req, collected, discovered, stack)?;
    }
    stack.pop();
    discovered.insert(name.to_string());
    Ok(())
}

/// 无候选时归类：注册表完全无版本 → MissingPackage；否则 Conflict。
fn classify_no_candidate(
    registry: &dyn RegistrySource,
    name: &str,
    reqs: &[String],
) -> PackageError {
    let versions = registry.list_versions(name).unwrap_or_default();
    if versions.is_empty() {
        PackageError::MissingPackage {
            name: name.to_string(),
            requirement: reqs.join(", "),
        }
    } else {
        PackageError::Conflict {
            name: name.to_string(),
            requirements: reqs.to_vec(),
        }
    }
}

/// 判断某版本元数据是否满足给定全部约束串。
fn satisfies_all(meta: &PackageMetadata, reqs: &[String]) -> bool {
    let version = match parse_version(&meta.version) {
        Ok(v) => v,
        Err(_) => return false,
    };
    reqs.iter().all(|r| match parse_req(r) {
        Ok(req) => req.matches(&version),
        Err(_) => false,
    })
}
