use std::{future, iter};

use anyhow::{ensure, Context};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};

use super::*;

const TEST_LIMIT: Duration = Duration::from_secs(10);
const REJECTED: (&str, &str) = ("401 Unauthorized", "");
const UNAVAILABLE: (&str, &str) = ("503 Service Unavailable", "Try again later");
const ACCEPTED: (&str, &str) = ("200 OK", "Aktywowanie dostępu do sieci.");

async fn mock_portal(
    replies: Vec<(&'static str, &'static str)>,
) -> Result<(String, JoinHandle<Result<Vec<String>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/signup", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let mut forms = Vec::new();
        for (status, body) in replies {
            let (socket, _) = listener.accept().await?;
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await?;
            ensure!(line == "POST /signup HTTP/1.1\r\n", "Unexpected request line");

            let mut length = None;
            loop {
                line.clear();
                ensure!(socket.read_line(&mut line).await? != 0, "Incomplete request headers");
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = Some(value.trim().parse::<usize>()?);
                    }
                }
            }

            let mut form = vec![0; length.context("Missing request length")?];
            socket.read_exact(&mut form).await?;
            forms.push(String::from_utf8(form)?);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.get_mut().write_all(response.as_bytes()).await?;
        }
        Ok(forms)
    });
    Ok((url, server))
}

fn test_credentials() -> Credentials {
    Credentials {
        username: "test+wifi@example.test".into(),
        password: "example & password+Ą".into(),
    }
}

#[tokio::test]
async fn a_success_resets_the_rejection_limit_and_outages_do_not_count() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store { dir: directory.path().into() };
    let limit = usize::from(MAX_REJECTIONS);
    let replies = iter::repeat_n(REJECTED, limit - 1)
        .chain([UNAVAILABLE, ACCEPTED])
        .chain(iter::repeat_n(REJECTED, limit))
        .collect();
    let (url, server) = mock_portal(replies).await?;
    let client = portal_client().no_proxy().build()?;
    let mut states = Vec::new();

    let result = timeout(
        TEST_LIMIT,
        login_loop(
            &store,
            &client,
            &url,
            test_credentials(),
            Duration::ZERO,
            |status| states.push(status.to_owned()),
            future::pending(),
        ),
    )
    .await?;
    let error = result.expect_err("the rejection limit should stop the session");
    assert!(error.to_string().contains("after 20 attempts"));
    assert_eq!(states.iter().filter(|s| s.starts_with("Registered.")).count(), 1);
    assert_eq!(states.iter().filter(|s| s.starts_with("Portal unavailable.")).count(), 1);

    let forms = timeout(TEST_LIMIT, server).await?.context("Mock portal task failed")??;
    assert_eq!(forms.len(), 2 * limit + 1);
    for form in forms {
        let encoded = reqwest::Url::parse(&format!("http://localhost/?{form}"))?;
        let fields: Vec<_> = encoded.query_pairs().collect();
        let credentials = test_credentials();
        let fields: Vec<_> = fields.iter().map(|(key, value)| (key.as_ref(), value.as_ref())).collect();
        assert_eq!(
            fields,
            [
                ("fields[username]", credentials.username.as_str()),
                ("fields[password]", credentials.password.as_str()),
                ("fields[aup]", "1"),
            ],
        );
    }
    Ok(())
}

#[tokio::test]
async fn stop_cancels_the_wait_before_the_next_sign_in() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store { dir: directory.path().into() };
    let (url, server) = mock_portal(vec![UNAVAILABLE]).await?;
    let client = portal_client().no_proxy().build()?;
    let (stop, stopped) = oneshot::channel();
    let mut stop = Some(stop);

    timeout(
        TEST_LIMIT,
        login_loop(
            &store,
            &client,
            &url,
            test_credentials(),
            Duration::from_secs(60),
            |status| {
                if status.starts_with("Portal unavailable.") {
                    stop.take().expect("only one portal request should complete").send(()).unwrap();
                }
            },
            async { let _ = stopped.await; },
        ),
    )
    .await??;
    let forms = timeout(TEST_LIMIT, server).await?.context("Mock portal task failed")??;
    assert_eq!(forms.len(), 1);
    Ok(())
}
