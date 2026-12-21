#!/usr/bin/env python3
"""A local test identity provider for tests/identity.rs (SEC-11).

Writes signed SAML responses that an independent toolchain produced: libxml2's exclusive
canonicalization (`xmllint --exc-c14n`) and OpenSSL's RSA-SHA256 (`openssl dgst -sign`), so the
server's own canonicalization and signature check are tested against another implementation.

Run from this directory: `python3 make-saml.py`. It keeps idp-key.pem and idp-cert.pem when they
exist (delete them to make a new test key), and rewrites every XML fixture.

Fixture time: issued 2027-01-15T10:00:00Z, valid until 10:05:00Z. The tests fix the server's
clock at 10:01:00Z.

For a running server (the Mac evidence script), set SAML_SP to its public URL, SAML_NOW=1 to
issue the responses now, and SAML_OUT to a directory to write them to instead of this one.
"""

import base64
import hashlib
import os
import re
import subprocess
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.environ.get("SAML_OUT", HERE)
SP = os.environ.get("SAML_SP", "https://tangent.example")
ACS = SP + "/auth/saml/acs"
ENTITY = SP + "/auth/saml/metadata"
IDP = "https://idp.acme.test/saml"
ISSUED, BEFORE, AFTER = "2027-01-15T10:00:00Z", "2027-01-15T09:59:00Z", "2027-01-15T10:05:00Z"
if os.environ.get("SAML_NOW"):
    import datetime
    _now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
    _fmt = lambda t: t.strftime("%Y-%m-%dT%H:%M:%SZ")
    ISSUED, BEFORE, AFTER = _fmt(_now), _fmt(_now - datetime.timedelta(minutes=1)), _fmt(_now + datetime.timedelta(minutes=10))

SAMLP = "urn:oasis:names:tc:SAML:2.0:protocol"
SAML = "urn:oasis:names:tc:SAML:2.0:assertion"
DS = "http://www.w3.org/2000/09/xmldsig#"


def run(args, data=None):
    return subprocess.run(args, input=data, capture_output=True, check=True, cwd=HERE).stdout


def ensure_key():
    if not os.path.exists(os.path.join(HERE, "idp-key.pem")):
        run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "idp-key.pem", "-out", "idp-cert.pem",
             "-days", "7300", "-subj", "/CN=Acme Test IdP"])
    run(["openssl", "pkcs8", "-topk8", "-nocrypt", "-in", "idp-key.pem", "-outform", "DER", "-out", "idp-key.pk8"])


def cert_b64():
    pem = open(os.path.join(HERE, "idp-cert.pem")).read()
    return "".join(l for l in pem.splitlines() if not l.startswith("-----"))


def c14n(xml):
    # `xmllint --exc-c14n` keeps comments; the signatures use exclusive canonicalization without
    # them, which is the same as canonicalizing with comments after removing them.
    xml = re.sub(r"<!--.*?-->", "", xml, flags=re.S)
    with tempfile.NamedTemporaryFile("w", suffix=".xml", delete=False) as f:
        f.write(xml)
        path = f.name
    try:
        return run(["xmllint", "--exc-c14n", path])
    finally:
        os.unlink(path)


def sign(data):
    return base64.b64encode(run(["openssl", "dgst", "-sha256", "-sign", "idp-key.pem"], data)).decode()


def signature(ref_id, digest_input):
    digest = base64.b64encode(hashlib.sha256(digest_input).digest()).decode()
    signed_info = (
        f'<ds:SignedInfo xmlns:ds="{DS}">\n'
        f'      <ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/>\n'
        f'      <ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/>\n'
        f'      <ds:Reference URI="#{ref_id}"><ds:Transforms>'
        f'<ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"/>'
        f'<ds:Transform Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/></ds:Transforms>'
        f'<ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/>'
        f'<ds:DigestValue>{digest}</ds:DigestValue></ds:Reference>\n'
        f'    </ds:SignedInfo>'
    )
    value = sign(c14n(signed_info))
    # In the document, ds is declared on Signature; SignedInfo then doesn't redeclare it.
    inner = signed_info.replace(f' xmlns:ds="{DS}"', "", 1)
    return (f'<ds:Signature xmlns:ds="{DS}">\n    {inner}\n    <ds:SignatureValue>\n{value}\n    </ds:SignatureValue>\n'
            f'    <ds:KeyInfo><ds:X509Data><ds:X509Certificate>{cert_b64()}</ds:X509Certificate></ds:X509Data></ds:KeyInfo>\n  </ds:Signature>')


