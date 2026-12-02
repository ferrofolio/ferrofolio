// SPDX-License-Identifier: AGPL-3.0-only

//! URLs of outbound requests: the query a request adds, and the target of a
//! redirect.

use http::Uri;
use http::uri::Scheme;

use crate::Error;

/// `%XX` for every byte but the unreserved characters of RFC 3986, as a query
/// value or name is written.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The text of `%XX` escapes decoded, `+` kept; invalid escapes stay as they are
/// and bytes that are no UTF-8 become U+FFFD.
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%'
            && let (Some(high), Some(low)) = (
                bytes
                    .get(index + 1)
                    .and_then(|b| char::from(*b).to_digit(16)),
                bytes
                    .get(index + 2)
                    .and_then(|b| char::from(*b).to_digit(16)),
            )
        {
            // Two hex digits make one byte.
            out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
            index += 3;
            continue;
        }
        out.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `url` with the pairs appended to its query, each name and value escaped.
pub fn with_query(url: &str, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return url.to_owned();
    }
    let encoded: Vec<String> = pairs
        .iter()
        .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
        .collect();
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{}", encoded.join("&"))
}

/// Parses an absolute `http` or `https` URL with a host.
pub fn parse(url: &str) -> Result<Uri, Error> {
    let uri: Uri = url.parse().map_err(|_| Error::InvalidUrl(url.to_owned()))?;
    let scheme_ok = uri.scheme() == Some(&Scheme::HTTP) || uri.scheme() == Some(&Scheme::HTTPS);
    if !scheme_ok || uri.host().is_none_or(str::is_empty) {
        return Err(Error::InvalidUrl(url.to_owned()));
    }
    Ok(uri)
}

/// The URL a `Location` header names, resolved against the URL of the response
/// that carries it: absolute, scheme-relative, an absolute path or a path relative
/// to the current one.
pub fn resolve(base: &Uri, location: &str) -> Result<Uri, Error> {
    if location.starts_with("http://") || location.starts_with("https://") {
        return parse(location);
    }
    let scheme = base.scheme_str().unwrap_or("https");
    if let Some(rest) = location.strip_prefix("//") {
        return parse(&format!("{scheme}://{rest}"));
    }
    let authority = base
        .authority()
        .map(|authority| authority.as_str())
        .ok_or_else(|| Error::InvalidUrl(location.to_owned()))?;
    let path = if location.starts_with('/') {
        location.to_owned()
    } else {
        let current = base.path();
        let directory = current
            .rfind('/')
            .and_then(|end| current.get(..=end))
            .unwrap_or("/");
        format!("{directory}{location}")
    };
    parse(&format!("{scheme}://{authority}{path}"))
}

/// The query of a request as a fake upstream and the fixtures key it: the pairs
/// decoded (`+` as a space), sorted by name, each comma-separated value list sorted, and the
/// cache-busting `noCache` dropped. Lists whose order a client takes from a hash
/// set so match whatever order it sends.
pub fn canonical_query(query: &str) -> String {
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            // A `+` is a space, as clients that encode forms write it.
            let (name, value) = (name.replace('+', " "), value.replace('+', " "));
            let mut values: Vec<String> = percent_decode(&value)
                .split(',')
                .map(str::to_owned)
                .collect();
            values.sort();
            (percent_decode(&name), values.join(","))
        })
        .filter(|(name, _)| name != "noCache")
        .collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// The key of a request path and query, as `canonical_query` writes the query.
pub fn canonical_target(path: &str, query: Option<&str>) -> String {
    let query = query.map(canonical_query).unwrap_or_default();
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn appends_escaped_pairs() {
        let pairs = vec![
            ("ids".to_owned(), "bitcoin,ether".to_owned()),
            ("a b".to_owned(), "ü".to_owned()),
        ];
        assert_eq!(
            with_query("https://x.test/p", &pairs),
            "https://x.test/p?ids=bitcoin%2Cether&a%20b=%C3%BC"
        );
        assert_eq!(
            with_query("https://x.test/p?x=1", &pairs[..1]),
            "https://x.test/p?x=1&ids=bitcoin%2Cether"
        );
        assert_eq!(percent_decode("a%2Cb%C3%BC%zz"), "a,bü%zz");
    }

    #[test]
    fn resolves_redirect_targets() {
        let base = parse("https://a.test/dir/file.json?q=1").unwrap();
        let target = |location| resolve(&base, location).unwrap().to_string();
        assert_eq!(target("https://b.test/x"), "https://b.test/x");
        assert_eq!(target("//c.test/y"), "https://c.test/y");
        assert_eq!(target("/root"), "https://a.test/root");
        assert_eq!(target("other.json"), "https://a.test/dir/other.json");
        assert!(parse("ftp://a.test/").is_err());
        assert!(parse("/relative").is_err());
    }

    #[test]
    fn canonical_queries_ignore_order() {
        assert_eq!(
            canonical_query("vs=usd%2Ceur&ids=b,a&noCache=123"),
            "ids=a,b&vs=eur,usd"
        );
        assert_eq!(
            canonical_query("q=Alpha+AG"),
            canonical_query("q=Alpha%20AG")
        );
        assert_eq!(canonical_target("/p", Some("")), "/p");
        assert_eq!(canonical_target("/p", None), "/p");
    }
}
