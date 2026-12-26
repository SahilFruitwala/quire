#!/usr/bin/env python3
"""Signed PDFs for the verification tests (crates/core/tests/verify.rs).

pyHanko signs most of them, as a black box. The formats it can't write
(adbe.pkcs7.sha1, adbe.x509.rsa_sha1, BER-encoded CMS) are put together here
from RFC 5652 and ISO 32000-2 12.8 with asn1crypto and cryptography.

Signers come from the test PKI in tests/corpus/sign, plus throwaway keys made
here and never stored; the root for those is written to verify/root.pem.

Run again only to change the fixtures (every run makes new keys):
    .tools/venv/bin/python scripts/gen-signature-fixtures.py
Needs pyHanko 0.38.1.
"""
import datetime as dt
import hashlib
import io
import pathlib
import tempfile

from asn1crypto import algos, cms, x509 as asn1x509
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, padding, rsa
from cryptography.x509.oid import NameOID
from pyhanko.keys import load_cert_from_pemder, load_private_key_from_pemder
from pyhanko.pdf_utils import generic
from pyhanko.pdf_utils.incremental_writer import IncrementalPdfFileWriter
from pyhanko.pdf_utils.reader import PdfFileReader
from pyhanko.pdf_utils.writer import copy_into_new_writer
from pyhanko.sign import fields, signers
from pyhanko.sign.signers.pdf_signer import PdfTimeStamper
from pyhanko.sign.timestamps import DummyTimeStamper
from pyhanko.sign.validation.dss import DocumentSecurityStore

ROOT = pathlib.Path(__file__).resolve().parent.parent
PKI = ROOT / "tests/corpus/sign"
OUT = PKI / "verify"
OUT.mkdir(parents=True, exist_ok=True)
TMP = pathlib.Path(tempfile.mkdtemp())
PADES = fields.SigSeedSubFilter.PADES
PKCS7 = fields.SigSeedSubFilter.ADOBE_PKCS7_DETACHED


def save(name, data):
    (OUT / name).write_bytes(data)
    print(f"{name}: {len(data)} bytes")


# ---- certificates ----

def pem(cert):
    return cert.public_bytes(serialization.Encoding.PEM)


def name(cn):
    return x509.Name([
        x509.NameAttribute(NameOID.COUNTRY_NAME, "NL"),
        x509.NameAttribute(NameOID.ORGANIZATION_NAME, "Quire, Test"),
        x509.NameAttribute(NameOID.COMMON_NAME, cn),
    ])


def certificate(cn, key, issuer=None, ca=None, years=(2020, 2060)):
    """A certificate for `key`; `issuer` is (cert, key), self-signed without."""
    subject = name(cn)
    issuer_name, issuer_key = (issuer[0].subject, issuer[1]) if issuer else (subject, key)
    at = lambda y: dt.datetime(y, 1, 1, tzinfo=dt.timezone.utc)
    b = (x509.CertificateBuilder().subject_name(subject).issuer_name(issuer_name)
         .public_key(key.public_key()).serial_number(x509.random_serial_number())
         .not_valid_before(at(years[0])).not_valid_after(at(years[1]))
         .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), False))
    if ca is not None:
        b = b.add_extension(x509.BasicConstraints(ca=ca[0], path_length=ca[1]), True)
    b = b.add_extension(x509.KeyUsage(
        digital_signature=not (ca and ca[0]), content_commitment=not (ca and ca[0]),
        key_encipherment=False, data_encipherment=False, key_agreement=False,
        key_cert_sign=bool(ca and ca[0]), crl_sign=bool(ca and ca[0]),
        encipher_only=False, decipher_only=False), True)
    return b.sign(issuer_key, hashes.SHA256())


def rsa_key(bits=2048):
    return rsa.generate_private_key(public_exponent=65537, key_size=bits)


root_key = rsa_key()
root = certificate("Quire Verify Root", root_key, ca=(True, None))
save("root.pem", pem(root))
inter_key = rsa_key()
inter = certificate("Quire Verify Intermediate", inter_key, (root, root_key), ca=(True, 0))
save("intermediate.pem", pem(inter))
# Says it is no CA, yet signs a certificate.
rogue_key = rsa_key()
rogue = certificate("Not A CA", rogue_key, (root, root_key), ca=(False, None))


