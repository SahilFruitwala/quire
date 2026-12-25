//! Signature verification through the C ABI (D279).

use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

/// 2027-01-01, inside the test certificates.
const AT: i64 = 1_798_761_600;

fn sign_file(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/corpus/sign/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).unwrap()
}

fn cert(data: &[u8]) -> QuireCertBytes {
    QuireCertBytes {
        data: data.as_ptr(),
        len: data.len(),
    }
}

fn init() -> QuireVerifyOptions {
    let mut o = QuireVerifyOptions::default();
    // SAFETY: valid for writes.
    unsafe { quire_verify_options_init(&raw mut o) };
    o
}

fn run(pdf: &[u8], opts: Option<&QuireVerifyOptions>) -> (QuireStatus, String) {
    // A stale value, to see that every call clears the output.
    let mut out = QuireBuffer {
        data: ptr::dangling_mut(),
        len: 7,
    };
    let opts = opts.map_or(ptr::null(), ptr::from_ref);
    // SAFETY: valid slice, options and out pointer.
    let s = unsafe { quire_verify_signatures_json(pdf.as_ptr(), pdf.len(), opts, &raw mut out) };
    if s != QuireStatus::Ok {
        assert!(out.data.is_null() && out.len == 0);
        return (s, String::new());
    }
    (s, String::from_utf8(take(out)).unwrap())
}

fn json(pdf: &[u8], opts: Option<&QuireVerifyOptions>) -> String {
    let (s, json) = run(pdf, opts);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    json
}

#[test]
fn integrity_and_trust() {
    let pdf = sign_file("verify/rsa.pdf");
    let plain = json(&pdf, None);
    assert!(
        plain.contains(r#""field":"Sig1","kind":"signature""#),
        "{plain}"
    );
    assert!(
        plain.contains(r#""integrity":{"status":"intact"}"#),
        "{plain}"
    );
    assert!(plain.contains(r#""trust":{"status":"not-checked","revocation":"not-checked"}"#));
    assert_eq!(json(&pdf, Some(&init())), plain);

    let root = sign_file("ca.pem");
    let roots = [cert(&root)];
    let mut o = init();
    o.roots = roots.as_ptr();
    o.root_count = roots.len();
    o.at = AT;
    o.has_at = true;
    let trusted = json(&pdf, Some(&o));
    assert!(
        trusted.contains(&format!(r#""status":"trusted","checkedAt":{AT}"#)),
        "{trusted}"
    );
    // Before the certificates were valid.
    o.at = 0;
    assert!(json(&pdf, Some(&o)).contains(r#""status":"untrusted","#));
    // Without `has_at`, `at` is not read: the clock is.
    o.has_at = false;
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let now = json(&pdf, Some(&o));
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let checked = now.split(r#""checkedAt":"#).nth(1).unwrap();
    let checked: u64 = checked.split(',').next().unwrap().parse().unwrap();
    assert!((before..=after).contains(&checked), "{checked}");
}

#[test]
fn intermediates_complete_a_path() {
    let pdf = sign_file("verify/intermediate.pdf");
    let root = sign_file("verify/root.pem");
    let intermediate = sign_file("verify/intermediate.pem");
    let (roots, intermediates) = ([cert(&root)], [cert(&intermediate)]);
    let mut o = init();
    o.roots = roots.as_ptr();
    o.root_count = 1;
    o.intermediates = intermediates.as_ptr();
    o.intermediate_count = 1;
    o.at = AT;
    o.has_at = true;
    assert!(json(&pdf, Some(&o)).contains(r#""status":"trusted""#));
}

#[test]
fn password_unsigned_and_older_struct() {
    let pdf = sign_file("verify/encrypted.pdf");
    assert_eq!(run(&pdf, None).0, QuireStatus::Password);
    assert_eq!(last_code().as_deref(), Some("password"));
    let mut o = init();
    o.password = c"user".as_ptr();
    assert!(json(&pdf, Some(&o)).contains(r#""status":"intact""#));
    // A caller whose struct ends after `password` keeps the other defaults,
    // whatever lies beyond it.
    o.struct_size = std::mem::offset_of!(QuireVerifyOptions, roots);
    o.root_count = 9;
    assert!(json(&pdf, Some(&o)).contains(r#""status":"intact""#));

    assert_eq!(json(&fixture("classic.pdf"), None), "[]");
}

#[test]
fn argument_errors() {
    let pdf = sign_file("verify/rsa.pdf");
    let invalid = |o: &QuireVerifyOptions, what: &str| {
        assert_eq!(run(&pdf, Some(o)).0, QuireStatus::InvalidArgument);
        let message = last_message().unwrap();
        assert!(message.contains(what), "{message}");
    };
    let mut o = init();
    o.root_count = 1;
    invalid(&o, "roots is NULL");
    let mut o = init();
    o.intermediate_count = 1;
    invalid(&o, "intermediates is NULL");
    let junk = [cert(b"junk")];
    let mut o = init();
    o.roots = junk.as_ptr();
    o.root_count = 1;
    invalid(&o, "root certificate");
    let empty = [QuireCertBytes {
        data: ptr::null(),
        len: 1,
    }];
    o.roots = empty.as_ptr();
    invalid(&o, "data is NULL");
    let mut o = init();
    o.password = c"\xff".as_ptr();
    invalid(&o, "password is not UTF-8");
    let mut o = init();
    o.struct_size = 1;
    invalid(&o, "struct_size");

    // SAFETY: NULL arguments are checked for.
    let s = unsafe {
        quire_verify_signatures_json(pdf.as_ptr(), pdf.len(), ptr::null(), ptr::null_mut())
    };
    assert_eq!(s, QuireStatus::InvalidArgument);
    let mut out = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_verify_signatures_json(ptr::null(), 1, ptr::null(), &raw mut out) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert_ne!(run(b"not a PDF", None).0, QuireStatus::Ok);
}
