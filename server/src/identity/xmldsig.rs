//! XML signatures for SAML (identity/saml.rs): exclusive XML canonicalization, enveloped
//! signature checks and the public key of an X.509 certificate.
//!
//! Only what identity providers send is accepted, and nothing else:
//!
//! - Canonicalization: exclusive XML canonicalization 1.0 (with or without comments), with an
//!   optional `InclusiveNamespaces PrefixList`.
//! - One `Reference` per signature, to the element that holds the signature (`URI="#ID"`), with
//!   exactly the transforms enveloped-signature then exclusive canonicalization.
//! - RSA PKCS#1 v1.5 with SHA-256 or SHA-512, digests SHA-256 or SHA-512. SHA-1 is refused.
//! - The key comes from the certificates the admin configured for the identity provider, never
//!   from the `KeyInfo` in the message.
//!
//! The XML is parsed by roxmltree, which refuses DTDs (so no entity expansion) and keeps byte
//! positions, used here to read each element's and attribute's prefix as written.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use roxmltree::{Document, Node, NodeId, NodeType, ParsingOptions};
use sha2::{Digest, Sha256, Sha512};

pub const DSIG: &str = "http://www.w3.org/2000/09/xmldsig#";
pub const EXC_C14N: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
pub const EXC_C14N_COMMENTS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#WithComments";
pub const ENVELOPED: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
pub const RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
pub const RSA_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512";
pub const SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";
pub const SHA512: &str = "http://www.w3.org/2001/04/xmlenc#sha512";

/// Parse XML from an outside party: no DTD, a bounded number of nodes.
pub fn parse(text: &str) -> Result<Document<'_>, String> {
    let opt = ParsingOptions { allow_dtd: false, nodes_limit: 100_000 };
    Document::parse_with_options(text, opt).map_err(|e| format!("the XML could not be read ({e})"))
}

/// The element's qualified name as written (`saml:Assertion`).
fn qname<'a>(text: &'a str, node: Node<'_, '_>) -> &'a str {
    let start = node.range().start + 1;
    let rest = &text[start.min(text.len())..];
    let end = rest.find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(rest.len());
    &rest[..end]
}

fn prefix_of(qname: &str) -> &str {
    qname.split_once(':').map(|(p, _)| p).unwrap_or("")
}

fn ns_uri<'a>(node: Node<'a, '_>, prefix: &str) -> Option<String> {
    node.namespaces().find(|n| n.name().unwrap_or("") == prefix).map(|n| n.uri().to_string())
}

fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

/// Exclusive XML canonicalization 1.0 of `apex` and its descendants, leaving out `exclude`
/// (the enveloped signature) and its subtree. `inclusive` is the `PrefixList` (`#default` for
/// the default namespace).
pub fn exc_c14n(text: &str, apex: Node<'_, '_>, exclude: Option<NodeId>, inclusive: &[String], comments: bool) -> String {
    let mut out = String::new();
    let rendered: Vec<(String, String)> = vec![];
    element(text, apex, exclude, inclusive, comments, &rendered, &mut out);
    out
}

