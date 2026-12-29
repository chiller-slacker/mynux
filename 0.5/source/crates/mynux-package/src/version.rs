//! 语义化版本与版本约束解析。
//!
//! 直接复用维护中的 `semver` crate 的 `Version` / `VersionReq`，本模块只补充
//! 错误归一化与便捷构造。支持的约束形式由 `semver` crate 定义：
//!
//! - 精确版本：`1.2.3`
//! - 脱字符：`^1.2.3`、`^0.2.3`、`^0.0.3`
//! - 波浪号：`~1.2.3`、`~1.2`
//! - 通配：`1.*`、`1.2.*`、`*`
//! - 比较符：`>=1.0.0`、`<2.0.0`、`=1.2.3`
//! - 逗号 AND：`>=1.0.0, <2.0.0`

use crate::error::{PackageError, PackageResult};
pub use semver::{Version, VersionReq};

/// 解析语义化版本号。
pub fn parse_version(input: &str) -> PackageResult<Version> {
    Version::parse(input.trim()).map_err(|source| PackageError::VersionParse {
        input: input.to_string(),
        source,
    })
}

/// 解析版本约束串。
pub fn parse_req(input: &str) -> PackageResult<VersionReq> {
    VersionReq::parse(input.trim()).map_err(|source| PackageError::VersionParse {
        input: input.to_string(),
        source,
    })
}

/// 判断候选版本是否满足约束。
pub fn matches(req: &VersionReq, version: &Version) -> bool {
    req.matches(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_and_tilde_and_wildcard() {
        let v = parse_version("1.2.3").unwrap();
        assert!(matches(&parse_req("^1.2.0").unwrap(), &v));
        assert!(matches(&parse_req("~1.2").unwrap(), &v));
        assert!(matches(&parse_req("1.*").unwrap(), &v));
        assert!(!matches(&parse_req("^2.0.0").unwrap(), &v));
        assert!(!matches(&parse_req("~1.3").unwrap(), &v));
    }

    #[test]
    fn comparator_and_and() {
        let v = parse_version("1.4.2").unwrap();
        let req = parse_req(">=1.0.0, <2.0.0").unwrap();
        assert!(matches(&req, &v));
        let bad = parse_version("2.0.0").unwrap();
        assert!(!matches(&req, &bad));
    }

    #[test]
    fn invalid_reports_error() {
        assert!(parse_req("not-a-version").is_err());
        assert!(parse_version("1.2").is_err());
    }
}
