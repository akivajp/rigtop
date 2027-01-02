//! Hides secrets in process command lines before they are shown or sent to
//! a viewer: API keys and tokens passed as arguments (`--api-key sk-…`,
//! `--hf-token=…`, `HF_TOKEN=… cmd`), passwords and tokens in URLs
//! (`postgres://user:pw@host`, `https://host/?token=…`), fields of JSON
//! arguments (`{"password":"…"}`) and authorization headers.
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
            out.push(redact_within(arg));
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
        "pw",
    ];
    // Written as one word: PGPASSWORD, apiToken, secretKey.
    const SECRET_ENDINGS: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "token",
        "secret",
        "apikey",
        "accesskey",
        "secretkey",
        "privatekey",
    ];
    parts
        .iter()
        .any(|p| SECRET_WORDS.contains(p) || SECRET_ENDINGS.iter().any(|end| p.ends_with(end)))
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

/// The argument with the secrets inside it hidden: passwords and query
/// parameters of URLs, and fields of JSON.
fn redact_within(arg: &str) -> Cow<'_, str> {
    let mut out = redact_url_password(arg);
    for redact in [redact_query, redact_json] {
        if let Some(redacted) = redact(&out) {
            out = Cow::Owned(redacted);
        }
    }
    out
}

/// `text` with the values of secret parameters after a `?` hidden
/// (`https://host/?token=…&page=2`), if there are any.
fn redact_query(text: &str) -> Option<String> {
    // Where a value ends, also in a URL quoted inside a longer argument.
    const END: [char; 8] = ['&', '#', '"', '\'', '<', '>', ' ', '\n'];
    let mut out = String::new();
    let mut copied = 0;
    let mut at = text.find('?')?;
    // `at` is the '?' or '&' before a parameter.
    loop {
        let start = at + 1;
        let end = text[start..].find(END).map_or(text.len(), |i| start + i);
        if let Some((name, value)) = text[start..end].split_once('=')
            && !value.is_empty()
            && is_secret_parameter(name)
        {
            out.push_str(&text[copied..end - value.len()]);
            out.push_str(REDACTED);
            copied = end;
        }
        // The next parameter, or the query of another URL.
        at = if text[end..].starts_with('&') {
            end
        } else if let Some(i) = text[end..].find('?') {
            end + i
        } else {
            break;
        };
    }
    if out.is_empty() {
        return None;
    }
    out.push_str(&text[copied..]);
    Some(out)
}

/// Whether a URL's query parameter carries a secret. A bare `key` or `sig`
/// does there (API keys, signed links), unlike among options.
fn is_secret_parameter(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "key" | "sig")
        || lower.ends_with("signature")
        || is_secret_name(&lower)
}

/// `text` with the string and number values of secret fields hidden
/// (`{"password": "…"}`, also in single quotes), if there are any.
fn redact_json(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut copied = 0;
    let mut at = 0;
    while let Some(i) = text[at..].find(['"', '\'']) {
        let open = at + i;
        let quote = &text[open..=open];
        let Some(close) = string_end(text, open + 1, quote) else {
            // Not the start of a string (an apostrophe).
            at = open + 1;
            continue;
        };
        let after = text[close + 1..].trim_start();
        let Some(value) = after.strip_prefix(':').map(str::trim_start) else {
            // Perhaps the quote that opens the next string.
            at = open + 1;
            continue;
        };
        at = close + 1;
        if !is_secret_name(&text[open + 1..close]) {
            continue;
        }
        let start = text.len() - value.len();
        let (from, to) = match value.chars().next() {
            Some(c @ ('"' | '\'')) => {
                let mut buffer = [0; 4];
                let from = start + 1;
                // Cut off: the rest is the value.
                let to = string_end(text, from, c.encode_utf8(&mut buffer));
                (from, to.unwrap_or(text.len()))
            }
            Some(c) if c.is_ascii_digit() || c == '-' => {
                let len = value.find([',', '}', ' ', '\n']).unwrap_or(value.len());
                (start, start + len)
            }
            _ => continue,
        };
        out.push_str(&text[copied..from]);
        out.push_str(REDACTED);
        copied = to;
        // Behind the closing quote, which opens nothing.
        at = (to + 1).min(text.len());
    }
    if out.is_empty() {
        return None;
    }
    out.push_str(&text[copied..]);
    Some(out)
}

/// Where the string that starts at `from` is closed by `quote` (one
/// character), past escaped ones.
fn string_end(text: &str, from: usize, quote: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in text[from..].char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if quote.starts_with(c) {
            return Some(from + i);
        }
    }
    None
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
    fn hides_names_written_as_one_word() {
        assert_eq!(
            redact("env PGPASSWORD=a apiToken=b psql --pw c --secretKey=d --openaiApiKey e"),
            "env PGPASSWORD=[redacted] apiToken=[redacted] psql --pw [redacted] \
             --secretKey=[redacted] --openaiApiKey [redacted]"
        );
    }

    #[test]
    fn hides_query_parameters_of_urls() {
        assert_eq!(
            redact("open https://x/y?token=a&page=1 localhost:8888/lab?a=1&access_token=b#top"),
            "open https://x/y?token=[redacted]&page=1 \
             localhost:8888/lab?a=1&access_token=[redacted]#top"
        );
        assert_eq!(
            redact("get --url=https://x/?key=a https://s3/o?X-Amz-Signature=b&X-Amz-Expires=60"),
            "get --url=https://x/?key=[redacted] \
             https://s3/o?X-Amz-Signature=[redacted]&X-Amz-Expires=60"
        );
        // Both parts of one URL, and URLs inside a longer argument.
        let args = ["curl 'https://u:p@x/?a=b&password=c' https://y/?q=1 'http://z?sig=d'"];
        assert_eq!(
            redact_args(&args),
            [
                "curl 'https://u:[redacted]@x/?a=b&password=[redacted]' https://y/?q=1 \
                 'http://z?sig=[redacted]'"
            ]
        );
        for line in [
            "open https://x/y?page=1&sort_key=name&token=",
            "what? a&b ?",
            "find -name ?.rs",
        ] {
            assert_eq!(redact(line), line);
        }
    }

    #[test]
    fn hides_fields_of_json_arguments() {
        let one = |arg: &str| redact_args(&[arg])[0].clone().into_owned();
        assert_eq!(
            one(r#"{"user":"u","password":"a\"b","port":5432,"api_key" : "c"}"#),
            r#"{"user":"u","password":"[redacted]","port":5432,"api_key" : "[redacted]"}"#
        );
        assert_eq!(
            one(r#"--data={"login":{"pwd":1234}, "note":"it's"}"#),
            r#"--data={"login":{"pwd":[redacted]}, "note":"it's"}"#
        );
        // A Python dictionary, a shell line with JSON, and one cut off.
        assert_eq!(
            one("{'token': 'x', 'n': 1}"),
            "{'token': '[redacted]', 'n': 1}"
        );
        assert_eq!(
            one(r#"curl -d '{"token":"x"}' https://h"#),
            r#"curl -d '{"token":"[redacted]"}' https://h"#
        );
        assert_eq!(one(r#"{"secret":"abc"#), r#"{"secret":"[redacted]"#);
        for arg in [
            r#"{"tokens":5,"password":null,"token_file":"/run/t","secret":{"name":"db"}}"#,
            r#"print("token", 'x')"#,
            "it's",
            "パスワード: \"なし\"",
        ] {
            assert_eq!(one(arg), arg);
        }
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
