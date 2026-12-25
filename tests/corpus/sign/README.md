# Signing test PKI (test only)

Throwaway keys and certificates for signing tests (D38). **Never trust these.**

- `ca.pem`: self-signed root, "Quire Test CA"
- `rsa.pem` / `rsa.key`: RSA-2048 signer issued by the CA (PKCS#8 key)
- `ec.pem` / `ec.key`: ECDSA P-256 signer issued by the CA
- `tsa.pem` / `tsa.key`: timestamping certificate (EKU timeStamping)
- `empty-sig-field.pdf`: `classic.pdf` with an empty signature field `Approval`
  (added by pyHanko, as an incremental update)
- `ts-request.der` / `ts-response.der`: the RFC 3161 request Quire makes for
  the fixed signature in `crates/core/tests/sign.rs`, and a response to it
  from pyHanko's `DummyTimeStamper` with `tsa.pem`

Regenerate with openssl (see the D38 entry in `docs/DECISIONS.md`).

## `verify/`: signature verification fixtures

Used by `crates/core/tests/verify.rs`; the script says how each is made.
Written by `scripts/gen-signature-fixtures.py` (pyHanko 0.38.1). The signers
are the keys above and throwaway keys that are not kept, under `root.pem`
(2020 to 2060). Run the script again only to change the fixtures: every run
makes new keys.

- `root.pem`, `intermediate.pem`: the throwaway root and its intermediate
- `impostor.der`: `rsa.pem`'s names and serial with another key
- `base.pdf`: the unsigned form all others start from
- `rsa`, `pss`, `p256`, `p384`, `p521`, `rsa1024`: one PAdES signature
- `pkcs7`, `pkcs7-sha1`, `x509-rsa-sha1`, `ber`: the older SubFilters and
  BER-encoded CMS (the last three are put together by the script)
- `timestamp`, `doc-timestamp`: a signature timestamp; DSS and a document
  timestamp after a signature
- `intermediate`, `non-ca`, `expired`: certificate paths
- `two`, `encrypted` (passwords `user` / `owner`)
- `certified-p1`/`p2`/`p3`, `-ltv`, `-signed`: DocMDP, and allowed updates
- `fieldmdp`, `-locked-filled`, `-other-filled`: a FieldMDP lock on `Name`
