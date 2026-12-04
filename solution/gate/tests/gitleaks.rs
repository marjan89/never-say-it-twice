//! Every gitleaks rule against a sample generated from its own regex.
//!
//! Samples are generated at test time (seeded, deterministic), so no literal
//! secret is ever written into the repo. Generation strips anchors the
//! generator does not support; a sample only counts if the rule's real regex
//! matches it, so stripping can never make a test pass falsely.

use gate::redact::{GITLEAKS_TOML, Redactor};
use rand::{RngExt, SeedableRng};

struct Rule {
    id: String,
    regex: String,
}

fn rules() -> Vec<Rule> {
    let v: toml::Value = toml::from_str(GITLEAKS_TOML).unwrap();
    v["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| {
            Some(Rule { id: r["id"].as_str()?.to_string(), regex: r.get("regex")?.as_str()?.to_string() })
        })
        .collect()
}

fn alnum(n: usize, seed: u32) -> String {
    const A: &[u8] = b"aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zC";
    (0..n).map(|i| A[((i as u32 * 7 + seed * 13) % A.len() as u32) as usize] as char).collect()
}

fn hex(n: usize, seed: u32) -> String {
    const H: &[u8] = b"0123456789abcdef";
    (0..n).map(|i| H[((i as u32 * 7 + seed * 13) % H.len() as u32) as usize] as char).collect()
}

/// Rules whose regex the generator cannot handle at all, or whose generated
/// sample is not a secret by gitleaks' own definition.
fn hand_sample(id: &str) -> Option<String> {
    match id {
        "curl-auth-header" => Some(format!("curl -H \"Authorization: Bearer {}\" https://api.example.invalid", alnum(32, 1))),
        "curl-auth-user" => Some(format!("curl -u admin:{} https://api.example.invalid", alnum(16, 2))),
        // The regex alone matches any 40-hex string (every git commit id); gitleaks
        // needs the keyword "sourcegraph" in the text as context.
        "sourcegraph-access-token" => Some(format!("sourcegraph token {}", hex(40, 3))),
        // A generated data value can be '' or "", which the rule's own allowlist exempts.
        "kubernetes-secret-yaml" => Some(format!("kind: Secret\ndata:\n  password: {}\n", alnum(24, 3))),
        _ => None,
    }
}

/// A text the rule's real regex matches, or None.
fn sample(rule: &Rule, rng: &mut rand::rngs::StdRng) -> Option<String> {
    let real = regex::RegexBuilder::new(&rule.regex).size_limit(1 << 28).build().ok()?;
    if let Some(s) = hand_sample(&rule.id) {
        return real.is_match(&s).then_some(s);
    }
    let src = rule.regex.replace(r"\b", "").replace(r"\z", "").replace('$', "").replace('^', "");
    let generator = rand_regex::Regex::compile(&src, 8).ok()?;
    (0..50).map(|_| format!(" {} ", rng.sample::<String, _>(&generator))).find(|s| real.is_match(s))
}

/// Harness check, passes before gate exists: the sample set covers every rule.
#[test]
fn every_regex_rule_has_a_sample() {
    let all = rules();
    let mut rng = rand::rngs::StdRng::seed_from_u64(7);
    let missing: Vec<&str> = all.iter().filter(|r| sample(r, &mut rng).is_none()).map(|r| r.id.as_str()).collect();
    assert!(missing.is_empty(), "{} of {} rules have no sample: {missing:?}", missing.len(), all.len());
    assert_eq!(all.len(), 221, "gitleaks v8.30.1 has 221 regex rules (222 total, 1 path-only)");
}

/// The real check: gate redacts each sample. Reports N of M, then the misses.
#[test]
fn every_gitleaks_rule_redacts_its_sample() {
    let dir = tempfile::tempdir().unwrap();
    let redactor = Redactor::new(dir.path()).expect("redactor loads");
    let all = rules();
    let mut rng = rand::rngs::StdRng::seed_from_u64(7);
    let mut missed = vec![];
    for rule in &all {
        let text = sample(rule, &mut rng).expect("covered by every_regex_rule_has_a_sample");
        let out = redactor.redact(&text);
        if out.hits.is_empty() || out.text == text {
            missed.push(rule.id.as_str());
        }
    }
    assert!(missed.is_empty(), "redacted {} of {} gitleaks samples; missed: {missed:?}", all.len() - missed.len(), all.len());
}
