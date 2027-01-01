//! Self-signed X.509 certificate persistence with SAN IPv4 addresses.

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rcgen::{
    date_time_ymd, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose, SanType, PKCS_ECDSA_P256_SHA256,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

const TLS_DIR_NAME: &str = "companion_tls";
const CERT_FILE_NAME: &str = "cert.pem";
const KEY_FILE_NAME: &str = "key.pem";
const SAN_IPS_FILE_NAME: &str = "san_ips.txt";

const SECS_PER_DAY: i64 = 86_400;
/// Backdate `not_before` by one day to tolerate minor mobile clock skew.
const NOT_BEFORE_BACKDATE_SECS: i64 = SECS_PER_DAY;
/// Keep validity within Apple/Safari's 398-day TLS leaf certificate cap.
const CERT_VALIDITY_SECS: i64 = 365 * SECS_PER_DAY;
/// Rotate persisted certificates when fewer than 7 days remain.
const RENEWAL_MARGIN_SECS: i64 = 7 * SECS_PER_DAY;

/// DER-encoded OID bytes for `id-ce-subjectAltName` (`2.5.29.17`).
const OID_SUBJECT_ALT_NAME: [u8; 3] = [0x55, 0x1D, 0x11];

/// Loaded or freshly generated TLS certificate chain and private key.
#[allow(dead_code)] // Wired into server.rs in Wave 3.
pub struct CertifiedKeyMaterial {
    pub certs: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
}

/// Builds a `rustls::ServerConfig` using the explicit `aws_lc_rs` crypto
/// provider to avoid dual-provider process panics.
#[allow(dead_code)] // Wired into server.rs in Wave 3.
pub fn build_rustls_server_config(
    material: &CertifiedKeyMaterial,
) -> Result<Arc<rustls::ServerConfig>, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("failed to configure TLS protocol versions: {e}"))?
        .with_no_client_auth()
        .with_single_cert(material.certs.clone(), material.key.clone_key())
        .map_err(|e| format!("invalid companion TLS certificate or key: {e}"))?;
    Ok(Arc::new(config))
}

/// Loads a valid persisted self-signed certificate from
/// `data_dir/companion_tls/` when its SAN IPv4 set matches `san_ips` and it is
/// not expired/near expiry; otherwise generates, persists, and returns a fresh
/// certificate and private key.
///
/// Invokes `restrict_key_perms` when writing `key.pem` (before moving the
/// temporary file into place so the final key path is never world-readable).
#[allow(dead_code)] // Wired into server.rs in Wave 3.
pub fn load_or_generate_cert(
    data_dir: &Path,
    san_ips: &[Ipv4Addr],
    restrict_key_perms: Option<fn(&Path)>,
) -> Result<CertifiedKeyMaterial, String> {
    let now_unix = current_unix_secs()?;
    load_or_generate_cert_at(data_dir, san_ips, restrict_key_perms, now_unix)
}

fn load_or_generate_cert_at(
    data_dir: &Path,
    san_ips: &[Ipv4Addr],
    restrict_key_perms: Option<fn(&Path)>,
    now_unix: i64,
) -> Result<CertifiedKeyMaterial, String> {
    let normalized_ips = normalize_ips(san_ips);
    let tls_dir = data_dir.join(TLS_DIR_NAME);

    if let Some(existing) = try_load_existing(&tls_dir, &normalized_ips, now_unix) {
        return Ok(existing);
    }

    let (material, cert_pem, key_pem) = generate_self_signed(&normalized_ips, now_unix)?;
    persist_material(
        &tls_dir,
        &cert_pem,
        &key_pem,
        &normalized_ips,
        restrict_key_perms,
    )?;
    Ok(material)
}

fn normalize_ips(san_ips: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
    let mut ips = san_ips.to_vec();
    ips.sort();
    ips.dedup();
    ips
}

fn format_san_ips(ips: &[Ipv4Addr]) -> String {
    let mut out = String::new();
    for ip in ips {
        out.push_str(&ip.to_string());
        out.push('\n');
    }
    out
}

fn parse_san_ips_file(contents: &str) -> Option<Vec<Ipv4Addr>> {
    let mut ips = Vec::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        ips.push(trimmed.parse::<Ipv4Addr>().ok()?);
    }
    ips.sort();
    ips.dedup();
    Some(ips)
}

