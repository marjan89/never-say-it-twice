//! Secrets are built at runtime from pieces, so no literal secret sits in this
//! file: the repo's own `./check` and GitHub push protection scan it.

use gate::redact::{GITLEAKS_TOML, Redactor};
use std::fs;

fn redactor() -> (tempfile::TempDir, Redactor) {
    let dir = tempfile::tempdir().unwrap();
    let r = Redactor::new(dir.path()).expect("redactor loads");
    (dir, r)
}

fn alnum(n: usize, seed: u32) -> String {
    const A: &[u8] = b"aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zC";
    (0..n).map(|i| A[((i as u32 * 7 + seed * 13) % A.len() as u32) as usize] as char).collect()
}

fn assert_redacted(secret: &str, context: &str) {
    let (_d, r) = redactor();
    let text = context.replace("{}", secret);
    let out = r.redact(&text);
    assert!(!out.text.contains(secret), "secret survived in {:?}", out.text);
    assert!(out.text.contains("[REDACTED:"), "no marker in {:?}", out.text);
    assert!(!out.hits.is_empty());
}

#[test]
fn every_gitleaks_rule_compiles() {
    let total = GITLEAKS_TOML.matches("[[rules]]").count();
    let (_d, r) = redactor();
    assert_eq!(r.rule_count(), total, "loaded {} of {} gitleaks rules", r.rule_count(), total);
}

#[test]
fn github_token() {
    assert_redacted(&format!("{}_{}", "ghp", alnum(36, 1)), "token is {} ok");
}

#[test]
fn aws_access_key() {
    assert_redacted(&format!("{}{}", "AKIA", "QWERTYUIOPASDFGH"), "aws {} key");
}

#[test]
fn slack_bot_token() {
    assert_redacted(&format!("{}-{}-{}-{}", "xoxb", "123456789012", "1234567890123", alnum(24, 2)), "slack {}");
}

#[test]
fn stripe_live_key() {
    assert_redacted(&format!("{}_{}_{}", "sk", "live", alnum(24, 3)), "stripe={}");
}

#[test]
fn private_key_block() {
    let block = format!(
        "-----BEGIN {} PRIVATE KEY-----\n{}\n{}\n-----END {} PRIVATE KEY-----",
        "RSA",
        alnum(64, 4),
        alnum(64, 5),
        "RSA"
    );
    assert_redacted(&block, "key:\n{}\n");
}

#[test]
fn generic_api_key_assignment() {
    assert_redacted(&alnum(32, 6), "api_key = \"{}\"");
}

#[test]
fn dotenv_values_are_redacted_anywhere() {
    let dir = tempfile::tempdir().unwrap();
    let secret = format!("pw-{}", alnum(12, 7));
    fs::write(dir.path().join(".env"), format!("DB_PASSWORD={secret}\nDEBUG=true\n")).unwrap();
    fs::write(dir.path().join(".env.local"), "OTHER='quoted-value-123'\n").unwrap();
    let r = Redactor::new(dir.path()).unwrap();
    let out = r.redact(&format!("connect with {secret} and quoted-value-123, debug true"));
    assert!(!out.text.contains(&secret), "{:?}", out.text);
    assert!(!out.text.contains("quoted-value-123"), "{:?}", out.text);
    assert!(out.hits.iter().any(|h| h == "dotenv"), "{:?}", out.hits);
    assert!(out.text.contains("debug true"), "short common values are not secrets: {:?}", out.text);
}

#[test]
fn ordinary_rule_text_is_untouched() {
    let (_d, r) = redactor();
    for text in [
        "Never force-push to main",
        "git push --force origin main",
        "Use the colour tokens from src/ui/theme.rs, never #ff00aa",
        "id 0193a2f4-7c1e-7b3a-9d2e-5f0c8a1b2c3d reverted in 3f2a9c1d8e7b6a5f4e3d2c1b0a9f8e7d6c5b4a39",
        "cargo test --workspace -- --nocapture",
    ] {
        let out = r.redact(text);
        assert_eq!(out.text, text);
        assert!(out.hits.is_empty(), "false positive on {text:?}: {:?}", out.hits);
    }
}

#[test]
fn redaction_is_idempotent() {
    let (_d, r) = redactor();
    let once = r.redact(&format!("token {}_{}", "ghp", alnum(36, 8)));
    let twice = r.redact(&once.text);
    assert_eq!(once.text, twice.text);
    assert!(twice.hits.is_empty());
}
