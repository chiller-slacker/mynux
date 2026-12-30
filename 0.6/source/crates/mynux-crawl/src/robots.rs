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
    /// 匹配得分（用于最长匹配优先）：命中返回模式的静态长度，未命中返回 `None`。
    ///
    /// 语义遵循 Google 的 robots 口径：
    /// - 模式隐含左锚（从路径开头匹配）；
    /// - `*` 匹配任意字符序列（含空串）；
    /// - `$` 为右锚，要求匹配恰好结束在路径末尾；无 `$` 时为前缀匹配。
    fn score(&self, path: &str) -> Option<usize> {
        let weight = self.pattern.len();
        if !self.has_wildcard {
            // 纯静态模式：前缀匹配；带 `$` 时要求完全相等。
            if self.end_anchor {
                return if path == self.pattern {
                    Some(weight)
                } else {
                    None
                };
            }
            return if path.starts_with(&self.pattern) {
                Some(weight)
            } else {
                None
            };
        }

        // 通配规则：逐个静态段在路径中按序定位（首段必须落在 0 偏移）。
        let segs: Vec<&str> = self.pattern.split('*').collect();
        if segs.iter().all(|s| s.is_empty()) {
            // 纯 `*`：匹配任意路径。
            return Some(weight);
        }
        let first = segs[0];
        if !path.starts_with(first) {
            return None;
        }
        let mut cursor = first.len();
        for seg in &segs[1..] {
            if seg.is_empty() {
                continue;
            }
            let pos = path[cursor..].find(seg)?;
            cursor += pos + seg.len();
        }
        if self.end_anchor {
            // 右锚：最后一个非空段必须正好收在路径末尾。
            let last = segs.iter().rev().find(|s| !s.is_empty())?;
            if !path.ends_with(last) || cursor != path.len() {
                return None;
            }
        }
        Some(weight)
    }
}

