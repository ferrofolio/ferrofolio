// SPDX-License-Identifier: AGPL-3.0-only

//! The little of BeautifulSoup that justETF's profile page needs
//! (`jetf_client/etf_profile.py`): the text of `<title>`, and the rows of the
//! n-th `<table>` with the stripped text of their cells. Tags are read in the
//! order of the document; comments and the content of `<script>` and `<style>`
//! are skipped, and character references are decoded.

/// A token of the document.
#[derive(Debug, PartialEq)]
enum Token {
    Open(String),
    Close(String),
    Text(String),
}

/// The tokens of the document; attribute values are skipped with the quotes
/// they may contain.
fn tokens(html: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        let Some(start) = rest.find('<') else {
            out.push(Token::Text(decode(rest)));
            break;
        };
        if start > 0 {
            out.push(Token::Text(decode(rest.get(..start).unwrap_or_default())));
        }
        rest = rest.get(start..).unwrap_or_default();
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after
                .find("-->")
                .and_then(|end| after.get(end + 3..))
                .unwrap_or_default();
            continue;
        }
        let end = tag_end(rest);
        let tag = rest.get(1..end.saturating_sub(1)).unwrap_or_default();
        rest = rest.get(end..).unwrap_or_default();
        if tag.starts_with('!') || tag.starts_with('?') {
            continue;
        }
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if name.is_empty() {
            out.push(Token::Text("<".to_owned()));
            continue;
        }
        if closing {
            out.push(Token::Close(name));
            continue;
        }
        if name == "script" || name == "style" {
            let closing_tag = format!("</{name}");
            let lower = rest.to_ascii_lowercase();
            let skip = lower.find(&closing_tag).unwrap_or(rest.len());
            rest = rest.get(skip..).unwrap_or_default();
            continue;
        }
        let self_closing = tag.ends_with('/');
        out.push(Token::Open(name.clone()));
        if self_closing {
            out.push(Token::Close(name));
        }
    }
    out
}

/// The length of the tag at the start of `text`, through its `>`, quotes in
/// attribute values skipped.
fn tag_end(text: &str) -> usize {
    let mut quote: Option<char> = None;
    for (index, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') if index > 0 => quote = Some(c),
            (None, '>') => return index + 1,
            _ => {}
        }
    }
    text.len()
}

/// Character references: the common named ones and numeric ones.
fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(rest.get(..start).unwrap_or_default());
        rest = rest.get(start..).unwrap_or_default();
        let end = rest.find(';').filter(|end| *end <= 10);
        let decoded = end.and_then(|end| {
            let name = rest.get(1..end)?;
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => '\u{a0}',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end + 1))
        });
        match decoded {
            Some((c, length)) => {
                out.push(c);
                rest = rest.get(length..).unwrap_or_default();
            }
            None => {
                out.push('&');
                rest = rest.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
    out
}

/// `get_text(strip=True)`: every text, stripped, the empty ones dropped, joined.
fn join_stripped(texts: &[&str]) -> String {
    texts
        .iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .collect()
}

/// A parsed page.
#[derive(Debug)]
pub struct Document {
    tokens: Vec<Token>,
}

impl Document {
    pub fn parse(html: &str) -> Self {
        Document {
            tokens: tokens(html),
        }
    }

    /// `soup.find("title").get_text(strip=True)`.
    pub fn title(&self) -> Option<String> {
        let start = self
            .tokens
            .iter()
            .position(|token| *token == Token::Open("title".to_owned()))?;
        let mut texts = Vec::new();
        for token in self.tokens.iter().skip(start + 1) {
            match token {
                Token::Text(text) => texts.push(text.as_str()),
                Token::Close(name) if name == "title" => break,
                _ => {}
            }
        }
        Some(join_stripped(&texts))
    }

    /// The rows of the `index`-th table of the document, each the stripped text
    /// of its `th` and `td` cells.
    pub fn table_rows(&self, index: usize) -> Option<Vec<Vec<String>>> {
        let start = self
            .tokens
            .iter()
            .enumerate()
            .filter(|(_, token)| **token == Token::Open("table".to_owned()))
            .nth(index)?
            .0;
        let mut depth = 0_usize;
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut cell: Option<Vec<&str>> = None;
        let finish = |cell: &mut Option<Vec<&str>>, rows: &mut Vec<Vec<String>>| {
            if let (Some(texts), Some(row)) = (cell.take(), rows.last_mut()) {
                row.push(join_stripped(&texts));
            }
        };
        for token in self.tokens.iter().skip(start) {
            match token {
                Token::Open(name) if name == "table" => depth += 1,
                Token::Close(name) if name == "table" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                Token::Open(name) if name == "tr" => {
                    finish(&mut cell, &mut rows);
                    rows.push(Vec::new());
                }
                Token::Open(name) if name == "td" || name == "th" => {
                    finish(&mut cell, &mut rows);
                    cell = Some(Vec::new());
                }
                Token::Close(name) if name == "td" || name == "th" || name == "tr" => {
                    finish(&mut cell, &mut rows);
                }
                Token::Text(text) => {
                    if let Some(texts) = cell.as_mut() {
                        texts.push(text);
                    }
                }
                _ => {}
            }
        }
        finish(&mut cell, &mut rows);
        Some(rows)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_title_and_a_table() {
        let page = r#"<html><head><title> iShares Core &amp; More | A0RPWH | IE00B4L5Y983 </title>
            <script>var x = "<table>";</script></head><body><!-- <table> -->
            <table><tr><td>first</td></tr></table>
            <table class="x"><tr><th>Fund currency</th><td><span> USD </span></td></tr>
            <tr><td>Index</td><td>MSCI&nbsp;World</td></tr></table></body></html>"#;
        let document = Document::parse(page);
        assert_eq!(
            document.title().as_deref(),
            Some("iShares Core & More | A0RPWH | IE00B4L5Y983")
        );
        let rows = document.table_rows(1).unwrap();
        assert_eq!(rows[0], ["Fund currency", "USD"]);
        assert_eq!(rows[1], ["Index", "MSCI\u{a0}World"]);
        assert!(document.table_rows(2).is_none());
    }
}
