//! A key kept for one language-model service is never sent to another (REQ-CFG-082).
#![allow(clippy::unwrap_used)]

use super::tests::{call, start_in};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A stand-in model service that lists one model and remembers the `Authorization` header of every request.
async fn service() -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/v1", l.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let mut buf = vec![0u8; 8192];
            let n = c.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            let auth = head
                .lines()
                .find_map(|l| l.strip_prefix("authorization:"))
                .unwrap_or("")
                .trim()
                .to_owned();
            log.lock().unwrap().push(auth);
            let body = r#"{"data":[{"id":"m1"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = c.write_all(resp.as_bytes()).await;
        }
    });
    (url, seen)
}

#[tokio::test]
async fn a_stored_key_is_never_sent_to_another_service() {
    let dir = std::env::temp_dir().join(format!("clawdot-key-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = start_in(Some(&dir), true).await;
    let (_, v) = call(
        &p,
        "POST",
        "/api/setup",
        "",
        r#"{"mode":"password","password":"correct horse"}"#,
    )
    .await;
    let session = format!("Bearer {}", v["token"].as_str().unwrap());
    let (saved_url, saved_seen) = service().await;
    let (other_url, other_seen) = service().await;

    // No service saved and none named: there is nothing to keep the key for.
    let (s, v) = call(
        &p,
        "PUT",
        "/api/llm/key",
        &session,
        r#"{"key":"sk-saved-0123456789"}"#,
    )
    .await;
    assert_eq!(s, 409, "{v}");

    let patch = format!(r#"{{"llm_url":"{saved_url}","llm_model":"m1"}}"#);
    assert_eq!(
        call(&p, "PUT", "/api/settings", &session, &patch).await.0,
        200
    );
    let (s, v) = call(
        &p,
        "PUT",
        "/api/llm/key",
        &session,
        r#"{"key":"sk-saved-0123456789"}"#,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let (_, v) = call(&p, "GET", "/api/settings", &session, "").await;
    assert_eq!(v["llm"]["key_present"], true, "{v}");
    assert_eq!(v["llm"]["key_url"], saved_url.as_str());

    // Another service, unsaved, with no key typed: refused, and nothing reaches it.
    let ask = format!(r#"{{"url":"{other_url}"}}"#);
    let (s, v) = call(&p, "POST", "/api/models", &session, &ask).await;
    assert_eq!(s, 409, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("Paste the key"),
        "{v}"
    );
    assert!(
        other_seen.lock().unwrap().is_empty(),
        "the other service was contacted"
    );

    // The saved service, with a trailing slash, gets its own key (letter case is covered in `secrets`).
    let ask = format!(r#"{{"url":"{saved_url}/"}}"#);
    let (s, v) = call(&p, "POST", "/api/models", &session, &ask).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        saved_seen.lock().unwrap().as_slice(),
        ["bearer sk-saved-0123456789"]
    );

    // A key typed for the other service is tried there only.
    let ask = format!(r#"{{"url":"{other_url}","key":"sk-other-0123456789"}}"#);
    assert_eq!(call(&p, "POST", "/api/models", &session, &ask).await.0, 200);
    assert_eq!(
        other_seen.lock().unwrap().as_slice(),
        ["bearer sk-other-0123456789"]
    );

    // Kept for the other service before it is saved: the saved service no longer has a pasted key, and the other one
    // gets the key only once it is asked about by its own address.
    let put = format!(r#"{{"key":"sk-other-0123456789","url":"{other_url}"}}"#);
    assert_eq!(call(&p, "PUT", "/api/llm/key", &session, &put).await.0, 200);
    let (_, v) = call(&p, "GET", "/api/settings", &session, "").await;
    assert_eq!(v["llm"]["key_present"], false, "{v}");
    assert_eq!(v["llm"]["key_url"], other_url.as_str());
    let (s, _) = call(&p, "GET", "/api/models", &session, "").await;
    assert_eq!(s, 200);
    assert_eq!(
        saved_seen.lock().unwrap().last().map(String::as_str),
        Some(""),
        "no key went to the saved service"
    );
    assert_eq!(p.core.secrets().llm_key_for(&saved_url), None);
    assert!(p.core.secrets().llm_key_for(&other_url).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
