use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};

const OBJECT: &str = "c0000000000000001";
struct Server(String, Option<thread::JoinHandle<()>>, Arc<AtomicUsize>);
impl Server {
    fn new(exclusive: bool) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let count = Arc::new(AtomicUsize::new(0));
        let puts = count.clone();
        let task = thread::spawn(move || {
            let mut objects = BTreeMap::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut input = BufReader::new(&stream);
                let mut line = String::new();
                if input.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let mut words = line.split_whitespace();
                let method = words.next().unwrap();
                let url = words.next().unwrap();
                assert!(url.contains("X-Amz-Signature="));
                assert!(!url.contains("synthetic-secret"));
                let path = url.split('?').next().unwrap();
                let mut h = BTreeMap::new();
                loop {
                    let mut line = String::new();
                    input.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    let (key, value) = line.trim().split_once(':').unwrap();
                    h.insert(key.to_ascii_lowercase(), value.trim().to_owned());
                }
                let mut status = 200;
                let mut extra = String::from("x-amz-version-id: v1\r\n");
                let mut data = vec![];
                if url.contains("list-type=2") {
                    assert!(url.contains("prefix="));
                    if !objects.keys().any(|k: &String| k.ends_with(OBJECT)) {
                        data=br#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><IsTruncated>false</IsTruncated></ListBucketResult>"#.to_vec();
                    } else {
                        let second = url.contains("continuation-token=next");
                        let next = if second {
                            ""
                        } else {
                            "<NextContinuationToken>next</NextContinuationToken>"
                        };
                        data=format!(r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><IsTruncated>{}</IsTruncated><Contents><Key>lab/data/{OBJECT}</Key></Contents>{next}</ListBucketResult>"#,!second).into_bytes();
                    }
                } else {
                    assert!(path.starts_with("/bucket/lab/data/"));
                    match method {
                        "PUT" => {
                            puts.fetch_add(1, Ordering::Relaxed);
                            assert_eq!(h.get("if-none-match").unwrap(), "*");
                            assert!(url.contains("if-none-match"));
                            let mut bytes = vec![0; h["content-length"].parse().unwrap()];
                            input.read_exact(&mut bytes).unwrap();
                            assert_eq!(
                                h["x-amz-checksum-sha256"],
                                utils::bin2base64(
                                    &sha256::hash(&bytes),
                                    utils::BASE64_VARIANT_ORIGINAL
                                )
                            );
                            if objects.contains_key(path) && exclusive {
                                status = 412
                            } else {
                                objects.insert(path.to_string(), bytes);
                                if path.ends_with("abcdef0123456789") {
                                    continue;
                                }
                            }
                        }
                        "GET" | "HEAD" => {
                            if path.ends_with("aaaaaaaaaaaaaaaa") {
                                status = 403
                            } else if let Some(bytes) = objects.get(path) {
                                if let Some(range) = h.get("range") {
                                    let (a, b) = range
                                        .strip_prefix("bytes=")
                                        .unwrap()
                                        .split_once('-')
                                        .unwrap();
                                    let (a, b) =
                                        (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap());
                                    status = 206;
                                    extra.push_str(&format!(
                                        "Content-Range: bytes {a}-{b}/{}\r\n",
                                        bytes.len()
                                    ));
                                    data.extend(&bytes[a..=b]);
                                } else {
                                    data = bytes.clone()
                                }
                            } else {
                                status = 404
                            }
                        }
                        _ => panic!("only read and create are permitted"),
                    }
                }
                write!(stream,"HTTP/1.1 {status} mock\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n",data.len()).unwrap();
                if method != "HEAD" {
                    stream.write_all(&data).unwrap()
                }
            }
        });
        Ok(Self(addr, Some(task), count))
    }
    fn config(&self) -> Config {
        Config {
            endpoint: format!("http://{}", self.0),
            bucket: "bucket".into(),
            region: "lab".into(),
            prefix: "lab/data".into(),
            style: UrlStyle::Path,
        }
    }
    fn store(&self) -> Result<S3> {
        S3::new(self.config(), || {
            Ok(Credentials::new("synthetic-key", "synthetic-secret"))
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = TcpStream::connect(&self.0);
        let result = self.1.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap()
        }
    }
}
#[test]
fn conformance() -> Result<()> {
    let server = Server::new(true)?;
    let store = server.store()?;
    assert!(store.create(OBJECT, b"").is_err());
    assert_eq!(
        store.get("caaaaaaaaaaaaaaaa").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let owner = Owner::generate()?;
    let key = *owner.secret();
    let mut repo = RepositoryWriter::create(store, owner, crate::anchor::TestAnchor::default())?;
    repo.storage()
        .create("cabcdef0123456789", b"lost response")?;
    assert_eq!(
        repo.storage().get("cabcdef0123456789")?.unwrap(),
        b"lost response"
    );
    let version = repo.add(&b"synthetic"[..], b"sample")?;
    let head = repo.snapshot();
    assert_eq!(
        repo.storage()
            .create(OBJECT, b"overwrite")
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    drop(repo);
    let fresh = Repository::open(server.store()?, Owner::from_secret(&key)?.view_key()?, head)?;
    let mut out = Vec::new();
    fresh.restore(version, &mut out)?;
    assert_eq!(out, b"synthetic");
    let store = fresh.storage();
    assert_eq!(store.head(OBJECT)?.unwrap().version.as_deref(), Some("v1"));
    assert!(store.get_version(OBJECT, "wrong").is_err());
    let page = store.list(None)?;
    assert_eq!(page.names, [OBJECT]);
    assert_eq!(page.next.as_deref(), Some("next"));
    assert!(store.list(page.next.as_deref())?.next.is_none());
    assert!(store.list_pages(1, |_| Ok(())).is_err());
    store.list_pages(2, |_| Ok(()))?;
    Ok(())
}
#[test]
fn deny_insecure_or_incompatible() -> Result<()> {
    let server = Server::new(false)?;
    assert!(server.store()?.enable_writes().is_err());
    let mut c = server.config();
    c.endpoint = "http://example.invalid".into();
    assert!(S3::new(c, || unreachable!()).is_err());
    let store = S3::new(server.config(), || {
        Err(io::Error::other("synthetic-secret"))
    })?;
    assert!(
        !store
            .get(OBJECT)
            .unwrap_err()
            .to_string()
            .contains("synthetic-secret")
    );
    assert!(store.get("../other").is_err());
    Ok(())
}

#[test]
fn v1_refused_before_conditional_probe() -> Result<()> {
    let server = Server::new(true)?;
    let mut store = server.store()?;
    let old = include_bytes!("../tests/fixtures/v1-genesis.bin");
    store.write(OBJECT, old)?;
    assert!(store.prepare().is_err());
    assert!(!store.writable);
    assert!(
        RepositoryWriter::create(
            server.store()?,
            Owner::generate()?,
            crate::anchor::TestAnchor::default()
        )
        .is_err()
    );
    assert_eq!(store.get(OBJECT)?.unwrap(), old);
    assert_eq!(server.2.load(Ordering::Relaxed), 1);
    Ok(())
}
