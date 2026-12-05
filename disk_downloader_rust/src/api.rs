//! Yandex OAuth token exchange and Disk REST API.
use crate::paths::remote_parts;
use anyhow::{Context, Result, anyhow, ensure};
use reqwest::blocking::{Client, Response};
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const API: &str = "https://cloud-api.yandex.net/v1/disk";
const OAUTH: &str = "https://oauth.yandex.ru/token";

#[derive(Deserialize)]
pub struct Resource {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub md5: Option<String>,
    pub modified: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Dir,
}

#[derive(Deserialize)]
struct Directory {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(rename = "_embedded")]
    embedded: Page,
}

#[derive(Deserialize)]
struct Page {
    items: Vec<Resource>,
    total: usize,
}

#[derive(Deserialize)]
struct Link {
    href: UrlValue,
}

#[derive(Deserialize)]
struct UrlValue(String);

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: Option<serde_json::Value>,
}

struct Token {
    value: String,
    refresh: Instant,
    expires: Instant,
}

pub struct Disk<'a> {
    api_base: &'a str,
    oauth_url: &'a str,
    http: &'a Client,
    cdn: &'a Client,
    email: &'a str,
    id: &'a str,
    secret: &'a str,
    vdhash: Option<&'a str>,
    pub retries: usize,
    token: Mutex<Option<Token>>,
}

pub fn clients(verify: bool) -> Result<(Client, Client)> {
    let redirects = |attempt: reqwest::redirect::Attempt<'_>| {
        if attempt.url().scheme() != "https" || attempt.previous().len() >= 10 {
            attempt.error("Недопустимое перенаправление")
        } else {
            attempt.follow()
        }
    };
    let builder = || {
        Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .danger_accept_invalid_certs(!verify)
    };
    let api = builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let cdn = builder()
        .timeout(Duration::from_secs(60 * 60))
        .redirect(reqwest::redirect::Policy::custom(redirects))
        .build()?;
    Ok((api, cdn))
}

fn transport(error: reqwest::Error) -> anyhow::Error {
    let reason = if error.is_timeout() {
        "тайм-аут"
    } else if error.is_connect() {
        "ошибка соединения"
    } else if error.is_decode() {
        "некорректный ответ"
    } else {
        "ошибка передачи"
    };
    anyhow!("{reason}")
}

fn retry_after(response: &Response) -> Duration {
    let value = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    value
        .parse()
        .map(Duration::from_secs)
        .ok()
        .or_else(|| {
            httpdate::parse_http_date(value)
                .ok()?
                .duration_since(SystemTime::now())
                .ok()
        })
        .unwrap_or_default()
}

fn retryable(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504)
}

pub fn backoff(attempt: usize, minimum: Duration) -> Duration {
    let base = (2 << attempt) as f64;
    minimum.max(Duration::from_secs_f64(
        base * (1.0 + fastrand::f64() / 4.0),
    ))
}

fn request(
    retries: usize,
    mut send: impl FnMut() -> reqwest::Result<Response>,
) -> Result<Response> {
    for attempt in 0..=retries {
        let delay = match send() {
            Ok(response)
                if response.status().is_success()
                    || response.status() == StatusCode::UNAUTHORIZED =>
            {
                return Ok(response);
            }
            Ok(response) if attempt < retries && retryable(response.status()) => {
                retry_after(&response)
            }
            Ok(response) => return Err(anyhow!("HTTP {}", response.status().as_u16())),
            Err(error) if attempt < retries && (error.is_timeout() || error.is_connect()) => {
                Duration::ZERO
            }
            Err(error) => return Err(transport(error)),
        };
        std::thread::sleep(backoff(attempt, delay));
    }
    unreachable!("all attempts return a response or error")
}

impl<'a> Disk<'a> {
    pub fn new(
        clients: &'a (Client, Client),
        email: &'a str,
        credentials: (&'a str, &'a str),
        vdhash: Option<&'a str>,
        retries: usize,
    ) -> Self {
        Self {
            api_base: API,
            oauth_url: OAUTH,
            http: &clients.0,
            cdn: &clients.1,
            email,
            id: credentials.0,
            secret: credentials.1,
            vdhash,
            retries,
            token: Mutex::new(None),
        }
    }

    fn exchange(&self) -> Result<Token> {
        let start = Instant::now();
        let response = request(self.retries, || {
            self.http
                .post(self.oauth_url)
                .form(&[
                    (
                        "grant_type",
                        "urn:ietf:params:oauth:grant-type:token-exchange",
                    ),
                    ("client_id", self.id),
                    ("client_secret", self.secret),
                    ("subject_token", self.email),
                    (
                        "subject_token_type",
                        "urn:yandex:params:oauth:token-type:email",
                    ),
                ])
                .send()
        })
        .context("Получение сервисного токена")?;
        ensure!(
            response.status().is_success(),
            "OAuth HTTP {}",
            response.status().as_u16()
        );
        let payload: TokenResponse = response.json().map_err(transport)?;
        let seconds = match payload.expires_in {
            None => Some(3600.0),
            Some(value) => value.as_f64().or_else(|| value.as_str()?.parse().ok()),
        }
        .filter(|n| n.is_finite() && *n > 0.0)
        .context("Некорректный срок токена")?;
        let lifetime = Duration::try_from_secs_f64(seconds)?;
        let expires = start
            .checked_add(lifetime)
            .context("Некорректный срок токена")?;
        ensure!(
            expires > Instant::now() && !payload.access_token.is_empty(),
            "Пустой или просроченный токен"
        );
        Ok(Token {
            value: payload.access_token,
            refresh: expires - lifetime.mul_f64(0.1).min(Duration::from_secs(300)),
            expires,
        })
    }