fn element(text: &str, e: Node<'_, '_>, exclude: Option<NodeId>, inclusive: &[String], comments: bool, rendered: &[(String, String)], out: &mut String) {
    let name = qname(text, e);
    // Prefixes this element visibly uses, plus the inclusive list.
    let mut wanted: Vec<String> = vec![prefix_of(name).to_string()];
    let attr_names: Vec<&str> = e.attributes().map(|a| text.get(a.range_qname()).unwrap_or(a.name())).collect();
    for q in &attr_names {
        if q.contains(':') {
            wanted.push(prefix_of(q).to_string());
        }
    }
    for p in inclusive {
        let p = if p == "#default" { String::new() } else { p.clone() };
        if ns_uri(e, &p).is_some() || p.is_empty() {
            wanted.push(p);
        }
    }
    wanted.retain(|p| p != "xml" && p != "xmlns");
    wanted.sort();
    wanted.dedup();
    let current = |p: &str| rendered.iter().rev().find(|(k, _)| k == p).map(|(_, v)| v.as_str());
    let mut decls: Vec<(String, String)> = vec![];
    for p in wanted {
        let uri = ns_uri(e, &p).unwrap_or_default();
        let before = current(&p);
        if p.is_empty() {
            // The default namespace: render a change, and `xmlns=""` only to undo one an output
            // ancestor rendered.
            if before.unwrap_or("") == uri {
                continue;
            }
        } else if uri.is_empty() || before == Some(uri.as_str()) {
            continue;
        }
        decls.push((p, uri));
    }
    out.push('<');
    out.push_str(name);
    for (p, uri) in &decls {
        if p.is_empty() {
            out.push_str(" xmlns=\"");
        } else {
            out.push_str(" xmlns:");
            out.push_str(p);
            out.push_str("=\"");
        }
        escape_attr(uri, out);
        out.push('"');
    }
    let mut sorted: Vec<(String, String, String, String)> =
        e.attributes().map(|a| (a.namespace().unwrap_or("").to_string(), a.name().to_string(), text.get(a.range_qname()).unwrap_or(a.name()).to_string(), a.value().to_string())).collect();
    sorted.sort_by(|a, b| (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str())));
    for (_, _, q, v) in &sorted {
        out.push(' ');
        out.push_str(q);
        out.push_str("=\"");
        escape_attr(v, out);
        out.push('"');
    }
    out.push('>');
    let mut inner: Vec<(String, String)> = rendered.to_vec();
    inner.extend(decls);
    for child in e.children() {
        if Some(child.id()) == exclude {
            continue;
        }
        match child.node_type() {
            NodeType::Element => element(text, child, exclude, inclusive, comments, &inner, out),
            NodeType::Text => escape_text(child.text().unwrap_or(""), out),
            NodeType::Comment if comments => {
                out.push_str("<!--");
                out.push_str(child.text().unwrap_or(""));
                out.push_str("-->");
            }
            NodeType::PI => {
                if let Some(pi) = child.pi() {
                    out.push_str("<?");
                    out.push_str(pi.target);
                    if let Some(v) = pi.value.filter(|v| !v.is_empty()) {
                        out.push(' ');
                        out.push_str(v);
                    }
                    out.push_str("?>");
                }
            }
            _ => {}
        }
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// The first child element with this namespace and local name.
pub fn child<'a, 'i>(node: Node<'a, 'i>, ns: &str, local: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|c| c.is_element() && c.tag_name().namespace() == Some(ns) && c.tag_name().name() == local)
}

pub fn children<'a, 'i>(node: Node<'a, 'i>, ns: &'a str, local: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    node.children().filter(move |c| c.is_element() && c.tag_name().namespace() == Some(ns) && c.tag_name().name() == local)
}

/// An element's own text, trimmed.
pub fn text_of(node: Node<'_, '_>) -> String {
    node.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect::<String>().trim().to_string()
}

fn b64(s: &str) -> Result<Vec<u8>, String> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD.decode(clean).map_err(|_| "a signature value is not base64".to_string())
}

