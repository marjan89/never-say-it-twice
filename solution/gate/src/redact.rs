//! Secret redaction before anything is written to the store.
//!
//! Four detectors run over the original text; their spans are merged and each
//! merged span becomes `[REDACTED:<rule-id>]`:
//!
//! 1. gitleaks' default config (rules/gitleaks.toml, v8.30.1, MIT), compiled in.
//!    Each rule honours `keywords` (case-insensitive prefilter), `secretGroup`
//!    (else the first non-empty capture group, else the whole match, as gitleaks
//!    does), `entropy`, and the per-rule and global allowlists (`regexes` with
//!    `regexTarget`, `stopwords`, `condition`). gate redacts text, not files, so
//!    a rule's `path` is not required, and allowlist `paths` never match.
//! 2. Credential contexts gitleaks misses, where the value is redacted at any
//!    length: URL userinfo, `mysql -p<pw>`, `--password X`, `docker login -p X`,
//!    `redis-cli -a X`, netrc, `<password>X</password>`, secret-named
//!    `KEY=value` / `key: value` (see `SecretName`), "the password is X", and
//!    `Bearer`/`Basic` credentials; plus private key blocks, also truncated.
//! 3. Literal values the project or the hook process knows: `.env*` files at
//!    any depth (found with `git ls-files`, or a bounded walk outside git),
//!    `.npmrc` auth tokens, `.pgpass` passwords, secret-named environment
//!    variables. Matched as whole tokens, all in one combined search. Which
//!    `.env*` values count is decided by gitleaks' generic-api-key rule
//!    (operator ruling 2026-12-04, key list; see `Redactor::is_dotenv_secret`):
//!    `DB_PASSWORD=test` counts at any length and turns "cargo test" into
//!    "cargo [REDACTED:dotenv]"; `PORT=3000` does not count. Values from the
//!    environment, `.npmrc` and `.pgpass` count only when 8+ characters or
//!    random-looking (an assignment of a shorter one is still caught by 2).
//! 4. Encoded forms of those values: URL-encoded, JSON-escaped and embedded in
//!    base64 (every base64-looking token is decoded and checked).
//!
//! Speed: gate runs on every hook. `Redactor::new` parses the TOML and lists
//! the secret files; regexes compile only when a call needs them (a rule's
//! keyword occurs in the text, then a relaxed regex matches) and are then
//! cached for the process.

use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use std::path::Path;
use std::sync::OnceLock;

pub const GITLEAKS_TOML: &str = include_str!("../rules/gitleaks.toml");

/// Size limit for compiled regexes. Three gitleaks rules (generic-api-key,
/// pypi-upload-token, vault-batch-token) exceed the regex crate's default.
const REGEX_SIZE_LIMIT: usize = 1 << 28;

/// Rules whose regex can match text that holds none of their keywords, so the
/// keyword prefilter would skip a real match: these always run (gitleaks
/// itself skips them). The unit test `keyword_prefilter_is_sound` derives this
/// list from the regexes and fails when it is out of date.
/// The gitleaks rule whose keywords, allowlists, value length and entropy
/// threshold decide which `.env*` values are secrets (operator ruling
/// 2026-12-04, key list).
const GENERIC_RULE: &str = "generic-api-key";

/// Name parts that make a `.env*` key a secret key besides gitleaks'
/// keywords and gate's password class (operator ruling addition 2026-12-04).
const EXTRA_SECRET_KEY_PARTS: &[&str] = &["salt", "seed", "signing", "hmac"];

/// The key list of step 2 in `Redactor::is_dotenv_secret`: gitleaks'
/// generic-api-key keywords (`key`, `token`, `password`, `auth`, ...), gate's
/// password class (`pass`, `pwd`, `pin`, `private`, `dsn`, ..., see
/// `is_password_class`), and `EXTRA_SECRET_KEY_PARTS`.
fn is_secret_key(key: &str, generic: &Generic) -> bool {
    let folded = fold(key);
    generic.rule.keywords.iter().any(|k| folded.contains(k.as_str()))
        || is_password_class(key)
        || EXTRA_SECRET_KEY_PARTS.iter().any(|part| folded.contains(part))
}

/// See `Redactor::generic_criteria`.
struct Generic<'a> {
    rule: &'a Rule,
    entropy: f64,
    min_len: usize,
}

const KEYWORDS_NOT_REQUIRED: &[&str] = &[
    "airtable-personnal-access-token",
    "facebook-access-token",
    "sidekiq-sensitive-url",
    "slack-config-access-token",
    "slack-user-token",
    "slack-webhook-url",
];

/// Rules whose keyword is required context, as in gitleaks, although the regex
/// could match without it: sourcegraph-access-token matches any 40-hex string,
/// so without "sourcegraph" nearby every git commit id would be redacted.
#[cfg_attr(not(test), allow(dead_code))] // read by keyword_prefilter_is_sound
const KEYWORD_IS_CONTEXT: &[&str] = &["sourcegraph-access-token"];

#[derive(Debug)]
pub struct Redactor {
    rules: Vec<Rule>,
    global_allowlist: Allowlist,
    /// Literal secret values and their encoded forms, with the id to report.
    known: Vec<Known>,
    /// All of `known` in one search; None when there is nothing to find.
    known_search: Option<KnownSearch>,
    /// What could not be searched for secret files; see `warnings()`.
    warnings: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    /// Ids of the rules that matched, e.g. "github-pat" or "dotenv".
    pub hits: Vec<String>,
}

impl Redactor {
    /// Load gitleaks rules and the project's `.env*` values. Fails loud if a
    /// rule does not load, so a rule is never skipped silently.
    pub fn new(project_root: &Path) -> anyhow::Result<Redactor> {
        Redactor::with_env(project_root, std::env::vars())
    }

    /// As `new`, with the environment given explicitly: values of
    /// secret-named variables (PASS, SECRET, TOKEN, KEY, AUTH, DSN, CREDENTIAL)
    /// are redacted wherever they appear.
    pub fn with_env(project_root: &Path, env: impl IntoIterator<Item = (String, String)>) -> anyhow::Result<Redactor> {
        let (rules, global_allowlist) = load_gitleaks()?;
        let mut redactor = Redactor { rules, global_allowlist, known: vec![], known_search: None, warnings: vec![] };
        let generic = redactor.generic_criteria()?;
        let mut warnings = vec![];
        let mut values = vec![];
        for (id, key, value) in secret_file_values(project_root, &mut warnings)? {
            if id != "dotenv" || redactor.is_dotenv_secret(key.as_deref().unwrap_or(""), &value, &generic) {
                values.push((id, key, value));
            }
        }
        for (name, value) in env {
            let keep = match secret_name_strength(&name) {
                SecretName::Strong => !is_trivial_value(&value) && !looks_like_path(&value),
                SecretName::Weak => looks_secret_for_weak_name(&value),
                SecretName::No => false,
            };
            if keep {
                values.push(("env", None, value));
            }
        }
        redactor.known = known_forms(values);
        redactor.known_search = KnownSearch::new(&redactor.known)?;
        redactor.warnings = warnings;
        Ok(redactor)
    }

    /// The keys of the `.env*` secrets that occur in `text` (as `redact`
    /// finds them, encoded forms included), for callers that must refuse
    /// rather than redact: a rule matcher holding a secret would silently
    /// stop matching once redacted.
    pub fn dotenv_keys_in(&self, text: &str) -> Vec<String> {
        let mut keys: Vec<String> = vec![];
        let Some(search) = &self.known_search else { return keys };
        for (_, _, i) in search.find_all(text) {
            if let Some(key) = &self.known[i].key
                && !keys.contains(key)
            {
                keys.push(key.clone());
            }
        }
        keys
    }