    fn token(&self, rejected: Option<&str>) -> Result<String> {
        let mut current = self
            .token
            .lock()
            .map_err(|_| anyhow!("Ошибка блокировки токена"))?;
        let should_refresh = current.as_ref().is_none_or(|t| match rejected {
            Some(value) => t.value == value || t.expires <= Instant::now(),
            None => t.refresh <= Instant::now(),
        });
        if should_refresh {
            match self.exchange() {
                Ok(token) => *current = Some(token),
                Err(_)
                    if rejected.is_none()
                        && current.as_ref().is_some_and(|t| t.expires > Instant::now()) =>
                {
                    let token = current.as_mut().expect("checked token");
                    token.refresh = (Instant::now() + Duration::from_secs(30)).min(token.expires);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(current.as_ref().expect("token initialized").value.clone())
    }

    fn json<T: serde::de::DeserializeOwned>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let mut token = self.token(None)?;
        let url = format!("{}{endpoint}", self.api_base);
        let auth = |token: &str| {
            request(self.retries, || {
                self.http
                    .get(&url)
                    .query(query)
                    .header("Authorization", format!("OAuth {token}"))
                    .send()
            })
        };
        let mut response = auth(&token)?;
        if response.status() == StatusCode::UNAUTHORIZED {
            token = self.token(Some(&token))?;
            response = auth(&token)?;
        }
        ensure!(
            response.status().is_success(),
            "Disk API HTTP {}",
            response.status().as_u16()
        );
        response.json().map_err(transport)
    }

    pub fn check(&self) -> Result<()> {
        if let Some(hash) = self.vdhash {
            self.json::<serde_json::Value>("/virtual-disks", &[("vd_hash", hash)])?;
        } else {
            self.json::<serde_json::Value>("", &[])?;
        }
        Ok(())
    }

    fn endpoint(&self) -> &str {
        if self.vdhash.is_some() {
            "/virtual-disks/resources"
        } else {
            "/resources"
        }
    }

    fn api_path(&self, path: &str) -> String {
        if let Some(hash) = self.vdhash {
            format!("vd:{hash}:disk:{path}")
        } else {
            format!("disk:{path}")
        }
    }

    fn inner(&self, path: &str) -> Result<String> {
        if let Some(raw) = path.strip_prefix("vd:") {
            let hash = self.vdhash.context("Неожиданный путь общего Диска")?;
            for prefix in [format!("{hash}:disk:"), format!("/{hash}/disk")] {
                if let Some(rest) = raw.strip_prefix(&prefix)
                    && (rest.is_empty() || rest.starts_with('/'))
                {
                    return Ok(if rest.is_empty() {
                        "/".into()
                    } else {
                        rest.into()
                    });
                }
            }
            return Err(anyhow!("Ресурс принадлежит другому Диску"));
        }
        Ok(path.strip_prefix("disk:").unwrap_or(path).into())
    }

    pub fn list(&self, mut progress: impl FnMut(usize)) -> (Vec<Resource>, usize) {
        let mut resources = Vec::new();
        let mut pending = vec!["/".to_owned()];
        let mut seen = HashSet::from(["/".to_owned()]);
        let mut errors = 0;
        while let Some(dir) = pending.pop() {
            let path = self.api_path(&dir);
            let mut offset = 0;
            loop {
                let page = self
                    .json::<Directory>(
                        self.endpoint(),
                        &[
                            ("path", &path),
                            ("limit", "500"),
                            ("offset", &offset.to_string()),
                            ("sort", "path"),
                        ],
                    )
                    .and_then(|data| {
                        ensure!(data.kind == Kind::Dir, "Ожидался каталог");
                        ensure!(
                            !data.embedded.items.is_empty() || offset >= data.embedded.total,
                            "Неполный список"
                        );
                        Ok(data.embedded)
                    });
                let page = match page {
                    Ok(page) => page,
                    Err(error) => {
                        eprintln!("Не удалось прочитать папку ({error:#})");
                        errors += 1;
                        break;
                    }
                };
                offset += page.items.len();
                for mut item in page.items {
                    let valid = self
                        .inner(&item.path)
                        .and_then(|path| Ok((remote_parts(&path)?, path)));
                    match valid {
                        Ok((parts, path)) if parts.iter().all(|p| p != "Файлы Мессенджера") =>
                        {
                            item.path = format!("/{}", parts.join("/"));
                            if seen.insert(item.path.clone()) {
                                if item.kind == Kind::Dir {
                                    pending.push(path);
                                }
                                resources.push(item);
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            eprintln!("Некорректный ресурс ({error:#})");
                            errors += 1;
                        }
                    }
                }
                progress(resources.len());
                if offset >= page.total {
                    break;
                }
            }
        }
        (resources, errors)
    }

    pub fn download(&self, path: &str) -> Result<Response> {
        let link: Link = self.json(
            &format!("{}/download", self.endpoint()),
            &[("path", &self.api_path(path))],
        )?;
        let url =
            Url::parse(&link.href.0).map_err(|_| anyhow!("Некорректная ссылка скачивания"))?;
        ensure!(
            url.scheme() == "https"
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none(),
            "Недопустимая ссылка скачивания"
        );
        let response = request(self.retries, || self.cdn.get(url.clone()).send())?;
        ensure!(
            response.status() == StatusCode::OK,
            "Скачивание HTTP {}",
            response.status().as_u16()
        );
        Ok(response)
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