def assertion(aid, email, attrs, in_response_to=None, ns=True, sig=""):
    irt = f' InResponseTo="{in_response_to}"' if in_response_to else ""
    xmlns = f' xmlns:saml="{SAML}"' if ns else ""
    values = "".join(
        f'\n      <saml:Attribute Name="{k}" NameFormat="urn:oasis:names:tc:SAML:2.0:attrname-format:basic"><saml:AttributeValue>{v}</saml:AttributeValue></saml:Attribute>'
        for k, v in attrs)
    return (
        f'<saml:Assertion{xmlns} Version="2.0" ID="{aid}" IssueInstant="{ISSUED}">\n'
        f'    <saml:Issuer>{IDP}</saml:Issuer>{sig}\n'
        f'    <saml:Subject>\n      <saml:NameID Format="urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress">{email}</saml:NameID>\n'
        f'      <saml:SubjectConfirmation Method="urn:oasis:names:tc:SAML:2.0:cm:bearer">'
        f'<saml:SubjectConfirmationData NotOnOrAfter="{AFTER}" Recipient="{ACS}"{irt}/></saml:SubjectConfirmation>\n    </saml:Subject>\n'
        f'    <saml:Conditions NotBefore="{BEFORE}" NotOnOrAfter="{AFTER}">\n      <!-- audience -->\n'
        f'      <saml:AudienceRestriction><saml:Audience>{ENTITY}</saml:Audience></saml:AudienceRestriction>\n    </saml:Conditions>\n'
        f'    <saml:AuthnStatement AuthnInstant="{ISSUED}" SessionIndex="{aid}-s"><saml:AuthnContext>'
        f'<saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef>'
        f'</saml:AuthnContext></saml:AuthnStatement>\n'
        f'    <saml:AttributeStatement>{values}\n    </saml:AttributeStatement>\n'
        f'  </saml:Assertion>'
    )


def response(rid, body, sig=""):
    return (
        f'<samlp:Response xmlns:samlp="{SAMLP}" xmlns:saml="{SAML}" ID="{rid}" Version="2.0" IssueInstant="{ISSUED}" Destination="{ACS}">\n'
        f'  <saml:Issuer>{IDP}</saml:Issuer>{sig}\n'
        f'  <samlp:Status><samlp:StatusCode Value="urn:oasis:names:tc:SAML:2.0:status:Success"/></samlp:Status>\n'
        f'  {body}\n</samlp:Response>\n'
    )


def signed_assertion_response(rid, aid, email, attrs):
    # Digest over the assertion alone, canonicalized standalone (xmlns:saml on itself): exclusive
    # canonicalization gives the same bytes as the assertion inside the response, where the
    # declaration is inherited from samlp:Response.
    digest_input = c14n(assertion(aid, email, attrs, ns=True))
    # No whitespace around the signature: the enveloped transform removes only the element.
    sig = signature(aid, digest_input)
    return response(rid, assertion(aid, email, attrs, ns=False, sig=sig))


def write(name, text):
    os.makedirs(OUT, exist_ok=True)
    with open(os.path.join(OUT, name), "w") as f:
        f.write(text)


def main():
    ensure_key()
    attrs = [("firstName", "Zoë"), ("lastName", "Krämer &amp; Co"), ("avatarUrl", "https://img.acme.test/zoe.png")]
    ok = signed_assertion_response("_resp1", "_assert1", "zoe@acme.test", attrs)
    write("response-signed-assertion.xml", ok)
    # The same signed assertion, but the NameID changed after signing.
    write("response-tampered.xml", ok.replace("zoe@acme.test</saml:NameID>", "mallory@acme.test</saml:NameID>"))
    # A second, different person, for the second identity provider test and JIT name rules.
    write("response-display-name.xml", signed_assertion_response("_resp2", "_assert2", "sam@acme.test", [("displayName", "Sam Rivera")]))
    # The whole response signed (assertion unsigned).
    unsigned = response("_resp3", assertion("_assert3", "ola@acme.test", [("name", "Ola Nordmann")], ns=False))
    sig = signature("_resp3", c14n(unsigned))
    signed = unsigned.replace(f"<saml:Issuer>{IDP}</saml:Issuer>", f"<saml:Issuer>{IDP}</saml:Issuer>{sig}", 1)
    write("response-signed-response.xml", signed)
    # Signature wrapping: an attacker's assertion outside, the signed one hidden in an extension.
    evil = assertion("_evil", "mallory@acme.test", [("name", "Mallory")], ns=False)
    hidden = ok.replace("<saml:Assertion", "<samlp:Extensions><saml:Assertion", 1).replace("</saml:Assertion>", "</saml:Assertion></samlp:Extensions>\n  " + evil, 1)
    write("response-wrapped.xml", hidden)
    write("response-unsigned.xml", response("_resp4", assertion("_assert4", "zoe@acme.test", attrs, ns=False)))
    write("idp-metadata.xml", f'''<?xml version="1.0" encoding="UTF-8"?>
<md:EntityDescriptor xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" entityID="{IDP}">
  <md:IDPSSODescriptor WantAuthnRequestsSigned="false" protocolSupportEnumeration="{SAMLP}">
    <md:KeyDescriptor use="signing"><ds:KeyInfo xmlns:ds="{DS}"><ds:X509Data><ds:X509Certificate>
{cert_b64()}
    </ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>
    <md:NameIDFormat>urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress</md:NameIDFormat>
    <md:SingleSignOnService Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST" Location="https://idp.acme.test/sso/post"/>
    <md:SingleSignOnService Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect" Location="https://idp.acme.test/sso"/>
  </md:IDPSSODescriptor>
</md:EntityDescriptor>
''')


if __name__ == "__main__":
    main()
