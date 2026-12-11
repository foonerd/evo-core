// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: Apache-2.0

//! The Ed25519 stack evo signs and verifies with.
//!
//! Keys written before the stack moved to `ed25519-dalek` 3 load to the
//! same keys and sign the same bytes: a raw 32-byte seed (how the
//! steward persists its bearer and domain keys), a PKCS#8 private PEM
//! and an SPKI public PEM, both as OpenSSL writes them. The vector is
//! RFC 8032 section 7.1, TEST 2. A bundle signed with that key verifies
//! through a trust root holding its public PEM.
//!
//! The lock holds the stack on `curve25519-dalek` 5.1.0 or later
//! (RUSTSEC-2026-0620: scalar multiplication on the AVX-512 backend of
//! 4.x can return a wrong result).

use std::path::Path;

use ed25519_dalek::pkcs8::DecodePrivateKey;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use evo_plugin_sdk::manifest::TrustClass;
use evo_trust::{
    load_trust_root, signing_message, verify_out_of_process_bundle,
    OutOfProcessBundleRef, RevocationSet, TrustOptions,
};

/// RFC 8032 section 7.1, TEST 2: secret key.
const SEED: [u8; 32] = [
    0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda, 0x9d, 0xb6, 0xc3, 0x46,
    0xec, 0x11, 0x4e, 0x0f, 0x5b, 0x8a, 0x31, 0x9f, 0x35, 0xab, 0xa6, 0x24,
    0xda, 0x8c, 0xf6, 0xed, 0x4f, 0xb8, 0xa6, 0xfb,
];

/// RFC 8032 section 7.1, TEST 2: public key.
const PUBLIC: [u8; 32] = [
    0x3d, 0x40, 0x17, 0xc3, 0xe8, 0x43, 0x89, 0x5a, 0x92, 0xb7, 0x0a, 0xa7,
    0x4d, 0x1b, 0x7e, 0xbc, 0x9c, 0x98, 0x2c, 0xcf, 0x2e, 0xc4, 0x96, 0x8c,
    0xc0, 0xcd, 0x55, 0xf1, 0x2a, 0xf4, 0x66, 0x0c,
];

/// RFC 8032 section 7.1, TEST 2: the message.
const MESSAGE: [u8; 1] = [0x72];

/// RFC 8032 section 7.1, TEST 2: the signature.
const SIGNATURE: [u8; 64] = [
    0x92, 0xa0, 0x09, 0xa9, 0xf0, 0xd4, 0xca, 0xb8, 0x72, 0x0e, 0x82, 0x0b,
    0x5f, 0x64, 0x25, 0x40, 0xa2, 0xb2, 0x7b, 0x54, 0x16, 0x50, 0x3f, 0x8f,
    0xb3, 0x76, 0x22, 0x23, 0xeb, 0xdb, 0x69, 0xda, 0x08, 0x5a, 0xc1, 0xe4,
    0x3e, 0x15, 0x99, 0x6e, 0x45, 0x8f, 0x36, 0x13, 0xd0, 0xf1, 0x1d, 0x8c,
    0x38, 0x7b, 0x2e, 0xae, 0xb4, 0x30, 0x2a, 0xee, 0xb0, 0x0d, 0x29, 0x16,
    0x12, 0xbb, 0x0c, 0x00,
];

/// The TEST 2 secret key as `openssl pkey` writes it (PKCS#8 v1).
const PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIEzNCJso/5banbbDRuwRTg9bijGfNaumJNqM9u1PuKb7
-----END PRIVATE KEY-----
";

/// The TEST 2 public key as `openssl pkey -pubout` writes it (SPKI).
const PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAPUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=
-----END PUBLIC KEY-----
";

const MANIFEST: &str = r#"[plugin]
name = "org.example.echo"
version = "0.1.0"
contract = 1

[target]
shelf = "example.echo"
shape = 1

[kind]
instance = "singleton"
interaction = "respondent"

[transport]
type = "out-of-process"
exec = "plugin.bin"

[trust]
class = "standard"

[prerequisites]
evo_min_version = "0.1.0"

[resources]
max_memory_mb = 16
max_cpu_percent = 1

[lifecycle]
hot_reload = "restart"

[capabilities.respondent]
request_types = ["echo"]
response_budget_ms = 1000
"#;

