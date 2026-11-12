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