def impostor():
    """rsa.pem with another key: the same names, serial and length."""
    real = x509.load_pem_x509_certificate((PKI / "rsa.pem").read_bytes())
    key = rsa_key()
    b = (x509.CertificateBuilder().subject_name(real.subject).issuer_name(real.issuer)
         .public_key(key.public_key()).serial_number(real.serial_number)
         .not_valid_before(real.not_valid_before_utc).not_valid_after(real.not_valid_after_utc))
    for e in real.extensions:
        b = b.add_extension(e.value, e.critical)
    fake = b.sign(rsa_key(), hashes.SHA256()).public_bytes(serialization.Encoding.DER)
    assert len(fake) == len(real.public_bytes(serialization.Encoding.DER))
    save("impostor.der", fake)


impostor()


def signer(cn, key, issuer, chain, prefer_pss=False, years=(2020, 2060)):
    cert = certificate(cn, key, issuer, years=years)
    files = [TMP / f"{cn}.key", TMP / f"{cn}.pem"]
    files[0].write_bytes(key.private_bytes(
        serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption()))
    files[1].write_bytes(pem(cert))
    chain_files = []
    for i, c in enumerate(chain):
        chain_files.append(TMP / f"{cn}-{i}.pem")
        chain_files[-1].write_bytes(pem(c))
    return signers.SimpleSigner.load(str(files[0]), str(files[1]),
                                     [str(f) for f in chain_files], prefer_pss=prefer_pss)


def pki_signer(who, **kw):
    return signers.SimpleSigner.load(str(PKI / f"{who}.key"), str(PKI / f"{who}.pem"),
                                     [str(PKI / "ca.pem")], **kw)


RSA = pki_signer("rsa")
EC = pki_signer("ec")


def tsa():
    return DummyTimeStamper(
        tsa_cert=load_cert_from_pemder(str(PKI / "tsa.pem")),
        tsa_key=load_private_key_from_pemder(str(PKI / "tsa.key"), None),
        certs_to_embed=[load_cert_from_pemder(str(PKI / "ca.pem"))],
    )


# ---- the document to sign ----

