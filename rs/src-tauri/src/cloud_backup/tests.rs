use super::*;
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

async fn fixture(server: TcpListener, s3: bool) {
    let mut archive = Vec::new();
    let key = if s3 {
        "/bucket/rs/public%20data.nsrs"
    } else {
        "/rs/public%20data.nsrs"
    };
    let mut paths = vec![];
    if !s3 {
        paths.push(("PROPFIND", "/rs/"));
        paths.push(("MKCOL", "/rs/"));
    }
    paths.push(("PUT", key));
    if s3 {
        paths.push(("GET", "/bucket/?delimiter=%2F&list-type=2&prefix=rs%2F"));
        paths.push((
            "GET",
            "/bucket/?continuation-token=a%2Bb&delimiter=%2F&list-type=2&prefix=rs%2F",
        ));
    } else {
        paths.push(("PROPFIND", "/rs/"));
    }
    paths.extend([("GET", key), ("GET", key)]);
    if !s3 {
        paths.push(("DELETE", "/rs/unavailable.nsrs"));
        paths.push(("DELETE", "/rs/partial.nsrs"));
    }
    paths.push(("DELETE", key));
    for (method, expected) in paths {
        let (socket, _) = server.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut lines = String::new();
        while !lines.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut lines).await.unwrap(), 0);
        }
        assert_eq!(
            lines.lines().next().unwrap(),
            format!("{method} {expected} HTTP/1.1")
        );
        let headers = lines.to_ascii_lowercase();
        if s3 {
            assert!(headers.contains("authorization: aws4-hmac-sha256 credential=sample/"));
            assert!(headers.contains("/us-west-2/s3/aws4_request"));
            assert!(headers.contains("x-amz-content-sha256: unsigned-payload"));
        } else {
            assert!(headers.contains("authorization: basic "));
        }
        assert!(!headers.contains("sample-secret"));
        let len = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap_or("0")
            .parse()
            .unwrap();
        let mut data = vec![0; len];
        reader.read_exact(&mut data).await.unwrap();
        let body = match method {
            "PUT" => {
                assert!(headers.contains("if-none-match: *"));
                assert!(data.starts_with(b"SQLite format 3"));
                archive = data;
                vec![]
            }
            "PROPFIND" if headers.contains("depth: 0") => vec![],
            "PROPFIND" => {
                assert!(headers.contains("depth: 1"));
                format!(
                    r#"<d:multistatus xmlns:d="DAV:">
                    <d:response><d:href>/rs/</d:href></d:response>
                    <d:response><d:href>{key}</d:href><d:propstat>
                      <d:prop>
                        <d:getlastmodified>Mon, 21 Dec 2026 12:34:56 GMT</d:getlastmodified>
                        <d:getcontentlength>{}</d:getcontentlength><d:resourcetype/>
                      </d:prop><d:status>HTTP/1.1 200 OK</d:status>
                    </d:propstat></d:response>
                    <d:response><d:href>/other/private.nsrs</d:href></d:response>
                    </d:multistatus>"#,
                    archive.len()
                )
                .into_bytes()
            }
            "GET" if expected.contains("continuation-token") => format!(
                r#"<ListBucketResult><IsTruncated>false</IsTruncated>
                <Contents><Key>rs/public data.nsrs</Key><Size>{}</Size>
                <LastModified>2026-12-21T12:34:56Z</LastModified></Contents></ListBucketResult>"#,
                archive.len()
            )
            .into_bytes(),
            "GET" if expected.contains("list-type") => br#"<ListBucketResult>
                <IsTruncated>true</IsTruncated><NextContinuationToken>a+b</NextContinuationToken>
                <Contents><Key>rs/folder/test.nsrs</Key><Size>1</Size>
                <LastModified>2026-12-21T12:34:56Z</LastModified></Contents></ListBucketResult>"#
                .to_vec(),
            "GET" => std::mem::take(&mut archive),
            _ => vec![],
        };
        let status = match method {
            "PROPFIND" if headers.contains("depth: 0") => "404 Not Found",
            "PROPFIND" => "207 Multi-Status",
            "DELETE" if expected.ends_with("unavailable.nsrs") => {
                "307 Temporary Redirect\r\nLocation: /ignored"
            }
            "DELETE" if expected.ends_with("partial.nsrs") => "207 Multi-Status",
            _ => "200 OK",
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        reader
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        reader.get_mut().write_all(&body).await.unwrap();
    }
}

#[tokio::test]
async fn transfer_restores_the_selected_snapshot_and_preserves_current_data_on_bad_download() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.context/tmp")
        .join(format!("cloud-backup-test-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let transfer = async {
        let db = Arc::new(Store::open(&dir.join("neutron.sqlite3")).unwrap());
        let direct = settings::Settings {
            proxy: Some(String::new()),
            ..Default::default()
        };
        fs::write(
            dir.join("settings.json"),
            serde_json::to_vec(&direct).unwrap(),
        )
        .unwrap();
        for s3 in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let host = listener.local_addr().unwrap();
            let job = tokio::spawn(fixture(listener, s3));
            let destination = || {
                serde_json::from_value(json!({
                    "endpoint":format!("http://{host}"),
                    "user":"sample",
                    "secret":"sample-secret",
                    "path":"/rs",
                    "s3":s3.then_some(json!({"region":"us-west-2","bucket":"bucket"}))
                }))
                .unwrap()
            };
            let perform = |action| run(db.clone(), dir.clone(), destination(), action);
            let name = || "public data.nsrs".to_string();
            let theme = |value| {
                db.patch_records(
                    "preferences",
                    json!({"ui.theme_mode":value}).as_object().unwrap(),
                    &[],
                )
                .unwrap()
            };
            theme("dark");
            perform(Action::Upload {
                file_name: name(),
                skip_files: s3,
            })
            .await
            .unwrap();
            let files = perform(Action::List).await.unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].file_name, name());
            assert!(files[0].size > 0);
            assert!(files[0].modified_time.starts_with("2026-12-21"));
            theme("light");
            perform(Action::Restore { file_name: name() })
                .await
                .unwrap();
            assert_eq!(
                db.record("preferences", "ui.theme_mode").unwrap(),
                Some(json!("dark"))
            );
            theme("system");
            assert!(
                perform(Action::Restore { file_name: name() })
                    .await
                    .is_err()
            );
            assert_eq!(
                db.record("preferences", "ui.theme_mode").unwrap(),
                Some(json!("system"))
            );
            assert!(
                perform(Action::Delete {
                    file_name: "../other.nsrs".into()
                })
                .await
                .is_err()
            );
            if !s3 {
                for name in ["unavailable.nsrs", "partial.nsrs"] {
                    let action = Action::Delete {
                        file_name: name.to_string(),
                    };
                    assert!(perform(action).await.is_err());
                }
            }
            perform(Action::Delete { file_name: name() }).await.unwrap();
            job.await.unwrap();
            assert!(fs::read_dir(&dir).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".cloud-backup-")
            }));
        }
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(15), transfer).await;
    fs::remove_dir_all(dir).unwrap();
    result.unwrap();
}