fn try_load_existing(
    tls_dir: &Path,
    expected_ips: &[Ipv4Addr],
    now_unix: i64,
) -> Option<CertifiedKeyMaterial> {
    let san_text = fs::read_to_string(tls_dir.join(SAN_IPS_FILE_NAME)).ok()?;
    let recorded_ips = parse_san_ips_file(&san_text)?;
    if recorded_ips != expected_ips {
        return None;
    }

    let cert_bytes = fs::read(tls_dir.join(CERT_FILE_NAME)).ok()?;
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let leaf = certs.first()?;

    let key_bytes = fs::read(tls_dir.join(KEY_FILE_NAME)).ok()?;
    let key = PrivateKeyDer::from_pem_slice(&key_bytes).ok()?;

    let meta = parse_cert_metadata(leaf.as_ref()).ok()?;
    if now_unix < meta.not_before_unix
        || now_unix.saturating_add(RENEWAL_MARGIN_SECS) >= meta.not_after_unix
    {
        return None;
    }
    if meta.san_ipv4s != expected_ips {
        return None;
    }

    let material = CertifiedKeyMaterial { certs, key };
    // Verify the persisted cert and private key match and are accepted by rustls.
    build_rustls_server_config(&material).ok()?;
    Some(material)
}

fn generate_self_signed(
    san_ips: &[Ipv4Addr],
    now_unix: i64,
) -> Result<(CertifiedKeyMaterial, String, String), String> {
    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| format!("failed to generate ECDSA P-256 key pair: {e}"))?;

    let (nb_y, nb_m, nb_d) =
        civil_from_days((now_unix - NOT_BEFORE_BACKDATE_SECS).div_euclid(SECS_PER_DAY));
    let (na_y, na_m, na_d) =
        civil_from_days((now_unix + CERT_VALIDITY_SECS).div_euclid(SECS_PER_DAY));

    let mut params = CertificateParams::default();
    params.not_before = date_time_ymd(nb_y, nb_m, nb_d);
    params.not_after = date_time_ymd(na_y, na_m, na_d);
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "GreenCam Local Companion");
    params.subject_alt_names = san_ips
        .iter()
        .copied()
        .map(|ip| SanType::IpAddress(IpAddr::V4(ip)))
        .collect();
    params.is_ca = IsCa::NoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("failed to self-sign companion certificate: {e}"))?;

    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();
    let cert_der = cert.der().clone();
    let key_der = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| format!("failed to parse generated private key PEM: {e}"))?;

    Ok((
        CertifiedKeyMaterial {
            certs: vec![cert_der],
            key: key_der,
        },
        cert_pem,
        key_pem,
    ))
}

fn persist_material(
    tls_dir: &Path,
    cert_pem: &str,
    key_pem: &str,
    san_ips: &[Ipv4Addr],
    restrict_key_perms: Option<fn(&Path)>,
) -> Result<(), String> {
    fs::create_dir_all(tls_dir)
        .map_err(|e| format!("failed to create TLS directory {}: {e}", tls_dir.display()))?;

    let key_path = tls_dir.join(KEY_FILE_NAME);
    let cert_path = tls_dir.join(CERT_FILE_NAME);
    let san_path = tls_dir.join(SAN_IPS_FILE_NAME);
    let san_text = format_san_ips(san_ips);

    write_atomic(&key_path, key_pem.as_bytes(), restrict_key_perms)?;
    write_atomic(&cert_path, cert_pem.as_bytes(), None)?;
    write_atomic(&san_path, san_text.as_bytes(), None)?;
    Ok(())
}

fn temp_sibling(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

fn write_atomic(
    path: &Path,
    bytes: &[u8],
    restrict_perms: Option<fn(&Path)>,
) -> Result<(), String> {
    let tmp = temp_sibling(path);
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write {}: {e}", tmp.display()));
    }
    if let Some(restrict) = restrict_perms {
        restrict(&tmp);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to move {} into {}: {e}",
            tmp.display(),
            path.display()
        ));
    }
    Ok(())
}

fn current_unix_secs() -> Result<i64, String> {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("system clock precedes Unix epoch: {e}"))?;
    i64::try_from(dur.as_secs()).map_err(|_| "system clock overflow".to_owned())
}

/// Howard Hinnant's civil-from-days conversion (Unix epoch day 0 = 1970-01-01).
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u8, d as u8)
}

