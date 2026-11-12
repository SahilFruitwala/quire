#!/usr/bin/env python3
"""A local RFC 3161 timestamp authority for tests (pyHanko DummyTimeStamper).

Usage: test-tsa.py DIR < request.der > response.der, with DIR holding
tsa.pem, tsa.key and ca.pem (tests/corpus/sign).
"""
import asyncio
import sys

from asn1crypto import tsp
from pyhanko.keys import load_cert_from_pemder, load_private_key_from_pemder
from pyhanko.sign.timestamps import DummyTimeStamper

d = sys.argv[1]
stamper = DummyTimeStamper(
    tsa_cert=load_cert_from_pemder(f"{d}/tsa.pem"),
    tsa_key=load_private_key_from_pemder(f"{d}/tsa.key", None),
    certs_to_embed=[load_cert_from_pemder(f"{d}/ca.pem")],
)
resp = stamper.request_tsa_response(tsp.TimeStampReq.load(sys.stdin.buffer.read()))
if asyncio.iscoroutine(resp):
    resp = asyncio.run(resp)
sys.stdout.buffer.write(resp.dump())
