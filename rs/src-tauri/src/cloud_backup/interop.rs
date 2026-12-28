//! Opt-in checks against system services and the workspace's independent SDK.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
};
use tokio::{
    net::TcpListener,
    time::{Duration, sleep},
};

struct Workspace {
    root: PathBuf,
    server: Option<Child>,
}

impl Workspace {
    fn new() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context/tmp")
            .join(format!("cloud-interop-{}", Uuid::new_v4()));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .unwrap();
        Self {
            root: path.canonicalize().unwrap(),
            server: None,
        }
    }

    fn local_db(&self) -> (Arc<Store>, PathBuf) {
        let dir = self.root.join("profile");
        fs::create_dir(&dir).unwrap();
        let db = Store::open(&dir.join("neutron.sqlite3")).unwrap();
        settings::save(
            &dir,
            &settings::Settings {
                proxy: Some(String::new()),
                ..Default::default()
            },
        )
        .unwrap();
        (Arc::new(db), dir)
    }

    fn s3(&mut self, secret: &str) -> String {
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../bridge/cloudBackup/s3Fixture.mjs");
        self.server = Some(
            Command::new("node")
                .arg(script)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", &self.root)
                .env("TMPDIR", &self.root)
                .env("AWS_EC2_METADATA_DISABLED", "true")
                .current_dir(&self.root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let child = self.server.as_mut().unwrap();
        writeln!(child.stdin.take().unwrap(), "{secret}").unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().parse::<u16>().unwrap();
        format!("http://127.0.0.1:{port}")
    }

    async fn apache(&mut self, secret: &str) -> String {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let site = self.root.join("dav");
        fs::create_dir_all(site.join("home/managed")).unwrap();
        let conf = self.root.join("httpd.conf");
        let root = self.root.display();
        let auth = STANDARD.encode(format!("sample:{secret}"));
        fs::write(
            &conf,
            format!(
                r#"
ServerRoot "{root}"
ServerName 127.0.0.1
Listen {address}
DefaultRuntimeDir "{root}"
PidFile "{root}/pid"
ErrorLog "{root}/errors.log"
LoadModule mpm_prefork_module /usr/libexec/apache2/mod_mpm_prefork.so
LoadModule unixd_module /usr/libexec/apache2/mod_unixd.so
LoadModule authz_core_module /usr/libexec/apache2/mod_authz_core.so
LoadModule dav_module /usr/libexec/apache2/mod_dav.so
LoadModule dav_fs_module /usr/libexec/apache2/mod_dav_fs.so
DavLockDB "{root}/dav-lock"
DocumentRoot "{root}/dav"
<Directory "{root}/dav">
    Dav On
    Require expr "req('Authorization') == 'Basic {auth}'"
</Directory>
<Location "/home/managed">
    <Limit MKCOL>
        Require all denied
    </Limit>
</Location>
"#
            ),
        )
        .unwrap();
        drop(socket);
        self.server = Some(
            Command::new("/usr/sbin/httpd")
                .args(["-X", "-f"])
                .arg(conf)
                .env_clear()
                .env("HOME", &self.root)
                .env("TMPDIR", &self.root)
                .current_dir(&self.root)
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        );
        for _ in 0..80 {
            let child = self.server.as_mut().unwrap();
            assert!(
                child.try_wait().unwrap().is_none(),
                "Apache exited during startup"
            );
            if let Ok(pid) = fs::read_to_string(self.root.join("pid"))
                && pid.trim() == child.id().to_string()
                && tokio::net::TcpStream::connect(address).await.is_ok()
            {
                return format!("http://{address}/home");
            }
            sleep(Duration::from_millis(25)).await;
        }
        panic!("Apache did not start on the selected loopback address")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(mut server) = self.server.take() {
            let _ = server.kill();
            server.wait().unwrap();
        }
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[tokio::test]
#[ignore = "uses the macOS Apache WebDAV modules on an ephemeral IPv4 loopback port"]
async fn apache_dav_works_at_root_and_under_encoded_folders() {
    let mut workspace = Workspace::new();
    let (db, dir) = workspace.local_db();
    let secret = Uuid::new_v4().to_string();
    let endpoint = workspace.apache(&secret).await;
    exercise(&workspace, db, dir, endpoint, secret, false).await;
}

#[tokio::test]
#[ignore = "uses Node.js and the installed AWS S3 SDK on an ephemeral IPv4 loopback port"]
async fn signed_s3_requests_match_the_aws_sdk_including_encoded_prefixes() {
    let mut workspace = Workspace::new();
    let (db, dir) = workspace.local_db();
    let secret = Uuid::new_v4().to_string();
    let endpoint = workspace.s3(&secret);
    exercise(&workspace, db, dir, endpoint, secret, true).await;
}

async fn exercise(
    workspace: &Workspace,
    db: Arc<Store>,
    dir: PathBuf,
    endpoint: String,
    secret: String,
    s3: bool,
) {
    let destination = |path: &str, key: &str| {
        serde_json::from_value(json!({
            "endpoint":endpoint, "user":"sample", "secret":key, "path":path,
            "s3":s3.then_some(json!({"bucket":"archive","region":"us-west-2"}))
        }))
        .unwrap()
    };
    assert!(
        run(
            db.clone(),
            dir.clone(),
            destination("", "wrong"),
            Action::List
        )
        .await
        .is_err()
    );
    for path in ["managed", "", "研究项目/全 量 + #1", "/分区/本机/"] {
        let perform = |action| run(db.clone(), dir.clone(), destination(path, &secret), action);
        let file = "本地 备份+100%#1&2.nsrs";
        let upload = || Action::Upload {
            file_name: file.into(),
            skip_files: false,
        };
        db.rename_topic("default", "矩形覆盖").unwrap();
        perform(upload()).await.unwrap();
        let expected = workspace
            .root
            .join("dav/home")
            .join(path.trim_matches('/'))
            .join(file);
        let files = perform(Action::List).await.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_name, file);
        let size = files[0].size;
        assert!(size > 0);
        if !s3 {
            assert_eq!(size, expected.metadata().unwrap().len());
        }
        assert!(!files[0].modified_time.is_empty());
        db.rename_topic("default", "待恢复").unwrap();
        assert!(perform(upload()).await.is_err());
        perform(Action::Restore {
            file_name: file.into(),
        })
        .await
        .unwrap();
        assert_eq!(db.topic("default").unwrap().title, "矩形覆盖");
        perform(Action::Delete {
            file_name: file.into(),
        })
        .await
        .unwrap();
        if !s3 {
            assert!(!expected.exists());
        }
        assert!(perform(Action::List).await.unwrap().is_empty());
        let service = if s3 { "AWS SDK signer" } else { "Apache DAV" };
        println!("{service} folder {path:?}: {size} bytes, restored and deleted");
    }
}
