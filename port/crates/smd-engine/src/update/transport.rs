//! The feed and all initial asset URLs are constructed here. GitHub returns
//! expiring CDN links for assets; never persist or print their query strings.
use reqwest::{Url, blocking::Client, header::LOCATION, redirect::Policy};
use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub(super) const REPO: &str = "starkirby125918/suck-my-disk";

pub(super) trait Fetch {
    fn get(&self, url: &str, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, String>;
}

pub(super) struct Http(Client);

pub(super) fn active(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Update cancelled / 已取消更新".into())
    } else {
        Ok(())
    }
}

const HTTP_ERROR: &str = "Update network or TLS error / 更新请求失败，请检查网络及 TLS";
const REDIRECT: &str = "Unexpected update redirect / 更新下载重定向异常";
const TOO_BIG: &str = "Update response exceeds size limit / 更新响应超限";

impl Http {
    pub(super) fn new() -> Result<Self, String> {
        let http = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("SuckMyDisk/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| HTTP_ERROR)?;
        Ok(Self(http))
    }
}

fn cdn(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| REDIRECT)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
        || !matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
    {
        return Err(REDIRECT.into());
    }
    Ok(url)
}

fn bounded(mut reader: impl Read, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    let mut buf = [0; 32768];
    loop {
        active(cancel)?;
        let n = reader.read(&mut buf).map_err(|_| HTTP_ERROR)?;
        if n == 0 {
            break;
        }
        if (output.len() + n) as u64 > limit {
            return Err(TOO_BIG.into());
        }
        output.extend_from_slice(&buf[..n]);
    }
    active(cancel)?;
    Ok(output)
}

// GitHub returns 403 for access controls as well as throttling. Never echo
// response bodies or private redirect URLs into a diagnostic.
fn failure(code: u16, headers: &reqwest::header::HeaderMap) -> String {
    let limited = code == 429
        || (code == 403
            && (headers.contains_key("retry-after")
                || headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|v| v == "0")));
    if limited {
        return format!(
            "GitHub HTTP {code} · Rate limited. Retry later or use a signed mirror. / 请求受限，请稍后重试或使用本地签名镜像。"
        );
    }
    match code {
        403 => "GitHub HTTP 403 · Access denied. Check network policy or use a signed mirror. / 访问被拒，请检查网络策略或使用本地签名镜像。".into(),
        404 => "GitHub HTTP 404 · Release or asset unavailable. / 未找到发布版本或更新文件。".into(),
        _ => format!("Update HTTP {code} / 更新服务返回 {code}"),
    }
}

impl Fetch for Http {
    fn get(&self, url: &str, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        let asset = url.starts_with(&format!("https://github.com/{REPO}/releases/download/"));
        if !asset && !url.starts_with(&format!("https://api.github.com/repos/{REPO}/releases?")) {
            return Err(REDIRECT.into());
        }
        let mut next = Url::parse(url).map_err(|_| REDIRECT)?;
        for _ in 0..3 {
            active(cancel)?;
            let request = self.0.get(next).header("Accept-Encoding", "identity");
            let request = if asset {
                request
            } else {
                request
                    .header("Accept", "application/vnd.github+json")
                    .timeout(Duration::from_secs(30))
            };
            let reply = request.send().map_err(|_| HTTP_ERROR)?;
            match reply.status().as_u16() {
                200 => {
                    if reply.content_length().is_some_and(|n| n > limit) {
                        return Err(TOO_BIG.into());
                    }
                    return bounded(reply, limit, cancel);
                }
                301 | 302 | 303 | 307 | 308 if asset => {
                    let location = reply
                        .headers()
                        .get(LOCATION)
                        .and_then(|h| h.to_str().ok())
                        .ok_or(REDIRECT)?;
                    next = cdn(location)?;
                }
                code => return Err(failure(code, reply.headers())),
            }
        }
        Err(REDIRECT.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_and_throttled_requests_have_distinct_diagnostics() {
        let mut headers = reqwest::header::HeaderMap::new();
        assert!(failure(403, &headers).contains("Access denied"));
        assert!(failure(404, &headers).contains("asset unavailable"));
        assert!(failure(429, &headers).contains("Rate limited"));
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        assert!(failure(403, &headers).contains("Rate limited"));
        headers.remove("x-ratelimit-remaining");
        headers.insert("retry-after", "30".parse().unwrap());
        assert!(failure(403, &headers).contains("Rate limited"));
        assert!(failure(503, &headers).contains("HTTP 503"));
    }
    #[test]
    fn only_official_release_cdns_and_bounded_bodies() {
        assert!(cdn("https://release-assets.githubusercontent.com/a?temporary=1").is_ok());
        for bad in [
            "http://objects.githubusercontent.com/a",
            "https://example.org",
            "https://objects.githubusercontent.com.bad.test/a",
            "https://name@objects.githubusercontent.com/a",
            "https://objects.githubusercontent.com:1234/a",
            "/a",
            "file:///tmp/test",
            "https://127.0.0.1/a",
        ] {
            assert!(cdn(bad).is_err());
        }
        let data = vec![1; 32769];
        let cancel = AtomicBool::new(false);
        assert_eq!(bounded(&data[..], 32769, &cancel).unwrap(), data);
        assert!(bounded(&data[..], 32768, &cancel).is_err());
        cancel.store(true, Ordering::Release);
        assert!(bounded(&data[..], 32769, &cancel).is_err());
    }
}