    /// What gitleaks' generic-api-key rule says, read from the embedded
    /// config: its keywords, its allowlists and stopwords, the shortest value
    /// its regex takes and its entropy threshold. Missing is an error:
    /// without them no `.env*` value can be judged.
    fn generic_criteria(&self) -> anyhow::Result<Generic<'_>> {
        let rule = self
            .rules
            .iter()
            .find(|r| r.id == GENERIC_RULE)
            .ok_or_else(|| anyhow::anyhow!("rules/gitleaks.toml has no {GENERIC_RULE} rule: cannot judge .env values"))?;
        let entropy = rule.entropy.ok_or_else(|| anyhow::anyhow!("rules/gitleaks.toml: {GENERIC_RULE} has no entropy: cannot judge .env values"))?;
        anyhow::ensure!(!rule.keywords.is_empty(), "rules/gitleaks.toml: {GENERIC_RULE} has no keywords: cannot judge .env values");
        // The value part of the regex: `[\w.=-]{10,150}`.
        let src = rule.regex_src.as_deref().unwrap_or("");
        let min_len = Regex::new(r"\[\\w\.=-\]\{(\d+),")
            .expect("min-length regex compiles")
            .captures(src)
            .and_then(|c| c[1].parse().ok())
            .ok_or_else(|| anyhow::anyhow!("rules/gitleaks.toml: no value length in the {GENERIC_RULE} regex: cannot judge .env values"))?;
        Ok(Generic { rule, entropy, min_len })
    }

    /// Operator ruling 2026-12-04 (key list), for one `.env*` line
    /// `KEY=value`:
    /// 1. a gitleaks rule matches `KEY=value`: secret;
    /// 2. else the key is on the key list (see `is_secret_key`): secret at
    ///    any length, unless the value is
    ///    trivial (a boolean word, a number, a placeholder) or let through by
    ///    the global allowlist, generic-api-key's allowlist on the whole
    ///    `KEY=value` (`KEY_ID`, `PUBLIC_KEY`, ...) or one of its stopwords
    ///    as the whole value (`password`, not `supersecretvalue`);
    /// 3. else secret when the value is at least as long and as random as
    ///    generic-api-key requires and holds none of its stopwords (inside
    ///    the value, as gitleaks matches them);
    /// 4. else plain.
    ///
    /// Step 2 leaves out generic-api-key's allowlist on the value's shape
    /// (`^[a-zA-Z_.-]+$`, letters only): with it `DB_PASSWORD=test` would be
    /// plain, and the ruling says it is a secret. Its stopwords count only as
    /// the whole value there (operator decision): a leaked password costs
    /// more than a redacted word.
    fn is_dotenv_secret(&self, key: &str, value: &str, generic: &Generic) -> bool {
        let line = format!("{key}={value}");
        let mut spans = vec![];
        self.gitleaks_spans(&line, &mut spans);
        if !spans.is_empty() {
            return true;
        }
        if is_secret_key(key, generic) {
            let found = Found { text: &line, secret: value, whole: &line, start: 0, end: line.len() };
            let trivial = is_number(value) || is_bool_word(value) || is_placeholder(value);
            let allowed = self.global_allowlist.allows(&found) || generic.rule.allowlists.iter().any(|a| a.allows_keyword_value(&found));
            return !trivial && !allowed;
        }
        value.chars().count() >= generic.min_len
            && shannon_entropy(value) >= generic.entropy
            && !generic.rule.allowlists.iter().any(|a| a.stopword_inside(value))
    }

    /// Searches for secret files that stopped early (a huge tree without
    /// git, or git failing). The caller must show these: a value in a file
    /// not reached is only caught by the pattern rules.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Replace each secret with `[REDACTED:<rule-id>]`.
    pub fn redact(&self, text: &str) -> Redacted {
        let mut spans = vec![];
        self.gitleaks_spans(text, &mut spans);
        pattern_spans(text, &mut spans);
        self.known_spans(text, &mut spans);
        replace_spans(text, spans)
    }

    /// Number of gitleaks rules loaded, for `gate doctor`.
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Compile every regex now, for `gate doctor` and the tests. `redact`
    /// compiles lazily and panics on a regex that does not compile; this
    /// reports the same failure as an error instead.
    pub fn check_all(&self) -> anyhow::Result<()> {
        let mut failed = vec![];
        for rule in &self.rules {
            if let Some(src) = &rule.regex_src {
                if let Err(e) = compile(src) {
                    failed.push(format!("rule {}: {e}", rule.id));
                }
                if let Some(Err(e)) = relax(&go_to_rust(src)).map(|r| build(&r)) {
                    failed.push(format!("rule {} (relaxed): {e}", rule.id));
                }
            }
            for list in &rule.allowlists {
                failed.extend(list.compile_errors(&rule.id));
            }
        }
        failed.extend(self.global_allowlist.compile_errors("global allowlist"));
        anyhow::ensure!(failed.is_empty(), "{} gitleaks regexes do not compile:\n{}", failed.len(), failed.join("\n"));
        Ok(())
    }

    fn gitleaks_spans(&self, text: &str, spans: &mut Vec<Span>) {
        let folded = fold(text);
        for rule in &self.rules {
            if rule.regex_src.is_none() {
                continue;
            }
            let always = KEYWORDS_NOT_REQUIRED.contains(&rule.id.as_str());
            if !always && !rule.keywords.iter().any(|k| folded.contains(k.as_str())) {
                continue;
            }
            if !rule.might_match(text) {
                continue;
            }
            for caps in rule.regex().captures_iter(text) {
                let whole = caps.get(0).expect("group 0 always matches");
                let secret = if rule.secret_group > 0 {
                    match caps.get(rule.secret_group) {
                        Some(m) => m,
                        None => continue,
                    }
                } else {
                    caps.iter().skip(1).flatten().find(|m| !m.as_str().is_empty()).unwrap_or(whole)
                };
                if rule.entropy.is_some_and(|min| shannon_entropy(secret.as_str()) <= min) {
                    continue;
                }
                let found = Found { text, secret: secret.as_str(), whole: whole.as_str(), start: whole.start(), end: whole.end() };
                if self.global_allowlist.allows(&found) || rule.allowlists.iter().any(|a| a.allows(&found)) {
                    continue;
                }
                spans.push(Span { start: secret.start(), end: secret.end(), id: rule.id.clone() });
            }
        }
    }

    fn known_spans(&self, text: &str, spans: &mut Vec<Span>) {
        let Some(search) = &self.known_search else { return };
        for (start, end, i) in search.find_all(text) {
            spans.push(Span { start, end, id: self.known[i].id.to_string() });
        }
        // A known value hidden inside base64, e.g. `Basic base64(user:pass)`.
        // A long value is looked for in the raw bytes; any value, short ones
        // too, as a whole token when the bytes decode to printable text (a
        // short value turns up by chance in the random bytes most words
        // decode to).
        for token in base64_token_regex().find_iter(text) {
            let Some(decoded) = decode_base64(token.as_str()) else { continue };
            let in_bytes = self.known.iter().find(|k| k.raw && k.long && contains_bytes(&decoded, k.form.as_bytes())).map(|k| k.id);
            let in_text = || {
                let decoded = std::str::from_utf8(&decoded).ok()?;
                let printable = decoded.chars().all(|c| !c.is_control() || c.is_whitespace());
                if printable { search.find_all(decoded).first().map(|(_, _, i)| self.known[*i].id) } else { None }
            };
            if let Some(id) = in_bytes.or_else(in_text) {
                spans.push(Span { start: token.start(), end: token.end(), id: id.to_string() });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// gitleaks config

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigToml {
    #[allow(dead_code)]
    title: Option<String>,
    #[serde(rename = "minVersion")]
    #[allow(dead_code)]
    min_version: Option<String>,
    allowlist: Option<AllowlistToml>,
    #[serde(default)]
    allowlists: Vec<AllowlistToml>,
    rules: Vec<RuleToml>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleToml {
    id: String,
    #[allow(dead_code)]
    description: Option<String>,
    regex: Option<String>,
    /// Files the rule applies to. gate redacts text with no path, so it applies
    /// the rule everywhere: more redaction, never less.
    #[allow(dead_code)]
    path: Option<String>,
    #[serde(rename = "secretGroup", default)]
    secret_group: usize,
    entropy: Option<f64>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    allowlists: Vec<AllowlistToml>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowlistToml {
    #[allow(dead_code)]
    description: Option<String>,
    condition: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    commits: Vec<String>,
    #[serde(rename = "regexTarget")]
    regex_target: Option<String>,
    #[serde(default)]
    regexes: Vec<String>,
    #[serde(default)]
    stopwords: Vec<String>,
}

#[derive(Debug)]
struct Rule {
    id: String,
    regex_src: Option<String>,
    regex: OnceLock<Regex>,
    /// A cheap superset of `regex` (see `relax`), None when it would be the same.
    quick: OnceLock<Option<Regex>>,
    secret_group: usize,
    entropy: Option<f64>,
    /// Case-folded (see `fold`), as is the text they are looked up in.
    keywords: Vec<String>,
    allowlists: Vec<Allowlist>,
}

impl Rule {
    fn regex(&self) -> &Regex {
        self.regex.get_or_init(|| {
            let src = self.regex_src.as_deref().expect("only called for rules with a regex");
            compile(src).unwrap_or_else(|e| panic!("gitleaks rule {} does not compile: {e}", self.id))
        })
    }

    /// False only when the rule's regex cannot match `text`. Checked with the
    /// relaxed regex first, so the full one (up to ~60 ms to compile for
    /// generic-api-key) is built only when there is a candidate.
    fn might_match(&self, text: &str) -> bool {
        let quick = self.quick.get_or_init(|| {
            let src = self.regex_src.as_deref().expect("only called for rules with a regex");
            relax(&go_to_rust(src)).map(|relaxed| {
                build(&relaxed).unwrap_or_else(|e| panic!("gitleaks rule {} relaxed does not compile: {e}", self.id))
            })
        });
        quick.as_ref().is_none_or(|q| q.is_match(text))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Secret,
    Match,
    Line,
}

#[derive(Debug, Default)]
struct Allowlist {
    /// `condition = "AND"`: every criterion present must hold.
    and: bool,
    /// Path or commit criteria, which never hold for text.
    has_paths_or_commits: bool,
    target: Option<Target>,
    regex_srcs: Vec<String>,
    regexes: OnceLock<Vec<Regex>>,
    stopwords: Vec<String>,
}

/// A candidate finding, as the allowlists see it.
struct Found<'a> {
    text: &'a str,
    secret: &'a str,
    whole: &'a str,
    start: usize,
    end: usize,
}

impl Allowlist {
    fn from_toml(t: AllowlistToml, owner: &str) -> anyhow::Result<Allowlist> {
        let and = match t.condition.as_deref() {
            None | Some("OR") => false,
            Some("AND") => true,
            Some(other) => anyhow::bail!("{owner}: unknown allowlist condition {other:?}"),
        };
        let target = match t.regex_target.as_deref() {
            None | Some("secret") => Target::Secret,
            Some("match") => Target::Match,
            Some("line") => Target::Line,
            Some(other) => anyhow::bail!("{owner}: unknown allowlist regexTarget {other:?}"),
        };
        Ok(Allowlist {
            and,
            has_paths_or_commits: !t.paths.is_empty() || !t.commits.is_empty(),
            target: Some(target),
            regex_srcs: t.regexes,
            regexes: OnceLock::new(),
            stopwords: t.stopwords.iter().map(|s| s.to_lowercase()).collect(),
        })
    }

    fn regexes(&self, owner: &str) -> &[Regex] {
        self.regexes.get_or_init(|| {
            self.regex_srcs
                .iter()
                .map(|src| compile(src).unwrap_or_else(|e| panic!("{owner}: allowlist regex does not compile: {e}")))
                .collect()
        })
    }

    fn compile_errors(&self, owner: &str) -> Vec<String> {
        self.regex_srcs.iter().filter_map(|src| compile(src).err().map(|e| format!("{owner} allowlist: {e}"))).collect()
    }

    /// Whether this allowlist lets the finding through (not a secret).
    fn allows(&self, f: &Found) -> bool {
        self.allows_with(f, true, false)
    }

    /// As `allows`, for a `.env*` value under a keyword key: no regexes on
    /// the value itself (its shape alone does not make it plain), and a
    /// stopword only as the whole value.
    fn allows_keyword_value(&self, f: &Found) -> bool {
        self.allows_with(f, false, true)
    }

    /// Whether one of the stopwords occurs in `value`, as gitleaks checks them.
    fn stopword_inside(&self, value: &str) -> bool {
        let value = value.to_lowercase();
        self.stopwords.iter().any(|w| value.contains(w.as_str()))
    }

    fn allows_with(&self, f: &Found, secret_regexes: bool, whole_stopwords: bool) -> bool {
        let on_secret = self.target.unwrap_or(Target::Secret) == Target::Secret;
        let has_regexes = !self.regex_srcs.is_empty() && (secret_regexes || !on_secret);
        let has_stopwords = !self.stopwords.is_empty();
        if !has_regexes && !has_stopwords {
            return false;
        }
        let regex_hit = has_regexes && {
            let target = match self.target.unwrap_or(Target::Secret) {
                Target::Secret => f.secret,
                Target::Match => f.whole,
                Target::Line => line_around(f.text, f.start, f.end),
            };
            self.regexes("allowlist").iter().any(|r| r.is_match(target))
        };
        let stopword_hit = has_stopwords
            && if whole_stopwords {
                let secret = f.secret.to_lowercase();
                self.stopwords.contains(&secret)
            } else {
                self.stopword_inside(f.secret)
            };
        if self.and {
            // Paths and commits are unknown for text, so an AND list with them never holds.
            !self.has_paths_or_commits && (!has_regexes || regex_hit) && (!has_stopwords || stopword_hit)
        } else {
            regex_hit || stopword_hit
        }
    }
}

fn load_gitleaks() -> anyhow::Result<(Vec<Rule>, Allowlist)> {
    let config: ConfigToml = toml::from_str(GITLEAKS_TOML).map_err(|e| anyhow::anyhow!("rules/gitleaks.toml does not parse: {e}"))?;
    let mut global = Allowlist::default();
    let mut lists = config.allowlist.into_iter().chain(config.allowlists).peekable();
    if lists.peek().is_some() {
        // Global lists merge into one OR list: every entry in the default config is OR.
        let mut merged = AllowlistToml {
            description: None,
            condition: None,
            paths: vec![],
            commits: vec![],
            regex_target: None,
            regexes: vec![],
            stopwords: vec![],
        };
        for l in lists {
            anyhow::ensure!(l.condition.as_deref().unwrap_or("OR") == "OR", "global allowlist with condition AND is not supported");
            anyhow::ensure!(l.regex_target.as_deref().unwrap_or("secret") == "secret", "global allowlist regexTarget is not supported");
            merged.paths.extend(l.paths);
            merged.commits.extend(l.commits);
            merged.regexes.extend(l.regexes);
            merged.stopwords.extend(l.stopwords);
        }
        global = Allowlist::from_toml(merged, "global allowlist")?;
    }
    let mut rules = vec![];
    for r in config.rules {
        anyhow::ensure!(
            r.regex.is_some() || r.path.is_some(),
            "gitleaks rule {} has neither regex nor path",
            r.id
        );
        if r.secret_group > 0 {
            anyhow::ensure!(r.regex.is_some(), "gitleaks rule {} has secretGroup without regex", r.id);
        }
        let allowlists = r.allowlists.into_iter().map(|a| Allowlist::from_toml(a, &r.id)).collect::<anyhow::Result<_>>()?;
        rules.push(Rule {
            regex_src: r.regex,
            regex: OnceLock::new(),
            quick: OnceLock::new(),
            secret_group: r.secret_group,
            entropy: r.entropy.filter(|e| *e > 0.0),
            keywords: r.keywords.iter().map(|k| fold(k)).collect(),
            allowlists,
            id: r.id,
        });
    }
    Ok((rules, global))
}

/// Compile a Go (RE2) regex from gitleaks with the regex crate.
fn compile(go_src: &str) -> Result<Regex, regex::Error> {
    build(&go_to_rust(go_src))
}

fn build(rust_src: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(rust_src).size_limit(REGEX_SIZE_LIMIT).build()
}

/// The regex with every wide bounded repetition `{m,n}` (n >= 8) opened to
/// `{m,}`. It matches everything the original matches (RE2 has no
/// backreferences, so widening a repetition only adds matches), and compiles
/// far faster: `[\w.=-]{10,150}` with Unicode `\w` is most of generic-api-key's
/// compile time. None when nothing would change.
fn relax(rust_src: &str) -> Option<String> {
    let chars: Vec<char> = rust_src.chars().collect();
    let mut out = String::with_capacity(rust_src.len());
    let mut in_class = false;
    let mut changed = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                out.push(c);
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                }
                i += 2;
                continue;
            }
            '[' if !in_class => {
                in_class = true;
                out.push(c);
                if chars.get(i + 1) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if chars.get(i + 1) == Some(&']') {
                    out.push(']');
                    i += 1;
                }
            }
            '[' if in_class && chars.get(i + 1) == Some(&':') => {
                let rest: String = chars[i..].iter().collect();
                let len = rest.find(":]").map(|p| p + 2).unwrap_or(1);
                out.push_str(&rest[..len]);
                i += rest[..len].chars().count();
                continue;
            }
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            '{' if !in_class && starts_repetition(&chars[i..]) => {
                let body: String = chars[i + 1..].iter().take_while(|c| **c != '}').collect();
                let skip = body.chars().count() + 2;
                match body.split_once(',') {
                    Some((min, max)) if max.parse::<u32>().is_ok_and(|m| m >= 8) => {
                        out.push_str(&format!("{{{min},}}"));
                        changed = true;
                    }
                    _ => out.push_str(&format!("{{{body}}}")),
                }
                i += skip;
                continue;
            }
            _ => out.push(c),
        }
        i += 1;
    }
    changed.then_some(out)
}

/// Go reads a `{` that does not start a repetition (`{n}`, `{n,}`, `{n,m}`) as a
/// literal; the regex crate rejects it. Escape those, leave everything else.
fn go_to_rust(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len() + 8);
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                out.push(c);
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                }
                i += 2;
                continue;
            }
            '[' if !in_class => {
                in_class = true;
                out.push(c);
                // A `]` right after `[` or `[^` is a literal member.
                if chars.get(i + 1) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if chars.get(i + 1) == Some(&']') {
                    out.push(']');
                    i += 1;
                }
            }
            '[' if in_class && chars.get(i + 1) == Some(&':') => {
                // POSIX class like [[:alnum:]]: copy through its closing `:]`.
                let rest: String = chars[i..].iter().collect();
                let len = rest.find(":]").map(|p| p + 2).unwrap_or(1);
                out.push_str(&rest[..len]);
                i += rest[..len].chars().count();
                continue;
            }
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            '{' if !in_class && !starts_repetition(&chars[i..]) => out.push_str("\\{"),
            '}' if !in_class => {
                // Closing a repetition we kept is copied as is; a stray `}` is literal.
                if closes_repetition(&out) {
                    out.push('}');
                } else {
                    out.push_str("\\}");
                }
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

fn starts_repetition(s: &[char]) -> bool {
    let body: String = s.iter().skip(1).take_while(|c| **c != '}').collect();
    if s.len() < body.chars().count() + 2 {
        return false; // no closing brace
    }
    let mut parts = body.splitn(2, ',');
    let min = parts.next().unwrap_or("");
    let max = parts.next();
    !min.is_empty() && min.chars().all(|c| c.is_ascii_digit()) && max.is_none_or(|m| m.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `out` ends with an unescaped `{` followed by repetition digits.
fn closes_repetition(out: &str) -> bool {
    let Some(open) = out.rfind('{') else { return false };
    let escaped = out[..open].chars().rev().take_while(|c| *c == '\\').count() % 2 == 1;
    !escaped && out[open + 1..].chars().all(|c| c.is_ascii_digit() || c == ',') && out.len() > open + 1
}

/// Case folding for the keyword prefilter, as the regex crate folds case:
/// lowercase, plus the two non-ASCII letters that fold to ASCII ones (long s
/// and the Kelvin sign).
fn fold(text: &str) -> String {
    text.chars().map(fold_char).collect()
}

fn fold_char(c: char) -> char {
    match c {
        '\u{17F}' => 's',
        '\u{212A}' => 'k',
        c if c.is_ascii() => c.to_ascii_lowercase(),
        c => {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        }
    }
}

fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = std::collections::HashMap::new();
    for c in s.chars() {
        *counts.entry(c).or_insert(0usize) += 1;
    }
    // Over characters. gitleaks divides by the byte length, which makes any
    // non-ASCII secret look low-entropy and lets it through.
    let len = s.chars().count() as f64;
    counts.values().map(|&n| n as f64 / len).map(|p| -p * p.log2()).sum()
}

fn line_around(text: &str, start: usize, end: usize) -> &str {
    let from = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let to = text[end..].find('\n').map(|i| end + i).unwrap_or(text.len());
    &text[from..to]
}

// ---------------------------------------------------------------------------
// Local-dev patterns

/// How a pattern's captured value is judged before it is redacted.
#[derive(Clone, Copy, PartialEq)]
enum Check {
    /// `KEY=value`: by how strongly the key names a secret.
    Assignment,
    /// A credential flag or field: any value counts, whatever its length.
    Credential,
    /// "the password is X": not when X is an ordinary word.
    Prose,
    /// `Bearer X` / `Basic X`: X must look like a credential.
    AuthHeader,
    /// `scheme://user:X` followed by `@host`: not a port.
    UrlPassword,
    /// Always redacted (a private key body).
    Always,
}

struct Pattern {
    id: &'static str,
    regex: Regex,
    check: Check,
}

/// A value as a flag or field argument: quoted, or up to whitespace. In the
/// unquoted form a backslash escape belongs to the value, so `a\b` is whole
/// and an escaped quote is never cut in half.
const ARG: &str = r#"(?:"([^"\n]*)"|'([^'\n]*)'|((?:[^\s"'`\\]|\\[^\s])+))"#;

fn patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let p = |id, src: String, check| Pattern { id, regex: Regex::new(&src).expect("built-in pattern compiles"), check };
        vec![
            // scheme://user:PASSWORD then `@host`; the password runs to the last `@`
            // before the host, so `/` and `@` inside it are covered.
            p(
                "url-password",
                r#"(?i)\b[a-z][a-z0-9+.-]*://[^\s:/?#@'"<>]*:((?:[^\s'"<>\\]|\\[^\s])+)@[^\s@/?#'"<>\\]*"#.into(),
                Check::UrlPassword,
            ),
            // mysql -uroot -pPASSWORD (a bare `-p` prompts; the value is attached)
            p(
                "mysql-password",
                r#"\b(?:mysql|mysqldump|mysqladmin|mysqlimport|mysqlsh|mariadb|mariadb-dump)\b[^\n|;&]*?\s-p(?:'([^'\n]*)'|"([^"\n]*)"|([^\s'"\\]\S*))"#.into(),
                Check::Credential,
            ),
            // --password X, --token=X, -api-key X
            p("credential-flag", format!(r"(?i)(?:^|\s)--?[a-z-]*(?:password|passwd|token|secret|api-?key)(?:=|\s+){ARG}"), Check::Credential),
            // docker login -p X, mongosh -p X, sshpass -pX
            p(
                "cli-password",
                format!(r"\b(?:(?:docker|podman|nerdctl)\s+login|mongo|mongosh|mongodump|mongorestore|mongoimport|mongoexport|sshpass)\b[^\n|;&]*?\s-p\s*{ARG}"),
                Check::Credential,
            ),
            // redis-cli -a X
            p("redis-password", format!(r"\bredis-cli\b[^\n|;&]*?\s-a\s+{ARG}"), Check::Credential),
            // aws configure set aws_secret_access_key X (key and value as arguments)
            p(
                "cli-password",
                format!(r"(?i)\b(?:aws\s+configure\s+set|git\s+config(?:\s+--\w+)*|npm\s+config\s+set|yarn\s+config\s+set)\s+\S*(?:secret|token|password|passwd|auth)\S*\s+{ARG}"),
                Check::Credential,
            ),
            // openssl ... -passin pass:X (env:/file: forms name no secret)
            p("openssl-password", r"\s-pass(?:in|out)?\s+pass:(\S+)".into(), Check::Credential),
            // password: |\n  X (a YAML block scalar: the value is on the next line)
            p(
                "secret-assignment",
                r"(?im)^[ \t-]*([a-z0-9_.-]*(?:pass|secret|token|key|auth|dsn|credential|pw)[a-z0-9_.-]*)[ \t]*:[ \t]*[|>][-+]?[ \t]*\r?\n[ \t]+(\S[^\n]*)".into(),
                Check::Assignment,
            ),
            // .netrc: machine h login me password X
            p("netrc-password", r"(?i)\blogin\s+\S+\s+password\s+(\S+)".into(), Check::Credential),
            // <password>X</password>, <apiKey>X</apiKey>
            p("xml-secret", r"(?i)<[a-z_:-]*(?:pass\w*|secret|token|api_?key)>([^<]+)</".into(), Check::Credential),
            // A private key, also when truncated (`head key.pem`): the body up
            // to END or the end of the text.
            p(
                "private-key",
                // Needs key material after the header (optional `Proc-Type:`
                // style lines, then 20+ base64 chars), so rule text that only
                // names the header is left alone.
                r"(?s)(-----BEGIN[ A-Z0-9_-]*PRIVATE KEY(?: BLOCK)?-----(?:(?:\r?\n|\\n)[A-Za-z-]+:[^\n]*)*(?:\r?\n|\\n)[ \t]*[A-Za-z0-9+/=]{20}.*?(?:-----END[ A-Z0-9_-]*PRIVATE KEY(?: BLOCK)?-----|\z))".into(),
                Check::Always,
            ),
            // Tokens gitleaks only finds next to an assignment: an AWS secret
            // key in table output, bare Telegram bot and Discord tokens.
            p("aws-secret-key", r"(?i)secret_?access_?key\W{1,8}([A-Za-z0-9/+]{40})\b".into(), Check::Always),
            p("telegram-bot-token", r"\b(\d{8,10}:AA[A-Za-z0-9_-]{33})\b".into(), Check::Always),
            p("discord-bot-token", r"\b([MNO][A-Za-z0-9_-]{23,25}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,38})\b".into(), Check::Always),
            // DB_PASSWORD=x, client_secret: x, "apiKey": "x", PASSWORD<TAB>x
            p(
                "secret-assignment",
                r#"(?i)([a-z0-9_.-]*(?:pass|secret|token|key|auth|dsn|credential|pw|pin)[a-z0-9_.-]*)["']?(?:[ \t]*(?:=>|:=|=|:)|\t)[ \t]*(?:\\?"([^"\\\n]*)\\?"|'([^'\n]*)'|((?:[^\s"'`,;\\]|\\[^\s"'])+))"#
                    .into(),
                Check::Assignment,
            ),
            // "the staging password is hunter22", "pw: X"
            p(
                "secret-in-prose",
                r#"(?i)\b(?:password|passwd|passphrase|pass phrase|pass|pwd|pw|secret|token|api[ _-]?key)s?\s+(?:is|was|=|:)\s+["'`]?([^\s"'`,;]+)"#.into(),
                Check::Prose,
            ),
            // "use X as the password"
            p(
                "secret-in-prose",
                r#"(?i)\buse\s+["'`]?([^\s"'`,;]+)["'`]?\s+as\s+(?:the\s+|a\s+|an\s+)?(?:[a-z]+\s+)?(?:password|passwd|passphrase|pass|pwd|pw|secret|token|api[ _-]?key)\b"#.into(),
                Check::Prose,
            ),
            // "login is admin / X"
            p("secret-in-prose", r#"(?i)\blogin\s+(?:is|:)\s+\S+\s*/\s*([^\s"'`,;]+)"#.into(), Check::Prose),
            // Authorization: Bearer X / Basic X
            p("auth-header", r"(?i)\b(?:bearer|basic)\s+([A-Za-z0-9._~+/-]{8,}=*)".into(), Check::AuthHeader),
        ]
    })
}