/// Howard Hinnant's days-from-civil conversion (exact inverse of `civil_from_days`).
fn days_from_civil(y: i32, m: u8, d: u8) -> i64 {
    let y = i64::from(y) - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(m);
    let d = u64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[derive(Debug, PartialEq, Eq)]
struct CertMetadata {
    not_before_unix: i64,
    not_after_unix: i64,
    san_ipv4s: Vec<Ipv4Addr>,
}

fn read_tlv(data: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let &tag = data.first().ok_or("truncated ASN.1 TLV tag")?;
    let &first_len = data.get(1).ok_or("truncated ASN.1 TLV length")?;
    let (len, header_len) = if first_len < 0x80 {
        (usize::from(first_len), 2)
    } else {
        let count = usize::from(first_len & 0x7f);
        if count == 0 || count > 4 {
            return Err("unsupported ASN.1 length encoding".to_owned());
        }
        let len_bytes = data
            .get(2..2 + count)
            .ok_or("truncated ASN.1 long length")?;
        let mut val: usize = 0;
        for &b in len_bytes {
            val = val.checked_shl(8).ok_or("ASN.1 length overflow")? | usize::from(b);
        }
        (val, 2 + count)
    };
    let end = header_len.checked_add(len).ok_or("ASN.1 end overflow")?;
    let value = data
        .get(header_len..end)
        .ok_or("truncated ASN.1 TLV value")?;
    Ok((tag, value, &data[end..]))
}

fn expect_tlv(data: &[u8], expected_tag: u8) -> Result<(&[u8], &[u8]), String> {
    let (tag, value, rest) = read_tlv(data)?;
    if tag != expected_tag {
        return Err(format!(
            "unexpected ASN.1 tag 0x{tag:02x}, expected 0x{expected_tag:02x}"
        ));
    }
    Ok((value, rest))
}

fn parse_ascii_digits(bytes: &[u8]) -> Result<i64, String> {
    let mut val: i64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return Err("non-digit in ASN.1 time".to_owned());
        }
        val = val * 10 + i64::from(b - b'0');
    }
    Ok(val)
}

fn parse_asn1_time_to_unix(tag: u8, bytes: &[u8]) -> Result<i64, String> {
    let (year, tail) = match tag {
        0x17 => {
            // UTCTime: YYMMDDHHMMSSZ
            if bytes.len() != 13 || bytes[12] != b'Z' {
                return Err("unsupported UTCTime format".to_owned());
            }
            let yy = parse_ascii_digits(&bytes[0..2])? as i32;
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (year, &bytes[2..12])
        }
        0x18 => {
            // GeneralizedTime: YYYYMMDDHHMMSSZ
            if bytes.len() != 15 || bytes[14] != b'Z' {
                return Err("unsupported GeneralizedTime format".to_owned());
            }
            let year = parse_ascii_digits(&bytes[0..4])? as i32;
            (year, &bytes[4..14])
        }
        _ => return Err(format!("unexpected ASN.1 time tag 0x{tag:02x}")),
    };

    let month = parse_ascii_digits(&tail[0..2])? as u8;
    let day = parse_ascii_digits(&tail[2..4])? as u8;
    let hour = parse_ascii_digits(&tail[4..6])?;
    let minute = parse_ascii_digits(&tail[6..8])?;
    let second = parse_ascii_digits(&tail[8..10])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err("invalid date in ASN.1 time".to_owned());
    }
    let days = days_from_civil(year, month, day);
    Ok(days * SECS_PER_DAY + hour * 3_600 + minute * 60 + second)
}

fn parse_san_extension_ipv4s(ext_value: &[u8]) -> Result<Vec<Ipv4Addr>, String> {
    let (mut general_names, _) = expect_tlv(ext_value, 0x30)?;
    let mut ips = Vec::new();
    while !general_names.is_empty() {
        let (tag, value, rest) = read_tlv(general_names)?;
        if tag == 0x87 && value.len() == 4 {
            ips.push(Ipv4Addr::new(value[0], value[1], value[2], value[3]));
        }
        general_names = rest;
    }
    ips.sort();
    ips.dedup();
    Ok(ips)
}

