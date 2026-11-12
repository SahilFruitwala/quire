#!/usr/bin/env python3
"""Validate every signature in PDFs with pyHanko (black box, D38).

Usage: validate-signatures.py CA.pem FILE.pdf... ; prints one JSON line per
signature and exits 1 unless all are intact, valid and trusted (and every
timestamp, when present, is valid and trusted).
"""
import json
import sys

from pyhanko.keys import load_cert_from_pemder
from pyhanko.pdf_utils.reader import PdfFileReader
from pyhanko.sign.validation import validate_pdf_signature
from pyhanko_certvalidator import ValidationContext

vc = ValidationContext(trust_roots=[load_cert_from_pemder(sys.argv[1])])
ok = True
for path in sys.argv[2:]:
    with open(path, "rb") as fh:
        for sig in PdfFileReader(fh).embedded_signatures:
            st = validate_pdf_signature(sig, vc)
            ts = st.timestamp_validity
            row = {
                "file": path, "field": sig.field_name, "intact": st.intact,
                "valid": st.valid, "trusted": st.trusted, "coverage": st.coverage.name,
                "modification": st.modification_level.name if st.modification_level else None,
                "timestamp": None if ts is None else bool(ts.valid and ts.trusted),
            }
            print(json.dumps(row))
            ok = ok and st.intact and st.valid and st.trusted and row["timestamp"] is not False
sys.exit(0 if ok else 1)
