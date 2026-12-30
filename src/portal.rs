use std::{
    future::Future,
    time::{Duration, SystemTime},
};

use anyhow::{bail, Result};
use hyper_util::client::legacy::connect::HttpInfo;
use reqwest::{header, Client, Method, Response, StatusCode, Url};
use tokio::time::Instant;

use crate::{
    mac_permissions::{self, MacAction},
    session::AutoSpoofCountdown,
    settings::{Credentials, Store},
    spoof::{self, ConnectionAddresses, Network},
};

const URL: &str = "http://packetfence.pollub/signup";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 10;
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
        .timeout(REQUEST_TIMEOUT)
        // Check the transport of every request in a redirect chain.
        .redirect(reqwest::redirect::Policy::none())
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
                    Attempt::Accepted(connections) => {
                        rejections = 0;
                        status("Registered. Network access may take a moment");
                        if let Err(error) = after_login(
                            store,
                            connections.as_deref(),
                            spoof::connections_use_adapter,
                            &mut status,
                        ).await {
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

async fn after_login(
    store: &Store,
    connections: Option<&[ConnectionAddresses]>,
    mut uses_adapter: impl FnMut(&Network, &[ConnectionAddresses]) -> Result<bool>,
    status: &mut impl FnMut(&str),
) -> Result<()> {
    let settings = store.load()?;
    let Some(target) = settings.auto_target() else {
        return Ok(());
    };
    let Some(connections) = connections else {
        status("Auto-spoof skipped. The portal connection could not be verified");
        return Ok(());
    };
    if !uses_adapter(target, connections)? {
        status("Auto-spoof skipped. The sign-in did not use the selected adapter");
        return Ok(());
    }
    spoof::check_network(target)?;

    let delay = settings.spoof_delay_seconds();
    status(&format!("Registered. Auto-spoof in {delay} seconds"));
    let delay = Duration::from_secs(delay.into());
    let due = {
        let _countdown = AutoSpoofCountdown::start(store, delay)?;
        wait_for_auto_spoof(store, target, delay).await?
    };
    if !due {
        status("Auto-spoof settings changed. Resuming sign-in checks");
    } else if !uses_adapter(target, connections)? {
        status("Auto-spoof skipped. The route to the portal changed");
    } else if store.load()?.auto_spoof_enabled_on(target)
        && mac_permissions::mac_action(store, MacAction::Automatic(target.clone(), connections.to_vec()))?
    {
        status("Adapter address changed. Signing in again after reconnecting");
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
    Accepted(Option<Vec<ConnectionAddresses>>),
    Rejected,
    Unavailable,
    RateLimited(Duration),
}

async fn submit(client: &Client, url: &str, form: &[(&str, &str)]) -> Attempt {
    tokio::time::timeout(REQUEST_TIMEOUT, submit_with_redirects(client, url, form))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Attempt::Unavailable)
}

async fn submit_with_redirects(client: &Client, url: &str, form: &[(&str, &str)]) -> Result<Attempt> {
    let original = Url::parse(url)?;
    let mut url = original.clone();
    let mut method = Method::POST;
    let mut referer = None;
    let mut connections = Some(Vec::new());
    let mut redirects = 0;
    loop {
        let mut request = client.request(method.clone(), url.clone());
        if method == Method::POST {
            request = request.form(form);
        }
        if let Some(value) = referer.take() {
            request = request.header(header::REFERER, value);
        }
        let response = request.send().await?;
        record_connection(&mut connections, &response);
        let Some((next_url, next_method)) = redirect_target(&original, &method, &response) else {
            return Ok(classify_response(response, connections).await);
        };
        redirects += 1;
        if redirects >= MAX_REDIRECTS {
            bail!("Too many campus portal redirects");
        }
        referer = redirect_referer(url, &next_url);
        url = next_url;
        method = next_method;
    }
}

fn redirect_target(original: &Url, method: &Method, response: &Response) -> Option<(Url, Method)> {
    let method = match response.status() {
        StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER => Method::GET,
        StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT => method.clone(),
        _ => return None,
    };
    let location = response.headers().get(header::LOCATION)?.to_str().ok()?;
    let next = response.url().join(location).ok()?;
    // A redirect that preserves the POST can resend the password.
    let allowed = original.host_str() == next.host_str()
        && (original.origin() == next.origin()
            || (next.scheme() == "https" && next.port_or_known_default() == Some(443)));
    allowed.then_some((next, method))
}

fn redirect_referer(mut previous: Url, next: &Url) -> Option<String> {
    if previous.scheme() == "https" && next.scheme() == "http" {
        return None;
    }
    previous.set_fragment(None);
    previous.set_username("").ok()?;
    previous.set_password(None).ok()?;
    Some(previous.to_string())
}

fn record_connection(connections: &mut Option<Vec<ConnectionAddresses>>, response: &Response) {
    let Some(known) = connections.as_mut() else { return };
    let Some(transport) = response.extensions().get::<HttpInfo>() else {
        *connections = None;
        return;
    };
    let socket = ConnectionAddresses {
        local: transport.local_addr().ip().to_canonical(),
        remote: transport.remote_addr().ip().to_canonical(),
    };
    if !known.contains(&socket) {
        known.push(socket);
    }
}

async fn classify_response(response: Response, connections: Option<Vec<ConnectionAddresses>>) -> Attempt {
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
            Attempt::Accepted(connections)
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
