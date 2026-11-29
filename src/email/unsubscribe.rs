use anyhow::{anyhow, Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailtoTarget {
    pub to: String,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsubscribePlan {
    OneClick { url: String },
    Mailto(MailtoTarget),
    Manual { urls: Vec<String> },
    Missing,
}

pub fn unsubscribe_urls(header: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = header.trim();
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|ch: char| ch == ',' || ch.is_whitespace());
        if rest.is_empty() {
            break;
        }
        if let Some(stripped) = rest.strip_prefix('<') {
            if let Some(end) = stripped.find('>') {
                let url = stripped[..end].trim();
                if !url.is_empty() {
                    urls.push(url.to_string());
                }
                rest = &stripped[end + 1..];
                continue;
            }
        }
        if let Some(end) = rest.find(',') {
            let url = rest[..end].trim();
            if !url.is_empty() {
                urls.push(url.to_string());
            }
            rest = &rest[end + 1..];
        } else {
            urls.push(rest.trim().to_string());
            break;
        }
    }
    urls
}

pub fn plan_unsubscribe(list_unsubscribe: &str, list_unsubscribe_post: &str) -> UnsubscribePlan {
    let urls = unsubscribe_urls(list_unsubscribe);
    if urls.is_empty() {
        return UnsubscribePlan::Missing;
    }
    if is_one_click(list_unsubscribe_post) {
        if let Some(url) = urls.iter().find(|url| is_https(url)) {
            return UnsubscribePlan::OneClick { url: url.clone() };
        }
    }
    if let Some(mailto) = urls.iter().find_map(|url| parse_mailto(url)) {
        return UnsubscribePlan::Mailto(mailto);
    }
    let https: Vec<String> = urls.into_iter().filter(|url| is_http(url)).collect();
    if https.is_empty() {
        UnsubscribePlan::Missing
    } else {
        UnsubscribePlan::Manual { urls: https }
    }
}

fn is_one_click(header: &str) -> bool {
    header.split(',').any(|part| {
        part.trim()
            .eq_ignore_ascii_case("List-Unsubscribe=One-Click")
    })
}

fn is_https(url: &str) -> bool {
    url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://")
}

fn is_http(url: &str) -> bool {
    is_https(url) || (url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://"))
}

pub fn parse_mailto(url: &str) -> Option<MailtoTarget> {
    let rest = url
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("mailto:"))
        .map(|_| &url[7..])?;
    let (address, query) = rest.split_once('?').unwrap_or((rest, ""));
    let to = percent_decode(address).trim().to_string();
    if !to.contains('@') || to.chars().any(|ch| ch == '\n' || ch == '\r' || ch == ' ') {
        return None;
    }
    let mut subject = String::new();
    let mut body = String::new();
    if !query.is_empty() {
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode(key);
            let value = percent_decode(value);
            if key.eq_ignore_ascii_case("subject") && subject.is_empty() {
                subject = value;
            } else if key.eq_ignore_ascii_case("body") && body.is_empty() {
                body = value;
            }
        }
    }
    if subject.is_empty() {
        subject = "unsubscribe".to_string();
    }
    Some(MailtoTarget { to, subject, body })
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(
                std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or(""),
                16,
            ) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn redirect_stays_on_host(original_host: &str, next_host: Option<&str>) -> bool {
    !original_host.is_empty() && next_host == Some(original_host)
}

/// RFC 8058: POST `List-Unsubscribe=One-Click` только на исходный https-хост.
pub async fn post_one_click(url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url).context("Invalid unsubscribe URL")?;
    if parsed.scheme() != "https" {
        return Err(anyhow!("One-click unsubscribe requires https"));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("Unsubscribe URL has no host"))?
        .to_string();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            let next_host = attempt.url().host_str();
            if !redirect_stays_on_host(&host, next_host) {
                return attempt.error(std::io::Error::other(
                    "unsubscribe redirect left the original host",
                ));
            }
            if attempt.previous().len() >= 3 {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .context("Failed to build HTTP client")?;
    let response = client
        .post(parsed)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body("List-Unsubscribe=One-Click")
        .send()
        .await
        .map_err(|err| anyhow!("Unsubscribe request failed: {err}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(anyhow!(
            "Unsubscribe request failed: HTTP {}",
            status.as_u16()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_click_beats_mailto_and_bare_https_is_not_fetched() {
        let both = plan_unsubscribe(
            "<https://ex.example/u>, <mailto:a@b.c?subject=bye>",
            "List-Unsubscribe=One-Click",
        );
        assert_eq!(
            both,
            UnsubscribePlan::OneClick {
                url: "https://ex.example/u".to_string()
            }
        );

        let manual = plan_unsubscribe("<https://ex.example/u>", "");
        assert_eq!(
            manual,
            UnsubscribePlan::Manual {
                urls: vec!["https://ex.example/u".to_string()]
            }
        );

        let mailto = plan_unsubscribe("<mailto:a@b.c?subject=bye&body=stop%20now>", "");
        assert_eq!(
            mailto,
            UnsubscribePlan::Mailto(MailtoTarget {
                to: "a@b.c".to_string(),
                subject: "bye".to_string(),
                body: "stop now".to_string(),
            })
        );
        assert_eq!(
            plan_unsubscribe("", "List-Unsubscribe=One-Click"),
            UnsubscribePlan::Missing
        );
        assert!(redirect_stays_on_host("ex.example", Some("ex.example")));
        assert!(!redirect_stays_on_host("ex.example", Some("other.example")));
    }
}