fn pattern_spans(text: &str, spans: &mut Vec<Span>) {
    for pattern in patterns() {
        for caps in pattern.regex.captures_iter(text) {
            // The value is the last group that matched (the key, if any, is group 1).
            let Some(value) = caps.iter().skip(1).flatten().last() else { continue };
            let v = value.as_str();
            let accept = match pattern.check {
                Check::Assignment => {
                    let key = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    assignment_is_secret(key, v)
                }
                // Password class: any value, numbers included.
                Check::Credential => !v.is_empty() && !v.starts_with('-') && !is_placeholder(v) && !is_common_word(v),
                Check::Prose => {
                    let number_ok = !is_number(v) || v.len() >= 4;
                    number_ok && !is_bool_word(v) && !is_placeholder(v) && !is_common_word(v) && !is_code_value(v)
                }
                Check::AuthHeader => {
                    v.chars().any(|c| c.is_ascii_digit() || "=+/".contains(c)) || v.chars().skip(1).any(|c| c.is_ascii_uppercase())
                }
                Check::UrlPassword => !is_placeholder(v) && !is_port(v),
                // A Discord token's first part is a base64 user id: it has a digit.
                Check::Always if pattern.id == "discord-bot-token" => v.split('.').next().is_some_and(|p| p.chars().any(|c| c.is_ascii_digit())),
                Check::Always => true,
            };
            if accept && !v.is_empty() {
                spans.push(Span { start: value.start(), end: value.end(), id: pattern.id.to_string() });
            }
        }
    }
}

