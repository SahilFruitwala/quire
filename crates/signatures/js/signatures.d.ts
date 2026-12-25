/** A certificate: a PEM string (which may hold several), or DER or PEM bytes. */
export type Certificate = string | Uint8Array | ArrayBuffer;

export interface VerifyOptions {
  /** Password for an encrypted document. */
  password?: string;
  /**
   * Trust anchors. Quire ships none: without these, `trust.status` is
   * `"not-checked"`.
   */
  trustedRoots?: Certificate | Certificate[];
  /** Certificates that may complete a path to a root, besides those embedded in the signature. */
  intermediates?: Certificate | Certificate[];
  /**
   * When the certificates must be valid. Default: now. A signature timestamp
   * that is itself intact and trusted takes its place for the signer.
   */
  at?: Date;
}

/** Whether the signed bytes are what was signed. */
export interface Integrity {
  /**
   * - `"intact"`: the byte range is sound, its digest matches and the
   *   signature verifies with the embedded certificate's key. It does **not**
   *   mean the signer is who they say (see `trust`), that the certificate was
   *   valid or unrevoked, or that the file has not changed since (see
   *   `coverage` and `laterChanges`).
   * - `"altered"`: the digest or the signature value does not match.
   * - `"malformed"`: the byte range, contents, CMS or certificate is unusable.
   * - `"unsupported"`: an algorithm, curve or SubFilter that can't be checked.
   */
  status: "intact" | "altered" | "malformed" | "unsupported";
  /** Why it is not intact. */
  problem?: string;
}

/** Whether the signer chains to one of `trustedRoots`. */
export interface Trust {
  /**
   * - `"trusted"`: the certificate chains to a root you supplied and each
   *   certificate on the path was valid at `checkedAt`. It does **not** mean
   *   nothing changed (see `integrity` and `laterChanges`), that no
   *   certificate was revoked (revocation is never checked), or that the
   *   `claims` are true.
   * - `"untrusted"`: it does not; `reason` says why.
   * - `"not-checked"`: no roots were given, or the signature is not intact.
   */
  status: "not-checked" | "trusted" | "untrusted";
  reason?: string;
  /** When the certificates had to be valid. */
  checkedAt?: Date;
  /** Neither CRLs nor OCSP are checked. */
  revocation: "not-checked";
}

/**
 * The certificate the signature verifies with. Its names are only as good as
 * `trust` says.
 */
export interface Signer {
  /** Readable, most specific part first (RFC 4514). */
  subject: string;
  commonName?: string;
  issuer: string;
  /** Hexadecimal. */
  serial: string;
  notBefore: Date;
  notAfter: Date;
  /** SHA-256 fingerprint of the certificate, hexadecimal. */
  sha256: string;
  keyType: "RSA" | "ECDSA" | "unknown";
  keyBits: number;
  /** DER. */
  certificate: Uint8Array;
}

export interface SignatureReport {
  /** Fully qualified field name. */
  field: string;
  kind: "signature" | "document-timestamp";
  /** The signature dictionary's `/SubFilter`. */
  subFilter?: string;
  /** What the signature dictionary says about itself. None of it is verified. */
  claims: {
    name?: string;
    reason?: string;
    location?: string;
    contactInfo?: string;
    /** The `/M` string as written, such as `D:20261112120000Z`. */
    time?: string;
  };
  integrity: Integrity;
  /** SHA-1 as a digest of the document or the attributes, or an RSA key under 2048 bits. */
  weak: boolean;
  digestAlgorithm?: "SHA-1" | "SHA-256" | "SHA-384" | "SHA-512";
  signatureAlgorithm?: "RSA-PKCS1-v1_5" | "RSA-PSS" | "ECDSA-P256" | "ECDSA-P384" | "ECDSA-P521";
  /** Which bytes are signed; absent when `/ByteRange` is unusable. */
  coverage?: {
    /** The byte range ends at the end of the file. */
    wholeFile: boolean;
    /** Where the byte range ends. */
    length: number;
  };
  /** What updates after the signed bytes did to the document. */
  laterChanges: {
    /**
     * The greatest kind of change: `"none"`; `"signatures"` (signatures,
     * document timestamps and validation data); `"form-filling"`;
     * `"annotations"`; `"other"` (anything no rule explains, page content
     * included); `"unknown"` (not compared: the signature isn't intact, a
     * revision needed repair or a limit was reached).
     */
    kind: "none" | "signatures" | "form-filling" | "annotations" | "other" | "unknown";
    /** Whether the certification (DocMDP) and field lock (FieldMDP) rules allow them; absent without such rules. */
    permitted?: boolean;
    /** Fields whose value changed or that were added. */
    fields: string[];
  };
  /** Set when this signature certifies the document (DocMDP): what it allows afterwards. */
  certification?: { allows: "nothing" | "form-filling" | "annotations" };
  /** Absent when no signer certificate could be read. */
  signer?: Signer;
  trust: Trust;
  /** The signature timestamp; absent for a document timestamp. */
  timestamp?: {
    /** The time the token states; absent when the token is unreadable. */
    time?: Date;
    integrity: Integrity;
    trust: Trust;
    signer?: Signer;
  };
  /**
   * A document timestamp's time. It does not extend trust to earlier
   * signatures.
   */
  timestampTime?: Date;
}

export interface Signatures {
  /**
   * Verify every signed signature field of a PDF file, in field order; an
   * unsigned document gives `[]`. It takes the file's bytes, not an open
   * `Pdf`, because signatures cover bytes.
   *
   * There is no single "valid" answer: read `integrity`, `laterChanges` and
   * `trust` separately. A signature that an update removed is not listed.
   *
   * Throws an `Error` named `QuireError` with a `code` (`invalid-argument`,
   * `password`, `syntax`, `limit:*`, …), as the main package does. It is not
   * an `instanceof` the main package's `QuireError`.
   */
  verifySignatures(bytes: Uint8Array | ArrayBuffer, options?: VerifyOptions): SignatureReport[];
}

/**
 * Load the signatures module once (D279). In browsers `input` is where to
 * fetch `quire_signatures_bg.wasm` from (default: next to this module).
 */
export function loadSignatures(input?: string | URL | Request | Response | BufferSource | WebAssembly.Module): Promise<Signatures>;
