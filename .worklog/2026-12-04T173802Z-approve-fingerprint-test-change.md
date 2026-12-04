**Their words:**

(none since the last entry; builder-shell sent a test change request)

**What I did:**
builder-shell reported that two shell tests contradict each other under the current API:
- `env_var_is_resolved_from_env` puts env values into `Invocation.args`;
- `fingerprint_uses_tokens_before_env_resolution` needs a fingerprint of those invocations that ignores env values.

I checked the two tests and agreed. I approved its proposal: a new `shell::fingerprint_command(&str)` that hashes env-free tokens and has no env parameter. The test is replaced in its own commit, with the reason in the message, and reviewer-shell reviews it.

builder-shell also announced a `ParseError::Limit` for the recursion/size bound, and a `parse_with_redirects` function for the store guard. I told builder-engine to use `fingerprint_command` for pending state, and to fail closed on `Limit`.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: the builders are working. Still waiting for the operator to answer D1-D8.
