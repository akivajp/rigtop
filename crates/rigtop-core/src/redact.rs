//! Hides secrets in process command lines before they are shown or sent to
//! a viewer: API keys and tokens passed as arguments (`--api-key sk-…`,
//! `--hf-token=…`, `HF_TOKEN=… cmd`), passwords in URLs
//! (`postgres://user:pw@host`) and authorization headers.
//!
//! This runs where the processes are read, so a remote host's secrets do
//! not travel over SSH either. It is a best effort: a secret passed under
//! a name that does not look like one still shows.

use std::borrow::Cow;

/// What a hidden value is replaced with.
pub const REDACTED: &str = "[redacted]";

/// The arguments of a command line with secret values replaced by
/// [`REDACTED`].
pub fn redact_args<S: AsRef<str>>(args: &[S]) -> Vec<Cow<'_, str>> {
    let mut out = Vec::with_capacity(args.len());
    // The previous argument was a secret's name; this one is its value.
    let mut value_next = false;
    for arg in args.iter().map(|a| a.as_ref()) {
        if std::mem::take(&mut value_next) && !arg.starts_with('-') {
            out.push(Cow::Borrowed(REDACTED));
            continue;
        }
        if let Some((name, _)) = arg.split_once('=')
            && (name.starts_with('-') || is_variable_name(name))
            && is_secret_name(name)
        {
            out.push(Cow::Owned(format!("{name}={REDACTED}")));
        } else if arg.starts_with('-') && !arg.contains('=') && is_secret_name(arg) {
            value_next = true;
            out.push(Cow::Borrowed(arg));
        } else if let Some(header) = redact_header(arg) {
            out.push(Cow::Owned(header));
        } else {
            out.push(redact_url_password(arg));
        }
    }
    out
}

/// Whether an option or variable name (`--api-key`, `HF_TOKEN`) names a
/// secret.
fn is_secret_name(name: &str) -> bool {
    let name = name
        .trim_start_matches('-')
        .to_ascii_lowercase()
        .replace('_', "-");
    // A file, variable or switch about a secret, not the secret itself.
    const NOT_THE_VALUE: &[&str] = &["-file", "-path", "-dir", "-env", "-stdin", "-cmd"];
    if name.starts_with("no-") || NOT_THE_VALUE.iter().any(|s| name.ends_with(s)) {
        return false;
    }
    // openssl's -pass/-passin/-passout.
    if matches!(name.as_str(), "auth" | "pass" | "passin" | "passout") {
        return true;
    }
    let parts: Vec<&str> = name.split('-').collect();
    const SECRET_WORDS: &[&str] = &[
        "token",
        "secret",
        "password",
        "passwd",
        "passphrase",
        "pwd",
        "apikey",
        "credential",
        "credentials",
    ];
    parts.iter().any(|p| SECRET_WORDS.contains(p))
        || parts
            .windows(2)
            .any(|w| w[1] == "key" && matches!(w[0], "api" | "access" | "auth" | "private"))
}

/// An environment variable name, as in `HF_TOKEN=… command`.
fn is_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// "Authorization: [redacted]" for an HTTP header carrying credentials.
fn redact_header(arg: &str) -> Option<String> {
    let (name, _) = arg.split_once(':')?;
    let lower = name.trim().to_ascii_lowercase();
    let secret = matches!(
        lower.as_str(),
        "authorization" | "proxy-authorization" | "cookie" | "x-api-key" | "api-key"
    ) || lower.ends_with("-token");
    secret.then(|| format!("{name}: {REDACTED}"))
}

/// The argument with the password of any `scheme://user:password@host` in
/// it hidden.
fn redact_url_password(arg: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut rest = arg;
    while let Some(scheme_end) = rest.find("://") {
        let authority_start = scheme_end + 3;
        let authority_len = rest[authority_start..]
            .find(['/', ' ', '?', '#'])
            .unwrap_or(rest.len() - authority_start);
        let authority = &rest[authority_start..authority_start + authority_len];
        // The last '@' ends the user information (a password may hold '@').
        if let Some(at) = authority.rfind('@')
            && let Some(colon) = authority[..at].find(':')
        {
            out.push_str(&rest[..authority_start + colon + 1]);
            out.push_str(REDACTED);
            out.push_str(&authority[at..]);
        } else {
            out.push_str(&rest[..authority_start + authority_len]);
        }
        rest = &rest[authority_start + authority_len..];
    }
    if out.is_empty() {
        return Cow::Borrowed(arg);
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redact(line: &str) -> String {
        let args: Vec<&str> = line.split(' ').collect();
        redact_args(&args).join(" ")
    }

    #[test]
    fn hides_option_values() {
        assert_eq!(
            redact("vllm serve model --api-key sk-123 --port 8000"),
            "vllm serve model --api-key [redacted] --port 8000"
        );
        assert_eq!(
            redact("app --hf-token=hf_abc --access_token xyz --client-secret s"),
            "app --hf-token=[redacted] --access_token [redacted] --client-secret [redacted]"
        );
        assert_eq!(
            redact("mysql --password=pw -u root"),
            "mysql --password=[redacted] -u root"
        );
        assert_eq!(
            redact("openssl enc -pass pass:pw -in a"),
            "openssl enc -pass [redacted] -in a"
        );
        // A name with no value after it, then another option.
        assert_eq!(redact("app --token --verbose"), "app --token --verbose");
    }

    #[test]
    fn hides_environment_assignments() {
        assert_eq!(
            redact("env HF_TOKEN=hf_abc OPENAI_API_KEY=sk PATH=/bin python x.py"),
            "env HF_TOKEN=[redacted] OPENAI_API_KEY=[redacted] PATH=/bin python x.py"
        );
    }

    #[test]
    fn keeps_what_only_mentions_a_secret() {
        for line in [
            "app --token-file /run/secrets/t --max-tokens 512",
            "docker login --password-stdin registry.example",
            "app --no-password --sort-key name --keyboard us",
            "tokenizer --tokens 5 key=value",
        ] {
            assert_eq!(redact(line), line);
        }
    }

    #[test]
    fn hides_url_passwords_and_headers() {
        assert_eq!(
            redact("psql postgres://app:s3cr@t@db:5432/x"),
            "psql postgres://app:[redacted]@db:5432/x"
        );
        assert_eq!(
            redact("git clone https://github.com/a/b https://u@h/c"),
            "git clone https://github.com/a/b https://u@h/c"
        );
        assert_eq!(
            redact("app --db=mysql://u:p@h/d"),
            "app --db=mysql://u:[redacted]@h/d"
        );
        let args = ["curl", "-H", "Authorization: Bearer abc", "-H", "Accept: x"];
        assert_eq!(
            redact_args(&args),
            ["curl", "-H", "Authorization: [redacted]", "-H", "Accept: x"]
        );
    }
}