def pdf(objects, trailer=b"/Root 1 0 R"):
    out = io.BytesIO()
    out.write(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for num, body in sorted(objects.items()):
        offsets[num] = out.tell()
        out.write(b"%d 0 obj\n%s\nendobj\n" % (num, body))
    at = out.tell()
    size = max(objects) + 1
    out.write(b"xref\n0 %d\n0000000000 65535 f \n" % size)
    for num in range(1, size):
        out.write(b"%010d 00000 n \n" % offsets[num])
    out.write(b"trailer\n<< /Size %d %s >>\nstartxref\n%d\n%%%%EOF\n" % (size, trailer, at))
    return out.getvalue()


def stream(data, extra=b""):
    return b"<< %s/Length %d >>\nstream\n%s\nendstream" % (extra, len(data), data)


def appearance(text):
    return stream(b"BT /Helv 10 Tf 2 6 Td (%s) Tj ET" % text,
                  b"/Type /XObject /Subtype /Form /BBox [0 0 180 20] "
                  b"/Resources << /Font << /Helv 8 0 R >> >> ")


def field(title, value, y, ap):
    return (b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (%s) /V (%s) /F 4 /P 3 0 R "
            b"/Rect [20 %d 200 %d] /DA (/Helv 10 Tf 0 g) /AP << /N %d 0 R >> >>"
            % (title, value, y, y + 20, ap))


BASE = pdf({
    1: b"<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>",
    2: b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    3: b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R "
       b"/Resources << /Font << /F1 8 0 R >> >> /Annots [6 0 R 7 0 R] >>",
    4: stream(b"BT /F1 14 Tf 20 170 Td (Original page text) Tj ET"),
    5: b"<< /Fields [6 0 R 7 0 R] /DR << /Font << /Helv 8 0 R >> >> /DA (/Helv 0 Tf 0 g) >>",
    6: field(b"Name", b"Alice", 100, 9),
    7: field(b"Notes", b"None", 60, 10),
    8: b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    9: appearance(b"Alice"),
    10: appearance(b"None"),
})
save("base.pdf", BASE)


def sign(data, who, subfilter=PADES, field_name="Sig1", spec=None, password=None,
         timestamper=None, reserve=None, **meta):
    w = IncrementalPdfFileWriter(io.BytesIO(data), strict=False)
    if password:
        w.encrypt(password)
    md = meta.pop("md_algorithm", "sha256")
    out = signers.sign_pdf(
        w, signers.PdfSignatureMetadata(field_name=field_name, md_algorithm=md,
                                        subfilter=subfilter, **meta),
        signer=who, timestamper=timestamper, new_field_spec=spec, bytes_reserved=reserve)
    return out.getvalue()


save("rsa.pdf", sign(BASE, RSA, reason="Approved", location="Utrecht", name="R. Signer",
                     contact_info="signer@example.test"))
save("pss.pdf", sign(BASE, pki_signer("rsa", prefer_pss=True)))
save("p256.pdf", sign(BASE, EC))
save("p384.pdf", sign(BASE, signer("P384 Signer", ec.generate_private_key(ec.SECP384R1()),
                                   (root, root_key), [root]), md_algorithm="sha384"))
save("p521.pdf", sign(BASE, signer("P521 Signer", ec.generate_private_key(ec.SECP521R1()),
                                   (root, root_key), [root]), md_algorithm="sha512"))
save("rsa1024.pdf", sign(BASE, signer("Small Signer", rsa_key(1024), (root, root_key), [root])))
pkcs7 = sign(BASE, RSA, PKCS7, reserve=8192)
save("pkcs7.pdf", pkcs7)
save("timestamp.pdf", sign(BASE, RSA, timestamper=tsa()))
save("intermediate.pdf", sign(BASE, signer("Deep Signer", rsa_key(), (inter, inter_key),
                                           [inter, root])))
save("non-ca.pdf", sign(BASE, signer("Rogue Signer", rsa_key(), (rogue, rogue_key),
                                     [rogue, root])))
save("expired.pdf", sign(BASE, signer("Expired Signer", rsa_key(), (root, root_key), [root],
                                      years=(2020, 2021))))

two = sign(sign(BASE, RSA), EC, field_name="Sig2")
save("two.pdf", two)


def add_ltv(data):
    """A DSS and a document timestamp, as PAdES B-LTA adds them."""
    buf = io.BytesIO(data)
    buf.seek(0, io.SEEK_END)
    DocumentSecurityStore.add_dss(buf, None, certs=[load_cert_from_pemder(str(PKI / f"{n}.pem"))
                                                    for n in ("ca", "rsa", "tsa")])
    w = IncrementalPdfFileWriter(io.BytesIO(buf.getvalue()), strict=False)
    return PdfTimeStamper(tsa(), field_name="DocTime").timestamp_pdf(w, "sha256").getvalue()


save("doc-timestamp.pdf", add_ltv(sign(BASE, RSA)))

for level, perm in ((1, fields.MDPPerm.NO_CHANGES), (2, fields.MDPPerm.FILL_FORMS),
                    (3, fields.MDPPerm.ANNOTATE)):
    certified = sign(BASE, RSA, certify=True, docmdp_permissions=perm)
    save(f"certified-p{level}.pdf", certified)
    if level == 1:
        save("certified-p1-ltv.pdf", add_ltv(certified))
    if level == 2:
        save("certified-p2-signed.pdf", sign(certified, EC, field_name="Sig2"))


def fill(data, num, value):
    """pyHanko changes a text field's value and appearance."""
    w = IncrementalPdfFileWriter(io.BytesIO(data), strict=False)
    ref = generic.Reference(num, 0, w.prev)
    widget = ref.get_object()
    widget["/V"] = generic.TextStringObject(value)
    ap = generic.StreamObject(
        {generic.pdf_name("/Type"): generic.pdf_name("/XObject"),
         generic.pdf_name("/Subtype"): generic.pdf_name("/Form"),
         generic.pdf_name("/BBox"): generic.ArrayObject(map(generic.NumberObject, (0, 0, 180, 20)))},
        stream_data=b"BT ET")
    widget["/AP"] = generic.DictionaryObject({generic.pdf_name("/N"): w.add_object(ap)})
    w.mark_update(ref)
    out = io.BytesIO()
    w.write(out)
    return out.getvalue()


locked = sign(BASE, RSA, field_name="Lock", spec=fields.SigFieldSpec(
    "Lock", field_mdp_spec=fields.FieldMDPSpec(fields.FieldMDPAction.INCLUDE, fields=["Name"])))
save("fieldmdp.pdf", locked)
save("fieldmdp-locked-filled.pdf", fill(locked, 6, "Mallory"))
save("fieldmdp-other-filled.pdf", fill(locked, 7, "Later note"))


def encrypted():
    w = copy_into_new_writer(PdfFileReader(io.BytesIO(BASE)))
    w.encrypt("owner", "user")
    out = io.BytesIO()
    w.write(out)
    return sign(out.getvalue(), RSA, password="user")


save("encrypted.pdf", encrypted())


# ---- formats pyHanko doesn't write ----

def append(data, objects):
    """An incremental update with a classic table."""
    reader = PdfFileReader(io.BytesIO(data), strict=False)
    size = max(int(reader.trailer["/Size"]), max(objects) + 1)
    prev = int(data[data.rindex(b"startxref") + 9:].split()[0])
    out = io.BytesIO()
    out.write(data)
    offsets = {}
    for num, body in sorted(objects.items()):
        offsets[num] = out.tell()
        out.write(b"%d 0 obj\n%s\nendobj\n" % (num, body))
    at = out.tell()
    out.write(b"xref\n")
    for num in sorted(objects):
        out.write(b"%d 1\n%010d 00000 n \n" % (num, offsets[num]))
    out.write(b"trailer\n<< /Size %d /Root 1 0 R /Prev %d >>\nstartxref\n%d\n%%%%EOF\n"
              % (size, prev, at))
    return out.getvalue()


def sign_by_hand(subfilter, extra, make_contents, reserve=4096):
    """Append a signature field and dictionary to BASE; `make_contents` gets
    the covered bytes."""
    holder = b"<" + b"0" * (2 * reserve) + b">"
    ranges = b"[0 0000000000 0000000000 0000000000]"
    data = append(BASE, {
        3: b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R "
           b"/Resources << /Font << /F1 8 0 R >> >> /Annots [6 0 R 7 0 R 12 0 R] >>",
        5: b"<< /Fields [6 0 R 7 0 R 12 0 R] /DR << /Font << /Helv 8 0 R >> >> "
           b"/DA (/Helv 0 Tf 0 g) /SigFlags 3 >>",
        11: b"<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /%s %s/ByteRange %s /Contents %s >>"
            % (subfilter, extra, ranges, holder),
        12: b"<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig1) /V 11 0 R /F 132 /P 3 0 R "
            b"/Rect [0 0 0 0] >>",
    })
    start = data.index(holder)
    end = start + len(holder)
    real = b"[0 %010d %010d %010d]" % (start, end, len(data) - end)
    data = data.replace(ranges, real)
    blob = make_contents(data[:start] + data[end:])
    assert len(blob) <= reserve
    return data[:start] + b"<" + blob.hex().upper().encode().ljust(2 * reserve, b"0") + b">" + data[end:]


def pki_key(who):
    return serialization.load_pem_private_key((PKI / f"{who}.key").read_bytes(), None)


def der_cert(path):
    cert = x509.load_pem_x509_certificate(path.read_bytes())
    return cert.public_bytes(serialization.Encoding.DER)


def pkcs7_sha1(covered):
    content = hashlib.sha1(covered).digest()
    certs = [asn1x509.Certificate.load(der_cert(PKI / f"{n}.pem")) for n in ("rsa", "ca")]
    attrs = cms.CMSAttributes([
        cms.CMSAttribute({"type": "content_type", "values": ["data"]}),
        cms.CMSAttribute({"type": "message_digest", "values": [hashlib.sha1(content).digest()]}),
    ])
    signature = pki_key("rsa").sign(attrs.dump(), padding.PKCS1v15(), hashes.SHA1())
    sha1 = algos.DigestAlgorithm({"algorithm": "sha1"})
    info = cms.SignerInfo({
        "version": "v1",
        "sid": cms.SignerIdentifier({"issuer_and_serial_number": cms.IssuerAndSerialNumber(
            {"issuer": certs[0].issuer, "serial_number": certs[0].serial_number})}),
        "digest_algorithm": sha1,
        "signed_attrs": attrs,
        "signature_algorithm": algos.SignedDigestAlgorithm({"algorithm": "sha1_rsa"}),
        "signature": signature,
    })
    return cms.ContentInfo({"content_type": "signed_data", "content": cms.SignedData({
        "version": "v1",
        "digest_algorithms": [sha1],
        "encap_content_info": {"content_type": "data", "content": content},
        "certificates": certs,
        "signer_infos": [info],
    })}).dump()


save("pkcs7-sha1.pdf", sign_by_hand(b"adbe.pkcs7.sha1", b"", pkcs7_sha1))


def tlv(tag, content):
    n = len(content)
    if n < 0x80:
        length = bytes([n])
    else:
        raw = n.to_bytes((n.bit_length() + 7) // 8, "big")
        length = bytes([0x80 | len(raw)]) + raw
    return bytes([tag]) + length + content


certs_hex = b" ".join(b"<%s>" % der_cert(PKI / f"{n}.pem").hex().encode() for n in ("rsa", "ca"))
save("x509-rsa-sha1.pdf",
     sign_by_hand(b"adbe.x509.rsa_sha1", b"/Cert [%s] " % certs_hex,
                  lambda covered: tlv(0x04, pki_key("rsa").sign(
                      covered, padding.PKCS1v15(), hashes.SHA1()))))


# ---- BER ----

def children(data):
    """(tag, content, whole) of each element of definite-length `data`."""
    at = 0
    while at < len(data):
        tag, first = data[at], data[at + 1]
        head, n = 2, first
        if first >= 0x80:
            head = 2 + (first & 0x7F)
            n = int.from_bytes(data[at + 2:at + head], "big")
        yield tag, data[at + head:at + head + n], data[at:at + head + n]
        at += head + n


def indefinite(tag, parts):
    return bytes([tag, 0x80]) + b"".join(parts) + b"\x00\x00"


def to_ber(blob):
    """The same SignedData with indefinite lengths and a chunked signature."""
    ((_, ci, _),) = children(blob)
    (_, _, oid), (_, wrapped, _) = children(ci)
    ((_, sd, _),) = children(wrapped)
    version, digests, encap, certs, infos = children(sd)
    ((_, info, _),) = children(infos[1])
    parts = []
    for tag, content, whole in children(info):
        if tag == 0x04:
            half = len(content) // 2
            whole = indefinite(0x24, [tlv(0x04, content[:half]), tlv(0x04, content[half:])])
        parts.append(whole)
    encap_ber = indefinite(0x30, [w for _, _, w in children(encap[1])])
    certs_ber = indefinite(0xA0, [w for _, _, w in children(certs[1])])
    sd_ber = indefinite(0x30, [
        version[2], digests[2], encap_ber, certs_ber,
        indefinite(0x31, [indefinite(0x30, parts)])])
    return indefinite(0x30, [oid, indefinite(0xA0, [sd_ber])])


def berify(data):
    start = data.rindex(b"/Contents <") + len(b"/Contents <")
    end = data.index(b">", start)
    der = bytes.fromhex(data[start:end].decode())
    ((_, _, whole), *_) = children(der[:4 + int.from_bytes(der[2:4], "big")])
    ber = to_ber(whole).hex().encode()
    assert len(ber) <= end - start
    return data[:start] + ber.ljust(end - start, b"0") + data[end:]


save("ber.pdf", berify(pkcs7))