fn prefix_list(node: Option<Node<'_, '_>>) -> Vec<String> {
    node.and_then(|n| n.children().find(|c| c.is_element() && c.tag_name().name() == "InclusiveNamespaces"))
        .and_then(|n| n.attribute("PrefixList"))
        .map(|l| l.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

/// The `ID` of an element (SAML's `ID`, or `Id`/`id` some signers use).
pub fn id_of<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attribute("ID").or_else(|| node.attribute("Id")).or_else(|| node.attribute("id"))
}

/// Check the enveloped signature that is a direct child of `signed`, against `keys` (RSA public
/// keys, DER `RSAPublicKey`). The signature must cover `signed` itself, by an `ID` that no
/// other element in the document carries.
pub fn verify_enveloped(text: &str, doc: &Document<'_>, signed: Node<'_, '_>, keys: &[Vec<u8>]) -> Result<(), String> {
    let sigs: Vec<Node> = children(signed, DSIG, "Signature").collect();
    let [sig] = sigs.as_slice() else { return Err("expected exactly one signature on the signed element".into()) };
    let id = id_of(signed).ok_or("the signed element has no ID")?;
    let same_id = doc.descendants().filter(|n| n.is_element() && id_of(*n) == Some(id)).count();
    if same_id != 1 {
        return Err("more than one element carries the signed ID".into());
    }
    let info = child(*sig, DSIG, "SignedInfo").ok_or("the signature has no SignedInfo")?;
    let c14n = child(info, DSIG, "CanonicalizationMethod").ok_or("the signature names no canonicalization")?;
    let c14n_comments = match c14n.attribute("Algorithm") {
        Some(EXC_C14N) => false,
        Some(EXC_C14N_COMMENTS) => true,
        other => return Err(format!("canonicalization {} is not supported; use exclusive canonicalization", other.unwrap_or("(none)"))),
    };
    let method = child(info, DSIG, "SignatureMethod").and_then(|m| m.attribute("Algorithm")).unwrap_or("");
    let alg: &'static ring::signature::RsaParameters = match method {
        RSA_SHA256 => &ring::signature::RSA_PKCS1_2048_8192_SHA256,
        RSA_SHA512 => &ring::signature::RSA_PKCS1_2048_8192_SHA512,
        other => return Err(format!("signature method {other} is not supported; sign with RSA-SHA256")),
    };
    let refs: Vec<Node> = children(info, DSIG, "Reference").collect();
    let [reference] = refs.as_slice() else { return Err("expected exactly one signed reference".into()) };
    if reference.attribute("URI") != Some(&format!("#{id}")) {
        return Err("the signature does not cover the signed element".into());
    }
    let transforms: Vec<Node> = child(*reference, DSIG, "Transforms").map(|t| children(t, DSIG, "Transform").collect()).unwrap_or_default();
    let algs: Vec<&str> = transforms.iter().map(|t| t.attribute("Algorithm").unwrap_or("")).collect();
    let ref_comments = match algs.as_slice() {
        [ENVELOPED, EXC_C14N] => false,
        [ENVELOPED, EXC_C14N_COMMENTS] => true,
        _ => return Err("the reference's transforms must be enveloped-signature then exclusive canonicalization".into()),
    };
    let digest_alg = child(*reference, DSIG, "DigestMethod").and_then(|m| m.attribute("Algorithm")).unwrap_or("");
    let expected = b64(&child(*reference, DSIG, "DigestValue").map(text_of).unwrap_or_default())?;
    let canon = exc_c14n(text, signed, Some(sig.id()), &prefix_list(transforms.get(1).copied()), ref_comments);
    let actual: Vec<u8> = match digest_alg {
        SHA256 => Sha256::digest(canon.as_bytes()).to_vec(),
        SHA512 => Sha512::digest(canon.as_bytes()).to_vec(),
        other => return Err(format!("digest method {other} is not supported; use SHA-256")),
    };
    if actual != expected {
        return Err("the signed content was changed after signing".into());
    }
    let signed_info = exc_c14n(text, info, None, &prefix_list(Some(c14n)), c14n_comments);
    let value = b64(&child(*sig, DSIG, "SignatureValue").map(text_of).unwrap_or_default())?;
    for key in keys {
        if ring::signature::UnparsedPublicKey::new(alg, key).verify(signed_info.as_bytes(), &value).is_ok() {
            return Ok(());
        }
    }
    Err("the signature does not verify with the identity provider's certificate".into())
}

// ---- certificates ----------------------------------------------------------------------------

/// DER bytes of a certificate given as PEM or bare base64 (as in SAML metadata).
pub fn cert_der(text: &str) -> Result<Vec<u8>, String> {
    let body: String = text.lines().filter(|l| !l.trim_start().starts_with("-----")).collect::<String>().chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD.decode(body).map_err(|_| "the certificate is not PEM or base64".to_string())
}

/// One DER element: (tag, contents, rest).
fn der(input: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let bad = || "the certificate is not valid DER".to_string();
    let (&tag, rest) = input.split_first().ok_or_else(bad)?;
    let (&first, rest) = rest.split_first().ok_or_else(bad)?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return Err(bad());
        }
        (rest[..n].iter().fold(0usize, |a, b| (a << 8) | *b as usize), &rest[n..])
    };
    if rest.len() < len {
        return Err(bad());
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

/// What Tangent reads from a certificate: its RSA key, SHA-256 fingerprint and expiry.
#[derive(Clone, Debug)]
pub struct CertInfo {
    pub rsa_public_key: Vec<u8>,
    pub sha256: String,
    pub not_after: String,
}

const RSA_ENCRYPTION: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];

