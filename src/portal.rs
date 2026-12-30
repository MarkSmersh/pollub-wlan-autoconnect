use std::{
    future::Future,
    time::{Duration, SystemTime},
};

use anyhow::Result;
use reqwest::{header, Client, StatusCode};
use tokio::time::Instant;

use crate::{
    settings::{Credentials, Store},
    spoof::{self, Network},
};

const URL: &str = "http://packetfence.pollub/signup";
const RETRY_DELAY: Duration = Duration::from_secs(5);
const RATE_LIMIT_FALLBACK: Duration = Duration::from_secs(30);
const AUTO_SPOOF_SETTINGS_INTERVAL: Duration = Duration::from_secs(1);
const MAX_REJECTIONS: u8 = 20;

#[cfg(test)]
mod tests;

pub async fn connect(
    store: &Store,
    credentials: Credentials,
    status: impl FnMut(&str),
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let client = portal_client().build()?;
    login_loop(store, &client, URL, credentials, RETRY_DELAY, status, stop).await
}

fn portal_client() -> reqwest::ClientBuilder {
    Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::custom(|redirect| {
            if redirect.previous().len() >= 10 {
                return redirect.error("Too many campus portal redirects");
            }
            if redirect.previous().first().is_some_and(|url| {
                url.host_str() == redirect.url().host_str()
                    && (url.origin() == redirect.url().origin()
                        || (redirect.url().scheme() == "https"
                            && redirect.url().port_or_known_default() == Some(443)))
            }) {
                redirect.follow()
            } else {
                // A 307 or 308 can resend the login form to the redirect destination.
                redirect.stop()
            }
        }))
}

async fn login_loop(
    store: &Store,
    client: &Client,
    url: &str,
    credentials: Credentials,
    retry_delay: Duration,
    mut status: impl FnMut(&str),
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let form = [
        ("fields[username]", credentials.username.as_str()),
        ("fields[password]", credentials.password.as_str()),
        ("fields[aup]", "1"),
    ];

    tokio::select! {
        result = async {
            status("Contacting the campus login portal");
            let mut rejections = 0;
            loop {
                let mut next_retry = retry_delay;
                match submit(client, url, &form).await {
                    Attempt::Accepted => {
                        rejections = 0;
                        status("Registered. Network access may take a moment");
                        if let Err(error) = after_login(store, &mut status).await {
                            status(&format!("Auto-spoof could not run: {error:#}"));
                        }
                    }
                    Attempt::Unavailable => status("Portal unavailable. Retrying"),
                    Attempt::RateLimited(wait) => {
                        next_retry = wait.max(retry_delay);
                        status(&format!(
                            "Portal rate limit reached. Retrying in {} seconds",
                            next_retry.as_secs()
                        ));
                    }
                    Attempt::Rejected => {
                        rejections += 1;
                        if rejections == MAX_REJECTIONS {
                            anyhow::bail!("The portal did not accept the login after {MAX_REJECTIONS} attempts. Check the account and try again");
                        }
                        status("Portal did not accept the login. Retrying");
                    }
                }
                tokio::time::sleep(next_retry).await;
            }
        } => result,
        _ = stop => Ok(()),
    }
}

async fn after_login(store: &Store, status: &mut impl FnMut(&str)) -> Result<()> {
    let settings = store.load()?;
    let Some(target) = settings.auto_target() else {
        return Ok(());
    };
    spoof::check_network(target)?;

    let delay = settings.spoof_delay_seconds();
    status(&format!("Registered. Auto-spoof in {delay} seconds"));
    if wait_for_auto_spoof(store, target, Duration::from_secs(delay.into())).await?
        && spoof::randomize_if_enabled(store, target)?
    {
        status("Adapter address changed. Signing in again after reconnecting");
    } else {
        status("Auto-spoof settings changed. Resuming sign-in checks");
    }
    Ok(())
}

async fn wait_for_auto_spoof(store: &Store, target: &Network, delay: Duration) -> Result<bool> {
    let deadline = Instant::now() + delay;
    loop {
        let next_check = (Instant::now() + AUTO_SPOOF_SETTINGS_INTERVAL).min(deadline);
        tokio::time::sleep_until(next_check).await;
        if !store.load()?.auto_spoof_enabled_on(target) {
            return Ok(false);
        }
        if Instant::now() >= deadline {
            return Ok(true);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    Accepted,
    Rejected,
    Unavailable,
    RateLimited(Duration),
}

async fn submit(client: &Client, url: &str, form: &[(&str, &str)]) -> Attempt {
    let Ok(response) = client.post(url).form(form).send().await else {
        return Attempt::Unavailable;
    };
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let wait = response.headers().get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| retry_after(value, SystemTime::now()))
            .unwrap_or(RATE_LIMIT_FALLBACK);
        return Attempt::RateLimited(wait);
    }
    if status.is_server_error() {
        return Attempt::Unavailable;
    }
    match response.text().await {
        Ok(body) if status.is_success() && body.contains("Aktywowanie dostępu do sieci.") => {
            Attempt::Accepted
        }
        Ok(body) if !body.is_empty() || status.is_client_error() => Attempt::Rejected,
        _ => Attempt::Unavailable,
    }
}

fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(date.duration_since(now).unwrap_or_default())
}
