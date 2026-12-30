//! Opt-in, synchronous S3 object transport. Credentials are refreshed for
//! each request. Endpoints and authorization are supplied by the caller.
use crate::{crypto, *};
use libsodium_rs::{crypto_hash::sha256, utils};
use rusty_s3::{Bucket, S3Action, actions::ListObjectsV2};
pub use rusty_s3::{Credentials, UrlStyle};
use std::time::Duration;
use ureq::{
    Agent, Body,
    http::Response,
    tls::{RootCerts, TlsConfig, TlsProvider},
};

const TTL: Duration = Duration::from_secs(120);
/// An HTTPS endpoint, bucket, region, dedicated prefix and URL addressing style.
pub struct Config {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    /// Empty or slash-separated (without an outer slash).
    pub prefix: String,
    pub style: UrlStyle,
}
/// A synchronous S3-compatible store with a fresh credentials callback per request.
pub struct S3 {
    bucket: Bucket,
    prefix: String,
    agent: Agent,
    credentials: Box<dyn Fn() -> Result<Credentials> + Send + Sync>,
    writable: bool,
}
/// The current object’s size and optional provider version ID.
pub struct Metadata {
    pub size: u64,
    pub version: Option<String>,
}
/// One page of object names relative to the prefix, with an optional continuation token.
pub struct Page {
    pub names: Vec<String>,
    pub next: Option<String>,
    pub bytes: Option<u64>,
}
fn transport(_: ureq::Error) -> io::Error {
    io::Error::other("S3 transport failed")
}
fn status(code: u16) -> io::Error {
    let kind = match code {
        401 | 403 => io::ErrorKind::PermissionDenied,
        412 => io::ErrorKind::AlreadyExists,
        507 => io::ErrorKind::StorageFull,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("S3 status {code}"))
}
fn header<'a>(response: &'a Response<Body>, key: &str) -> Result<Option<&'a str>> {
    let mut values = response.headers().get_all(key).iter();
    let value = values
        .next()
        .map(|v| v.to_str().map_err(|_| invalid("invalid response header")))
        .transpose()?;
    if values.next().is_some() {
        return Err(invalid("duplicate response header"));
    }
    Ok(value)
}
fn body(mut response: Response<Body>, limit: usize) -> Result<Vec<u8>> {
    response
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec()
        .map_err(transport)
}
fn check_token(token: &str) -> Result<()> {
    if token.is_empty() || token.len() > 4096 || token.chars().any(char::is_control) {
        return Err(invalid("invalid S3 token"));
    }
    Ok(())
}
fn segment(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
impl S3 {
    /// Start read-only. Only probe conditional writes after verifying the repository format.
    /// Validate the HTTPS address, bucket and prefix and retain the credential callback.
    /// O(configuration bytes) parsing and storage plus TLS setup.
    pub fn new(
        c: Config,
        credentials: impl Fn() -> Result<Credentials> + Send + Sync + 'static,
    ) -> Result<Self> {
        crypto::init()?;
        if !segment(&c.bucket)
            || !segment(&c.region)
            || c.prefix.len() > 950
            || (!c.prefix.is_empty() && !c.prefix.split('/').all(segment))
        {
            return Err(invalid("invalid S3 namespace"));
        }
        let bucket = Bucket::new(
            c.endpoint
                .parse()
                .map_err(|_| invalid("invalid endpoint"))?,
            c.style,
            c.bucket,
            c.region,
        )
        .map_err(|_| invalid("invalid bucket"))?;
        let url = bucket.base_url();
        let local = cfg!(test) && url.host_str() == Some("127.0.0.1");
        if (!local && url.scheme() != "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || c.endpoint.contains(['?', '#', '@'])
        {
            return Err(invalid("expected a secure endpoint"));
        }
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = Agent::config_builder()
            .tls_config(tls)
            .https_only(!local)
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(90)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        let prefix = if c.prefix.is_empty() {
            c.prefix
        } else {
            format!("{}/", c.prefix)
        };
        Ok(Self {
            bucket,
            agent: Agent::new_with_config(config),
            prefix,
            credentials: Box::new(credentials),
            writable: false,
        })
    }
    fn creds(&self) -> Result<Credentials> {
        let c = (self.credentials)().map_err(|_| io::Error::other("S3 credentials unavailable"))?;
        if c.key().is_empty() || c.secret().is_empty() {
            return Err(invalid("missing S3 credentials"));
        }
        Ok(c)
    }
    fn key(&self, name: &str) -> Result<String> {
        disk::check_name(name)?;
        Ok(format!("{}{name}", self.prefix))
    }
    /// Probe an independent random canary with two identical conditional PUTs.
    /// No user object is used and the canary is never deleted.
    fn enable_writes(&mut self) -> Result<()> {
        if self.writable {
            return Ok(());
        }
        if repository::probe(self)?.is_none() && !self.is_empty()? {
            return Err(invalid("occupied namespace"));
        }
        self.probe_conditional()
    }
    fn probe_conditional(&mut self) -> Result<()> {
        let canary = format!("v3t{}", utils::bin2hex(&crypto::random_id()[1..]));
        let bytes = crypto::random_id();
        self.write(&canary, &bytes)?;
        let second = self.put(&canary, &bytes)?;
        if second.status().as_u16() != 412 {
            return Err(invalid("conditional create unsupported"));
        }
        self.writable = true;
        Ok(())
    }
    fn put(&self, name: &str, bytes: &[u8]) -> Result<Response<Body>> {
        let path = self.key(name)?;
        let creds = self.creds()?;
        let sum = utils::bin2base64(&sha256::hash(bytes), utils::BASE64_VARIANT_ORIGINAL);
        let mut action = self.bucket.put_object(Some(&creds), &path);
        action.headers_mut().insert("if-none-match", "*");
        action
            .headers_mut()
            .insert("x-amz-checksum-sha256", sum.as_str());
        let signed = action.sign(TTL);
        self.agent
            .put(signed.as_str())
            .header("if-none-match", "*")
            .header("x-amz-checksum-sha256", &sum)
            .send(bytes)
            .map_err(transport)
    }
    fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_OBJECT {
            return Err(invalid("oversized S3 object"));
        }
        let (version, failure) = match self.put(name, bytes) {
            Ok(response) => match response.status().as_u16() {
                200..=299 => (
                    header(&response, "x-amz-version-id")?.map(String::from),
                    None,
                ),
                code @ 500..=599 => (None, Some(status(code))),
                code => return Err(status(code)),
            },
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(e),
            Err(e) => (None, Some(e)),
        };
        // Preserve the PUT error when no bytes are visible. An exact readback
        // still resolves a lost acknowledgement without issuing a second PUT.
        match self.read(name, version.as_deref(), None)?.as_deref() {
            Some(stored) if stored == bytes => Ok(()),
            Some(_) => Err(invalid("S3 publication mismatch")),
            None => Err(failure.unwrap_or_else(|| invalid("unconfirmed S3 publication"))),
        }
    }
    /// Sign one HEAD request and validate size. Only a 404 yields None. O(header bytes) parsing
    /// and at most one version string retained.
    pub fn head(&self, name: &str) -> Result<Option<Metadata>> {
        let path = self.key(name)?;
        let creds = self.creds()?;
        let signed = self.bucket.head_object(Some(&creds), &path).sign(TTL);
        let r = self.agent.head(signed.as_str()).call().map_err(transport)?;
        match r.status().as_u16() {
            404 => Ok(None),
            200 => {
                let size = header(&r, "content-length")?
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|n| *n <= MAX_OBJECT as u64)
                    .ok_or_else(|| invalid("invalid S3 length"))?;
                Ok(Some(Metadata {
                    size,
                    version: header(&r, "x-amz-version-id")?.map(String::from),
                }))
            }
            n => Err(status(n)),
        }
    }
    /// Fetch one named provider version and check the returned version ID. O(object bytes) time
    /// and space. Repository authentication is still required.
    pub fn get_version(&self, name: &str, version: &str) -> Result<Option<Vec<u8>>> {
        self.read(name, Some(version), None)
    }
    fn read(
        &self,
        name: &str,
        version: Option<&str>,
        range: Option<(usize, usize)>,
    ) -> Result<Option<Vec<u8>>> {
        let path = self.key(name)?;
        let creds = self.creds()?;
        let mut action = self.bucket.get_object(Some(&creds), &path);
        if let Some(v) = version {
            check_token(v)?;
            action.query_mut().insert("versionId", v)
        }
        let range_header = range.map(|(start, end)| format!("bytes={start}-{end}"));
        if let Some(h) = &range_header {
            action.headers_mut().insert("range", h.as_str())
        }
        let signed = action.sign(TTL);
        let mut get = self.agent.get(signed.as_str());
        if let Some(h) = &range_header {
            get = get.header("range", h)
        }
        let r = get.call().map_err(transport)?;
        let code = r.status().as_u16();
        if code == 404 {
            return Ok(None);
        }
        if code == 416 && range.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unsatisfied S3 range",
            ));
        }
        if code != if range.is_some() { 206 } else { 200 } {
            return Err(status(code));
        }
        if let Some(v) = version
            && header(&r, "x-amz-version-id")? != Some(v)
        {
            return Err(invalid("unexpected object version"));
        }
        if let Some((a, b)) = range {
            let expected = format!("bytes {a}-{b}/");
            let total = header(&r, "content-range")?
                .and_then(|v| v.strip_prefix(&expected))
                .and_then(|v| v.parse::<usize>().ok());
            if total.is_none_or(|n| n <= b || n > MAX_OBJECT) {
                return Err(invalid("incorrect content range"));
            }
            let bytes = body(r, b - a + 1)?;
            if bytes.len() != b - a + 1 {
                return Err(invalid("incomplete range"));
            }
            return Ok(Some(bytes));
        }
        Ok(Some(body(r, MAX_OBJECT)?))
    }
    /// Discovery only. A listing is never authority for completeness.
    /// Check ordered keys and reject token cycles. For p pages, O(response bytes + p log(p+1))
    /// work. Keep one page and O(p) token hashes.
    pub fn list_pages(
        &self,
        max_pages: usize,
        mut visit: impl FnMut(&[String]) -> Result<()>,
    ) -> Result<()> {
        self.pages("", max_pages, |page| visit(&page.names))
    }
    fn pages(
        &self,
        suffix: &str,
        max_pages: usize,
        mut visit: impl FnMut(&Page) -> Result<()>,
    ) -> Result<()> {
        let mut token = None;
        let mut previous = None;
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..max_pages {
            let page = self.list_prefix(suffix, token.as_deref())?;
            // The namespace requires ordered listings. Overlapping pages
            // would silently count objects twice and can hide a missing key.
            if page.names.windows(2).any(|pair| pair[0] >= pair[1])
                || previous
                    .as_ref()
                    .zip(page.names.first())
                    .is_some_and(|(a, b)| a >= b)
            {
                return Err(invalid("unordered S3 listing"));
            }
            if let Some(last) = page.names.last() {
                previous = Some(last.clone());
            }
            visit(&page)?;
            let Some(t) = page.next else { return Ok(()) };
            if !seen.insert(crypto::hash(t.as_bytes(), None)?) {
                return Err(invalid("pagination cycle"));
            }
            token = Some(t);
        }
        Err(invalid("pagination limit"))
    }
    /// Fetch a single ListObjectsV2 page with up to 1,000 names and validate the prefix and
    /// continuation. O(response bytes) work and space, capped at 2 MiB of XML.
    pub fn list(&self, token: Option<&str>) -> Result<Page> {
        self.list_prefix("", token)
    }
    fn list_prefix(&self, suffix: &str, token: Option<&str>) -> Result<Page> {
        let creds = self.creds()?;
        let mut a = self.bucket.list_objects_v2(Some(&creds));
        a.with_prefix(format!("{}{suffix}", self.prefix));
        a.with_max_keys(1000);
        if let Some(t) = token {
            check_token(t)?;
            a.with_continuation_token(t)
        }
        let r = self
            .agent
            .get(a.sign(TTL).as_str())
            .call()
            .map_err(transport)?;
        if r.status().as_u16() != 200 {
            return Err(status(r.status().as_u16()));
        }
        let bytes = body(r, 2 * 1024 * 1024)?;
        let xml = std::str::from_utf8(&bytes).map_err(|_| invalid("invalid listing"))?;
        let page = ListObjectsV2::parse_response(xml).map_err(|_| invalid("invalid S3 listing"))?;
        let next = page.next_continuation_token;
        if !page.common_prefixes.is_empty()
            || (next.is_none() && !xml.contains("<IsTruncated>false</IsTruncated>"))
            || (next.is_some() && !xml.contains("<IsTruncated>true</IsTruncated>"))
        {
            return Err(invalid("incomplete S3 listing"));
        }
        if let Some(t) = &next {
            check_token(t)?;
            if Some(t.as_str()) == token {
                return Err(invalid("repeated page token"));
            }
        }
        if page.contents.len() > 1000 {
            return Err(invalid("oversized listing"));
        }
        let bytes = page
            .contents
            .iter()
            .try_fold(0u64, |sum, e| sum.checked_add(e.size?));
        let mut names = Vec::new();
        for entry in page.contents {
            let name = entry
                .key
                .strip_prefix(&self.prefix)
                .ok_or_else(|| invalid("unexpected prefix"))?;
            disk::check_name(name)?;
            if !name.starts_with(suffix) {
                return Err(invalid("unexpected list entry"));
            }
            names.push(name.to_owned());
        }
        Ok(Page { names, next, bytes })
    }
}
impl WriteStore for S3 {
    fn is_empty(&self) -> Result<bool> {
        let mut empty = true;
        self.list_pages(1_000_000, |keys| {
            empty &= keys.iter().all(|n| {
                n.strip_prefix("v3t")
                    .is_some_and(|s| s.len() == 62 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            });
            Ok(())
        })?;
        Ok(empty)
    }
    fn prepare(&mut self) -> Result<()> {
        self.enable_writes()
    }
    fn prepare_resume(&mut self, permit: &RecoveryPermit) -> Result<()> {
        permit.check(self)?;
        repository::probe(self)?;
        self.probe_conditional()
    }
    fn create(&self, name: &str, bytes: &[u8]) -> Result<()> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "S3 writes disabled",
            ));
        }
        self.write(name, bytes)
    }
}
impl ReadStore for S3 {
    fn visit_names(&self, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        self.pages("", 1_000_000, |page| {
            for name in &page.names {
                visit(name)?
            }
            Ok(())
        })
    }
    fn usage(&self) -> Result<StoreUsage> {
        let mut total = StoreUsage::default();
        self.pages("", 1_000_000, |page| {
            total.add(
                page.names.len() as u64,
                page.bytes
                    .ok_or_else(|| invalid("missing or overflowing object sizes"))?,
            )
        })?;
        Ok(total)
    }
    fn remote_namespace(&self) -> Option<(&str, &str)> {
        Some((self.bucket.base_url().as_str(), &self.prefix))
    }
    fn last_protection(&self) -> Result<u64> {
        let mut last = 0;
        self.pages("q", 1_000_000, |page| {
            for name in &page.names {
                last = last.max(parity::root_sequence(name)?);
            }
            Ok(())
        })?;
        Ok(last)
    }
    fn salvage_candidates(
        &self,
        issue: &mut dyn FnMut(io::ErrorKind),
    ) -> Result<Box<dyn Iterator<Item = u64>>> {
        let mut positions = std::collections::BTreeSet::new();
        let mut failure = None;
        for prefix in ["c", "q"] {
            if let Err(e) = self.pages(prefix, 1_000_000, |page| {
                for name in &page.names {
                    if let Ok(n) =
                        repository::sequence(name).or_else(|_| parity::root_sequence(name))
                    {
                        positions.insert(n);
                    }
                }
                Ok(())
            }) {
                issue(e.kind());
                failure = Some(e);
            }
        }
        if positions.is_empty()
            && let Some(e) = failure
        {
            return Err(e);
        }
        Ok(Box::new(positions.into_iter().rev()))
    }
    fn last_publication(&self) -> Result<u64> {
        let mut last = 0u64;
        self.pages("c", 1_000_000, |page| {
            for name in &page.names {
                let n = repository::sequence(name)?;
                if n <= last || (last.checked_add(1) != Some(n) && self.last_protection()? < n - 1)
                {
                    return Err(invalid("discontinuous S3 publication list"));
                }
                last = n;
            }
            Ok(())
        })?;
        Ok(last)
    }
    fn location(&self) -> Result<Id> {
        crypto::hash(
            format!("{}|{}", self.bucket.base_url(), self.prefix).as_bytes(),
            None,
        )
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.read(name, None, None)
    }
    fn range(&self, name: &str, start: usize, len: usize) -> Result<Vec<u8>> {
        let end = start
            .checked_add(len)
            .filter(|n| len > 0 && *n <= MAX_OBJECT)
            .ok_or_else(|| invalid("invalid range"))?;
        self.read(name, None, Some((start, end - 1)))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing S3 object"))
    }
}
#[cfg(test)]
#[path = "s3_tests.rs"]
mod tests;