/// Read an X.509 certificate's RSA public key (`RSAPublicKey` DER, what ring takes).
pub fn cert_info(der_bytes: &[u8]) -> Result<CertInfo, String> {
    let (_, cert, _) = der(der_bytes)?;
    let (_, tbs, _) = der(cert)?;
    let mut rest = tbs;
    let (tag, _, r) = der(rest)?;
    if tag == 0xA0 {
        rest = r; // [0] version
    }
    let (_, _, r) = der(rest)?; // serialNumber
    let (_, _, r) = der(r)?; // signature algorithm
    let (_, _, r) = der(r)?; // issuer
    let (_, validity, r) = der(r)?;
    let (_, _, r) = der(r)?; // subject
    let (_, spki, _) = der(r)?;
    let (_, alg, after_alg) = der(spki)?;
    let (_, oid, _) = der(alg)?;
    if oid != RSA_ENCRYPTION {
        return Err("only RSA signing certificates are supported".into());
    }
    let (tag, bits, _) = der(after_alg)?;
    if tag != 0x03 || bits.first() != Some(&0) {
        return Err("the certificate's key is not a bit string".into());
    }
    let (_, _, v) = der(validity)?;
    let (_, not_after, _) = der(v)?;
    let raw = String::from_utf8_lossy(not_after).to_string();
    // The fixed-width slicing below is safe only on ASCII.
    if !raw.is_ascii() {
        return Err("the certificate's expiry date is not readable".into());
    }
    // UTCTime YYMMDDHHMMSSZ or GeneralizedTime YYYYMMDDHHMMSSZ.
    let full = if raw.len() == 13 { format!("{}{raw}", if raw[..2].parse::<u32>().unwrap_or(0) >= 50 { "19" } else { "20" }) } else { raw };
    let not_after = if full.len() >= 14 { format!("{}-{}-{}T{}:{}:{}Z", &full[0..4], &full[4..6], &full[6..8], &full[8..10], &full[10..12], &full[12..14]) } else { full };
    let sha256 = Sha256::digest(der_bytes).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":");
    Ok(CertInfo { rsa_public_key: bits[1..].to_vec(), sha256, not_after })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c14n_doc(xml: &str, path: &[&str]) -> String {
        let doc = parse(xml).unwrap();
        let mut node = doc.root_element();
        for p in path {
            node = node.children().find(|c| c.is_element() && c.tag_name().name() == *p).unwrap();
        }
        exc_c14n(xml, node, None, &[], false)
    }

    /// W3C Exclusive XML Canonicalization 1.0, section 2.2: the same subtree in two contexts
    /// canonicalizes the same way (inclusive c14n would differ).
    #[test]
    fn exclusive_canonicalization_ignores_unused_ancestor_namespaces() {
        let a = r#"<n0:local xmlns:n0="foo:bar" xmlns:n3="ftp://example.org"><n1:elem2 xmlns:n1="http://example.net" xml:lang="en"><n3:stuff xmlns:n3="ftp://example.org"/></n1:elem2></n0:local>"#;
        let b = r#"<n2:pdu xmlns:n1="http://example.com" xmlns:n2="http://foo.example" xml:lang="fr" xml:space="retain"><n1:elem2 xmlns:n1="http://example.net" xml:lang="en"><n3:stuff xmlns:n3="ftp://example.org"/></n1:elem2></n2:pdu>"#;
        let want = r#"<n1:elem2 xmlns:n1="http://example.net" xml:lang="en"><n3:stuff xmlns:n3="ftp://example.org"></n3:stuff></n1:elem2>"#;
        assert_eq!(c14n_doc(a, &["elem2"]), want);
        assert_eq!(c14n_doc(b, &["elem2"]), want);
    }

    #[test]
    fn canonical_form_sorts_attributes_and_escapes() {
        let xml = "<r xmlns=\"urn:d\" xmlns:b=\"urn:b\" xmlns:a=\"urn:a\" z=\"1\" b:y=\"2\" a:x=\"&quot;3&#9;\"><e>a &amp; b &gt; c\r</e><!-- c --></r>";
        assert_eq!(
            c14n_doc(xml, &[]),
            "<r xmlns=\"urn:d\" xmlns:a=\"urn:a\" xmlns:b=\"urn:b\" z=\"1\" a:x=\"&quot;3&#x9;\" b:y=\"2\"><e>a &amp; b &gt; c\n</e></r>"
        );
        // An inner element that leaves the default namespace undoes it.
        let xml = r#"<r xmlns="urn:d"><e xmlns=""/></r>"#;
        assert_eq!(c14n_doc(xml, &[]), r#"<r xmlns="urn:d"><e xmlns=""></e></r>"#);
        // Subset apex without a default namespace renders none.
        let xml = r#"<p xmlns:s="urn:s"><s:e><f/></s:e></p>"#;
        assert_eq!(c14n_doc(xml, &["e"]), r#"<s:e xmlns:s="urn:s"><f></f></s:e>"#);
    }

    #[test]
    fn inclusive_prefix_list_renders_listed_namespaces() {
        let xml = r#"<p xmlns:xs="urn:xs" xmlns:s="urn:s"><s:e><s:v>x</s:v></s:e></p>"#;
        let doc = parse(xml).unwrap();
        let e = doc.root_element().first_element_child().unwrap();
        assert_eq!(exc_c14n(xml, e, None, &["xs".into()], false), r#"<s:e xmlns:s="urn:s" xmlns:xs="urn:xs"><s:v>x</s:v></s:e>"#);
    }

    #[test]
    fn refuses_dtds() {
        assert!(parse(r#"<!DOCTYPE r [<!ENTITY x "y">]><r>&x;</r>"#).is_err());
    }
}
