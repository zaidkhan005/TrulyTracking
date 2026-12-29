//! Domain/app normalization and rule matching.
//!
//! Subdomains stay distinct when they have their own rule (for example
//! `docs.google.com` and `mail.google.com`), and only fall back to a parent
//! domain rule when no exact rule exists.

use crate::model::{RuleType, SiteRule};

/// Normalize a URL or host to a lower-case host without scheme, path, port, or `www.`.
pub fn normalize_domain(input: &str) -> String {
    let mut value = input.trim().to_lowercase();
    if let Some(index) = value.find("://") {
        value = value[index + 3..].to_string();
    }
    if let Some(index) = value.find(['/', '?', '#']) {
        value.truncate(index);
    }
    if let Some(index) = value.rfind('@') {
        value = value[index + 1..].to_string();
    }
    // Strip a port, but leave bracketed IPv6 literals alone.
    if !value.starts_with('[') {
        if let Some(index) = value.rfind(':') {
            if value[index + 1..].chars().all(|c| c.is_ascii_digit()) {
                value.truncate(index);
            }
        }
    }
    while value.starts_with("www.") {
        value = value[4..].to_string();
    }
    while value.ends_with('.') {
        value.pop();
    }
    value.trim().to_string()
}

/// Normalize an app identifier or executable name.
pub fn normalize_app(input: &str) -> String {
    let trimmed = input.trim().trim_matches('"');
    let leaf = trimmed
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(trimmed);
    leaf.to_lowercase()
}

/// Normalize a key for storage in `site_rules`.
pub fn normalize_rule_key(input: &str, rule_type: RuleType) -> String {
    match rule_type {
        RuleType::Domain => normalize_domain(input),
        RuleType::App => normalize_app(input),
    }
}

/// Normalize an observed subject (URL, host, bundle ID, or executable).
pub fn normalize_subject(input: &str) -> String {
    normalize_domain(input)
}

/// Find the most specific rule for an observed app or domain.
///
/// Exact matches win. Domain observations then fall back to the longest
/// parent-domain rule. App rules only match apps.
pub fn find_matching_rule<'a>(subject: &str, rules: &'a [SiteRule]) -> Option<&'a SiteRule> {
    let host = normalize_domain(subject);
    if host.is_empty() {
        return None;
    }
    if let Some(rule) = rules.iter().find(|rule| rule.rule_key == host) {
        return Some(rule);
    }
    let app = normalize_app(subject);
    if app != host {
        if let Some(rule) = rules
            .iter()
            .find(|rule| rule.rule_type == RuleType::App && rule.rule_key == app)
        {
            return Some(rule);
        }
    }
    rules
        .iter()
        .filter(|rule| {
            rule.rule_type == RuleType::Domain
                && rule.rule_key.contains('.')
                && host.ends_with(&format!(".{}", rule.rule_key))
        })
        .max_by_key(|rule| rule.rule_key.len())
}

/// The permanent YouTube quarantine. Importing a CSV can never unlock these.
pub fn protected_rule(rule_key: &str, updated_utc: i64) -> Option<SiteRule> {
    match rule_key {
        "youtube.com" | "youtu.be" => Some(SiteRule {
            rule_key: rule_key.to_string(),
            rule_type: RuleType::Domain,
            label: crate::model::RuleLabel::Distraction,
            soft_cap_min_per_hr: 0,
            locked: true,
            updated_utc,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RuleLabel;

    fn rule(key: &str, rule_type: RuleType, label: RuleLabel) -> SiteRule {
        SiteRule {
            rule_key: key.into(),
            rule_type,
            label,
            soft_cap_min_per_hr: 0,
            locked: false,
            updated_utc: 1,
        }
    }

    #[test]
    fn normalizes_urls_and_hosts() {
        assert_eq!(
            normalize_domain("https://WWW.YouTube.com:443/watch?v=abc#frag"),
            "youtube.com"
        );
        assert_eq!(normalize_domain("docs.google.com."), "docs.google.com");
        assert_eq!(
            normalize_domain("user@Mail.Google.com/inbox"),
            "mail.google.com"
        );
        assert_eq!(
            normalize_app(r"C:\Program Files\Opera\opera.exe"),
            "opera.exe"
        );
        assert_eq!(
            normalize_rule_key("https://m.youtube.com/watch?v=1", RuleType::Domain),
            "m.youtube.com"
        );
    }

    #[test]
    fn exact_subdomain_rule_beats_parent_rule() {
        let rules = vec![
            rule("google.com", RuleType::Domain, RuleLabel::Distraction),
            rule("docs.google.com", RuleType::Domain, RuleLabel::Study),
        ];
        assert_eq!(
            find_matching_rule("https://docs.google.com/document/d/1", &rules)
                .unwrap()
                .label,
            RuleLabel::Study
        );
        assert_eq!(
            find_matching_rule("https://mail.google.com/mail/u/0", &rules)
                .unwrap()
                .label,
            RuleLabel::Distraction
        );
    }

    #[test]
    fn matching_does_not_use_string_suffix_without_dot_boundary() {
        let rules = vec![rule(
            "youtube.com",
            RuleType::Domain,
            RuleLabel::Distraction,
        )];
        assert!(find_matching_rule("https://notyoutube.com", &rules).is_none());
        assert_eq!(
            find_matching_rule("https://m.youtube.com/watch?v=1", &rules)
                .unwrap()
                .label,
            RuleLabel::Distraction
        );
    }

    #[test]
    fn app_rules_match_exact_package_only() {
        let rules = vec![rule(
            "com.android.dialer",
            RuleType::App,
            RuleLabel::Utility,
        )];
        assert!(find_matching_rule("com.android.dialer", &rules).is_some());
        assert!(find_matching_rule("org.example.dialer", &rules).is_none());
    }
}