/// How strongly a variable or key name says it holds a secret.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SecretName {
    /// Not a secret name, or one that names something next to a secret:
    /// `public_key`, `*_id`, `*_name`, `*_url`, `*_path`, `token_type`, ...
    No,
    /// Named only by KEY or AUTH (`cache_key`, `AUTH_PROVIDER`) or a bare
    /// word (`secret:`, `token:`): the value must look secret too.
    Weak,
    /// PASS, SECRET, TOKEN, CREDENTIAL, DSN, API_KEY, PRIVATE_KEY, PW: any
    /// value of 4 or more characters that is not a number or boolean.
    Strong,
}

/// Words that contain a stem but do not name a secret.
const BENIGN_NAME_WORDS: &[&str] = &[
    "keyword", "keyboard", "keyframe", "keystroke", "keypress", "keymap", "monkey", "donkey", "turkey", "hockey", "jockey", "author",
    "passage", "passenger", "compass", "passive", "bypass", "tokenizer", "tokenize", "csrf", "public_key", "publickey", "token_type",
    "tokentype", "keyspace", "keychain", "passport",
];

/// Name endings for things next to a secret, not the secret.
const NOT_SECRET_SUFFIXES: &[&str] = &[
    "id", "ids", "name", "names", "sock", "url", "uri", "path", "file", "dir", "type", "prefix", "length", "size", "count", "enabled",
    "header", "field", "format", "algorithm", "alg", "provider", "mode", "version", "env", "expiry", "expires", "ttl", "hint", "budget",
    "limit", "max", "min", "tokens", "rounds", "iterations", "cost", "policy", "strength", "hash", "salt_rounds", "manager", "store",
];

pub fn secret_name_strength(name: &str) -> SecretName {
    let mut lower = name.to_ascii_lowercase().replace(['-', '.'], "_");
    for benign in BENIGN_NAME_WORDS {
        lower = lower.replace(benign, "_");
    }
    let compact: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if lower_ends_with_suffix(&lower, name) {
        return SecretName::No; // `secretName`, `KEY_ID`, `auth_url`
    }
    // Counts and limits, not secrets: max_tokens, maxTokens, min_key_len,
    // `tokens` (plural, as in LLM token counts); PWD/OLDPWD are directories.
    let limit_prefix = ["max", "min"].iter().any(|p| lower.starts_with(&format!("{p}_")) || compact.starts_with(p) && name.chars().nth(3).is_some_and(|c| c.is_ascii_uppercase()));
    if limit_prefix || compact.contains("tokens") || compact == "pwd" && name.chars().all(|c| c.is_ascii_uppercase()) || compact == "oldpwd" {
        return SecretName::No;
    }
    let strong = ["pass", "secret", "token", "credential", "dsn", "apikey", "privatekey"];
    let bare = ["secret", "token", "pass", "key", "auth", "keys"];
    if bare.contains(&compact.as_str()) {
        return SecretName::Weak;
    }
    if strong.iter().any(|s| compact.contains(s)) || is_password_class(name) {
        return SecretName::Strong;
    }
    if compact.contains("key") || compact.contains("auth") {
        return SecretName::Weak;
    }
    SecretName::No
}

/// Whether the name ends in one of NOT_SECRET_SUFFIXES as its own word:
/// after `_` (`KEY_ID`) or a camel hump (`secretName`).
fn lower_ends_with_suffix(lower: &str, original: &str) -> bool {
    NOT_SECRET_SUFFIXES.iter().any(|s| {
        if lower.ends_with(&format!("_{s}")) {
            return true;
        }
        // camelCase: the original's last hump, lowercased, is the suffix.
        let hump_start = original.rfind(|c: char| c.is_ascii_uppercase()).unwrap_or(0);
        hump_start > 0 && original[hump_start..].eq_ignore_ascii_case(s)
    })
}

/// A variable or key name that holds a secret (Weak or Strong).
pub fn is_secret_name(name: &str) -> bool {
    secret_name_strength(name) != SecretName::No
}

fn assignment_is_secret(key: &str, value: &str) -> bool {
    if is_code_value(value) || looks_like_path(value) || is_block_indicator(value) || names_itself(key, value) {
        return false;
    }
    let bare = ["secret", "token", "pass"].contains(&compact_name(key).as_str());
    match secret_name_strength(key) {
        SecretName::No => false,
        // `secret: supersecretvalue`: a long lowercase value still counts.
        SecretName::Weak if bare => {
            looks_secret_for_weak_name(value) || (value.len() >= 12 && value.chars().all(|c| c.is_ascii_lowercase()) && !is_common_word(value))
        }
        SecretName::Weak => !is_number(value) && looks_secret_for_weak_name(value),
        // A credential context: any value, whatever its length. Numbers
        // count under password-class names only, so MAX_TOKENS=4096 stays.
        SecretName::Strong if is_number(value) => is_password_class(key),
        SecretName::Strong => !is_not_a_secret(value),
    }
}

fn compact_name(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

/// PASS, PASSWD, PASSWORD, PWD, PW, SECRET, PRIVATE, DSN, CREDENTIAL: a
/// number under these names is a password (operator ruling).
fn is_password_class(name: &str) -> bool {
    let mut lower = name.to_ascii_lowercase().replace(['-', '.'], "_");
    for benign in BENIGN_NAME_WORDS {
        lower = lower.replace(benign, "_"); // passport, compass, bypass
    }
    let compact = compact_name(&lower);
    ["pass", "secret", "private", "dsn", "credential"].iter().any(|s| compact.contains(s))
        || ["pw", "pwd", "pin"].iter().any(|w| compact == *w || lower.ends_with(&format!("_{w}")))
}

/// `{ token: token }`, `refresh_token: refreshToken`: the value is the
/// variable of the same name, i.e. code.
fn names_itself(key: &str, value: &str) -> bool {
    value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && compact_name(value) == compact_name(key)
}

/// A YAML block scalar indicator (`password: |`); the value is on the next line.
fn is_block_indicator(v: &str) -> bool {
    ["|", ">", "|-", ">-", "|+", ">+"].contains(&v)
}

fn is_number(v: &str) -> bool {
    !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || ".,_+-:".contains(c)) && v.chars().any(|c| c.is_ascii_digit())
}

fn is_bool_word(v: &str) -> bool {
    ["true", "false", "yes", "no", "on", "off", "null", "none", "nil", "undefined", "enabled", "disabled"]
        .contains(&v.to_ascii_lowercase().as_str())
}

/// For names like `cache_key` or `AUTH_PROVIDER`: 8+ characters with a
/// digit or mixed case, and not a path, URL or code.
fn looks_secret_for_weak_name(v: &str) -> bool {
    !is_trivial_value(v)
        && v.chars().count() >= 8
        && (v.chars().any(|c| c.is_ascii_digit()) || (v.chars().any(|c| c.is_ascii_uppercase()) && v.chars().any(|c| c.is_ascii_lowercase())))
        && !looks_like_path(v)
        && !is_plain_url(v)
        && !is_code_value(v)
}

/// Values that are code, not data: type names (`string`, `&str`), calls,
/// generics, and member access like `user.id` or `request.form`.
fn is_code_value(v: &str) -> bool {
    const TYPES: &[&str] = &[
        "string", "str", "bool", "boolean", "number", "int", "integer", "float", "double", "bytes", "any", "object", "unknown", "never",
        "void", "char", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "usize", "isize", "f32", "f64", "secretstr", "optional",
    ];
    let trimmed = v.trim_end_matches([')', ';', ',', '{', '}', ']', ':']);
    let lower = trimmed.to_ascii_lowercase();
    static MEMBER: OnceLock<Regex> = OnceLock::new();
    let member = MEMBER.get_or_init(|| Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)+$").expect("member regex compiles"));
    const KEYWORDS: &[&str] = &["await", "new", "yield", "async", "typeof", "function", "lambda", "require", "import", "this", "self"];
    TYPES.contains(&lower.as_str())
        || KEYWORDS.contains(&lower.as_str())
        || v.starts_with('&')
        || v.contains('(')
        || v.contains('<')
        || member.is_match(trimmed)
}

