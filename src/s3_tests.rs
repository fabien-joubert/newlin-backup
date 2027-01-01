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
#[derive(Debug, Default)]
struct Traffic {
    lists: usize,
    writes: usize,
    heads: usize,
    errors: usize,
    full: BTreeMap<char, usize>,
    ranges: BTreeMap<char, usize>,
    bytes: usize,
}
impl Traffic {
    fn ranges(&self, kind: char) -> usize {
        self.ranges.get(&kind).copied().unwrap_or_default()
    }
    fn check_reads(&self) {
        assert_eq!((self.lists, self.writes), (0, 0));
        assert!(!self.full.contains_key(&'j') && !self.full.contains_key(&'p'));
    }
}
struct Server(
    String,
    Option<thread::JoinHandle<()>>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    Arc<std::sync::Mutex<Traffic>>,
);
const TRUNCATED: usize = 1;
const LOOP: usize = 2;
const DENIED: usize = 3;
const LOST: usize = 4;
const UNCONFIRMED: usize = 5;
const HIDE_SECOND: usize = 6;
const DENY_INDEX: usize = 7;
const LOST_PACK: usize = 8;
const LOST_TIP: usize = 9;
const RANGE_UNSATISFIED: usize = 10;
const OMIT_SIZES: usize = 11;
const OVERLAP: usize = 12;
const PARITY_FULL: usize = 13;
const STORED_WITH_ERROR: usize = 14;
const LOST_MIDDLE: usize = 15;
const FORBIDDEN_PACK: usize = 16;
const UNAVAILABLE_PACK: usize = 17;
const SHORT_RANGE: usize = 18;
impl Server {
    fn new(exclusive: bool) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let count = Arc::new(AtomicUsize::new(0));
        let puts = count.clone();
        let fault = Arc::new(AtomicUsize::new(0));
        let injected = fault.clone();
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let http = traffic.clone();
        let task = thread::spawn(move || {
            let mut objects = BTreeMap::<String, Vec<u8>>::new();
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
                let scenario = injected.load(Ordering::SeqCst);
                if url.contains("list-type=2") {
                    assert!(url.contains("prefix="));
                    let prefix = url
                        .split(['?', '&'])
                        .find_map(|s| s.strip_prefix("prefix="))
                        .unwrap();
                    let commits = prefix.ends_with('c');
                    let protections = prefix.ends_with('q');
                    let start: usize = url
                        .split(['?', '&'])
                        .find_map(|s| s.strip_prefix("continuation-token="))
                        .map_or(0, |s| s.parse().unwrap());
                    let keys: Vec<_> = objects
                        .keys()
                        .map(|k: &String| k.strip_prefix("/bucket/").unwrap())
                        .filter(|s| !commits || s.starts_with("lab/data/c"))
                        .filter(|s| !protections || s.starts_with("lab/data/q"))
                        .filter(|s| {
                            !matches!(scenario, HIDE_SECOND | LOST_MIDDLE)
                                || !s.ends_with("c0000000000000002")
                        })
                        .filter(|s| scenario != LOST_TIP || !s.ends_with("c0000000000000003"))
                        .collect();
                    let start = if scenario == OVERLAP {
                        start.saturating_sub(1)
                    } else {
                        start
                    };
                    let end = (start + 2).min(keys.len());
                    let truncated = end < keys.len();
                    let mut xml = format!(
                        r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><IsTruncated>{truncated}</IsTruncated>"#
                    );
                    for key in &keys[start..end] {
                        xml.push_str(&format!("<Contents><Key>{key}</Key>"));
                        if scenario != OMIT_SIZES {
                            let size = objects[&format!("/bucket/{key}")].len();
                            xml.push_str(&format!("<Size>{size}</Size>"));
                        }
                        xml.push_str("</Contents>");
                    }
                    if truncated {
                        xml.push_str(&format!(
                            "<NextContinuationToken>{end}</NextContinuationToken>"
                        ));
                    }
                    xml.push_str("</ListBucketResult>");
                    if scenario == TRUNCATED {
                        xml = xml.replace("<IsTruncated>false", "<IsTruncated>true");
                    } else if scenario == LOOP {
                        xml=r#"<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>0</NextContinuationToken></ListBucketResult>"#.to_string();
                    } else if scenario == DENIED {
                        status = 403;
                    }
                    data = xml.into_bytes();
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
                            if scenario == DENY_INDEX && path.starts_with("/bucket/lab/data/o") {
                                status = 403;
                            } else if scenario == PARITY_FULL
                                && path.starts_with("/bucket/lab/data/y")
                            {
                                status = 507;
                            } else if objects.contains_key(path) && exclusive {
                                status = 412
                            } else {
                                objects.insert(path.to_string(), bytes);
                                if scenario == STORED_WITH_ERROR
                                    && path.starts_with("/bucket/lab/data/y")
                                {
                                    status = 507;
                                }
                                if path.ends_with("abcdef0123456789")
                                    || (matches!(scenario, LOST | UNCONFIRMED)
                                        && path.ends_with("c0000000000000002"))
                                {
                                    continue;
                                }
                            }
                        }
                        "GET" | "HEAD" => {
                            if matches!(scenario, FORBIDDEN_PACK | UNAVAILABLE_PACK)
                                && path.starts_with("/bucket/lab/data/p")
                            {
                                status = if scenario == FORBIDDEN_PACK { 403 } else { 503 };
                            } else if scenario == RANGE_UNSATISFIED
                                && h.contains_key("range")
                                && path.starts_with("/bucket/lab/data/p")
                            {
                                status = 416;
                            } else if (scenario == LOST_PACK
                                && path.starts_with("/bucket/lab/data/p"))
                                || (scenario == LOST_TIP && path.ends_with("c0000000000000003"))
                                || (scenario == LOST_MIDDLE && path.ends_with("c0000000000000002"))
                            {
                                status = 404;
                            } else if scenario == UNCONFIRMED
                                && path.ends_with("c0000000000000002")
                                && objects.contains_key(path)
                            {
                                status = 503;
                            } else if path.ends_with("aaaaaaaaaaaaaaaa") {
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
                                    if scenario == SHORT_RANGE {
                                        data.pop();
                                    }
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
                {
                    let mut trace = http.lock().unwrap();
                    let kind = path
                        .rsplit('/')
                        .next()
                        .and_then(|p| p.chars().next())
                        .unwrap_or('?');
                    trace.errors += usize::from(status >= 400);
                    if method == "HEAD" {
                        trace.heads += 1;
                    } else if url.contains("list-type=2") {
                        trace.lists += 1;
                    } else if method == "PUT" {
                        trace.writes += 1;
                    } else if h.contains_key("range") {
                        *trace.ranges.entry(kind).or_default() += 1;
                    } else {
                        *trace.full.entry(kind).or_default() += 1;
                    }
                    if method != "HEAD" {
                        trace.bytes += data.len();
                    }
                }
                write!(stream,"HTTP/1.1 {status} mock\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n",data.len()).unwrap();
                if method != "HEAD" {
                    stream.write_all(&data).unwrap()
                }
            }
        });
        Ok(Self(addr, Some(task), count, fault, traffic))
    }
    fn traffic(&self) -> Traffic {
        std::mem::take(&mut *self.4.lock().unwrap())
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
fn diff_s3_with_local_and_grants_is_read_only() -> Result<()> {
    let server = Server::new(true)?;
    let mut remote = Repository::init(server.store()?, crate::Credentials::Key(&[18; 32]))?;
    let old = remote.backup_streams(&mut [Stream::new("one", &mut &b"abcd"[..])])?;
    let id = remote.entries(old.id)?[0].version;
    let key = ReaderKey::generate(remote.snapshot().repository)?;
    let receipt = remote.grant(&key.recipient()?, &[id])?;
    receipt.delivery?;
    let grant = receipt.ordinal;
    let reader = Reader::open(server.store()?, key)?;
    let path = std::env::temp_dir().join(format!("diff-{}", utils::bin2hex(&crypto::random_id())));
    std::fs::create_dir(&path)?;
    let mut local = Repository::init(Disk::new(&path)?, crate::Credentials::Key(&[19; 32]))?;
    let new = local.backup_streams(&mut [Stream::new("one", &mut &b"axbcd"[..])])?;
    let before = server.2.load(Ordering::SeqCst);
    let a = DiffView::Repository(&remote);
    let b = DiffView::Repository(&local);
    let hist = crate::diff::repositories(&a, &b, DiffMode::Fast, |_| Ok(()))?;
    assert_eq!(hist.changes, 2);
    let diff = crate::diff::snapshots((&a, old.id), (&b, new.id), DiffMode::Verify, |e| {
        assert_eq!(e.kind, ChangeKind::Modified);
        Ok(())
    })?;
    assert_eq!(diff.changes, 1);
    assert!(diff.complete());
    let restricted = DiffView::Granted(&reader, &[grant]);
    let file = crate::diff::files(
        restricted.version(id),
        b.named(new.id, "one")?,
        DiffBytes::Include,
        |edit| {
            assert_eq!(edit.bytes.unwrap().1, b"x");
            Ok(())
        },
    )?;
    assert_eq!(file.changes, 1);
    assert!(file.left.restricted);
    assert_eq!(server.2.load(Ordering::SeqCst), before);
    drop(local);
    std::fs::remove_dir_all(path)
}
#[test]
fn protected_s3_reads_do_not_write_or_rollback() -> Result<()> {
    let server = Server::new(true)?;
    let key = crate::Credentials::Key(&[65; 32]);
    let mut repo = Repository::init(server.store()?, key)?;
    repo.set_parity(Parity::Ten);
    repo.backup_streams(&mut [Stream::new("one", &mut &b"bytes"[..])])?;
    let info = repo.backup_streams(&mut [Stream::new("two", &mut &b"new"[..])])?;
    let before = server.2.load(Ordering::SeqCst);
    for scenario in [HIDE_SECOND, LOST_TIP, LOST_PACK, RANGE_UNSATISFIED] {
        server.3.store(scenario, Ordering::SeqCst);
        let fresh = Repository::open_read_only(server.store()?, key)?;
        assert_eq!(fresh.snapshot(), repo.snapshot());
        let mut out = vec![];
        let (_, report) = fresh
            .restore_reported((info.id, "two"), &mut out, None)
            .unwrap();
        assert_eq!(out, b"new");
        assert_eq!(report.scope_clean(), scenario == HIDE_SECOND);
        if scenario == LOST_PACK {
            assert!(
                report
                    .incidents
                    .iter()
                    .any(|i| i.kind == ObjectKind::Pack && i.damage == Damage::Missing)
            );
        }
        assert!(!report.healthy());
        assert_eq!(server.2.load(Ordering::SeqCst), before);
    }
    Ok(())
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
    let fresh = Repository::open_at(server.store()?, Owner::from_secret(&key)?.view_key()?, head)?;
    let mut out = Vec::new();
    fresh.restore(version, &mut out)?;
    assert_eq!(out, b"synthetic");
    let store = fresh.storage();
    assert_eq!(store.head(OBJECT)?.unwrap().version.as_deref(), Some("v1"));
    assert!(store.get_version(OBJECT, "wrong").is_err());
    let page = store.list(None)?;
    assert!(page.names.contains(&OBJECT.to_string()));
    assert_eq!(page.next.as_deref(), Some("2"));
    assert!(!store.list(page.next.as_deref())?.names.is_empty());
    assert!(store.list_pages(1, |_| Ok(())).is_err());
    let mut expected = StoreUsage::default();
    store.list_pages(10, |names| {
        for name in names {
            expected.add(1, store.get(name)?.unwrap().len() as u64)?;
        }
        Ok(())
    })?;
    assert_eq!(store.usage()?, expected);
    server.3.store(OMIT_SIZES, Ordering::SeqCst);
    assert_eq!(
        store.usage().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    store.list_pages(10, |_| Ok(()))?;
    server.3.store(OVERLAP, Ordering::SeqCst);
    assert_eq!(
        store.usage().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(store.list_pages(10, |_| Ok(())).is_err());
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

#[test]
fn s3_reopen() -> Result<()> {
    for password in [false, true] {
        let server = Server::new(true)?;
        crate::qualification::exercise(password, |child| {
            child
                .env("STEADY_FIXTURE_BACKEND", "s3")
                .env("STEADY_FIXTURE_ENDPOINT", server.config().endpoint)
                .env("STEADY_FIXTURE_BUCKET", "bucket")
                .env("STEADY_FIXTURE_REGION", "lab")
                .env("STEADY_FIXTURE_PREFIX", "lab/data")
                .env("STEADY_FIXTURE_KEY", "synthetic-key")
                .env("STEADY_FIXTURE_SECRET", "synthetic-secret")
                .env_remove("STEADY_FIXTURE_TOKEN");
        })?;
    }
    Ok(())
}

#[test]
#[ignore = "requires a dedicated test bucket and STEADY_TEST_S3_* credentials"]
fn live_s3() -> Result<()> {
    use std::env;
    let get = |field: &str| {
        env::var(format!("STEADY_TEST_S3_{field}")).expect("missing test S3 configuration")
    };
    let endpoint = get("ENDPOINT");
    let bucket = get("BUCKET");
    let region = get("REGION");
    let access = get("KEY");
    let secret = get("SECRET");
    let token = env::var("STEADY_TEST_S3_TOKEN").ok();
    let config = |prefix: &str| Config {
        endpoint: endpoint.clone(),
        bucket: bucket.clone(),
        region: region.clone(),
        prefix: prefix.to_owned(),
        style: UrlStyle::Path,
    };
    for password in [false, true] {
        let prefix = format!(
            "steady-v3-test-{}",
            utils::bin2hex(&OperationId::generate()?.0)
        );
        crate::qualification::exercise(password, |child| {
            child
                .env("STEADY_FIXTURE_BACKEND", "s3")
                .env("STEADY_FIXTURE_ENDPOINT", &endpoint)
                .env("STEADY_FIXTURE_BUCKET", &bucket)
                .env("STEADY_FIXTURE_REGION", &region)
                .env("STEADY_FIXTURE_PREFIX", &prefix)
                .env("STEADY_FIXTURE_KEY", &access)
                .env("STEADY_FIXTURE_SECRET", &secret)
                .env_remove("STEADY_FIXTURE_TOKEN");
            if let Some(token) = &token {
                child.env("STEADY_FIXTURE_TOKEN", token);
            }
        })?;
        if let Ok(key) = env::var("STEADY_TEST_S3_DENIED_KEY") {
            let secret = get("DENIED_SECRET");
            let token = env::var("STEADY_TEST_S3_DENIED_TOKEN").ok();
            let denied = S3::new(config(&prefix), move || {
                Ok(match &token {
                    Some(token) => Credentials::new_with_token(&key, &secret, token),
                    None => Credentials::new(&key, &secret),
                })
            })?;
            assert!(denied.last_publication()? >= 3);
            assert_eq!(
                denied.get(OBJECT).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
    // Real requests against fresh, unrelated prefixes. Inject the loss only by
    // masking reads from the client, without mutating a provider-side object.
    struct MissingPack(S3, String);
    impl ReadStore for MissingPack {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn last_publication(&self) -> Result<u64> {
            self.0.last_publication()
        }
        fn last_protection(&self) -> Result<u64> {
            self.0.last_protection()
        }
        fn get(&self, k: &str) -> Result<Option<Vec<u8>>> {
            if k == self.1 { Ok(None) } else { self.0.get(k) }
        }
        fn range(&self, k: &str, start: usize, len: usize) -> Result<Vec<u8>> {
            if k == self.1 {
                Err(io::ErrorKind::NotFound.into())
            } else {
                self.0.range(k, start, len)
            }
        }
    }
    let test_store = |prefix: &str| {
        let (access, secret, token) = (access.clone(), secret.clone(), token.clone());
        S3::new(config(prefix), move || {
            Ok(match &token {
                Some(t) => Credentials::new_with_token(&access, &secret, t),
                None => Credentials::new(&access, &secret),
            })
        })
    };
    let fresh = || -> Result<String> {
        Ok(format!(
            "steady-v3-test-{}",
            utils::bin2hex(&OperationId::generate()?.0)
        ))
    };
    let owner = Owner::generate()?;
    let key = crate::Credentials::Key(owner.secret());
    let prefix = fresh()?;
    let mut repo = Repository::init(test_store(&prefix)?, key)?;
    repo.configure_parity(Parity::Ten)?;
    let saved = repo.backup(&mut [Stream::new("bytes", &mut &b"test data"[..])])?;
    let progress = preview::PrivateDir::new(&std::env::temp_dir())?;
    let options = DryRunOptions {
        progress: Some(progress.0.clone()),
        budget: Some(AuditBudget {
            requests: 1,
            bytes: u64::MAX,
        }),
        ..Default::default()
    };
    let mut preview = repo.dry_run_named(saved.id, "bytes", options.clone())?;
    let paused = preview.advance(|_| Ok(()))?;
    assert_eq!(paused.status, DryRunStatus::Paused);
    drop(preview);
    let mut preview = repo.dry_run_named(saved.id, "bytes", options)?;
    preview.set_budget(AuditBudget::default());
    let plan = preview.advance(|_| Ok(()))?;
    assert_eq!(paused.traffic.gets + paused.traffic.ranges, 1);
    assert!(plan.is_ready() && plan.indexed && plan.verified_files == 0);
    assert_eq!(plan.logical_bytes, 9);
    let usage = repo.usage()?;
    assert!(usage.objects > 5 && usage.bytes > 0);
    let pack = repo
        .storage()
        .list(None)?
        .names
        .into_iter()
        .find(|k| k.starts_with('p'))
        .unwrap();
    let source = Repository::open_read_only(MissingPack(test_store(&prefix)?, pack), key)?;
    let mut restored = vec![];
    let (_, report) = source
        .restore_reported((saved.id, "bytes"), &mut restored, None)
        .unwrap();
    assert_eq!(restored, b"test data");
    assert_eq!(report.incidents[0].resolution, Resolution::Reconstructed);
    let (recovered, report) = source.repair(test_store(&fresh()?)?)?;
    assert_eq!(report.protected_through, Some(repo.snapshot()));
    assert!(recovered.check().unwrap().healthy());
    let compact = fresh()?;
    let (grouped, _) = repo.compact(test_store(&compact)?)?;
    assert_eq!(grouped.saved_parity()?, Parity::Ten);
    assert_eq!(Repository::open(test_store(&compact)?, key)?.verify()?, 1);
    println!("S3 parity, masked pack recovery, verified repair and compaction passed");
    if let Ok(count) = env::var("STEADY_TEST_S3_HISTORY") {
        let count = count.parse::<u64>().expect("positive history size");
        assert!(count > 0);
        let requests = Arc::new(AtomicUsize::new(0));
        let prefix = format!(
            "steady-v3-test-{}",
            utils::bin2hex(&OperationId::generate()?.0)
        );
        let store = || {
            let (requests, access, secret, token) = (
                requests.clone(),
                access.clone(),
                secret.clone(),
                token.clone(),
            );
            S3::new(config(&prefix), move || {
                requests.fetch_add(1, Ordering::Relaxed);
                Ok(match &token {
                    Some(token) => Credentials::new_with_token(&access, &secret, token),
                    None => Credentials::new(&access, &secret),
                })
            })
        };
        let owner = Owner::generate()?;
        let key = crate::Credentials::Key(owner.secret());
        let mut repo = Repository::init(store()?, key)?;
        let mut stale = Repository::open(store()?, key)?;
        let mut checkpoint = repo.snapshot();
        for i in 0..count {
            checkpoint = repo.snapshot();
            repo.backup_streams(&mut [Stream::new("dump", &mut &i.to_be_bytes()[..])])?;
        }
        assert_eq!(
            stale.add(io::empty(), b"").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        requests.store(0, Ordering::Relaxed);
        let start = std::time::Instant::now();
        let fresh = Repository::open(store()?, key)?;
        println!(
            "open {count} snapshots: {} signed requests in {:?}",
            requests.load(Ordering::Relaxed),
            start.elapsed()
        );
        let full_reads = requests.swap(0, Ordering::Relaxed);
        let start = std::time::Instant::now();
        let anchored = Repository::open_since(store()?, key, checkpoint)?;
        let fast_reads = requests.load(Ordering::Relaxed);
        println!(
            "open from last accepted checkpoint: {fast_reads} signed requests in {:?}",
            start.elapsed()
        );
        assert_eq!(anchored.snapshot(), fresh.snapshot());
        if count >= 100 {
            assert!(fast_reads + 90 < full_reads);
        }
        assert_eq!(fresh.snapshots()?.len() as u64, count);
        assert!(fresh.usage()?.objects > count);
        fresh.verify()?;
    }
    Ok(())
}

#[test]
fn legacy_partial_and_denied_are_never_probed_for_writes() -> Result<()> {
    for (name, data) in [
        (
            OBJECT,
            include_bytes!("../tests/fixtures/v1-genesis.bin").as_slice(),
        ),
        (
            OBJECT,
            include_bytes!("../tests/fixtures/v2-genesis.bin").as_slice(),
        ),
        (OBJECT, b"unknown"),
        ("c0000000000000002", b"incomplete"),
        ("p0000000000000000", b"data"),
    ] {
        let server = Server::new(true)?;
        let store = server.store()?;
        store.write(name, data)?;
        assert!(!store.is_empty()?);
        for credentials in [
            crate::Credentials::Key(&[3; 32]),
            crate::Credentials::Password(b"example"),
        ] {
            assert!(Repository::init(server.store()?, credentials).is_err());
            assert!(Repository::open(server.store()?, credentials).is_err());
            assert!(Repository::open_read_only(server.store()?, credentials).is_err());
        }
        assert_eq!(server.2.load(Ordering::SeqCst), 1);
        assert_eq!(store.get(name)?.unwrap(), data);
    }
    let server = Server::new(true)?;
    let mut store = server.store()?;
    store.prepare()?;
    assert!(server.store()?.is_empty()?);
    let key = crate::Credentials::Key(&[5; 32]);
    let mut repo = Repository::init(server.store()?, key)?;
    for _ in 0..2 {
        repo.backup_streams(&mut [Stream::new("one", &mut &b"bytes"[..])])?;
    }
    let before = server.2.load(Ordering::SeqCst);
    assert!(Repository::open(server.store()?, crate::Credentials::Key(&[6; 32])).is_err());
    Repository::open(server.store()?, key)?.verify()?;
    for scenario in [TRUNCATED, LOOP, DENIED, HIDE_SECOND] {
        server.3.store(scenario, Ordering::SeqCst);
        let err = Repository::open(server.store()?, key).err().unwrap();
        if scenario == DENIED {
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
        assert_eq!(server.2.load(Ordering::SeqCst), before);
    }
    Ok(())
}

#[test]
fn salvage_s3_scans_beyond_a_missing_publication_without_writes() -> Result<()> {
    let server = Server::new(true)?;
    let key = crate::Credentials::Key(&[43; 32]);
    let mut repo = Repository::init(server.store()?, key)?;
    repo.backup_streams(&mut [Stream::new("one", &mut &b"first"[..])])?;
    let b = repo.backup_streams(&mut [Stream::new("two", &mut &b"second"[..])])?;
    let version = repo.entries(b.id)?[0].version;
    let before = server.2.load(Ordering::SeqCst);
    server.3.store(LOST_MIDDLE, Ordering::SeqCst);
    assert!(Repository::open_read_only(server.store()?, key).is_err());
    let inv = Salvage::open(server.store()?, key)?;
    assert!(
        inv.entries()
            .any(|e| e.version == version && e.manifest.is_some())
    );
    assert!(inv.issues().contains(&SalvageIssue::Disconnected(3)));
    // The second page overlaps the first. Keep only the earlier independent
    // hints and report the incomplete listing instead of trusting its suffix.
    server.3.store(OVERLAP, Ordering::SeqCst);
    let partial = Salvage::open(server.store()?, key)?;
    assert!(
        partial
            .issues()
            .contains(&SalvageIssue::Listing(io::ErrorKind::InvalidData))
    );
    assert_eq!(partial.entries().len(), 1);
    assert_ne!(partial.entries().next().unwrap().version, version);
    server.3.store(DENIED, Ordering::SeqCst);
    let denied = Salvage::open(server.store()?, key).err().unwrap();
    assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(server.2.load(Ordering::SeqCst), before);
    Ok(())
}

#[test]
fn interrupted_s3_copy_requires_matching_permit() -> Result<()> {
    let source = Server::new(true)?;
    let target = Server::new(true)?;
    let key = crate::Credentials::Key(&[43; 32]);
    let mut repo = Repository::init(source.store()?, key)?;
    let info = repo.backup_streams(&mut [Stream::new("one", &mut &b"bytes"[..])])?;
    let copy = |state: &mut dyn AnchorStore| {
        recover_resumable(
            &[repo.storage()],
            target.store()?,
            repo.view_key()?,
            repo.snapshot(),
            RecoveryMode::Snapshot,
            state,
        )
    };
    let mut state = crate::anchor::TestAnchor::default();
    target.3.store(DENY_INDEX, Ordering::SeqCst);
    assert!(copy(&mut state).is_err());
    target.3.store(0, Ordering::SeqCst);
    let mut names = Vec::new();
    target.store()?.list_pages(100, |page| {
        names.extend_from_slice(page);
        Ok(())
    })?;
    assert!(names.iter().any(|name| name.starts_with('p')));
    assert!(!names.iter().any(|name| name.starts_with('c')));
    let before = target.2.load(Ordering::SeqCst);
    assert!(Repository::init(target.store()?, key).is_err());
    assert!(Repository::open(target.store()?, key).is_err());
    assert!(copy(&mut crate::anchor::TestAnchor::default()).is_err());
    assert_eq!(target.2.load(Ordering::SeqCst), before);
    copy(&mut state)?;
    drop(repo);
    drop(source);
    let fresh = Repository::open(target.store()?, key)?;
    assert_eq!(fresh.snapshots()?, [info]);
    let mut out = vec![];
    fresh.restore((info.id, "one"), &mut out)?;
    assert_eq!(out, b"bytes");
    fresh.verify()?;
    Ok(())
}

#[test]
fn quota_failure_preserves_the_error_and_retry_checks_written_bytes() -> Result<()> {
    for scenario in [PARITY_FULL, STORED_WITH_ERROR] {
        let server = Server::new(true)?;
        let owner = Owner::generate()?;
        let key = crate::Credentials::Key(owner.secret());
        let mut repo = Repository::init(server.store()?, key)?;
        repo.set_parity(Parity::Ten);
        server.3.store(scenario, Ordering::SeqCst);
        let result = repo.backup(&mut [Stream::new("one", &mut &b"bytes"[..])]);
        server.3.store(0, Ordering::SeqCst);
        if scenario == PARITY_FULL {
            let Err(BackupError::ProtectionIncomplete(failure)) = result else {
                panic!("expected a committed backup with a retry request");
            };
            assert_eq!(failure.cause.kind(), io::ErrorKind::StorageFull);
            drop(repo);
            repo = Repository::open(server.store()?, key)?;
            repo.resume_protection(failure.request)?;
        } else {
            assert!(result?.protection.is_some());
        }
        assert_eq!(repo.snapshots()?.len(), 1);
        assert!(repo.check().unwrap().healthy());
    }
    Ok(())
}

#[test]
fn s3_writers_and_retry() -> Result<()> {
    for cut in crate::publication_races::CUTS {
        let server = Server::new(true)?;
        crate::publication_races::exercise(|| server.store(), cut)?;
    }
    Ok(())
}

#[test]
fn publication_response_loss_and_conflict() -> Result<()> {
    for scenario in [LOST, UNCONFIRMED] {
        let server = Server::new(true)?;
        let key = crate::Credentials::Key(&[42; 32]);
        let mut repo = Repository::init(server.store()?, key)?;
        let mut concurrent = Repository::open(server.store()?, key)?;
        let id = OperationId::generate()?;
        let write = |repo: &mut RepositoryWriter<S3>| {
            repo.backup_once(
                id,
                BackupSource::Streams(&mut [Stream::new("data", &mut &b"payload"[..])]),
            )
        };
        server.3.store(scenario, Ordering::SeqCst);
        let result = write(&mut repo);
        assert_eq!(result.is_err(), scenario == UNCONFIRMED);
        server.3.store(0, Ordering::SeqCst);
        if scenario == UNCONFIRMED {
            assert!(write(&mut repo).is_err());
        }
        assert_eq!(
            concurrent.add(&b"stale"[..], b"").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let mut fresh = Repository::open(server.store()?, key)?;
        let snapshots = fresh.snapshots()?;
        assert_eq!(snapshots.len(), 1);
        assert_eq!(write(&mut fresh)?, snapshots[0]);
        assert_eq!(fresh.snapshots()?, snapshots);
        fresh.verify()?;
    }
    Ok(())
}

#[test]
#[ignore = "count signed requests against the synthetic S3 server"]
fn parity_request_costs() -> Result<()> {
    let server = Server::new(true)?;
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let store = S3::new(server.config(), move || {
        count.fetch_add(1, Ordering::Relaxed);
        Ok(Credentials::new("synthetic-key", "synthetic-secret"))
    })?;
    let key = crate::Credentials::Key(&[3; 32]);
    let mut repo = Repository::init(store, key)?;
    let report = |action: &str| {
        println!(
            "{action} {} signed requests",
            requests.swap(0, Ordering::Relaxed)
        )
    };
    report("init");
    repo.backup_streams(&mut [Stream::new("x", &mut &b"first"[..])])?;
    report("unprotected");
    repo.protect(Parity::Ten)?;
    report("initial");
    repo.set_parity(Parity::Ten);
    let id = repo
        .backup_streams(&mut [Stream::new("x", &mut &b"second"[..])])?
        .id;
    report("incremental");
    repo.protect(Parity::Twenty)?;
    report("raise");
    assert!(repo.check_integrity(None).unwrap().healthy());
    report("check");
    repo.restore((id, "x"), io::sink())?;
    report("healthy restore");
    server.3.store(LOST_PACK, Ordering::SeqCst);
    repo.restore((id, "x"), io::sink())?;
    report("reconstructed restore");
    Ok(())
}

#[test]
fn navigation_request_bounds() -> Result<()> {
    let server = Server::new(true)?;
    let creds = crate::Credentials::Key(&[47; 32]);
    let mut repo = Repository::init(server.store()?, creds)?;
    let dir = std::env::temp_dir().join(format!(
        "steady-http-{}",
        utils::bin2hex(&OperationId::generate()?.0)
    ));
    std::fs::create_dir(&dir)?;
    std::fs::create_dir(dir.join("photos"))?;
    for i in 0..30 {
        std::fs::write(dir.join(format!("photos/{i:02}")), [i, 255, 1])?;
    }
    for extra in [0, 900] {
        for i in 0..extra {
            std::fs::write(dir.join(format!("unrelated-{i:04}")), [])?;
        }
        let info = repo.backup_tree(&dir)?;
        let writes = server.traffic();
        assert!(writes.writes > 0);
        let fresh = Repository::open_read_only(server.store()?, creds)?;
        let opening = server.traffic();
        assert_eq!(fresh.entries(info.id)?.len() as u64, info.entries);
        let legacy = server.traffic();
        legacy.check_reads();
        assert_eq!(legacy.ranges('p') as u64, info.entries);
        let mut tree = crate::browse::RestoreCatalog::prepare(
            &fresh,
            info.id,
            BrowseOptions {
                sort_bytes: 16384,
                ..Default::default()
            },
            false,
        )?;
        let preparation = server.traffic();
        preparation.check_reads();
        assert_eq!(preparation.ranges('p') as u64, info.entries);
        assert_eq!(tree.stats.scans, 1);
        assert_eq!(tree.stats.spill_bytes > 0, extra != 0);
        tree.walk(|_| Ok(()))?;
        let replay = server.traffic();
        replay.check_reads();
        assert_eq!(replay.bytes, 0);
        println!("restore catalog {preparation:?}, local replay {replay:?}");
        let view = fresh.browse(info.id, Default::default())?;
        let selection = server.traffic();
        assert!(view.indexed());
        assert_eq!(view.read_dir("photos", None, 31)?.entries.len(), 30);
        let listing = server.traffic();
        listing.check_reads();
        assert_eq!(listing.ranges('p'), 0);
        assert!(listing.ranges('j') <= 6 && listing.bytes <= 6 * (65536 + 40));
        assert!(matches!(view.lookup("photos/missing")?, PathLookup::Absent));
        let missing = server.traffic();
        missing.check_reads();
        assert_eq!(missing.ranges('p'), 0);
        let mut bytes = Vec::new();
        fresh
            .browse(info.id, Default::default())?
            .restore_path("photos/29", &mut bytes)?;
        assert_eq!(bytes, [29, 255, 1]);
        let restore = server.traffic();
        restore.check_reads();
        assert_eq!(restore.ranges('p'), 2);
        assert!(restore.ranges('j') <= 3);
        let checked = fresh.browse(
            info.id,
            BrowseOptions {
                verify_manifests: true,
                ..Default::default()
            },
        )?;
        let page = checked.read_dir("photos", None, 31)?;
        assert!(page.report.complete && page.report.manifests_checked);
        let verified = server.traffic();
        verified.check_reads();
        assert_eq!(verified.ranges('p'), 30);
        println!(
            "{} entries, open {opening:?}, inventory {legacy:?}, select {selection:?}, listing {listing:?}, restore {restore:?}, verified {verified:?}",
            info.entries
        );
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
#[ignore = "scripts/check-v3.sh supplies the frozen release binary"]
fn frozen_s3_interop() -> Result<()> {
    let indexed = match std::env::var("STEADY_FROZEN_INDEXED").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => panic!("missing frozen release index expectation"),
    };
    let server = Server::new(true)?;
    let creds = crate::Credentials::Key(&[48; 32]);
    let mut repo = Repository::init(server.store()?, creds)?;
    for _ in 0..2 {
        let info = repo.backup_streams(&mut [Stream::new("indexed", &mut &b"current"[..])])?;
        assert!(repo.browse(info.id, Default::default())?.indexed());
        drop(repo);
        let port = server.0.parse::<std::net::SocketAddr>().unwrap().port();
        let status = std::process::Command::new(
            std::env::var_os("STEADY_FROZEN_S3").expect("missing compatibility binary"),
        )
        .args(["--exact", "s3::tests::frozen_read_append"])
        .env("STEADY_NAVIGATION_PORT", port.to_string())
        .status()?;
        assert!(status.success());
        repo = Repository::open(server.store()?, creds)?;
        let legacy = repo.latest()?.unwrap().id;
        assert!(repo.browse(info.id, Default::default())?.indexed());
        let view = repo.browse(legacy, Default::default())?;
        assert_eq!(view.indexed(), indexed);
        let mut bytes = Vec::new();
        view.restore_named("legacy", &mut bytes)?;
        assert_eq!(bytes, b"older");
        let audit = repo.audit(
            crate::AuditTarget::Repository,
            crate::AuditOptions::default(),
        )?;
        assert_eq!(audit.status, crate::AuditStatus::Complete);
        assert_eq!(audit.versions, repo.verify_all(16, |_| Ok(()))?.versions());
        if !indexed {
            repo.build_path_index(legacy, Default::default())?;
        }
        assert!(repo.browse(legacy, Default::default())?.indexed());
    }
    Ok(())
}

#[test]
fn audit_request_costs() -> Result<()> {
    let server = Server::new(true)?;
    let creds = crate::Credentials::Key(&[47; 32]);
    let mut repo = Repository::init(server.store()?, creds)?;
    let names: Vec<_> = (0..256).map(|i| format!("stream-{i:04}")).collect();
    let mut inputs: Vec<_> = names.iter().map(|_| &b"same data"[..]).collect();
    let mut streams: Vec<_> = names
        .iter()
        .zip(inputs.iter_mut())
        .map(|(name, data)| Stream::new(name, data))
        .collect();
    let info = repo.backup_streams(&mut streams)?;
    repo.protect(Parity::Ten)?;
    let version = repo.entries(info.id)?[0].version;
    server.traffic();
    let fresh = Repository::open_read_only(server.store()?, creds)?;
    let opening = server.traffic();
    let now = std::time::Instant::now();
    fresh.verify_all(32, |_| Ok(()))?;
    let strict = server.traffic();
    let duration = now.elapsed();
    let now = std::time::Instant::now();
    assert!(fresh.check().unwrap().healthy());
    let check = server.traffic();
    let check_duration = now.elapsed();
    fresh.check_file(version, None).unwrap();
    let targeted = server.traffic();
    println!(
        "open {opening:?}, strict {strict:?} {duration:?}, check {check:?} {check_duration:?}, file {targeted:?}"
    );
    assert_eq!(strict.writes + check.writes + targeted.writes, 0);
    assert_eq!(strict.ranges('p'), 0);
    assert_eq!(strict.full.values().sum::<usize>(), 6);
    assert_eq!(strict.lists + strict.heads + strict.errors, 0);
    assert_eq!(strict.full.get(&'p'), Some(&1));
    let audit = fresh.audit(
        crate::AuditTarget::Repository,
        crate::AuditOptions::default(),
    )?;
    let actual = server.traffic();
    println!("full audit {actual:?}");
    assert_eq!(audit.status, crate::AuditStatus::Complete);
    assert_eq!(audit.versions, 256);
    assert_eq!(actual.writes, 0);
    assert_eq!(actual.ranges('p'), 0);
    assert_eq!(audit.traffic.bytes, actual.bytes as u64);
    assert_eq!(audit.traffic.absent, actual.errors as u64);
    assert_eq!(
        audit.traffic.gets,
        actual.full.values().sum::<usize>() as u64
    );
    let sample = fresh.audit(
        crate::AuditTarget::Repository,
        crate::AuditOptions::sample(1),
    )?;
    assert_eq!((sample.population, sample.blocks), (1, 1));
    let actual = server.traffic();
    actual.check_reads();
    assert_eq!(actual.ranges('p'), 1);
    // Force the shared identity into the exact overflow cache.
    let overflow = fresh.verify_bounded(32, 0, |_| Ok(()))?;
    assert_eq!((overflow.blocks(), overflow.versions()), (1, 256));
    let actual = server.traffic();
    assert_eq!(actual.ranges('p'), 0);
    assert!(actual.full[&'o'] <= 6);
    Ok(())
}

#[test]
fn scoped_audit_tracks_denials_corruption_and_recovery() -> Result<()> {
    use crate::{
        AuditLevel, AuditOptions, AuditStatus, AuditTarget as T, OriginalState, RecoveryState,
    };
    let server = Server::new(true)?;
    let mut repo = Repository::init(server.store()?, crate::Credentials::Key(&[48; 32]))?;
    let id = repo.add(&b"protected"[..], b"")?;
    repo.protect(Parity::Ten)?;
    server.traffic();
    let opt = AuditOptions {
        level: AuditLevel::Recoverability,
        ..Default::default()
    };
    for (fault, kind, damage) in [
        (LOST_PACK, io::ErrorKind::NotFound, Damage::Missing),
        (
            RANGE_UNSATISFIED,
            io::ErrorKind::UnexpectedEof,
            Damage::Corrupt,
        ),
        (SHORT_RANGE, io::ErrorKind::InvalidData, Damage::Corrupt),
        (
            FORBIDDEN_PACK,
            io::ErrorKind::PermissionDenied,
            Damage::Unreadable,
        ),
        (UNAVAILABLE_PACK, io::ErrorKind::Other, Damage::Unreadable),
    ] {
        server.3.store(fault, Ordering::SeqCst);
        let report = repo.audit(T::File(id), Default::default())?;
        assert_eq!(report.status, AuditStatus::Incomplete(kind));
        assert_eq!(report.first_damage.unwrap().1, damage);
        let strict = server.traffic();
        assert_eq!(strict.ranges('p'), 1);
        assert_eq!(strict.lists + strict.writes, 0);
        let report = repo.audit(T::File(id), opt)?;
        let traffic = server.traffic();
        println!("scenario {fault} original {strict:?}, recovery {traffic:?}");
        assert_eq!(traffic.writes, 0);
        if damage == Damage::Unreadable {
            assert_eq!(report.status, AuditStatus::Incomplete(kind));
            assert_eq!(report.originals, OriginalState::Inconclusive);
            assert_eq!(report.restoration, RecoveryState::SearchIncomplete);
            assert_eq!(traffic.lists, 0);
        } else {
            assert_eq!(report.status, AuditStatus::Complete);
            assert_eq!(report.originals, OriginalState::Damaged);
            assert_eq!(report.restoration, RecoveryState::Verified);
            assert_eq!(report.logical_bytes, 9);
        }
    }
    server.3.store(DENIED, Ordering::SeqCst);
    assert_eq!(
        repo.audit_inventory()?.incomplete,
        Some(io::ErrorKind::PermissionDenied)
    );
    assert_eq!(repo.audit(T::File(id), opt)?.status, AuditStatus::Complete);
    server.3.store(0, Ordering::SeqCst);
    let inventory = repo.audit_inventory()?;
    assert_eq!(
        (inventory.incomplete, inventory.missing_from_listing),
        (None, 0)
    );
    assert!(inventory.matched > 0 && inventory.auxiliary > 0);
    assert_eq!(server.traffic().writes, 0);
    Ok(())
}

#[test]
fn tree_restore_name_retry_adds_no_remote_reads() -> Result<()> {
    let server = Server::new(true)?;
    let creds = crate::Credentials::Key(&[49; 32]);
    let mut repo = Repository::init(server.store()?, creds)?;
    let dir = std::env::temp_dir().join(format!(
        "steady-tree-http-{}",
        utils::bin2hex(&OperationId::generate()?.0)
    ));
    std::fs::create_dir(&dir)?;
    let input = dir.join("input");
    std::fs::create_dir(&input)?;
    for name in ["conflict", "conflict (2)", "other"] {
        std::fs::write(input.join(name), name)?;
    }
    let id = repo.backup_tree(&input)?.id;
    let fresh = Repository::open_read_only(server.store()?, creds)?;
    server.traffic();
    fresh.restore(id, dir.join("exact"))?;
    let exact = server.traffic();
    exact.check_reads();
    crate::filesystem::fault::SIMULATE.set(true);
    let renamed = dir.join("renamed");
    let result = fresh.restore(id, &renamed);
    crate::filesystem::fault::SIMULATE.set(false);
    result?;
    let changed = server.traffic();
    changed.check_reads();
    assert_eq!(changed.bytes, exact.bytes);
    assert_eq!(changed.ranges, exact.ranges);
    assert_eq!(changed.full, exact.full);
    assert_eq!(std::fs::read(renamed.join("conflict (3)"))?, b"conflict");
    assert_eq!(
        std::fs::read(renamed.join("conflict (2)"))?,
        b"conflict (2)"
    );
    crate::filesystem::fault::SIMULATE.set(true);
    let resumed = fresh.resume_tree(id, &renamed);
    crate::filesystem::fault::SIMULATE.set(false);
    let resumed = resumed?;
    assert_eq!((resumed.reused_files, resumed.restored_files), (3, 0));
    let reused = server.traffic();
    reused.check_reads();
    assert_eq!(reused.ranges('p'), 3);
    assert!(reused.bytes < exact.bytes);
    println!("original {exact:?}, suffix {changed:?}, resumed {reused:?}");
    std::fs::remove_dir_all(dir)
}

#[test]
fn preview_s3_budget_and_reads() -> Result<()> {
    let server = Server::new(true)?;
    let key = crate::Credentials::Key(&[45; 32]);
    let mut repo = Repository::init(server.store()?, key)?;
    let tmp = preview::PrivateDir::new(&std::env::temp_dir())?;
    let input = tmp.0.join("input");
    std::fs::create_dir(&input)?;
    std::fs::write(input.join("one"), b"contents")?;
    let id = repo.backup_tree(input)?.id;
    let dest = tmp.0.join("out");
    let fresh = Repository::open_read_only(server.store()?, key)?;
    server.traffic();
    let mut run = fresh.dry_run_tree(
        id,
        &dest,
        DryRunOptions {
            budget: Some(AuditBudget {
                requests: 1,
                bytes: u64::MAX,
            }),
            ..Default::default()
        },
    )?;
    run.set_budget(AuditBudget {
        requests: u64::MAX,
        bytes: 0,
    });
    let too_small = run.advance(|_| Ok(()))?;
    assert_eq!(too_small.status, DryRunStatus::BudgetTooSmall);
    let t = server.traffic();
    assert!(t.full.is_empty() && t.ranges.is_empty() && t.writes == 0);
    run.set_budget(AuditBudget {
        requests: 1,
        bytes: u64::MAX,
    });
    let paused = run.advance(|_| Ok(()))?;
    assert_eq!(paused.status, DryRunStatus::Paused);
    let t = server.traffic();
    assert_eq!(
        t.full.values().sum::<usize>() + t.ranges.values().sum::<usize>(),
        1
    );
    run.set_budget(AuditBudget::default());
    let done = run.advance(|_| Ok(()))?;
    let t = server.traffic();
    assert!(done.is_ready() && done.indexed);
    assert_eq!((t.writes, t.ranges('p')), (0, 0));
    assert_eq!(t.bytes as u64, done.traffic.bytes);
    assert!(!dest.exists());
    Ok(())
}

#[test]
fn diagnose_tree_is_local_even_on_s3() -> Result<()> {
    let server = Server::new(true)?;
    let mut repo = Repository::init(server.store()?, crate::Credentials::Key(&[97; 32]))?;
    let dir = preview::PrivateDir::new(&std::env::temp_dir())?;
    std::fs::write(dir.0.join("file"), b"checked")?;
    server.traffic();
    let result = repo.diagnose_tree(&dir.0, |_| unreachable!())?;
    assert!(result.is_clean());
    assert_eq!(result.bytes_read, 7);
    let t = server.traffic();
    assert_eq!(
        (t.lists, t.heads, t.writes, t.errors, t.bytes),
        (0, 0, 0, 0, 0)
    );
    assert!(t.ranges.is_empty() && t.full.is_empty());
    let saved = repo.backup_tree_checked(&dir.0, |_| unreachable!())?;
    assert_eq!(saved.snapshot.entries, 1);
    Ok(())
}
