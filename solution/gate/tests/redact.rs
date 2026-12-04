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
    // Operator ruling 2026-12-04: every .env value, at any length.
    assert!(out.text.ends_with("debug [REDACTED:dotenv]"), "short .env values are redacted too: {:?}", out.text);
}

// ---- local-dev secrets gitleaks misses (adversarial review R3-6) ----

fn assert_redacted_exactly(r: &Redactor, secret: &str, context: &str) {
    let text = context.replace("{}", secret);
    let out = r.redact(&text);
    assert!(!out.text.contains(secret), "secret survived in {:?}", out.text);
    let prefix = context.split("{}").next().unwrap();
    assert!(out.text.starts_with(prefix), "surrounding text kept: {:?}", out.text);
    assert!(out.text.contains("[REDACTED:"), "{:?}", out.text);
}

#[test]
fn password_in_url_userinfo() {
    let (_d, r) = redactor();
    assert_redacted_exactly(&r, &format!("S3cr{}", alnum(8, 10)), concat!("DATABASE_URL=postgres://app:{}", "@db.local:5432/app"));
}

#[test]
fn mysql_dash_p_password() {
    let (_d, r) = redactor();
    assert_redacted_exactly(&r, &format!("Sup{}", alnum(8, 11)), "mysql -uroot -p{} app");
}

#[test]
fn secret_named_assignment_even_low_entropy() {
    let (_d, r) = redactor();
    assert_redacted_exactly(&r, "hunter22", "export DB_PASSWORD={}");
    assert_redacted_exactly(&r, "Tr0ub4dor&3xyz", "DB_PASS={} ./seed.sh");
    assert_redacted_exactly(&r, "postgres", "PGPASSWORD={} psql");
    assert_redacted_exactly(&r, "s3cretvalue", "client_secret: {}");
}

#[test]
fn password_said_in_prose() {
    let (_d, r) = redactor();
    assert_redacted_exactly(&r, "hunter22", "the staging db password is {}, use it for the seed script");
    assert_redacted_exactly(&r, "hunter22", "Staging token: {}");
}

#[test]
fn nested_and_other_secret_files() {
    let dir = tempfile::tempdir().unwrap();
    let api = format!("api-{}", alnum(12, 12));
    let npm = format!("npmtok{}", alnum(10, 13));
    let pg = format!("pgpw{}", alnum(10, 14));
    let envrc = format!("rc{}", alnum(10, 15));
    fs::create_dir_all(dir.path().join("apps/api")).unwrap();
    fs::write(dir.path().join("apps/api/.env"), format!("API_KEY={api}\n")).unwrap();
    fs::write(dir.path().join(".npmrc"), format!("//registry.npmjs.org/:_authToken={npm}\n")).unwrap();
    fs::write(dir.path().join(".pgpass"), format!("db.local:5432:app:app:{pg}\n")).unwrap();
    fs::write(dir.path().join(".envrc"), format!("export DEPLOY_HOOK={envrc}\n")).unwrap();
    let r = Redactor::new(dir.path()).unwrap();
    let out = r.redact(&format!("a {api} b {npm} c {pg} d {envrc}"));
    for s in [&api, &npm, &pg, &envrc] {
        assert!(!out.text.contains(s.as_str()), "{s} survived: {:?}", out.text);
    }
}

#[test]
fn secret_named_env_vars_of_the_hook_process() {
    let dir = tempfile::tempdir().unwrap();
    let tok = format!("envtok{}", alnum(12, 16));
    let env = vec![("GITHUB_TOKEN".to_string(), tok.clone()), ("EDITOR".to_string(), "vim".to_string())];
    let r = Redactor::with_env(dir.path(), env).unwrap();
    let out = r.redact(&format!("curl failed with token {tok} using vim"));
    assert!(!out.text.contains(&tok), "{:?}", out.text);
    assert!(out.text.contains("using vim"), "non-secret env values are untouched: {:?}", out.text);
}

#[test]
fn encoded_forms_of_known_values() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "p@ss w/rd:42xyz";
    fs::write(dir.path().join(".env"), format!("DB_PASSWORD='{secret}'\n")).unwrap();
    let r = Redactor::new(dir.path()).unwrap();
    let url = "p%40ss%20w%2Frd%3A42xyz";
    let b64_basic = "YXBwOnBAc3Mgdy9yZDo0Mnh5eg=="; // base64("app:" + secret)
    let json = serde_json::to_string(secret).unwrap();
    for form in [url, b64_basic, json.trim_matches('"')] {
        let out = r.redact(&format!("seen: {form} end"));
        assert!(!out.text.contains(form), "{form} survived: {:?}", out.text);
    }
}

#[test]
fn numeric_and_boolean_values_of_secret_named_keys_are_untouched() {
    let (_d, r) = redactor();
    for text in ["MAX_TOKENS=4096", "AUTH_ENABLED=true", "KEY_COUNT: 3"] {
        let out = r.redact(text);
        assert_eq!(out.text, text, "false positive");
    }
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