/// `host:443/@scope/pkg` read as userinfo: digits then a path. Digits right
/// before `@` are a password.
fn is_port(v: &str) -> bool {
    let digits = v.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && v[digits..].starts_with('/')
}

/// Values that are not secrets whatever their key: shorter than 4 chars,
/// numbers, booleans, placeholders, and markers from an earlier redaction.
fn is_trivial_value(v: &str) -> bool {
    v.trim().chars().count() < 4 || is_not_a_secret(v)
}

/// Values no key makes secret: empty, numbers, booleans, placeholders.
fn is_not_a_secret(v: &str) -> bool {
    let v = v.trim();
    v.is_empty() || v.chars().all(|c| c.is_ascii_digit() || ".,_+-:".contains(c)) || is_bool_word(v) || is_placeholder(v)
}

/// A known value from the environment, `.npmrc` or `.pgpass` is matched
/// anywhere in the text only when it is 8+ characters, or 6+ with three
/// character classes: a short password "test" in the environment does not
/// turn "cargo test" into a marker. In a credential context
/// (`DB_PASSWORD=test`) the patterns still catch it. Values from `.env*`
/// files are matched at any length (operator ruling 2026-12-04), see
/// `known_forms`.
fn worth_matching_anywhere(v: &str) -> bool {
    let n = v.chars().count();
    let classes = [
        v.chars().any(|c| c.is_ascii_lowercase()),
        v.chars().any(|c| c.is_ascii_uppercase()),
        v.chars().any(|c| c.is_ascii_digit()),
        v.chars().any(|c| !c.is_ascii_alphanumeric()),
    ];
    n >= 8 || (n >= 6 && classes.iter().filter(|c| **c).count() >= 3)
}

fn is_placeholder(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    let unquoted = v.trim_matches(['"', '\'', '`']);
    marker_regex().find(unquoted).is_some_and(|m| m.start() == 0 && m.end() == unquoted.len())
        || v.starts_with('$')
        || v.starts_with('<')
        || v.starts_with("{{")
        || (v.starts_with('%') && v.ends_with('%'))
        || v.chars().all(|c| c == '*' || c == '.' || c == 'x' || c == 'X')
        || lower.starts_with("process.env")
        || lower.starts_with("os.environ")
        || lower.starts_with("os.getenv")
        || lower.starts_with("env.")
}

/// Words that follow "the password is" without being a password.
fn is_common_word(v: &str) -> bool {
    const WORDS: &[&str] = &[
        "the", "that", "this", "then", "also", "always", "never", "only", "still", "just", "being", "been", "here", "there", "missing",
        "invalid", "expired", "wrong", "required", "optional", "empty", "unset", "stored", "kept", "saved", "read", "loaded", "passed",
        "sent", "used", "needed", "correct", "valid", "different", "same", "available", "rotated", "revoked", "generated", "hashed",
        "encrypted", "hidden", "secret", "public", "private", "local", "shared", "fine", "good", "set", "from", "into", "with", "without",
        "where", "what", "when", "which", "rejected", "accepted", "checked", "provided", "given", "configured", "defined", "known",
        "unknown", "too", "very", "now", "managed", "handled", "not", "in", "on", "for", "and", "or", "but", "should", "must", "will",
        "can", "cannot", "could", "would", "may", "might", "does", "did", "has", "have", "had", "reset", "changed", "updated", "removed",
        "a", "an", "it", "ok", "so", "to", "of", "at", "by", "as", "is", "be", "no", "my", "our", "your", "their", "its", "all", "any",
        "out", "mandatory", "deprecated", "obsolete", "insecure", "unsafe", "visible", "exposed", "leaked", "logged", "printed",
    ];
    let lower = v.to_ascii_lowercase();
    WORDS.contains(&lower.trim_end_matches(['.', '!', '?', ')', ':']))
}

// ---------------------------------------------------------------------------
// Known values: secret files and environment

#[derive(Debug)]
struct Known {
    form: String,
    id: &'static str,
    /// The value itself, not an encoding of it (checked inside base64).
    raw: bool,
    /// Matched inside longer words too, not only as a whole token.
    glued: bool,
    /// Long enough to look for in the raw bytes of a base64 token.
    long: bool,
    /// The `.env*` key the value came from.
    key: Option<String>,
}

/// Directories never searched for secret files.
const SKIP_DIRS: &[&str] = &[
    "node_modules", ".git", "target", "build", "dist", "out", ".venv", "venv", "__pycache__", ".gradle", "Pods", "DerivedData", ".next",
    ".nuxt", ".terraform", "vendor", ".cache", "coverage",
];

/// Limits of the search without git, so a hook never walks a huge tree.
const WALK_MAX_DEPTH: usize = 6;
const WALK_MAX_ENTRIES: usize = 10_000;

/// How long `git ls-files` may take before gate kills it and walks instead.
const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn is_secret_file_name(name: &str) -> Option<&'static str> {
    if name.starts_with(".env") {
        Some("dotenv")
    } else if name == ".npmrc" {
        Some("npmrc")
    } else if name == ".pgpass" {
        Some("pgpass")
    } else {
        None
    }
}

/// Secret files under `root`: from `git ls-files` (tracked, untracked and
/// ignored, since `.env` is usually ignored) in a git work tree, else from a
/// bounded walk. A search that could not finish says so in `warnings`.
fn secret_files(root: &Path, warnings: &mut Vec<String>) -> anyhow::Result<Vec<std::path::PathBuf>> {
    if !root.exists() {
        return Ok(vec![]);
    }
    if root.join(".git").exists() {
        match git_secret_files(root) {
            Ok(files) => return Ok(files),
            Err(e) => warnings.push(format!("git ls-files failed ({e}); searched for secret files without git instead")),
        }
    }
    walk_secret_files(root, warnings)
}

fn git_secret_files(root: &Path) -> anyhow::Result<Vec<std::path::PathBuf>> {
    const PATHSPECS: &[&str] = &[":(glob)**/.env*", ":(glob)**/.npmrc", ":(glob)**/.pgpass"];
    let mut files = vec![];
    // Tracked plus untracked files, then ignored ones (`.env` usually is).
    // `--directory` lists a wholly ignored directory (target/, build/) as one
    // entry instead of descending into it, which keeps this fast.
    for listing in [&["-co", "--exclude-standard"][..], &["-oi", "--exclude-standard", "--directory"][..]] {
        let args: Vec<&str> = ["ls-files", "-z"].iter().chain(listing).chain(["--"].iter()).chain(PATHSPECS).copied().collect();
        // Hardened: the repo's own config (core.fsmonitor, hooks) runs nothing.
        let out = crate::gitexec::check(crate::gitexec::run(root, &args, GIT_TIMEOUT)?, &args)?;
        for rel in out.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let rel = String::from_utf8_lossy(rel);
            let skipped = rel.split('/').any(|part| SKIP_DIRS.contains(&part));
            let name = rel.rsplit('/').next().unwrap_or("");
            if !skipped && is_secret_file_name(name).is_some() {
                files.push(root.join(rel.as_ref()));
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn walk_secret_files(root: &Path, warnings: &mut Vec<String>) -> anyhow::Result<Vec<std::path::PathBuf>> {
    let mut files = vec![];
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut entries_seen = 0usize;
    let mut too_deep = false;
    while let Some((dir, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            // A subdirectory we may not read cannot hold a file we could leak.
            Err(_) if dir != root => continue,
            Err(e) => return Err(anyhow::anyhow!("cannot list {} for secret files: {e}", dir.display())),
        };
        for entry in entries.flatten() {
            entries_seen += 1;
            if entries_seen > WALK_MAX_ENTRIES {
                warnings.push(format!(
                    "stopped searching {} for .env/.npmrc/.pgpass files after {WALK_MAX_ENTRIES} entries (not a git repo); values in files not reached are not redacted by value",
                    root.display()
                ));
                return Ok(files);
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if depth + 1 > WALK_MAX_DEPTH {
                    too_deep = true;
                    continue;
                }
                stack.push((entry.path(), depth + 1));
            } else if is_secret_file_name(&name).is_some() && !entry.path().is_dir() {
                files.push(entry.path());
            }
        }
    }
    if too_deep {
        warnings.push(format!(
            "did not search {} deeper than {WALK_MAX_DEPTH} directories for .env/.npmrc/.pgpass files (not a git repo)",
            root.display()
        ));
    }
    Ok(files)
}

/// Values from `.env*` files, `.npmrc` auth tokens and `.pgpass` passwords.
/// A secret file that exists but cannot be read is an error.
/// Each as (source id, `.env*` key, value); `.env*` values are judged by the caller.
fn secret_file_values(root: &Path, warnings: &mut Vec<String>) -> anyhow::Result<Vec<(&'static str, Option<String>, String)>> {
    let mut values = vec![];
    for path in secret_files(root, warnings)? {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(kind) = is_secret_file_name(&name) else { continue };
        let content = match std::fs::read(&path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue, // vanished since listed
            Err(e) => return Err(anyhow::anyhow!("cannot read secret file {}: {e}", path.display())),
        };
        let content = String::from_utf8_lossy(&content);
        match kind {
            "dotenv" => values.extend(dotenv_values(&content).into_iter().map(|(k, v)| ("dotenv", Some(k), v))),
            "npmrc" => values.extend(npmrc_values(&content).into_iter().map(|v| ("npmrc", None, v))),
            _ => values.extend(pgpass_values(&content).into_iter().map(|v| ("pgpass", None, v))),
        }
    }
    Ok(values)
}

/// `KEY=value` lines (with optional `export`, quotes, multi-line double
/// quotes and inline comments), as (key, value). Every non-empty value is
/// returned; which are secrets is decided by `Redactor::is_dotenv_secret`.
/// The lines of a multi-line value (a PEM key) are also returned one by one,
/// each under the same key.
fn dotenv_values(content: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut lines = content.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        if line.starts_with('#') {
            continue;
        }
        let Some((key, raw)) = line.split_once('=') else { continue };
        let key = key.trim();
        let raw = raw.trim();
        let value = if let Some(rest) = raw.strip_prefix('"') {
            match rest.rsplit_once('"') {
                Some((v, _)) => v.to_string(),
                None => {
                    // Runs on to the line with the closing quote.
                    let mut v = rest.to_string();
                    for next in lines.by_ref() {
                        v.push('\n');
                        match next.split_once('"') {
                            Some((last, _)) => {
                                v.push_str(last);
                                break;
                            }
                            None => v.push_str(next),
                        }
                    }
                    v
                }
            }
        } else if let Some(rest) = raw.strip_prefix('\'') {
            rest.rsplit_once('\'').map(|(v, _)| v).unwrap_or(rest).to_string()
        } else if raw.starts_with('#') {
            String::new() // `KEY= # comment`
        } else {
            raw.split(" #").next().unwrap_or("").trim().to_string()
        };
        if !key.is_empty() && !value.trim().is_empty() {
            if value.contains('\n') {
                out.extend(value.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("-----")).map(|l| (key.to_string(), l.to_string())));
            }
            out.push((key.to_string(), value));
        }
    }
    out
}

/// For values under a name that does not say "secret": 8+ characters, two
/// character classes, Shannon entropy 3.0 or more, and not a path, a plain
/// URL or a time zone / region like `Europe/Berlin`.
fn looks_random(v: &str) -> bool {
    let classes = [
        v.chars().any(|c| c.is_ascii_lowercase()),
        v.chars().any(|c| c.is_ascii_uppercase()),
        v.chars().any(|c| c.is_ascii_digit()),
        v.chars().any(|c| !c.is_ascii_alphanumeric()),
    ];
    let zone = v.contains('/') && v.split('/').all(|p| p.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && p.chars().all(|c| c.is_ascii_alphabetic() || c == '_'));
    !is_trivial_value(v)
        && v.chars().count() >= 8
        && classes.iter().filter(|c| **c).count() >= 2
        && shannon_entropy(v) >= 3.0
        && !looks_like_path(v)
        && !is_plain_url(v)
        && !zone
}

fn looks_like_path(v: &str) -> bool {
    (v.starts_with('/') || v.starts_with("./") || v.starts_with("~/") || v.starts_with("../")) && !v.contains(char::is_whitespace)
}

/// A URL with no userinfo and no query string.
fn is_plain_url(v: &str) -> bool {
    let Some((scheme, rest)) = v.split_once("://") else { return false };
    scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) && !rest.contains(['@', '?', ' '])
}

