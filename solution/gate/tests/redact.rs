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
    fs::write(dir.path().join(".env.local"), "OTHER='quoted-vqlux-1234'\n").unwrap();
    let r = Redactor::new(dir.path()).unwrap();
    let out = r.redact(&format!("connect with {secret} and quoted-vqlux-1234, debug true"));
    assert!(!out.text.contains(&secret), "{:?}", out.text);
    assert!(!out.text.contains("quoted-vqlux-1234"), "{:?}", out.text);
    assert!(out.hits.iter().any(|h| h == "dotenv"), "{:?}", out.hits);
    // Operator ruling 2026-12-04 (key list): DEBUG=true is plain.
    assert!(out.text.ends_with("debug true"), "plain .env values are not secrets: {:?}", out.text);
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

// ---- .env values: gitleaks decides (operator ruling 2026-12-04, key list) ----
//
// A .env value is a secret when (1) a gitleaks rule matches `KEY=value`, or
// (2) the key holds a gitleaks generic-api-key keyword (key, token, secret,
// password, auth, api, ...) and the value is not trivial, or (3) the value is
// as long and as random as the generic-api-key rule requires. Everything else
// is plain and never redacted by value. Secrets are redacted at any length.
//
// "Whole token": a secret whose first (last) character is a word character
// (letter, digit, `_`) is not matched where a word character comes right
// before (after) it, so `test` is not found in `testing`, and the
// value `qz` not in `qzx`. An edge that is not a word character
// has no condition.

fn dotenv_redactor(files: &[(&str, &str)]) -> (tempfile::TempDir, Redactor) {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    let r = Redactor::with_env(dir.path(), vec![]).expect("redactor loads");
    (dir, r)
}

/// `value` is gone from `context`, replaced by exactly one dotenv marker.
fn assert_dotenv_hidden(r: &Redactor, context: &str, value: &str) {
    let text = context.replace("{}", value);
    let out = r.redact(&text);
    let want = context.replace("{}", "[REDACTED:dotenv]");
    assert_eq!(out.text, want, "value {value:?} in {text:?}");
    assert_eq!(out.hits, vec!["dotenv".to_string()], "{text:?}");
}

fn assert_untouched(r: &Redactor, text: &str) {
    let out = r.redact(text);
    assert_eq!(out.text, text, "false positive, hits {:?}", out.hits);
    assert!(out.hits.is_empty(), "{text:?}: {:?}", out.hits);
}

#[test]
fn secret_named_dotenv_values_of_every_length_are_redacted_in_free_text() {
    // One letter repeated ("q") is plain: the gitleaks global allowlist lets `^q+$` through.
    let values = ["@", "zq", "abc", "four", "fiver", "sixsix", "seven77"];
    let env: String = values.iter().enumerate().map(|(i, v)| format!("V{i}_TOKEN={v}\n")).collect();
    let (_d, r) = dotenv_redactor(&[(".env", &env)]);
    for v in values {
        assert_dotenv_hidden(&r, "say {} now", v);
        assert_dotenv_hidden(&r, "{}", v);
        assert_dotenv_hidden(&r, "({}).", v);
    }
}

#[test]
fn plain_dotenv_values_are_not_redacted_by_value() {
    let env = "DEBUG=true\nPORT=3000\nRATIO=0.5\nNODE_ENV=test\nAPP=shop\nWORKERS=4\n";
    let (_d, r) = dotenv_redactor(&[(".env", env)]);
    assert_untouched(&r, "debug true here, listen on localhost:3000, ratio 0.5, cargo test, the shop page, use 4 workers");
}

#[test]
fn dotenv_secrets_match_whole_tokens_only_at_any_length() {
    let env = "TEST_TOKEN=test\nLETTER_KEY=qz\nN_SECRET=x4\nAPP_SECRET=zork\n";
    let (_d, r) = dotenv_redactor(&[(".env", env)]);
    for text in ["testing contest test_run retest", "qzx aqz", "ax4 x4y x40", "zorking workzork"] {
        assert_untouched(&r, text);
    }
    assert_dotenv_hidden(&r, "port:{}/", "x4");
}

#[test]
fn dotenv_secrets_with_regex_metacharacters_are_literal() {
    let env = "A_SECRET=a.b\nB_SECRET=(x)\nC_SECRET=a+b*\nD_SECRET=[z]\nE_SECRET=^$\nF_SECRET=x|y\nG_SECRET=\\d\n";
    let (_d, r) = dotenv_redactor(&[(".env", env)]);
    for v in ["a.b", "(x)", "a+b*", "[z]", "^$", "x|y", "\\d"] {
        assert_dotenv_hidden(&r, "see {} end", v);
    }
    // Read as regexes these would match; as literals they do not.
    for text in ["axb", "aab", "x", "y", "z", "7", "end"] {
        assert_untouched(&r, text);
    }
}