fn parse_cert_metadata(der: &[u8]) -> Result<CertMetadata, String> {
    let (cert_seq, _) = expect_tlv(der, 0x30)?;
    let (mut tbs, _) = expect_tlv(cert_seq, 0x30)?;

    // Optional version [0] EXPLICIT
    if tbs.first() == Some(&0xA0) {
        let (_, _, rest) = read_tlv(tbs)?;
        tbs = rest;
    }
    // serialNumber, signature, issuer
    let (_, tbs) = expect_tlv(tbs, 0x02)?;
    let (_, tbs) = expect_tlv(tbs, 0x30)?;
    let (_, tbs) = expect_tlv(tbs, 0x30)?;

    // validity SEQUENCE { notBefore, notAfter }
    let (validity, tbs) = expect_tlv(tbs, 0x30)?;
    let (nb_tag, nb_val, validity_rest) = read_tlv(validity)?;
    let (na_tag, na_val, _) = read_tlv(validity_rest)?;
    let not_before_unix = parse_asn1_time_to_unix(nb_tag, nb_val)?;
    let not_after_unix = parse_asn1_time_to_unix(na_tag, na_val)?;

    // subject, subjectPublicKeyInfo
    let (_, tbs) = expect_tlv(tbs, 0x30)?;
    let (_, mut tbs) = expect_tlv(tbs, 0x30)?;

    let mut san_ipv4s = Vec::new();
    while !tbs.is_empty() {
        let (tag, value, rest) = read_tlv(tbs)?;
        if tag == 0xA3 {
            let (mut exts, _) = expect_tlv(value, 0x30)?;
            while !exts.is_empty() {
                let (ext_seq, ext_rest) = expect_tlv(exts, 0x30)?;
                let (oid, after_oid) = expect_tlv(ext_seq, 0x06)?;
                if oid == OID_SUBJECT_ALT_NAME {
                    let after_crit = if after_oid.first() == Some(&0x01) {
                        expect_tlv(after_oid, 0x01)?.1
                    } else {
                        after_oid
                    };
                    let (octet_val, _) = expect_tlv(after_crit, 0x04)?;
                    san_ipv4s = parse_san_extension_ipv4s(octet_val)?;
                    break;
                }
                exts = ext_rest;
            }
        }
        tbs = rest;
    }

    Ok(CertMetadata {
        not_before_unix,
        not_after_unix,
        san_ipv4s,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    static PERM_CALL_COUNT: AtomicUsize = AtomicUsize::new(0);
    static LAST_PERM_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn mock_restrict_key_perms(path: &Path) {
        PERM_CALL_COUNT.fetch_add(1, Ordering::SeqCst);
        *LAST_PERM_PATH.lock().expect("lock poisoned") = Some(path.to_path_buf());
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        dir.push(format!(
            "greencam_companion_cert_{label}_{}_{nanos}",
            std::process::id()
        ));
        dir
    }

    #[test]
    fn civil_date_roundtrip() {
        for &(y, m, d) in &[
            (1970, 1, 1),
            (2024, 2, 29),
            (2026, 12, 31),
            (2027, 1, 1),
            (2030, 7, 15),
        ] {
            let days = days_from_civil(y, m, d);
            assert_eq!(civil_from_days(days), (y, m, d));
        }
    }

    #[test]
    fn generates_san_ips_and_builds_rustls_config() {
        let _guard = TEST_LOCK.lock().expect("test lock poisoned");
        let dir = unique_temp_dir("san_and_rustls");
        let ips = [Ipv4Addr::new(192, 168, 1, 42), Ipv4Addr::new(10, 0, 0, 8)];

        let material = load_or_generate_cert(&dir, &ips, None).expect("generate cert");
        assert!(!material.certs.is_empty());

        let meta = parse_cert_metadata(material.certs[0].as_ref()).expect("parse cert metadata");
        assert_eq!(
            meta.san_ipv4s,
            vec![Ipv4Addr::new(10, 0, 0, 8), Ipv4Addr::new(192, 168, 1, 42)]
        );

        let _server_config =
            build_rustls_server_config(&material).expect("build rustls ServerConfig");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_returns_identical_cert_pem() {
        let _guard = TEST_LOCK.lock().expect("test lock poisoned");
        PERM_CALL_COUNT.store(0, Ordering::SeqCst);
        *LAST_PERM_PATH.lock().expect("lock poisoned") = None;

        let dir = unique_temp_dir("reload_identical");
        let ips = [Ipv4Addr::new(192, 168, 10, 5)];

        let first =
            load_or_generate_cert(&dir, &ips, Some(mock_restrict_key_perms)).expect("first gen");
        let tls_dir = dir.join(TLS_DIR_NAME);
        let first_pem = fs::read_to_string(tls_dir.join(CERT_FILE_NAME)).expect("read first pem");
        assert_eq!(PERM_CALL_COUNT.load(Ordering::SeqCst), 1);

        let second = load_or_generate_cert(
            &dir,
            &[Ipv4Addr::new(192, 168, 10, 5)],
            Some(mock_restrict_key_perms),
        )
        .expect("reload");
        let second_pem = fs::read_to_string(tls_dir.join(CERT_FILE_NAME)).expect("read second pem");

        assert_eq!(first_pem, second_pem);
        assert_eq!(first.certs, second.certs);
        assert_eq!(PERM_CALL_COUNT.load(Ordering::SeqCst), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ip_change_rotates_cert_and_invokes_restrict_callback() {
        let _guard = TEST_LOCK.lock().expect("test lock poisoned");
        PERM_CALL_COUNT.store(0, Ordering::SeqCst);
        *LAST_PERM_PATH.lock().expect("lock poisoned") = None;

        let dir = unique_temp_dir("rotate_on_ip_change");
        let tls_dir = dir.join(TLS_DIR_NAME);

        let initial_ips = [Ipv4Addr::new(192, 168, 1, 10)];
        load_or_generate_cert(&dir, &initial_ips, Some(mock_restrict_key_perms))
            .expect("initial gen");
        let initial_pem = fs::read_to_string(tls_dir.join(CERT_FILE_NAME)).expect("initial pem");
        assert_eq!(PERM_CALL_COUNT.load(Ordering::SeqCst), 1);

        let updated_ips = [Ipv4Addr::new(192, 168, 1, 20), Ipv4Addr::new(10, 0, 0, 2)];
        let rotated = load_or_generate_cert(&dir, &updated_ips, Some(mock_restrict_key_perms))
            .expect("rotated gen");
        let rotated_pem = fs::read_to_string(tls_dir.join(CERT_FILE_NAME)).expect("rotated pem");

        assert_ne!(initial_pem, rotated_pem);
        assert_eq!(PERM_CALL_COUNT.load(Ordering::SeqCst), 2);
        let perm_path = LAST_PERM_PATH
            .lock()
            .expect("lock poisoned")
            .clone()
            .expect("perm path recorded");
        assert!(
            perm_path.starts_with(&tls_dir),
            "expected key perm hook path inside {}, got {}",
            tls_dir.display(),
            perm_path.display()
        );

        let meta = parse_cert_metadata(rotated.certs[0].as_ref()).expect("parse rotated cert");
        assert_eq!(
            meta.san_ipv4s,
            vec![Ipv4Addr::new(10, 0, 0, 2), Ipv4Addr::new(192, 168, 1, 20)]
        );
        let _server_config = build_rustls_server_config(&rotated).expect("build rotated config");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_expired_cert_rotates_cleanly() {
        let _guard = TEST_LOCK.lock().expect("test lock poisoned");
        PERM_CALL_COUNT.store(0, Ordering::SeqCst);

        let dir = unique_temp_dir("corrupt_and_expired");
        let tls_dir = dir.join(TLS_DIR_NAME);
        let ips = [Ipv4Addr::new(192, 168, 5, 5)];
        let now = current_unix_secs().expect("now");

        load_or_generate_cert_at(&dir, &ips, Some(mock_restrict_key_perms), now)
            .expect("initial gen");
        let initial_pem = fs::read_to_string(tls_dir.join(CERT_FILE_NAME)).expect("initial pem");

        // Corrupt cert.pem -> rotates cleanly.
        fs::write(tls_dir.join(CERT_FILE_NAME), b"not a pem").expect("corrupt cert");
        load_or_generate_cert_at(&dir, &ips, Some(mock_restrict_key_perms), now)
            .expect("rotate corrupt");
        let after_corrupt_pem =
            fs::read_to_string(tls_dir.join(CERT_FILE_NAME)).expect("after corrupt pem");
        assert_ne!(initial_pem, after_corrupt_pem);
        assert_eq!(PERM_CALL_COUNT.load(Ordering::SeqCst), 2);

        // Near-expiry/expired cert -> rotates cleanly.
        let future_now = now + CERT_VALIDITY_SECS;
        load_or_generate_cert_at(&dir, &ips, Some(mock_restrict_key_perms), future_now)
            .expect("rotate expired");
        let after_expired_pem =
            fs::read_to_string(tls_dir.join(CERT_FILE_NAME)).expect("after expired pem");
        assert_ne!(after_corrupt_pem, after_expired_pem);
        assert_eq!(PERM_CALL_COUNT.load(Ordering::SeqCst), 3);

        let _ = fs::remove_dir_all(&dir);
    }
}
