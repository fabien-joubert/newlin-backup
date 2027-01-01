//! Public, disposable examples shared with the offline reader specification.
#[allow(dead_code)]
mod common;
use common::Memory;
use libsodium_rs::crypto_aead::xchacha20poly1305 as aead;
use libsodium_rs::utils::{bin2hex, hex2bin};
use newlin::{access::*, backup::*, parity::*, store::*, *};
use std::io::{self, Result};

const SAMPLE: &[u8] = b"Steady\0\xff\n";

fn fixture() -> Result<Memory> {
    let store = Memory::default();
    for line in include_str!("fixtures/v5.txt").lines() {
        if !line.starts_with('#') {
            let (name, hex) = line.split_once(' ').unwrap();
            store.create(name, &hex2bin(hex).unwrap())?;
        }
    }
    assert_eq!(store.0.lock().unwrap().len(), 43);
    Ok(store)
}

// Use the literal bytes in the published document. Never regenerate expected
// values with the encoder under test.
fn example(label: &str) -> Vec<u8> {
    let prefix = format!("{label} = ");
    let mut rows = include_str!("../docs/reference/VECTORS.adoc")
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix));
    let bytes = hex2bin(rows.next().unwrap()).unwrap();
    assert!(rows.next().is_none());
    bytes
}

#[test]
fn journal_position_encoding_and_rejection() -> Result<()> {
    let bytes = example("position");
    let pos = Snapshot::from_bytes(&bytes)?;
    assert_eq!(pos.sequence, 4);
    assert_eq!(pos.repository.as_slice(), example("repository"));
    assert_eq!(pos.to_bytes(), bytes);
    for end in 0..bytes.len() {
        assert!(Snapshot::from_bytes(&bytes[..end]).is_err());
    }
    for label in ["wrong_format", "indefinite", "trailing", "wide_kind"] {
        assert!(Snapshot::from_bytes(&example(label)).is_err(), "{label}");
    }
    Ok(())
}

#[test]
fn open_documented_segments_with_their_literal_aad() -> Result<()> {
    let store = fixture()?;
    let id = example("pack");
    let pack = store.get(&format!("p{}", bin2hex(&id)))?.unwrap();
    assert_eq!(pack.len(), 1075);
    let open = |cap: &[u8], kind: u8, range: std::ops::Range<usize>| {
        let segment = &pack[range.clone()];
        assert_eq!(&cap[..32], &Digest::of(segment).unwrap().0);
        assert_eq!(&cap[32..64], id);
        assert_eq!(&cap[64..72], &(range.start as u64).to_be_bytes());
        assert_eq!(&cap[72..80], &(segment.len() as u64).to_be_bytes());
        let key = aead::Key::from_bytes(&cap[80..]).unwrap();
        let nonce = aead::Nonce::from_bytes(segment[..24].try_into().unwrap());
        let mut aad = vec![0x83, 5, kind, 0x58, 0x20];
        aad.extend(example("repository"));
        aead::decrypt(&segment[24..], Some(&aad), &nonce, &key).unwrap()
    };
    let manifest = open(&example("log_capability"), 8, 64..329);
    assert_eq!(manifest, example("log_manifest"));
    let row = &manifest[manifest.len() - 120..];
    assert_eq!(&row[..8], &9_u64.to_be_bytes());
    assert_eq!(open(&row[8..], 7, 0..64), example("raw_block"));
    Ok(())
}

#[test]
fn uneven_reed_solomon_units() {
    let a = example("unit_a");
    let mut b = example("unit_b");
    b.resize(a.len(), 0);
    // Evaluate the documented 03*A XOR 02*B directly. For recovery,
    // find the unique input byte compatible with each surviving column.
    let twice = |x: u8| (x << 1) ^ if x >= 128 { 0x1d } else { 0 };
    let parity = |x: u8, y: u8| x ^ twice(x ^ y);
    let check = example("check");
    assert_eq!(check.len(), a.len());
    for ((&x, &y), &p) in a.iter().zip(&b).zip(&check) {
        assert_eq!(parity(x, y), p);
        let mut candidates = (0..=u8::MAX).filter(|&v| parity(v, y) == p);
        assert_eq!(candidates.next(), Some(x));
        assert_eq!(candidates.next(), None);
    }
}

