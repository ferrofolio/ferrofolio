// SPDX-License-Identifier: AGPL-3.0-only

//! The parts of Python's `urllib.parse` the callbacks use: `urlsplit`,
//! `parse_qsl`, `urlencode` (`quote_plus`) and `urlunsplit`, for the completion
//! URLs a client may be sent back to.

/// `_WHATWG_C0_CONTROL_OR_SPACE`.
fn is_c0_or_space(character: char) -> bool {
    character <= ' '
}

/// `urlsplit(url)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

/// `urlsplit(url)`; `Err` where Python raises `ValueError` or where its checks
/// of a bracketed or non-ASCII host would decide, which Rust leaves to Python.
pub fn urlsplit(url: &str) -> Result<SplitUrl, ()> {
    let trimmed = url.trim_start_matches(is_c0_or_space);
    let mut rest: String = trimmed
        .chars()
        .filter(|character| !matches!(character, '\t' | '\r' | '\n'))
        .collect();
    let mut scheme = String::new();
    if let Some(colon) = rest.find(':')
        && colon > 0
    {
        let candidate = rest.get(..colon).unwrap_or_default();
        let starts_alpha = candidate
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic());
        if starts_alpha
            && candidate
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = candidate.to_ascii_lowercase();
            rest = rest.get(colon + 1..).unwrap_or_default().to_owned();
        }
    }
    let mut netloc = String::new();
    if rest.starts_with("//") {
        let after = rest.get(2..).unwrap_or_default();
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = after.get(..end).unwrap_or_default().to_owned();
        rest = after.get(end..).unwrap_or_default().to_owned();
        if netloc.contains('[') || netloc.contains(']') || !netloc.is_ascii() {
            return Err(());
        }
    }
    let mut fragment = String::new();
    if let Some((before, after)) = rest.split_once('#') {
        fragment = after.to_owned();
        rest = before.to_owned();
    }
    let mut query = String::new();
    if let Some((before, after)) = rest.split_once('?') {
        query = after.to_owned();
        rest = before.to_owned();
    }
    Ok(SplitUrl {
        scheme,
        netloc,
        path: rest,
        query,
        fragment,
    })
}

/// `unquote(text)` with `errors="replace"`.
fn unquote(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(byte) = bytes.get(index) {
        if *byte == b'%'
            && let (Some(high), Some(low)) = (bytes.get(index + 1), bytes.get(index + 2))
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(*byte);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// `parse_qsl(query, keep_blank_values=True)`.
pub fn parse_qsl(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|field| !field.is_empty())
        .map(|field| {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            (
                unquote(&name.replace('+', " ")),
                unquote(&value.replace('+', " ")),
            )
        })
        .collect()
}

/// `quote_plus(text)`: letters, digits and `_.-~` as they are, a space as `+`.
pub fn quote_plus(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// `urlencode(pairs)`.
pub fn urlencode(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", quote_plus(name), quote_plus(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `urlunsplit(parts)` of a split URL, empty parts left out.
pub fn urlunsplit(parts: &SplitUrl) -> String {
    let mut url = parts.path.clone();
    let uses_netloc = matches!(
        parts.scheme.as_str(),
        "" | "ftp"
            | "http"
            | "gopher"
            | "nntp"
            | "telnet"
            | "imap"
            | "wais"
            | "file"
            | "mms"
            | "https"
            | "shttp"
            | "snews"
            | "prospero"
            | "rtsp"
            | "rtsps"
            | "rtspu"
            | "rsync"
            | "svn"
            | "svn+ssh"
            | "sftp"
            | "nfs"
            | "git"
            | "git+ssh"
            | "ws"
            | "wss"
            | "itms-services"
    );
    if !parts.netloc.is_empty() {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{url}");
        }
        url = format!("//{}{url}", parts.netloc);
    } else if url.starts_with("//")
        || (!parts.scheme.is_empty() && uses_netloc && (url.is_empty() || url.starts_with('/')))
    {
        url = format!("//{url}");
    }
    if !parts.scheme.is_empty() {
        url = format!("{}:{url}", parts.scheme);
    }
    if !parts.query.is_empty() {
        url = format!("{url}?{}", parts.query);
    }
    if !parts.fragment.is_empty() {
        url = format!("{url}#{}", parts.fragment);
    }
    url
}

/// `_with_query(url, params)` of the callback: the URL with the parameters
/// appended to its query.
pub fn with_query(url: &str, params: &[(String, String)]) -> Result<String, ()> {
    let mut parts = urlsplit(url)?;
    let mut query = parse_qsl(&parts.query);
    query.extend(params.iter().cloned());
    parts.query = urlencode(&query);
    Ok(urlunsplit(&parts))
}

/// `is_allowed_completion_url(url)` of the external entities, or the check of
/// the integrations with their own deep link: the deep link, or an `http` or
/// `https` URL with a host.
pub fn is_allowed_completion_url(url: &str, deep_link: &str) -> Result<bool, ()> {
    if url.starts_with(deep_link) {
        return Ok(true);
    }
    let parts = urlsplit(url)?;
    Ok(matches!(parts.scheme.as_str(), "http" | "https") && !parts.netloc.is_empty())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn appends_to_the_query_as_python_does() {
        let params = [("state".to_owned(), "a b".to_owned())];
        assert_eq!(
            with_query("http://h/p?x=1&y#f", &params).unwrap(),
            "http://h/p?x=1&y=&state=a+b#f"
        );
        assert_eq!(
            with_query("HTTPS://h", &params).unwrap(),
            "https://h?state=a+b"
        );
        assert!(is_allowed_completion_url("http://h/x", "ferrofolio://").unwrap());
        assert!(!is_allowed_completion_url("http:///x", "ferrofolio://").unwrap());
        assert!(!is_allowed_completion_url("javascript:x", "ferrofolio://").unwrap());
        assert!(urlsplit("http://[::1/").is_err());
    }
}