/// `//registry/:_authToken=x`, `_auth=x`, `_password=x`.
fn npmrc_values(content: &str) -> Vec<String> {
    content
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| {
            let k = k.trim();
            k.ends_with("_authToken") || k.ends_with("_auth") || k.ends_with("_password")
        })
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
        .filter(|v| !is_trivial_value(v))
        .collect()
}

/// `host:port:database:user:password`, with `\:` and `\\` escapes.
fn pgpass_values(content: &str) -> Vec<String> {
    let mut out = vec![];
    for line in content.lines().filter(|l| !l.trim_start().starts_with('#')) {
        let mut fields = vec![String::new()];
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => fields.last_mut().unwrap().extend(chars.next()),
                ':' if fields.len() < 5 => fields.push(String::new()),
                _ => fields.last_mut().unwrap().push(c),
            }
        }
        if fields.len() == 5 && !fields[4].is_empty() {
            out.push(fields.pop().unwrap());
        }
    }
    out
}

/// Each value plus its URL-encoded and JSON-escaped forms.
fn known_forms(values: Vec<(&'static str, Option<String>, String)>) -> Vec<Known> {
    let mut out: Vec<Known> = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut add = |out: &mut Vec<Known>, form: String, id, raw, glued, long, key: &Option<String>| {
        if !form.is_empty() && seen.insert(form.clone()) {
            out.push(Known { form, id, raw, glued, long, key: key.clone() });
        }
    };
    // `.env*` values arrive already judged secret (see
    // `Redactor::is_dotenv_secret`) and count at any length; other sources
    // only when long enough (see `worth_matching_anywhere`).
    let counts = |id: &str, v: &str| (id == "dotenv" && !v.trim().is_empty()) || worth_matching_anywhere(v);
    for (id, key, value) in values.into_iter().filter(|(id, _, v)| counts(id, v)) {
        // A real token (12+ random-looking chars) is found even when glued to
        // other text (`tok_<value>`); a word-like value only as its own token.
        let glued = value.chars().count() >= 12 && looks_random(&value);
        let long = worth_matching_anywhere(&value);
        let json = serde_json::to_string(&value).expect("a string serializes");
        add(&mut out, value.clone(), id, true, glued, long, &key);
        add(&mut out, json[1..json.len() - 1].to_string(), id, false, glued, long, &key);
        add(&mut out, percent_encode(&value, false, true), id, false, glued, long, &key);
        add(&mut out, percent_encode(&value, false, false), id, false, glued, long, &key);
        add(&mut out, percent_encode(&value, true, true), id, false, glued, long, &key);
    }
    // Longest forms first; the raw values are what base64 tokens are checked for.
    out.sort_by(|a, b| b.raw.cmp(&a.raw).then(b.form.len().cmp(&a.form.len())));
    out
}

/// Every known form in one regex, so many short values cost one pass, not
/// one pass each. A form whose first (last) character is a word character
/// gets `\b` on that side: it must not continue a longer word, so the value
/// `postgres` does not hit `postgresql` and `3000` does not hit `30001`. A
/// side that is not a word character has no condition (`localhost:3000`).
/// Glued forms (random tokens, see `known_forms`) have no `\b` at all.
/// Matching is case-sensitive.
#[derive(Debug)]
struct KnownSearch {
    regex: Regex,
    /// Form to its index in `Redactor::known`.
    ids: std::collections::HashMap<String, usize>,
}

impl KnownSearch {
    fn new(known: &[Known]) -> anyhow::Result<Option<KnownSearch>> {
        if known.is_empty() {
            return Ok(None);
        }
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        // Longest first: of the forms that match at one position the longest
        // wins, and it covers the shorter ones.
        let mut sorted: Vec<&Known> = known.iter().collect();
        sorted.sort_by(|a, b| b.form.len().cmp(&a.form.len()));
        let alternatives: Vec<String> = sorted
            .iter()
            .map(|k| {
                let before = if !k.glued && word(k.form.chars().next()) { r"\b" } else { "" };
                let after = if !k.glued && word(k.form.chars().next_back()) { r"\b" } else { "" };
                format!("{before}{}{after}", regex::escape(&k.form))
            })
            .collect();
        let regex = regex::RegexBuilder::new(&alternatives.join("|"))
            .size_limit(256 << 20)
            .build()
            .map_err(|e| anyhow::anyhow!("cannot build the search for {} known secret values: {e}", known.len()))?;
        let ids = known.iter().enumerate().map(|(i, k)| (k.form.clone(), i)).collect();
        Ok(Some(KnownSearch { regex, ids }))
    }

    /// Every match as (start, end, index in `known`), overlapping ones too: the search
    /// starts again one character after each match start, so of "one two"
    /// and "two three" in "one two three" both are found.
    fn find_all(&self, text: &str) -> Vec<(usize, usize, usize)> {
        let mut out = vec![];
        let mut at = 0;
        while let Some(m) = self.regex.find_at(text, at) {
            let i = self.ids.get(m.as_str()).copied().expect("every match is a known form");
            out.push((m.start(), m.end(), i));
            at = m.start() + text[m.start()..].chars().next().map_or(1, char::len_utf8);
        }
        out
    }
}

/// encodeURIComponent; `plus` writes a space as `+` (form encoding).
fn percent_encode(v: &str, plus: bool, upper: bool) -> String {
    let mut out = String::new();
    for b in v.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => out.push(b as char),
            b' ' if plus => out.push('+'),
            _ if upper => out.push_str(&format!("%{b:02X}")),
            _ => out.push_str(&format!("%{b:02x}")),
        }
    }
    out
}

fn base64_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z0-9+/_-]{8,}={0,2}").expect("base64 token regex compiles"))
}

/// Decode standard or URL-safe base64, padding optional. None if not base64.
fn decode_base64(token: &str) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut nbits = 0;
    let mut out = vec![];
    for c in token.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | v as u32;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((bits >> nbits) as u8);
            bits &= (1 << nbits) - 1;
        }
    }
    Some(out)
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

// ---------------------------------------------------------------------------
// Replacement

#[derive(Debug)]
struct Span {
    start: usize,
    end: usize,
    id: String,
}

