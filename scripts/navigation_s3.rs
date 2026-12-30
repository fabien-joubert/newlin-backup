// Appended only to the frozen release's test module. Its production S3
// transport requires HTTPS. Only its unit-test build accepts HTTP loopback.
#[test]
fn frozen_read_append() -> std::io::Result<()> {
    use crate::{Credentials, Repository, Stream, s3};
    let port: u16 = std::env::var("STEADY_NAVIGATION_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let store = s3::S3::new(
        s3::Config {
            endpoint: format!("http://127.0.0.1:{port}"),
            bucket: "bucket".into(),
            region: "lab".into(),
            prefix: "lab/data".into(),
            style: s3::UrlStyle::Path,
        },
        || Ok(s3::Credentials::new("synthetic-key", "synthetic-secret")),
    )?;
    let mut repo = Repository::open(store, Credentials::Key(&[48; 32]))?;
    let mut out = Vec::new();
    repo.restore_stream(repo.latest()?.unwrap().id, "indexed", &mut out)?;
    assert_eq!(out, b"current");
    repo.backup_streams(&mut [Stream::new("legacy", &mut &b"older"[..])])?;
    Ok(())
}