#[test]
fn quoted_exported_and_repeated_dotenv_secrets() {
    let (_d, r) = dotenv_redactor(&[
        (".env", "QUOTED_SECRET=\"zig zag\"\nSINGLE_TOKEN='ab'\nexport EXPORTED_KEY=ex\nSHARED_TOKEN=dup\n"),
        (".env.local", "SHARED_TOKEN=dup\nOTHER_TOKEN=dup\n"),
        ("apps/api/.env", "SHARED_TOKEN=dup\n"),
        (".envrc", "export RC_SECRET=rc1\n"),
    ]);
    assert_dotenv_hidden(&r, "said {} twice", "zig zag");
    assert_dotenv_hidden(&r, "id {} x", "ab");
    assert_dotenv_hidden(&r, "an {} y", "ex");
    assert_dotenv_hidden(&r, "a {} z", "dup");
    assert_dotenv_hidden(&r, "r {} z", "rc1");
    // Every occurrence, not only the first.
    let out = r.redact("dup and dup, dup");
    assert_eq!(out.text, "[REDACTED:dotenv] and [REDACTED:dotenv], [REDACTED:dotenv]");
}

#[test]
fn empty_dotenv_values_redact_nothing() {
    // Whitespace-only counts as empty: redacting " " would hide every space.
    let (_d, r) = dotenv_redactor(&[(".env", "EMPTY_TOKEN=\nQUOTED_TOKEN=\"\"\nSINGLE_TOKEN=''\nSPACES_TOKEN=\"  \"\nCOMMENT_TOKEN= # nothing\n")]);
    assert_untouched(&r, "a b  c, \"\" '' # nothing");
}

#[test]
fn short_dotenv_secrets_inside_base64_text() {
    let (_d, r) = dotenv_redactor(&[(".env", "DB_USER=app\nDB_PASSWORD=ab1\n")]);
    // base64("app:ab1"), outside any Authorization context the patterns know
    let basic = "YXBwOmFiMQ==";
    let out = r.redact(&format!("blob {basic} end"));
    assert!(!out.text.contains(basic), "{:?}", out.text);
}

#[test]
fn many_short_dotenv_secrets_are_all_found() {
    // 500 values, each in the text once: the combined search misses none.
    let env: String = (0..500).map(|i| format!("K{i}_TOKEN=v{i}x\n")).collect();
    let (_d, r) = dotenv_redactor(&[(".env", &env)]);
    let text: String = (0..500).map(|i| format!("v{i}x ")).collect();
    let out = r.redact(&text);
    assert_eq!(out.text, "[REDACTED:dotenv] ".repeat(500));
}

#[test]
fn overlapping_dotenv_secrets_leave_no_piece() {
    // "one two" and "two six" overlap in "one two six": both are covered.
    let (_d, r) = dotenv_redactor(&[(".env", "A_SECRET=\"one two\"\nB_SECRET=\"two six\"\n")]);
    assert_eq!(r.redact("x one two six y").text, "x [REDACTED:dotenv] y");
}

#[test]
fn short_secret_named_env_vars_keep_the_old_threshold() {
    // The .env rulings of 2026-12-04 cover .env files only: a short value of
    // a secret-named variable of the hook process is still not a free word.
    let dir = tempfile::tempdir().unwrap();
    let env = vec![("DB_PASSWORD".to_string(), "test".to_string())];
    let r = Redactor::with_env(dir.path(), env).unwrap();
    assert_untouched(&r, "cargo test");
}

#[test]
fn each_line_of_a_multi_line_dotenv_secret_is_judged_and_redacted() {
    let (_d, r) = dotenv_redactor(&[(".env", "F_SECRET=\"lnq1zz\nab\n-----BEGIN X-----\"\n")]);
    assert_dotenv_hidden(&r, "rule says {} here", "lnq1zz");
    assert_dotenv_hidden(&r, "why {} there", "ab");
    // A PEM armor line is not a value of its own.
    assert_untouched(&r, "-----BEGIN X-----");
}

// ---- the operator's expected outcomes (ruling 2026-12-04, key list) ----

fn hunter2() -> String {
    format!("{}{}", "hunt", "er2")
}

fn short_random() -> String {
    format!("{}{}", "qzA", "inXc")
}

#[test]
fn keyword_keys_make_short_values_secret() {
    let env = format!("DB_PASSWORD={}\nSHORT_KEY={}\nADMIN_PASSWORD=test\n", hunter2(), short_random());
    let (_d, r) = dotenv_redactor(&[(".env", &env)]);
    assert_dotenv_hidden(&r, "login with {} now", &hunter2());
    assert_dotenv_hidden(&r, "key {} here", &short_random());
    assert_dotenv_hidden(&r, "cargo {}", "test");
}

#[test]
fn plain_names_with_short_or_plain_values_are_not_redacted() {
    let env = format!(
        "DB_USER=plugin\nPIN=4444\nPORT=3000\nDEBUG=true\nT=rule\nBASE_PATH=/\nCORS_ORIGIN=*\nRANDOM_NAME={}\nCFG=\"{{\n  x\n}}\"\nA_PATH=/a/b\n",
        short_random()
    );
    let (_d, r) = dotenv_redactor(&[(".env", &env)]);
    let text = format!(
        "the plugin at /srv/plugin, pin 4444, port 3000, debug true, the rule, paths / and /a/b, *.rs, {{x}} {{a}}, {}",
        short_random()
    );
    assert_untouched(&r, &text);
}