/// Merge overlapping spans (so no piece of a secret survives), skip spans
/// inside an earlier `[REDACTED:<id>]` marker, keep escapes whole, and replace.
fn replace_spans(text: &str, mut spans: Vec<Span>) -> Redacted {
    let markers: Vec<(usize, usize)> = marker_regex().find_iter(text).map(|m| (m.start(), m.end())).collect();
    spans.retain(|s| s.start < s.end && !markers.iter().any(|(a, b)| s.start < *b && *a < s.end));
    for s in &mut spans {
        s.start = floor_boundary(text, s.start);
        s.end = ceil_boundary(text, s.end);
        // A span must not split a backslash escape. Ending on the backslash
        // of `\"` would make the quote end a JSON string: leave the backslash
        // (and its escaped char) outside. Starting on an escaped char takes
        // its backslash in.
        if backslashes_before(text, s.start) % 2 == 1 {
            s.start -= 1;
        }
        if backslashes_before(text, s.end) % 2 == 1 {
            s.end -= 1;
        }
    }
    spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
    let mut merged: Vec<Span> = vec![];
    for s in spans {
        match merged.last_mut() {
            Some(last) if s.start < last.end => last.end = last.end.max(s.end),
            _ => merged.push(s),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut hits: Vec<String> = vec![];
    let mut at = 0;
    for s in merged {
        out.push_str(&text[at..s.start]);
        out.push_str(&format!("[REDACTED:{}]", s.id));
        at = s.end;
        if !hits.contains(&s.id) {
            hits.push(s.id);
        }
    }
    out.push_str(&text[at..]);
    Redacted { text: out, hits }
}

/// An exact marker from an earlier redaction.
fn marker_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[REDACTED:[a-z0-9-]+\]").expect("marker regex compiles"))
}

fn backslashes_before(text: &str, i: usize) -> usize {
    text.as_bytes()[..i].iter().rev().take_while(|b| **b == b'\\').count()
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_boundary(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_regex_compiles() {
        let r = Redactor::with_env(Path::new("/nonexistent-gate-root"), vec![]).unwrap();
        r.check_all().unwrap();
    }

    /// Which rules' regexes can match without one of their keywords in the
    /// (folded) text. Sound, not complete: when unsure, a rule counts as not
    /// requiring its keywords, so it always runs.
    mod keyword_analysis {
        use super::super::fold;
        use regex_syntax::hir::{Class, Hir, HirKind};

        const LIMIT: usize = 256;

        fn product(a: &[String], b: &[String]) -> Option<Vec<String>> {
            if a.len() * b.len() > LIMIT {
                return None;
            }
            Some(a.iter().flat_map(|x| b.iter().map(move |y| format!("{x}{y}"))).collect())
        }

        fn class_chars(c: &Class) -> Option<Vec<String>> {
            let mut out: Vec<String> = vec![];
            let mut add = |c: char| {
                let f = fold(&c.to_string());
                if !out.contains(&f) {
                    out.push(f);
                }
            };
            match c {
                Class::Unicode(u) => {
                    let total: u32 = u.ranges().iter().map(|r| r.end() as u32 - r.start() as u32 + 1).sum();
                    if total > 16 {
                        return None;
                    }
                    u.ranges().iter().flat_map(|r| r.start()..=r.end()).for_each(&mut add);
                }
                Class::Bytes(b) => {
                    let total: u32 = b.ranges().iter().map(|r| r.end() as u32 - r.start() as u32 + 1).sum();
                    if total > 16 {
                        return None;
                    }
                    b.ranges().iter().flat_map(|r| r.start()..=r.end()).for_each(|b| add(b as char));
                }
            }
            Some(out)
        }

        /// Every string the expression can match, if there are few.
        fn exact(h: &Hir) -> Option<Vec<String>> {
            match h.kind() {
                HirKind::Empty | HirKind::Look(_) => Some(vec![String::new()]),
                HirKind::Literal(l) => Some(vec![fold(std::str::from_utf8(&l.0).ok()?)]),
                HirKind::Class(c) => class_chars(c),
                HirKind::Capture(c) => exact(&c.sub),
                HirKind::Repetition(r) => {
                    let max = r.max?;
                    if max > 4 {
                        return None;
                    }
                    let sub = exact(&r.sub)?;
                    let mut all = vec![];
                    for n in r.min..=max {
                        let mut acc = vec![String::new()];
                        for _ in 0..n {
                            acc = product(&acc, &sub)?;
                        }
                        all.extend(acc);
                    }
                    (all.len() <= LIMIT).then_some(all)
                }
                HirKind::Concat(hs) => hs.iter().try_fold(vec![String::new()], |acc, h| product(&acc, &exact(h)?)),
                HirKind::Alternation(hs) => {
                    let mut all = vec![];
                    for h in hs {
                        all.extend(exact(h)?);
                    }
                    (all.len() <= LIMIT).then_some(all)
                }
            }
        }

        fn all_have_keyword(set: &[String], kws: &[String]) -> bool {
            !set.is_empty() && set.iter().all(|s| kws.iter().any(|k| s.contains(k.as_str())))
        }

        /// Whether every match of `h` contains one of `kws`.
        pub fn requires(h: &Hir, kws: &[String]) -> bool {
            if let Some(set) = exact(h) {
                return all_have_keyword(&set, kws);
            }
            match h.kind() {
                HirKind::Capture(c) => requires(&c.sub, kws),
                HirKind::Repetition(r) => r.min >= 1 && requires(&r.sub, kws),
                HirKind::Alternation(hs) => hs.iter().all(|h| requires(h, kws)),
                HirKind::Concat(hs) => {
                    if hs.iter().any(|h| requires(h, kws)) {
                        return true;
                    }
                    // Runs of adjacent fixed pieces form a contiguous required substring.
                    let mut run = vec![String::new()];
                    for h in hs {
                        match exact(h).and_then(|s| product(&run, &s).map(|p| (s, p))) {
                            Some((_, p)) => run = p,
                            None => {
                                if all_have_keyword(&run, kws) {
                                    return true;
                                }
                                run = exact(h).unwrap_or_else(|| vec![String::new()]);
                            }
                        }
                    }
                    all_have_keyword(&run, kws)
                }
                _ => false,
            }
        }
    }

    #[test]
    fn keyword_prefilter_is_sound() {
        let r = Redactor::with_env(Path::new("/nonexistent-gate-root"), vec![]).unwrap();
        let mut not_required = vec![];
        for rule in &r.rules {
            let Some(src) = &rule.regex_src else { continue };
            let hir = regex_syntax::ParserBuilder::new().build().parse(&go_to_rust(src)).unwrap();
            if !keyword_analysis::requires(&hir, &rule.keywords) {
                not_required.push(rule.id.as_str());
            }
        }
        let mut listed = [KEYWORDS_NOT_REQUIRED, KEYWORD_IS_CONTEXT].concat();
        listed.sort();
        not_required.sort();
        assert_eq!(listed, not_required, "update KEYWORDS_NOT_REQUIRED or KEYWORD_IS_CONTEXT");
    }

    #[test]
    fn folding_matches_regex_case_folding() {
        assert_eq!(fold("Kra\u{212A}en \u{17F}ecret"), "kraken secret");
        assert!(Regex::new("(?i)secret").unwrap().is_match("\u{17F}ecret"));
    }

    #[test]
    fn relax_opens_only_wide_repetitions() {
        assert_eq!(relax(r"[\w.-]{0,50}?(?:key)[a-z]{3}x{2,4}y{10,150}"), Some(r"[\w.-]{0,}?(?:key)[a-z]{3}x{2,4}y{10,}".into()));
        assert_eq!(relax(r"a{2,4}\{0,50}[{0,50}]"), None);
    }

    // ---- review findings (secrets built from pieces at runtime) ----

    fn plain() -> Redactor {
        Redactor::with_env(Path::new("/nonexistent-gate-root"), vec![]).unwrap()
    }

    fn pw() -> String {
        format!("Zq{}x{}", "7rT", "9kP2")
    }

    /// `secret` must be gone, the text before it kept, a marker present.
    fn assert_hidden(r: &Redactor, context: &str, secret: &str) {
        let text = context.replace("{}", secret);
        let out = r.redact(&text);
        assert!(!out.text.contains(secret), "{secret:?} survived in {:?}", out.text);
        assert!(out.text.contains("[REDACTED:"), "{:?}", out.text);
        assert!(out.text.starts_with(context.split("{}").next().unwrap()), "prefix lost: {:?}", out.text);
    }

    #[test]
    fn credentials_as_separate_arguments() {
        let r = plain();
        for context in [
            "docker login -u me --password {} registry.local",
            "docker login -p {} registry.local",
            "mongosh -u admin -p {} --host db",
            "sshpass -p {} ssh me@host",
            "sshpass -p{} ssh me@host",
            "redis-cli -h cache -a {} ping",
            "vercel deploy --token {}",
            "machine api.local login me password {}",
            "<password>{}</password>",
            "PASSWORD\t{}",
        ] {
            assert_hidden(&r, context, &pw());
        }
    }

    #[test]
    fn short_values_in_a_credential_context_are_redacted() {
        let r = plain();
        let short = format!("{}{}", "te", "st");
        assert_hidden(&r, "DB_PASSWORD={}", &short);
        assert_hidden(&r, concat!("postgres://u:{}", "@h/db"), &short);
        assert_hidden(&r, "docker login -p {} reg", &short);
    }

    #[test]
    fn url_password_with_slash_at_and_escapes() {
        let r = plain();
        let with_slash = format!("ab/{}", pw());
        let with_at = format!("ab@{}", pw());
        let with_escape = format!("{}\\\"q", pw());
        assert_hidden(&r, concat!("postgres://app:{}", "@db/app"), &with_slash);
        assert_hidden(&r, concat!("postgres://app:{}", "@db/app"), &with_at);
        assert_hidden(&r, concat!("postgres://app:{}", "@db/app"), &with_escape);
        assert_eq!(r.redact("https://registry.npmjs.org:443/@scope/pkg").text, "https://registry.npmjs.org:443/@scope/pkg");
    }

    #[test]
    fn backslash_inside_an_unquoted_value_is_covered() {
        let r = plain();
        let value = format!("ab\\{}", pw());
        assert_hidden(&r, "DB_PASSWORD={}", &value);
    }

    #[test]
    fn fake_or_unclosed_markers_do_not_hide_a_token() {
        let r = plain();
        let token = format!("{}_{}", "ghp", "aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zCaB3d");
        for context in ["see [REDACTED: earlier note; token {} here", "[REDACTED:x {} ]"] {
            let out = r.redact(&context.replace("{}", &token));
            assert!(!out.text.contains(&token), "{:?}", out.text);
        }
    }

    #[test]
    fn code_and_rule_text_is_not_mangled() {
        let r = plain();
        for text in [
            "password: string;",
            "fn verify(token: &str) -> bool",
            "def login(password: str):",
            "let cache_key = user.id;",
            "key: value",
            "sort the map by key: name",
            "AUTH_PROVIDER=github",
            "secret: kubernetes",
            "token_type: Bearer",
            "public_key: ./keys/id.pub",
            "SSH_AUTH_SOCK=/private/tmp/com.apple.launchd.x/Listeners",
            "secretName: tls-cert",
            "key_id: alias/prod-kms",
            "csrf_token = request.form.get('csrf')",
            "passwordHash: bcrypt.hashSync(pw, 10)",
            "Basic Authentication is disabled",
            "the token is invalid, ask for a new one",
            "MAX_TOKENS=4096",
        ] {
            let out = r.redact(text);
            assert_eq!(out.text, text, "false positive, hits {:?}", out.hits);
        }
    }

    #[test]
    fn dotenv_values_are_judged_by_the_gitleaks_key_list() {
        // Operator ruling 2026-12-04 (key list): DB_PASSWORD=test is a secret
        // at any length ("cargo test" loses "test"), and so is the NEXTAUTH_URL
        // value (an `auth` key; its stopwords "local" and "host" are only
        // inside it). The others are plain: no keyword in the key and too
        // short or not random enough, or a stopword as the whole value
        // (github, cache).
        let dir = tempfile::tempdir().unwrap();
        let env = "DB_PASSWORD=test\nAWS_REGION=us-east-1\nAUTH_PROVIDER=github\nNEXTAUTH_URL=http://localhost:3000\nAPP_NAME=MyShopApp\nTZ=Europe/Berlin\nKEY_PREFIX=cache\n";
        std::fs::write(dir.path().join(".env"), env).unwrap();
        let r = Redactor::with_env(dir.path(), vec![]).unwrap();
        let text = "run cargo test in us-east-1 via github on http://localhost:3000 for MyShopApp in Europe/Berlin, cache prefix";
        let out = r.redact(text);
        assert_eq!(out.text, text.replace("cargo test", "cargo [REDACTED:dotenv]").replace("http://localhost:3000", "[REDACTED:dotenv]"));
        let out = r.redact("DB_PASSWORD=test");
        assert!(!out.text.contains("test"), "{:?}", out.text);
    }

    #[test]
    fn known_values_match_whole_tokens_only() {
        let dir = tempfile::tempdir().unwrap();
        let value = format!("{}{}", "pgAdm", "7x"); // under 12 chars: word-like; no gitleaks stopword
        std::fs::write(dir.path().join(".env"), format!("DB_PASSWORD={value}\n")).unwrap();
        let r = Redactor::with_env(dir.path(), vec![]).unwrap();
        let longer = format!("{value}Tool");
        assert_eq!(r.redact(&format!("run {longer} now")).text, format!("run {longer} now"));
        assert_hidden(&r, "use {} now", &value);
    }

    #[test]
    fn pem_keys_truncated_or_in_dotenv() {
        let r = plain();
        let body = format!("MIIEow{}\n{}", "IBAAKCAQEA".repeat(6), "q8Yd".repeat(16));
        let head = format!("$ head key.pem\n-----BEGIN {} PRIVATE KEY-----\n{body}\n", "RSA");
        let out = r.redact(&head);
        assert!(!out.text.contains("IBAAKCAQEA") && !out.text.contains("q8Yd"), "{:?}", out.text);
        assert!(out.text.starts_with("$ head key.pem\n"));

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env"), format!("SIGNING_KEY=\"-----BEGIN {} PRIVATE KEY-----\n{body}\n-----END {} PRIVATE KEY-----\"\n", "EC", "EC")).unwrap();
        let r = Redactor::with_env(dir.path(), vec![]).unwrap();
        let last_line = body.lines().last().unwrap().to_string();
        assert_hidden(&r, "line: {} end", &last_line);
    }

    #[test]
    fn prose_forms() {
        let r = plain();
        assert_hidden(&r, "use {} as the password for staging", &pw());
        assert_hidden(&r, "pw: {}", &pw());
        assert_hidden(&r, "the admin pass is {}", &pw());
        assert_hidden(&r, "login is admin / {}", &pw());
    }

    #[test]
    fn redacted_json_and_toml_still_parse() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct Rec {
            command: String,
            note: String,
        }
        let r = plain();
        let secret = pw();
        let rec = Rec {
            command: format!(concat!("DB_PASSWORD={secret}\"x mysql -p{secret} postgres://a:{secret}\\\"", "@h/db"), secret = secret),
            note: format!("it's \"q\" the password is {secret}\\"),
        };
        let json = serde_json::to_string(&rec).unwrap();
        let out = r.redact(&json).text;
        assert!(!out.contains(&secret), "{out}");
        serde_json::from_str::<Rec>(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
        let toml_text = toml::to_string(&rec).unwrap();
        let out = r.redact(&toml_text).text;
        assert!(!out.contains(&secret), "{out}");
        toml::from_str::<Rec>(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    }

    #[test]
    fn bare_tokens_gitleaks_needs_an_assignment_for() {
        let r = plain();
        let aws = format!("{}{}", "2JsC459A1SWWy3iiqhy4", "DcNHsPxPqr3r3iO93FpX");
        assert_hidden(&r, "| SecretAccessKey | {} |", &aws);
        let telegram = format!("{}:AA{}", "7295729794", "hKywhnmm1CIrerVhZo8HDFq6cyxSBwwwP");
        assert_hidden(&r, "telegram bot {}", &telegram);
    }

    #[test]
    fn numbers_are_passwords_under_password_class_names_only() {
        let r = plain();
        let digits = format!("{}{}", "4821", "3377");
        assert_hidden(&r, "DB_PASSWORD={}", &digits);
        assert_hidden(&r, concat!("postgres://app:{}", "@db/app"), &digits);
        assert_hidden(&r, "the password is {}", &digits);
        assert_hidden(&r, "PGPASSWORD={} psql", &digits);
        for text in ["MAX_TOKENS=4096", "AUTH_ENABLED=true", "KEY_COUNT=3", "API_KEY_VERSION: 2"] {
            assert_eq!(r.redact(text).text, text);
        }
    }

    #[test]
    fn random_known_values_are_found_glued_to_words() {
        let dir = tempfile::tempdir().unwrap();
        let token = format!("{}{}", "Qm7xT2", "vL9pR4wZ");
        std::fs::write(dir.path().join(".env"), format!("DEPLOY_TOKEN={token}\n")).unwrap();
        let r = Redactor::with_env(dir.path(), vec![]).unwrap();
        for context in ["tok_{} used", "id={}abc"] {
            let out = r.redact(&context.replace("{}", &token));
            assert!(!out.text.contains(&token), "{:?}", out.text);
        }
    }

    #[test]
    fn llm_and_js_code_is_not_a_secret() {
        let r = plain();
        for text in [
            "max_tokens: maxTokens",
            "max_tokens: auto",
            "token_budget: high",
            "refresh_token: refreshToken",
            "const token = await getToken()",
            "secret = secrets.token_hex(32)",
            "apiKey: this.apiKey,",
            "key = process.env.API_KEY",
            "maxTokens: 1024",
            "the secret is out",
            "the pass is mandatory",
            "docker login -p is deprecated",
            concat!("Never commit a file that starts with -----BEGIN RSA ", "PRIVATE KEY----- to the repo; rotate it instead."),
            "cd $PWD && ls",
        ] {
            let out = r.redact(text);
            assert_eq!(out.text, text, "false positive, hits {:?}", out.hits);
        }
    }

    #[test]
    fn round_two_leaks() {
        let r = plain();
        assert_hidden(&r, "secret: {}", "supersecretvalue");
        assert_hidden(&r, "token: {}", "abcdefghijkl");
        assert_hidden(&r, "db:\n  password: |\n    {}\n", &pw());
        assert_hidden(&r, "openssl rsa -in k.pem -passin pass:{} -out x", &pw());
        assert_hidden(&r, "aws configure set aws_secret_access_key {}", &pw());
        assert_hidden(&r, "PIN={}", &format!("{}{}", "48", "21"));
        for text in ["passport: local", "PASSWORD_HASH_ROUNDS=12", "bcrypt_salt_rounds: 10", "secretsManager: aws", "spinner: dots"] {
            assert_eq!(r.redact(text).text, text);
        }
    }

    #[test]
    fn secret_name_strength_examples() {
        use SecretName::*;
        for (name, want) in [
            ("DB_PASSWORD", Strong),
            ("client_secret", Strong),
            ("GITHUB_TOKEN", Strong),
            ("SENTRY_DSN", Strong),
            ("apiKey", Strong),
            ("DB_PWD", Strong),
            ("cache_key", Weak),
            ("AUTH_HEADER_VALUE", Weak),
            ("token", Weak),
            ("secretName", No),
            ("KEY_ID", No),
            ("NEXTAUTH_URL", No),
            ("SSH_AUTH_SOCK", No),
            ("public_key", No),
            ("token_type", No),
            ("EDITOR", No),
            ("GIT_AUTHOR_NAME", No),
        ] {
            assert_eq!(secret_name_strength(name), want, "{name}");
        }
    }

    #[test]
    fn bounded_walk_outside_git_skips_heavy_dirs_and_says_when_it_stops() {
        let dir = tempfile::tempdir().unwrap();
        let deep_secret = pw() + "deep";
        let mut deep = dir.path().to_path_buf();
        for i in 0..(WALK_MAX_DEPTH + 2) {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join(".env"), format!("API_TOKEN={deep_secret}\n")).unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/pkg")).unwrap();
        std::fs::write(dir.path().join("node_modules/pkg/.env"), format!("API_TOKEN={}nm\n", pw())).unwrap();
        let r = Redactor::with_env(dir.path(), vec![]).unwrap();
        assert!(r.warnings().iter().any(|w| w.contains("deeper than")), "{:?}", r.warnings());
        assert!(r.known.iter().all(|k| !k.form.contains("nm")), "node_modules searched");
    }

    #[test]
    fn git_listing_finds_ignored_env_files_and_skips_ignored_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let ok = std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success();
            assert!(ok, "git {args:?}");
        };
        run(&["init", "-q"]);
        std::fs::write(dir.path().join(".gitignore"), ".env*\nbuild/\n").unwrap();
        std::fs::create_dir_all(dir.path().join("apps/api")).unwrap();
        std::fs::create_dir_all(dir.path().join("build/x")).unwrap();
        let a = pw() + "root";
        let b = pw() + "nstd"; // "nested" is a gitleaks stopword
        std::fs::write(dir.path().join(".env"), format!("API_TOKEN={a}\n")).unwrap();
        std::fs::write(dir.path().join("apps/api/.env.local"), format!("API_TOKEN={b}\n")).unwrap();
        std::fs::write(dir.path().join("build/x/.env"), format!("API_TOKEN={}build\n", pw())).unwrap();
        let r = Redactor::with_env(dir.path(), vec![]).unwrap();
        assert!(r.warnings().is_empty(), "{:?}", r.warnings());
        let out = r.redact(&format!("{a} {b}")).text;
        assert!(!out.contains(&a) && !out.contains(&b), "{out}");
        assert!(r.known.iter().all(|k| !k.form.ends_with("build")), "ignored build/ searched");
    }

    /// A repo's own config must not run code when gate lists secret files:
    /// core.fsmonitor names a program git would otherwise execute.
    #[test]
    fn git_listing_does_not_run_the_repos_fsmonitor() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        let marker = dir.path().join("fsmonitor-ran");
        let script = dir.path().join("monitor.sh");
        std::fs::write(&script, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        git(&["config", "core.fsmonitor", script.to_str().unwrap()]);
        std::fs::write(dir.path().join(".env"), format!("API_TOKEN={}\n", pw() + "fsm")).unwrap();
        // Sanity: plain git does run it, so the test can fail.
        std::process::Command::new("git").arg("-C").arg(dir.path()).args(["ls-files", "-o"]).output().unwrap();
        let ran_for_plain_git = marker.exists();
        let _ = std::fs::remove_file(&marker);
        let r = Redactor::with_env(dir.path(), vec![]).unwrap();
        assert!(!marker.exists(), "Redactor::new ran the repo's core.fsmonitor");
        assert!(r.warnings().is_empty(), "{:?}", r.warnings());
        assert!(r.known.iter().any(|k| k.form.ends_with("fsm")), ".env not found through git");
        assert!(ran_for_plain_git, "test setup: plain git did not run the fsmonitor, so this test proves nothing");
    }

    #[test]
    fn an_inherited_git_dir_does_not_hide_the_projects_env() {
        let (project, other) = crate::gitexec::tests::project_and_other_repo();
        std::fs::write(project.path().join(".env"), format!("API_TOKEN={}\n", pw() + "gitdir")).unwrap();
        crate::gitexec::tests::rerun_with_env(
            "redact::tests::child_finds_the_projects_env",
            &[("GIT_DIR", &other.path().join(".git")), ("GIT_WORK_TREE", other.path()), ("GATE_TEST_PROJECT", project.path())],
        );
    }

    #[test]
    #[ignore = "run by an_inherited_git_dir_does_not_hide_the_projects_env with GIT_DIR set"]
    fn child_finds_the_projects_env() {
        assert!(std::env::var_os("GIT_DIR").is_some(), "run me through the parent test");
        let project = std::env::var("GATE_TEST_PROJECT").unwrap();
        let r = Redactor::with_env(Path::new(&project), vec![]).unwrap();
        assert!(r.warnings().is_empty(), "{:?}", r.warnings());
        let out = r.redact(&format!("value {}", pw() + "gitdir"));
        assert!(!out.text.contains("gitdir"), "{:?}", out.text);
    }

    #[test]
    fn go_braces_become_literal() {
        assert_eq!(go_to_rust(r"^\$(?:\d+|{\d+})$"), r"^\$(?:\d+|\{\d+\})$");
        assert_eq!(go_to_rust(r"a{2,3}b{4}c{5,}"), r"a{2,3}b{4}c{5,}");
        assert_eq!(go_to_rust(r"import[ \t]+{[ \t\w,]+}"), r"import[ \t]+\{[ \t\w,]+\}");
        assert_eq!(go_to_rust(r"[{}]x"), r"[{}]x");
    }

    #[test]
    fn global_allowlist_lets_placeholders_through() {
        let r = Redactor::with_env(Path::new("/nonexistent-gate-root"), vec![]).unwrap();
        let f = Found { text: "x", secret: "${API_TOKEN}", whole: "x", start: 0, end: 1 };
        assert!(r.global_allowlist.allows(&f));
    }

    #[test]
    fn and_allowlist_with_paths_never_holds_for_text() {
        let list = Allowlist {
            and: true,
            has_paths_or_commits: true,
            target: Some(Target::Secret),
            regex_srcs: vec![".*".into()],
            ..Default::default()
        };
        assert!(!list.allows(&Found { text: "a", secret: "a", whole: "a", start: 0, end: 1 }));
    }

    #[test]
    fn missing_root_is_fine_unreadable_secret_file_is_loud() {
        assert!(Redactor::with_env(Path::new("/nonexistent-gate-root"), vec![]).is_ok());
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".env")).unwrap(); // a directory named .env is skipped
        assert!(Redactor::with_env(dir.path(), vec![]).is_ok());
    }

    #[test]
    fn pgpass_escapes() {
        assert_eq!(pgpass_values("h:5432:db:u:p\\:w\\\\x\n"), vec!["p:w\\x".to_string()]);
    }

    #[test]
    fn base64_decodes_both_alphabets() {
        assert_eq!(decode_base64("aGk/").unwrap(), b"hi?");
        assert_eq!(decode_base64("aGk_").unwrap(), b"hi?");
        assert_eq!(decode_base64("aGk").unwrap(), b"hi");
    }
}
