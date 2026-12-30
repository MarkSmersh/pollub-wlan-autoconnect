use std::{future::Future, time::Duration};

use anyhow::Result;
use reqwest::Client;

use crate::settings::Credentials;

const URL: &str = "http://packetfence.pollub/signup";
const RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_REJECTIONS: u8 = 20;

pub async fn connect(
    credentials: Credentials,
    mut status: impl FnMut(&str),
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let client = Client::builder()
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
        .build()?;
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
                match submit(&client, &form).await {
                    Attempt::Accepted => {
                        rejections = 0;
                        status("Registered. Network access may take a moment");
                    }
                    Attempt::Unavailable => status("Portal unavailable. Retrying"),
                    Attempt::Rejected => {
                        rejections += 1;
                        if rejections == MAX_REJECTIONS {
                            anyhow::bail!("The portal did not accept the login after {MAX_REJECTIONS} attempts. Check the account and try again");
                        }
                        status("Portal did not accept the login. Retrying");
                    }
                }
                tokio::time::sleep(RETRY_DELAY).await;
            }
        } => result,
        _ = stop => Ok(()),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    Accepted,
    Rejected,
    Unavailable,
}

async fn submit(client: &Client, form: &[(&str, &str)]) -> Attempt {
    let Ok(response) = client.post(URL).form(form).send().await else {
        return Attempt::Unavailable;
    };
    if response.status().is_server_error() {
        return Attempt::Unavailable;
    }
    let status = response.status();
    match response.text().await {
        Ok(body) if status.is_success() && body.contains("Aktywowanie dostępu do sieci.") => {
            Attempt::Accepted
        }
        Ok(body) if !body.is_empty() || status.is_client_error() => Attempt::Rejected,
        _ => Attempt::Unavailable,
    }
}
