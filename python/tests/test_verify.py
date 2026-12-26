"""Signature verification (D279)."""

from __future__ import annotations

import datetime
from pathlib import Path

import pytest
import quire

CORPUS = Path(__file__).resolve().parents[2] / "tests" / "corpus"
SIGN = CORPUS / "sign"
UTC = datetime.timezone.utc
AT = datetime.datetime(2027, 1, 1, tzinfo=UTC)


def signed(name: str) -> bytes:
    return (SIGN / "verify" / f"{name}.pdf").read_bytes()


def roots() -> list:
    return [(SIGN / "ca.pem").read_bytes(), (SIGN / "verify" / "root.pem").read_text()]


def only(reports: list) -> dict:
    assert len(reports) == 1
    return reports[0]


def test_integrity_without_roots():
    pdf = signed("rsa")
    r = only(quire.verify_signatures(pdf))
    assert r["field"] == "Sig1"
    assert r["kind"] == "signature"
    assert r["subFilter"] == "ETSI.CAdES.detached"
    assert r["integrity"] == {"status": "intact"}
    assert r["coverage"] == {"wholeFile": True, "length": len(pdf)}
    assert r["laterChanges"] == {"kind": "none", "fields": []}
    assert r["trust"] == {"status": "not-checked", "revocation": "not-checked"}
    assert "valid" not in r
    assert only(quire.verify_signatures(bytearray(pdf))) == r
    assert only(quire.verify_signatures(memoryview(pdf))) == r


def test_trust_times_and_certificate():
    r = only(quire.verify_signatures(signed("rsa"), trusted_roots=roots(), at=AT))
    assert r["trust"]["status"] == "trusted"
    assert r["trust"]["checkedAt"] == AT
    signer = r["signer"]
    assert signer["notBefore"] < AT < signer["notAfter"]
    assert signer["notBefore"].utcoffset() == datetime.timedelta(0)
    assert isinstance(signer["certificate"], bytes) and signer["certificate"][:1] == b"\x30"

    # The same instant in another zone; a fraction of a second is dropped.
    local = AT.astimezone(datetime.timezone(datetime.timedelta(hours=5))).replace(microsecond=9)
    one = (SIGN / "ca.pem").read_bytes()
    r = only(quire.verify_signatures(signed("rsa"), trusted_roots=one, at=local))
    assert r["trust"]["checkedAt"] == AT

    early = datetime.datetime(1990, 1, 1, tzinfo=UTC)
    r = only(quire.verify_signatures(signed("rsa"), trusted_roots=one, at=early))
    assert r["trust"]["status"] == "untrusted" and r["trust"]["reason"]
    r = only(quire.verify_signatures(signed("rsa"), trusted_roots=roots()[1], at=AT))
    assert r["trust"]["status"] == "untrusted"


def test_at_defaults_to_now():
    before = datetime.datetime.now(UTC).replace(microsecond=0)
    r = only(quire.verify_signatures(signed("rsa"), trusted_roots=roots()))
    assert before <= r["trust"]["checkedAt"] <= datetime.datetime.now(UTC)


def test_timestamps():
    r = only(quire.verify_signatures(signed("timestamp"), trusted_roots=roots(), at=AT))
    stamp = r["timestamp"]
    assert stamp["integrity"]["status"] == "intact"
    assert stamp["trust"]["status"] == "trusted" and stamp["trust"]["checkedAt"] == AT
    assert stamp["signer"]["notAfter"] > AT
    assert isinstance(stamp["signer"]["certificate"], bytes)
    assert r["trust"]["checkedAt"] == stamp["time"]

    reports = quire.verify_signatures(signed("doc-timestamp"), trusted_roots=roots(), at=AT)
    doc = next(r for r in reports if r["kind"] == "document-timestamp")
    assert doc["timestampTime"].tzinfo is not None


def test_intermediates_and_password():
    inter = (SIGN / "verify" / "intermediate.pem").read_bytes()
    r = only(quire.verify_signatures(signed("intermediate"), trusted_roots=roots(), intermediates=inter, at=AT))
    assert r["trust"]["status"] == "trusted"

    r = only(quire.verify_signatures(signed("encrypted"), password="user"))
    assert r["integrity"]["status"] == "intact"
    with pytest.raises(quire.QuireError) as e:
        quire.verify_signatures(signed("encrypted"))
    assert e.value.code == "password"


def test_changed_bytes_and_unsigned():
    pdf = bytearray(signed("rsa"))
    at = pdf.index(b"%PDF-1.") + len(b"%PDF-1.")
    pdf[at] = ord("4") if pdf[at] != ord("4") else ord("5")
    r = only(quire.verify_signatures(pdf, trusted_roots=roots()))
    assert r["integrity"]["status"] == "altered"
    assert r["trust"]["status"] == "not-checked"

    assert quire.verify_signatures((CORPUS / "generated" / "classic.pdf").read_bytes()) == []


@pytest.mark.parametrize(
    "kwargs, match",
    [
        ({"at": datetime.datetime(2027, 1, 1)}, "time zone"),
        ({"at": datetime.date(2027, 1, 1)}, "time zone"),
        ({"at": 0}, "time zone"),
        ({"password": b"user"}, "password"),
        ({"trusted_roots": 1}, "trusted_roots"),
        ({"trusted_roots": [None]}, "trusted_roots"),
        ({"intermediates": [1]}, "intermediates"),
        ({"trusted_roots": b"junk"}, "root certificate"),
        ({"intermediates": "junk"}, "intermediate certificate"),
    ],
)
def test_argument_errors(kwargs, match):
    with pytest.raises(quire.QuireError, match=match) as e:
        quire.verify_signatures(signed("rsa"), **kwargs)
    assert e.value.code == "invalid-argument"


def test_data_must_be_bytes():
    for data in ("file.pdf", 5, None):
        with pytest.raises(quire.QuireError, match="data"):
            quire.verify_signatures(data)


def test_times_datetime_cannot_hold_are_clamped():
    assert quire._utc(0) == datetime.datetime(1970, 1, 1, tzinfo=UTC)
    assert quire._utc(-(10**12)) == datetime.datetime.min.replace(tzinfo=UTC)
    assert quire._utc(10**15) == datetime.datetime.max.replace(tzinfo=UTC)
