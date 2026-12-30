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
type Reply = (&'static str, &'static str, &'static str);
const REJECTED: Reply = ("401 Unauthorized", "", "");
const UNAVAILABLE: Reply = ("503 Service Unavailable", "", "Try again later");
const ACCEPTED: Reply = ("200 OK", "", "Aktywowanie dostępu do sieci.");
const RATE_LIMITED: Reply = ("429 Too Many Requests", "Retry-After: 0\r\n", "");

async fn mock_portal(
    replies: Vec<Reply>,
) -> Result<(String, JoinHandle<Result<Vec<String>>>)> {
    mock_portal_requests(replies.into_iter().map(|reply| ("POST /signup HTTP/1.1\r\n", reply)).collect()).await
}

async fn mock_portal_requests(
    replies: Vec<(&'static str, Reply)>,
) -> Result<(String, JoinHandle<Result<Vec<String>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/signup", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let mut forms = Vec::new();
        for (request_line, (status, headers, body)) in replies {
            let (socket, _) = listener.accept().await?;
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await?;
            ensure!(line == request_line, "Unexpected request line");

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

            let length = if request_line.starts_with("GET ") {
                length.unwrap_or_default()
            } else {
                length.context("Missing request length")?
            };
            let mut form = vec![0; length];
            socket.read_exact(&mut form).await?;
            forms.push(String::from_utf8(form)?);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n{body}",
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
async fn a_success_resets_the_rejection_limit_and_outages_or_rate_limits_do_not_count() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store { dir: directory.path().into() };
    let limit = usize::from(MAX_REJECTIONS);
    let replies = iter::repeat_n(REJECTED, limit - 1)
        .chain([UNAVAILABLE, RATE_LIMITED, ACCEPTED])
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
    assert_eq!(states.iter().filter(|s| s.starts_with("Portal rate limit reached.")).count(), 1);

    let forms = timeout(TEST_LIMIT, server).await?.context("Mock portal task failed")??;
    assert_eq!(forms.len(), 2 * limit + 2);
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

#[test]
fn retry_after_accepts_seconds_and_http_dates() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_750_000_000);
    assert_eq!(retry_after("90", now), Some(Duration::from_secs(90)));
    let future = httpdate::fmt_http_date(now + Duration::from_secs(40));
    assert_eq!(retry_after(&future, now), Some(Duration::from_secs(40)));
    let past = httpdate::fmt_http_date(now - Duration::from_secs(40));
    assert_eq!(retry_after(&past, now), Some(Duration::ZERO));
    assert_eq!(retry_after("unknown", now), None);
}

#[tokio::test]
async fn rate_limit_uses_the_header_or_the_fallback() -> Result<()> {
    let (url, server) = mock_portal(vec![
        ("429 Too Many Requests", "Retry-After: 120\r\n", ""),
        ("429 Too Many Requests", "Retry-After: invalid\r\n", ""),
        ("429 Too Many Requests", "", ""),
    ]).await?;
    let client = portal_client().no_proxy().build()?;
    let form = [("fields[username]", "test@example.test")];
    for delay in [Duration::from_secs(120), RATE_LIMIT_FALLBACK, RATE_LIMIT_FALLBACK] {
        let attempt = timeout(TEST_LIMIT, submit(&client, &url, &form)).await?;
        assert_eq!(attempt, Attempt::RateLimited(delay));
    }
    let forms = timeout(TEST_LIMIT, server).await?.context("Mock portal task failed")??;
    assert_eq!(forms.len(), 3);
    Ok(())
}

#[tokio::test]
async fn login_waits_for_retry_after_before_sending_again() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store { dir: directory.path().into() };
    let (url, server) = mock_portal(vec![
        ("429 Too Many Requests", "Retry-After: 1\r\n", ""),
        UNAVAILABLE,
    ]).await?;
    let client = portal_client().no_proxy().build()?;
    let (stop, stopped) = oneshot::channel();
    let mut stop = Some(stop);
    let mut rate_limited_at = None;
    let mut retried_at = None;

    timeout(
        TEST_LIMIT,
        login_loop(
            &store,
            &client,
            &url,
            test_credentials(),
            Duration::ZERO,
            |status| {
                if status.starts_with("Portal rate limit reached.") {
                    rate_limited_at = Some(Instant::now());
                } else if status.starts_with("Portal unavailable.") {
                    retried_at = Some(Instant::now());
                    stop.take().unwrap().send(()).unwrap();
                }
            },
            async { let _ = stopped.await; },
        ),
    )
    .await??;
    let gap = retried_at.context("Missing follow-up request")?
        - rate_limited_at.context("Missing rate-limited response")?;
    assert!(gap >= Duration::from_secs(1), "Retried after only {gap:?}");
    let forms = timeout(TEST_LIMIT, server).await?.context("Mock portal task failed")??;
    assert_eq!(forms.len(), 2);
    Ok(())
}

fn network_fixture(interface: &str) -> Result<Network> {
    Ok(serde_json::from_value(serde_json::json!({
        "interface": interface,
        "profile": "campus-profile",
        "name": "Test campus network",
    }))?)
}

#[tokio::test]
async fn successful_login_records_the_socket_addresses_across_a_redirect() -> Result<()> {
    let (url, server) = mock_portal_requests(vec![
        ("POST /signup HTTP/1.1\r\n", ("307 Temporary Redirect", "Location: /retry\r\n", "")),
        ("POST /retry HTTP/1.1\r\n", ("302 Found", "Location: /registered\r\n", "")),
        ("GET /registered HTTP/1.1\r\n", ACCEPTED),
    ]).await?;
    let client = portal_client().no_proxy().build()?;
    let attempt = timeout(
        TEST_LIMIT,
        submit(&client, &url, &[("fields[username]", "test@example.test")]),
    ).await?;
    let loopback = "127.0.0.1".parse()?;
    assert_eq!(
        attempt,
        Attempt::Accepted(Some(vec![ConnectionAddresses { local: loopback, remote: loopback }])),
    );
    let forms = timeout(TEST_LIMIT, server).await?.context("Mock portal task failed")??;
    assert_eq!(forms.len(), 3);
    assert_eq!(forms[0], forms[1]);
    assert!(forms[2].is_empty());
    Ok(())
}

#[tokio::test]
async fn successful_login_on_another_adapter_does_not_start_auto_spoof() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store { dir: directory.path().into() };
    let selected = network_fixture("wifi")?;
    let mut settings = store.load()?;
    settings.auto_spoof = true;
    settings.spoof_adapter = Some(selected.clone());
    store.save(&settings)?;

    let ethernet_address = "192.0.2.10".parse()?;
    let wifi_address: std::net::IpAddr = "192.0.2.20".parse()?;
    let connection = ConnectionAddresses {
        local: ethernet_address,
        remote: "192.0.2.1".parse()?,
    };
    let mut states = Vec::new();
    after_login(
        &store,
        Some(&[connection]),
        |network, connections| {
            assert!(network.same_connection(&selected));
            assert_eq!(connections, &[connection]);
            Ok(connections.iter().all(|connection| connection.local == wifi_address))
        },
        &mut |status| states.push(status.to_owned()),
    ).await?;
    assert_eq!(states, ["Auto-spoof skipped. The sign-in did not use the selected adapter"]);
    assert!(spoof::saved_networks(&store)?.is_empty());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn auto_spoof_timer_cancels_when_disabled_or_the_adapter_changes() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store { dir: directory.path().into() };
    let target = network_fixture("original")?;
    for change_adapter in [false, true] {
        let mut settings = store.load()?;
        settings.auto_spoof = true;
        settings.spoof_adapter = Some(target.clone());
        store.save(&settings)?;

        let started = Instant::now();
        let (due, updated) = tokio::join!(
            wait_for_auto_spoof(&store, &target, Duration::from_secs(10_800)),
            async {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if change_adapter {
                    settings.spoof_adapter = Some(network_fixture("replacement")?);
                } else {
                    settings.auto_spoof = false;
                }
                store.save(&settings)
            },
        );
        updated?;
        assert!(!due?);
        assert!(started.elapsed() <= AUTO_SPOOF_SETTINGS_INTERVAL + Duration::from_millis(50));
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn auto_spoof_timer_waits_the_full_delay_when_settings_are_unchanged() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store { dir: directory.path().into() };
    let target = network_fixture("selected")?;
    let mut settings = store.load()?;
    settings.auto_spoof = true;
    settings.spoof_adapter = Some(target.clone());
    store.save(&settings)?;

    let delay = Duration::from_millis(2_500);
    let started = Instant::now();
    assert!(wait_for_auto_spoof(&store, &target, delay).await?);
    assert!(started.elapsed() >= delay);
    assert!(started.elapsed() <= delay + Duration::from_millis(50));
    Ok(())
}