/// 单个 UA 分组的规则。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentRules {
    /// 组内第一个 UA（保留原有诊断字段）。
    pub agent: String,
    /// 组内所有连续声明的 UA token。
    agents: Vec<String>,
    rules: Vec<Rule>,
    body_started: bool,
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
                    let agent = value.to_ascii_lowercase();
                    match current.as_mut() {
                        // Consecutive UA lines form one group until a rule or
                        // other directive begins the group body.
                        Some(group) if !group.body_started => {
                            group.agents.push(agent);
                        }
                        _ => {
                            if let Some(prev) = current.take() {
                                groups.push(prev);
                            }
                            current = Some(AgentRules {
                                agent: agent.clone(),
                                agents: vec![agent],
                                ..Default::default()
                            });
                        }
                    }
                }
                "disallow" | "allow" => {
                    let group = match current.as_mut() {
                        Some(g) => g,
                        None => continue,
                    };
                    group.body_started = true;
                    let rule = parse_rule(value, key == "allow");
                    if let Some(rule) = rule {
                        group.rules.push(rule);
                    }
                }
                "crawl-delay" => {
                    if let Some(g) = current.as_mut() {
                        g.body_started = true;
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
        let mut wildcard: Option<&AgentRules> = None;
        let mut best: Option<(&AgentRules, usize)> = None;
        for group in &self.groups {
            if group.agents.iter().any(|agent| agent == "*") {
                wildcard = Some(group);
                continue;
            }
            let specificity = group
                .agents
                .iter()
                .filter(|agent| ua_has_product_token(ua, agent))
                .map(String::len)
                .max();
            if let Some(specificity) = specificity {
                if best.map_or(true, |(_, best_len)| specificity > best_len) {
                    best = Some((group, specificity));
                }
            }
        }
        best.map(|(group, _)| group).or(wildcard)
    }

    /// 该 UA 是否允许访问 `path`（路径含查询串也按前缀匹配）。
    pub fn allowed(&self, ua: &str, path: &str) -> bool {
        let Some(group) = self.matching_group(ua) else {
            return true;
        };
        let mut best: Option<(usize, bool)> = None;
        for rule in &group.rules {
            let Some(score) = rule.score(path) else {
                continue;
            };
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
    ///
    /// 优先取具体 UA 组；该组未声明时回退到 `*` 组（多数站点只在 `*` 组里写）。
    pub fn crawl_delay(&self, ua: &str) -> Option<u64> {
        if let Some(delay) = self.matching_group(ua).and_then(|g| g.crawl_delay) {
            return Some(delay);
        }
        // 具体 UA 组未声明时回退 `*` 组（常见写法）。
        self.groups
            .iter()
            .filter(|g| g.agent == "*")
            .find_map(|g| g.crawl_delay)
    }
}

fn ua_has_product_token(user_agent: &str, product: &str) -> bool {
    if product.is_empty() {
        return false;
    }
    user_agent
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .any(|token| token.eq_ignore_ascii_case(product))
}

fn parse_rule(value: &str, allow: bool) -> Option<Rule> {
    let pattern = value.trim();
    if pattern.is_empty() {
        // 空 Disallow 表示不禁止；空 Allow 无意义。
        return None;
    }
    let end_anchor = pattern.ends_with('$');
    let body = if end_anchor {
        &pattern[..pattern.len() - 1]
    } else {
        pattern
    };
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
    fn consecutive_user_agents_share_the_group_rules() {
        let text = "User-agent: AlphaBot\nUser-agent: BetaBot\nDisallow: /shared\n";
        assert!(!is_allowed(text, "BetaBot/1.0", "/shared"));
        assert!(is_allowed(text, "OtherBot/1.0", "/shared"));
    }

    #[test]
    fn user_agent_matching_uses_product_tokens_and_most_specific_group() {
        let text =
            "User-agent: BadBot\nDisallow: /bad\n\nUser-agent: GoodBadBot\nDisallow: /good\n";
        assert!(is_allowed(text, "GoodBadBot/1.0", "/bad"));
        assert!(!is_allowed(text, "GoodBadBot/1.0", "/good"));
        assert!(is_allowed(text, "GoodBadBotExtra/1.0", "/bad"));
    }

    #[test]
    fn wildcard_group_fallback_survives_specific_group_selection() {
        let text = "User-agent: *\nDisallow: /all\n\nUser-agent: ExactBot\nDisallow: /exact\n";
        assert!(!is_allowed(text, "OtherBot", "/all"));
        assert!(is_allowed(text, "ExactBot/2", "/all"));
        assert!(!is_allowed(text, "ExactBot/2", "/exact"));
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

#[cfg(test)]
mod wildcard_tests {
    use super::*;

    const R: &str = r#"
User-agent: *
Disallow: /*.pdf$
Disallow: /*/print$
Disallow: /tmp/*
Allow: /tmp/ok$
Crawl-delay: 3
"#;

    #[test]
    fn star_plus_end_anchor_matches_suffix_only() {
        assert!(!is_allowed(R, "bot", "/doc/a.pdf"));
        assert!(!is_allowed(R, "bot", "/a.pdf"));
        // `$` 要求正结尾：带查询串或后缀不匹配。
        assert!(is_allowed(R, "bot", "/a.pdf?x=1"));
        assert!(is_allowed(R, "bot", "/a.pdf.html"));
        assert!(is_allowed(R, "bot", "/a.txt"));
    }

    #[test]
    fn star_mid_path_with_end_anchor() {
        assert!(!is_allowed(R, "bot", "/blog/print"));
        assert!(!is_allowed(R, "bot", "/x/y/print"));
        assert!(is_allowed(R, "bot", "/blog/print/1"));
    }

    #[test]
    fn prefix_star_allows_subtree() {
        assert!(!is_allowed(R, "bot", "/tmp/a"));
        assert!(!is_allowed(R, "bot", "/tmp/a/b"));
        // `/tmp/ok$` 更长，且正结尾 → 放行。
        assert!(is_allowed(R, "bot", "/tmp/ok"));
    }

    #[test]
    fn crawl_delay_falls_back_to_wildcard_group() {
        let robots =
            Robots::parse("User-agent: mybot\nDisallow: /x\n\nUser-agent: *\nCrawl-delay: 7\n");
        assert_eq!(robots.crawl_delay("mybot"), Some(7));
        assert_eq!(robots.crawl_delay("other"), Some(7));
    }

    #[test]
    fn longest_match_wins_by_pattern_length() {
        let text = "User-agent: *\nDisallow: /a\nAllow: /a/b\nDisallow: /a/b/c\n";
        // 最长匹配优先：/a/b 命中 4 字符 Allow（胜过 2 字符 Disallow），
        // /a/b/c 命中 6 字符 Disallow（胜过 4 字符 Allow）。
        assert!(!is_allowed(text, "bot", "/a"));
        assert!(is_allowed(text, "bot", "/a/b"));
        assert!(!is_allowed(text, "bot", "/a/b/c"));
        assert!(is_allowed(text, "bot", "/a/bx"));
    }
}
