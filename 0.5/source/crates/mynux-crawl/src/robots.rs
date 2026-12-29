//! robots.txt 解析与规则匹配（子集）。
//!
//! 支持：
//! - 按 `User-agent` 分组（`*` 通配 UA）；
//! - `Allow` / `Disallow` 路径规则，`*` 通配符、`$` 结尾锚点；
//! - 最长匹配优先：Allow 与 Disallow 同时命中时，静态匹配前缀更长的规则胜出；
//! - `Crawl-delay` 解析；`Sitemap` 记录（不参与匹配）。
//!
//! 不支持：`#` 行内注释剥离以外的高级语法、`Host` 指令、组内 `*` 与具体 UA 的优先级细则。

/// 一条路径规则。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// 去除 `$` 与 `*` 后的原始模式。
    pattern: String,
    allow: bool,
    end_anchor: bool,
    has_wildcard: bool,
}

impl Rule {
    fn score(&self, path: &str) -> Option<usize> {
        if self.end_anchor {
            return if path == self.pattern { Some(self.pattern.len()) } else { None };
        }
        // 无通配符：纯前缀匹配（标准 robots 口径）。
        if !self.has_wildcard {
            return if path.starts_with(&self.pattern) {
                Some(self.pattern.len())
            } else {
                None
            };
        }
        let segs: Vec<&str> = self.pattern.split('*').filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            // 纯 `*` 规则：匹配任意路径。
            return Some(0);
        }
        let first = segs[0];
        if !path.starts_with(first) {
            return None;
        }
        let mut cursor = first.len();
        for seg in &segs[1..] {
            let pos = path[cursor..].find(seg)?;
            cursor += pos + seg.len();
        }
        // 模式不以 `*` 结尾时，末段必须后缀命中。
        if !self.pattern.ends_with('*') && cursor != path.len() {
            return None;
        }
        Some(first.len())
    }
}

/// 单个 UA 分组的规则。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentRules {
    pub agent: String,
    rules: Vec<Rule>,
    pub crawl_delay: Option<u64>,
}

/// 解析后的 robots.txt。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Robots {
    groups: Vec<AgentRules>,
    pub sitemaps: Vec<String>,
}

impl Robots {
    /// 解析 robots.txt 文本；空/非法输入得到空规则集（默认全部允许）。
    pub fn parse(text: &str) -> Self {
        let mut groups: Vec<AgentRules> = Vec::new();
        let mut sitemaps = Vec::new();
        let mut current: Option<AgentRules> = None;

        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = match line.find(':') {
                Some(i) => (&line[..i], line[i + 1..].trim()),
                None => continue,
            };
            let key = key.trim().to_ascii_lowercase();
            match key.as_str() {
                "user-agent" => {
                    if let Some(prev) = current.take() {
                        groups.push(prev);
                    }
                    current = Some(AgentRules {
                        agent: value.to_ascii_lowercase(),
                        ..Default::default()
                    });
                }
                "disallow" | "allow" => {
                    let group = match current.as_mut() {
                        Some(g) => g,
                        None => continue,
                    };
                    let rule = parse_rule(value, key == "allow");
                    if let Some(rule) = rule {
                        group.rules.push(rule);
                    }
                }
                "crawl-delay" => {
                    if let Some(g) = current.as_mut() {
                        g.crawl_delay = value.parse::<u64>().ok();
                    }
                }
                "sitemap" => sitemaps.push(value.to_string()),
                _ => {}
            }
        }
        if let Some(g) = current {
            groups.push(g);
        }
        Self { groups, sitemaps }
    }

    /// 选取适用于给定 UA 的规则组：具体 UA 优先，否则回退 `*` 组。
    fn matching_group(&self, ua: &str) -> Option<&AgentRules> {
        let ua = ua.to_ascii_lowercase();
        let mut wildcard: Option<&AgentRules> = None;
        for g in &self.groups {
            if g.agent == "*" {
                wildcard = Some(g);
            } else if g.agent == ua || ua.contains(&g.agent) {
                return Some(g);
            }
        }
        wildcard
    }

    /// 该 UA 是否允许访问 `path`（路径含查询串也按前缀匹配）。
    pub fn allowed(&self, ua: &str, path: &str) -> bool {
        let Some(group) = self.matching_group(ua) else {
            return true;
        };
        let mut best: Option<(usize, bool)> = None;
        for rule in &group.rules {
            let Some(score) = rule.score(path) else { continue };
            let take = match best {
                None => true,
                Some((best_score, _)) => score > best_score,
            };
            if take {
                best = Some((score, rule.allow));
            }
        }
        match best {
            Some((_, allow)) => allow,
            None => true,
        }
    }

    /// 该 UA 组声明的 Crawl-delay（秒）。
    pub fn crawl_delay(&self, ua: &str) -> Option<u64> {
        self.matching_group(ua).and_then(|g| g.crawl_delay)
    }
}

fn parse_rule(value: &str, allow: bool) -> Option<Rule> {
    let pattern = value.trim();
    if pattern.is_empty() {
        // 空 Disallow 表示不禁止；空 Allow 无意义。
        return None;
    }
    let end_anchor = pattern.ends_with('$');
    let body = if end_anchor { &pattern[..pattern.len() - 1] } else { pattern };
    let has_wildcard = body.contains('*');
    Some(Rule {
        pattern: body.to_string(),
        allow,
        end_anchor,
        has_wildcard,
    })
}

/// 便捷函数：对一段 robots 文本判定 `ua` 访问 `path` 是否被允许。
pub fn is_allowed(robots_text: &str, ua: &str, path: &str) -> bool {
    Robots::parse(robots_text).allowed(ua, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROBOTS: &str = r#"
User-agent: *
Disallow: /admin
Disallow: /private/*/secret
Allow: /public/secret
Disallow: /exact$
Crawl-delay: 5

User-agent: mybot
Disallow: /mybot-only
"#;

    #[test]
    fn disallows_exact_prefix() {
        assert!(!is_allowed(ROBOTS, "other", "/admin"));
        assert!(!is_allowed(ROBOTS, "other", "/admin/users"));
        assert!(is_allowed(ROBOTS, "other", "/about"));
    }

    #[test]
    fn wildcard_segment_match() {
        assert!(!is_allowed(ROBOTS, "x", "/private/a/secret"));
        assert!(is_allowed(ROBOTS, "x", "/private/a/public"));
    }

    #[test]
    fn longest_allow_wins_over_disallow() {
        // /public/secret 同时命中 Disallow /private/*/secret 否；这里命中 Allow 更长前缀。
        assert!(is_allowed(ROBOTS, "x", "/public/secret"));
    }

    #[test]
    fn end_anchor_is_exact() {
        assert!(!is_allowed(ROBOTS, "x", "/exact"));
        assert!(is_allowed(ROBOTS, "x", "/exact/extra"));
    }

    #[test]
    fn agent_specific_group() {
        assert!(!is_allowed(ROBOTS, "mybot", "/mybot-only"));
        assert!(is_allowed(ROBOTS, "other", "/mybot-only"));
    }

    #[test]
    fn crawl_delay_read() {
        let robots = Robots::parse(ROBOTS);
        assert_eq!(robots.crawl_delay("other"), Some(5));
    }

    #[test]
    fn empty_robots_allows_everything() {
        assert!(is_allowed("", "bot", "/anything"));
        assert!(is_allowed("# comment\n", "bot", "/x"));
    }
}