#[test]
fn read_reference_and_check_scope() -> Result<()> {
    let store = fixture()?;
    let owner = Owner::from_secret(example("owner").as_slice().try_into().unwrap())?;
    let repo = Repository::open_read_only(store.clone(), &owner)?;
    assert_eq!(repo.snapshot().to_bytes(), example("position"));
    assert_eq!(owner.identity()?, repo.snapshot().repository);
    assert_eq!(owner.view_key()?.secret().as_slice(), example("view"));
    assert_eq!(repo.saved_parity()?, Parity::Ten);
    let receipt = repo.verify_all(16, |_| Ok(()))?;
    assert_eq!(receipt.snapshots(), 1);
    assert_eq!(receipt.versions(), 4);
    assert_eq!(receipt.blocks(), 2);
    assert_eq!(receipt.logical_bytes(), 1042);
    let id = repo.latest()?.unwrap().id;
    assert_eq!(id.0.as_slice(), example("snapshot"));
    let entries = repo.entries(id)?;
    let mut indexed = repo.dry_run_named(id, "log", Default::default())?;
    let report = indexed.advance(|_| Ok(()))?;
    assert!(report.is_ready() && report.indexed);
    // Reopen without optional navigation to exercise the manifest fallback.
    store
        .0
        .lock()
        .unwrap()
        .retain(|name, _| !name.starts_with(['i', 'j']));
    let repo = Repository::open_read_only(store.clone(), &owner)?;
    let streams = [
        ("log", SAMPLE),
        ("copy", SAMPLE),
        ("empty", &[]),
        ("runs", &[b'A'; 1024]),
    ];
    assert_eq!(entries.len(), streams.len());
    for (entry, (name, data)) in entries.iter().zip(streams) {
        assert_eq!(entry.name, name);
        assert_eq!(entry.version.as_slice(), example(name));
        let mut out = Vec::new();
        let mut plan = repo.dry_run_named(id, name, Default::default())?;
        let report = plan.advance(|_| Ok(()))?;
        assert!(report.is_ready() && !report.indexed && report.manifests_checked);
        assert_eq!(report.logical_bytes, data.len() as u128);
        let mut planned = Vec::new();
        plan.into_plan()?.execute_stream(&mut planned)?;
        assert_eq!(planned, data);
        let info = repo.restore((id, name), &mut out)?;
        assert_eq!(out, data);
        if name != "copy" {
            assert_eq!(
                Digest::of(data)?.0.as_slice(),
                example(&format!("{name}_digest"))
            );
        }
        assert_eq!(
            info.metadata,
            if name == "log" { vec![0, 255] } else { vec![] }
        );
    }

    let key = ReaderKey::from_secret(repo.snapshot().repository, &[0x42; 32])?;
    assert_eq!(
        key.recipient()?.identity()?.as_slice(),
        example("recipient")
    );
    let guest = Reader::open(store, key)?;
    guest.require_through(1)?;
    assert!(guest.require_through(2).is_err());
    let mut out = Vec::new();
    guest.restore(1, entries[0].version, &mut out)?;
    assert_eq!(out, SAMPLE);
    for e in &entries[1..] {
        assert!(guest.restore(1, e.version, io::sink()).is_err());
    }
    Ok(())
}

#[test]
fn recover_exact_ciphertext_then_exceed_the_group_budget() -> Result<()> {
    let store = fixture()?;
    let pack = format!("p{}", bin2hex(&example("pack")));
    let original = store.0.lock().unwrap().remove(&pack).unwrap();
    let repo = Repository::open_read_only(
        store.clone(),
        &Owner::from_secret(example("owner").as_slice().try_into().unwrap())?,
    )?;
    let id = repo.latest()?.unwrap().id;
    assert!(repo.verify_all(1, |_| Ok(())).is_err());
    let mut output = Vec::new();
    let (_, report) = repo
        .restore_reported((id, "log"), &mut output, None)
        .unwrap();
    assert_eq!(output, SAMPLE);
    assert!(!report.healthy());
    let (copy, _) = repo.repair(Memory::default())?;
    assert_eq!(copy.storage().get(&pack)?, Some(original));
    assert!(store.get(&pack)?.is_none());
    let parity = format!("y{}", bin2hex(&example("pack_parity")));
    store.0.lock().unwrap().remove(&parity).unwrap();
    assert!(repo.restore((id, "log"), io::sink()).is_err());
    Ok(())
}

#[test]
fn signed_grant_survives_revocation_and_late_delivery() -> Result<()> {
    let store = fixture()?;
    let owner = Owner::from_secret(example("owner").as_slice().try_into().unwrap())?;
    let reader = ReaderKey::from_secret(owner.identity()?, &[0x42; 32])?;
    let recipient = Recipient::from_bytes(&reader.recipient()?.to_bytes())?;
    // The signed decision is durable. Simulate an interrupted mailbox write.
    let mailbox = format!("g{}", bin2hex(&example("mailbox")));
    let original = store.0.lock().unwrap().remove(&mailbox).unwrap();
    let mut repo = Repository::open(store.clone(), &owner)?;
    let versions = repo.entries(repo.latest()?.unwrap().id)?;
    let revoked = repo.revoke(&recipient)?;
    drop(repo);

    let mut reopened = Repository::open(store.clone(), &owner)?;
    assert!(reopened.grant(&recipient, &[versions[1].version]).is_err());
    reopened.deliver_pending()?;
    assert_eq!(reopened.snapshot(), revoked);
    assert_eq!(store.get(&mailbox)?, Some(original));
    drop(reopened);
    let guest = Reader::open(store, reader)?;
    let mut out = vec![];
    guest.restore(1, versions[0].version, &mut out)?;
    assert_eq!(out, SAMPLE);
    assert!(guest.restore(1, versions[1].version, io::sink()).is_err());
    assert_eq!(guest.versions(2)?, None);
    Ok(())
}
