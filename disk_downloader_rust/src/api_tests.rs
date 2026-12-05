use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

fn request_text(socket: &mut TcpStream) -> Result<(String, String)> {
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buffer = BufReader::new(socket);
    let mut headers = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if buffer.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some(raw) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = raw.trim().parse()?;
        }
        headers.push_str(&line);
    }
    let mut body = vec![0; length];
    buffer.read_exact(&mut body)?;
    Ok((headers, String::from_utf8(body)?))
}

#[test]
fn shared_disk_paginates_refreshes_and_rejects_insecure_link() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let oauth = format!("{base}/token");
    let server = std::thread::spawn(move || -> Result<()> {
        listener.set_nonblocking(true)?;
        for step in 0..7 {
            let start = Instant::now();
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && start.elapsed() < Duration::from_secs(6) =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => return Err(error.into()),
                }
            };
            let (headers, body) = request_text(&mut socket)?;
            let headers = headers.to_ascii_lowercase();
            let (status, json) = match step {
                0 | 2 => {
                    assert!(headers.starts_with("post /token "));
                    assert!(body.contains("subject_token=user%40example.org"));
                    assert!(body.contains("client_secret=synthetic-secret"));
                    if step == 0 {
                        ("200 OK", r#"{"access_token":"first"}"#)
                    } else {
                        ("200 OK", r#"{"access_token":"second"}"#)
                    }
                }
                1 => {
                    assert!(headers.starts_with("get /virtual-disks?vd_hash=shared_a "));
                    assert!(headers.contains("authorization: oauth first"));
                    ("401 Unauthorized", "{}")
                }
                3 => {
                    assert!(headers.contains("authorization: oauth second"));
                    ("200 OK", "{}")
                }
                4 => {
                    assert!(headers.contains("path=vd%3ashared_a%3adisk%3a%2f"));
                    assert!(headers.contains("offset=0"));
                    (
                        "200 OK",
                        r#"{"type":"dir","_embedded":{"total":2,"items":[{"type":"file","path":"vd:shared_A:disk:/hello","size":3}]}}"#,
                    )
                }
                5 => {
                    assert!(headers.contains("offset=1"));
                    (
                        "200 OK",
                        r#"{"type":"dir","_embedded":{"total":2,"items":[{"type":"file","path":"vd:/shared_A/disk/second","size":2}]}}"#,
                    )
                }
                _ => {
                    assert!(headers.starts_with("get /virtual-disks/resources/download?"));
                    ("200 OK", r#"{"href":"http://example.org/signed"}"#)
                }
            };
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                json.len()
            )?;
        }
        Ok(())
    });
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    let clients = (http.clone(), http);
    let mut disk = Disk::new(
        &clients,
        "user@example.org",
        ("client", "synthetic-secret"),
        Some("shared_A"),
        0,
    );
    disk.api_base = &base;
    disk.oauth_url = &oauth;
    disk.check()?;
    let (listed, errors) = disk.list(|_| {});
    assert_eq!(errors, 0);
    assert_eq!(
        listed.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["/hello", "/second"]
    );
    let error = disk
        .download("/hello")
        .expect_err("plain HTTP link must fail");
    assert_eq!(error.to_string(), "Недопустимая ссылка скачивания");
    server.join().expect("mock server panicked")?;
    Ok(())
}
