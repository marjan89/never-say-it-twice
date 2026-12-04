**Their words:**

(none since the last entry; reviewer-shell reported its review)

**What I did:**
reviewer-shell requested changes on builder-shell (59922c9), with 3 blocking findings. It reports running lib 29 of 29, shell 25 of 25, matcher 18 of 18, and no weakened tests. The blocking findings:
1. Exponential parse time on nested loops or function fan-out; a hook timeout lets the call through.
2. A false deny: dropped dynamic words shift git's global options, so `git -C "$(…)" log` is treated as uncertain under push rules.
3. A fail-closed gap: an unresolvable command name (`$(which git) push -f`) isn't named by best-effort binary detection.

Its secondary finding: Bash fingerprints hash unredacted tokens, so a weak password in a command becomes a crackable sha256 in pending.toml.

(1) and (2) stay with builder-shell. I assigned the enforce side to builder-engine:
- (A) deny when the command name can't be resolved and any Bash rule exists;
- (B) redact the command before fingerprinting, plus a per-store random salt, each with tests.

I told reviewer-shell who owns what. I accepted its suggestion of a value-taking flag table for git commit/push as should-fix, since `-mfix` style over-matching isn't blocking.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: builder-shell and builder-engine are fixing; reviewer-redact is still reviewing phase 1.