#[test]
fn a_raw_seed_gives_the_rfc_8032_key_and_signature() {
    let key = SigningKey::from_bytes(&SEED);
    assert_eq!(key.verifying_key().to_bytes(), PUBLIC);
    assert_eq!(key.sign(&MESSAGE).to_bytes(), SIGNATURE);

    let public = VerifyingKey::from_bytes(&PUBLIC).unwrap();
    assert!(public
        .verify(&MESSAGE, &Signature::from_bytes(&SIGNATURE))
        .is_ok());
    let mut wrong = SIGNATURE;
    wrong[0] ^= 0x01;
    assert!(public
        .verify(&MESSAGE, &Signature::from_bytes(&wrong))
        .is_err());
}

/// `evo-plugin-tool sign` loads its key with `from_pkcs8_pem`.
#[test]
fn an_openssl_private_pem_loads_to_the_same_key() {
    let key = SigningKey::from_pkcs8_pem(PRIVATE_PEM).unwrap();
    assert_eq!(key.to_bytes(), SEED);
    assert_eq!(key.verifying_key().to_bytes(), PUBLIC);
}

fn trust_dir_with_the_public_pem(dir: &Path) {
    std::fs::write(dir.join("rfc8032.pem"), PUBLIC_PEM).unwrap();
    std::fs::write(
        dir.join("rfc8032.meta.toml"),
        "[authorisation]\nname_prefixes = [\"org.example.*\"]\n\
         max_trust_class = \"platform\"\n",
    )
    .unwrap();
}

#[test]
fn an_openssl_public_pem_loads_through_the_trust_root() {
    let opt = tempfile::tempdir().unwrap();
    let etc = tempfile::tempdir().unwrap();
    trust_dir_with_the_public_pem(opt.path());
    let keys = load_trust_root(opt.path(), etc.path()).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].verifying.to_bytes(), PUBLIC);
}

#[test]
fn a_bundle_signed_with_the_openssl_key_verifies() {
    let plugin = tempfile::tempdir().unwrap();
    let opt = tempfile::tempdir().unwrap();
    let etc = tempfile::tempdir().unwrap();
    let manifest_path = plugin.path().join("manifest.toml");
    let exec_path = plugin.path().join("plugin.bin");
    std::fs::write(&manifest_path, MANIFEST).unwrap();
    std::fs::write(&exec_path, b"artefact-bytes").unwrap();

    let key = SigningKey::from_pkcs8_pem(PRIVATE_PEM).unwrap();
    let message = signing_message(&manifest_path, &exec_path).unwrap();
    std::fs::write(
        plugin.path().join("manifest.sig"),
        key.sign(&message).to_bytes(),
    )
    .unwrap();
    trust_dir_with_the_public_pem(opt.path());
    let keys = load_trust_root(opt.path(), etc.path()).unwrap();

    let outcome = verify_out_of_process_bundle(
        &OutOfProcessBundleRef {
            plugin_dir: plugin.path(),
            manifest_path: &manifest_path,
            exec_path: &exec_path,
            plugin_name: "org.example.echo",
            declared_trust: TrustClass::Standard,
        },
        &keys,
        &RevocationSet::default(),
        TrustOptions {
            allow_unsigned: false,
            degrade_trust: false,
        },
    )
    .expect("a bundle signed with the key verifies");
    assert_eq!(outcome.effective_trust, TrustClass::Standard);
    assert!(!outcome.was_unsigned);
}

/// Every `curve25519-dalek` in the workspace lock is 5.1.0 or later.
#[test]
fn the_lock_holds_curve25519_dalek_at_5_1_0_or_later() {
    let lock_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let lock: toml::Value = toml::from_str(
        &std::fs::read_to_string(&lock_path).unwrap_or_else(|e| {
            panic!("reading the workspace lock {}: {e}", lock_path.display())
        }),
    )
    .unwrap();
    let versions: Vec<(u64, u64, u64)> = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"].as_str() == Some("curve25519-dalek"))
        .map(|p| {
            let v = p["version"].as_str().unwrap();
            let mut parts = v.split('.').map(|n| n.parse::<u64>().unwrap());
            (
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
            )
        })
        .collect();
    assert!(!versions.is_empty(), "the lock carries no curve25519-dalek");
    for v in &versions {
        assert!(*v >= (5, 1, 0), "curve25519-dalek {v:?} is below 5.1.0");
    }
}