#[test]
fn trivial_values_under_keyword_keys_are_plain() {
    // Booleans, numbers, placeholders and a value that is a gitleaks stopword
    // as a whole ("password"); KEY_ID is
    // excluded by the generic-api-key allowlist on the whole `KEY=value`.
    let env = "API_ENABLED=true\nTOKEN_TTL=3600\nAUTH_SECRET=${OTHER}\nSECRET_HINT=password\nKEY_ID=k7x\n";
    let (_d, r) = dotenv_redactor(&[(".env", env)]);
    assert_untouched(&r, "true 3600 ${OTHER} password k7x");
}

#[test]
fn gitleaks_rule_match_makes_a_secret_under_any_name() {
    let token = format!("{}_{}", "ghp", alnum(36, 21));
    let (_d, r) = dotenv_redactor(&[(".env", &format!("GH={token}\n"))]);
    let out = r.redact(&format!("clone with {token} done"));
    assert!(!out.text.contains(&token), "{:?}", out.text);
}

#[test]
fn long_random_values_under_plain_names_are_secret() {
    let seed = alnum(16, 22);
    let (_d, r) = dotenv_redactor(&[(".env", &format!("SEED={seed}\n"))]);
    assert_dotenv_hidden(&r, "seed {} used", &seed);
}

#[test]
fn dotenv_keys_in_names_the_key_of_each_secret() {
    let token = alnum(16, 23);
    let env = format!("API_TOKEN={token}\nDB_PASSWORD={}\nPORT=3000\n", hunter2());
    let (_d, r) = dotenv_redactor(&[(".env", &env)]);
    assert_eq!(r.dotenv_keys_in(&format!("args {token} and {}", hunter2())), vec!["API_TOKEN".to_string(), "DB_PASSWORD".to_string()]);
    assert!(r.dotenv_keys_in("port 3000 and --force").is_empty());
}

// ---- stopwords (operator decision 2026-12-04, after the key-list ruling) ----

#[test]
fn stopwords_under_keyword_keys_count_only_as_the_whole_value() {
    // A stopword inside a password does not make it plain: a leaked
    // password costs more than a redacted word.
    let inside = [format!("{}{}", "supersecret", "value"), format!("{}{}", "ilove", "you"), format!("{}{}", "dra", "gon")];
    let env: String = inside.iter().enumerate().map(|(i, v)| format!("P{i}_PASSWORD={v}\n")).collect();
    let env = format!("{env}W1_PASSWORD=password\nW2_TOKEN=monkey\nW3_SECRET=admin\n");
    let (_d, r) = dotenv_redactor(&[(".env", &env)]);
    for v in &inside {
        assert_dotenv_hidden(&r, "it was {} all along", v);
    }
    // The whole value is a gitleaks stopword: plain, as gitleaks has it.
    assert_untouched(&r, "my password, the monkey, the admin");
}

#[test]
fn stopwords_inside_long_random_values_under_plain_names_stay_plain() {
    // Step 3 keeps gitleaks' substring stopwords: "nested" is one.
    let seed = format!("{}{}", "Zq7rT9kP2x", "nested");
    let (_d, r) = dotenv_redactor(&[(".env", &format!("BUILD_TAG={seed}\n"))]);
    assert_untouched(&r, &format!("seed {seed} used"));
}

// ---- key list = gitleaks' keywords only (operator correction 2026-12-04,
//      "keep the gitleaks"); a stated limit ----

#[test]
fn keys_outside_the_gitleaks_keywords_judge_short_values_as_plain() {
    // Known limit: DB_PASS, MYSQL_PWD, SESSION_SALT and the like are not on
    // gitleaks' keyword list, so a short value under them is plain (steps 3
    // and 4). Written as an assignment in text, the patterns still catch it.
    let pw = format!("{}{}", "hunt", "er2");
    let keys = [
        "DB_PASS", "MYSQL_PWD", "SMTP_PASS", "REDIS_PASS", "ENCRYPTION_PASSPHRASE", "PRIVATE", "SENTRY_DSN", "DB_PW", "CARD_PIN",
        "SESSION_SALT", "COOKIE_SIGNING", "HMAC", "OTP_SEED",
    ];
    for key in keys {
        let (_d, r) = dotenv_redactor(&[(".env", &format!("{key}={pw}\n"))]);
        assert_untouched(&r, &format!("value {pw} here"));
    }
    // A long random value under such a key is a secret by step 3.
    let long = alnum(16, 24);
    let (_d, r) = dotenv_redactor(&[(".env", &format!("DB_PASS={long}\n"))]);
    assert_dotenv_hidden(&r, "value {} here", &long);
}

#[test]
fn benign_words_with_pass_in_them_are_not_password_keys() {
    // passport, compass, bypass: not a password class (the old rule's list).
    let (_d, r) = dotenv_redactor(&[(".env", "PASSPORT_COUNTRY=hr\nCOMPASS_MODE=north\nBYPASS_CACHE=soft\n")]);
    assert_untouched(&r, "hr north soft");
}
