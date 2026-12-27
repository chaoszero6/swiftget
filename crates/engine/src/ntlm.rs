//! NTLMv2 sign-in messages (MS-NLMP), for company servers and proxies that ask for a Windows account.
use hmac::{Hmac, KeyInit, Mac};
use md4::{Digest, Md4};
use md5::Md5;

const UNICODE: u32 = 0x1;
const REQUEST_TARGET: u32 = 0x4;
const NTLM: u32 = 0x200;
const ALWAYS_SIGN: u32 = 0x8000;
const EXTENDED: u32 = 0x8_0000;
const TARGET_INFO: u32 = 0x80_0000;
const FLAGS: u32 = UNICODE | REQUEST_TARGET | NTLM | ALWAYS_SIGN | EXTENDED | TARGET_INFO;
const TIMESTAMP: u16 = 7;

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut m = Hmac::<Md5>::new_from_slice(key).expect("any key length works");
    parts.iter().for_each(|p| m.update(p));
    m.finalize().into_bytes().into()
}

/// The first message, which only says that we speak NTLM.
pub fn hello() -> Vec<u8> {
    let mut m = b"NTLMSSP\0\x01\0\0\0".to_vec();
    m.extend(FLAGS.to_le_bytes());
    m.extend([0; 16]); // no domain or computer name
    m
}

struct Challenge<'a> {
    flags: u32,
    nonce: &'a [u8],
    info: &'a [u8],
}

fn read(m: &[u8]) -> Option<Challenge<'_>> {
    if m.get(..12)? != b"NTLMSSP\0\x02\0\0\0" {
        return None;
    }
    let flags = u32::from_le_bytes(m.get(20..24)?.try_into().ok()?);
    let info = match m.get(40..48) {
        Some(f) if flags & TARGET_INFO != 0 => {
            let len = u16::from_le_bytes([f[0], f[1]]) as usize;
            let at = u32::from_le_bytes([f[4], f[5], f[6], f[7]]) as usize;
            m.get(at..at.checked_add(len)?)?
        }
        _ => &[],
    };
    Some(Challenge { flags, nonce: m.get(24..32)?, info })
}

fn server_time(mut info: &[u8]) -> Option<[u8; 8]> {
    while let [a, b, c, d, rest @ ..] = info {
        let (id, len) = (u16::from_le_bytes([*a, *b]), u16::from_le_bytes([*c, *d]) as usize);
        if id == TIMESTAMP {
            return rest.get(..8)?.try_into().ok();
        }
        info = rest.get(len..)?;
    }
    None
}

/// NT and LM answers to a challenge.
fn respond(c: &Challenge, user: &str, domain: &str, password: &str, ours: [u8; 8], now: [u8; 8]) -> (Vec<u8>, Vec<u8>) {
    let key = mac(&Md4::digest(wide(password)), &[&wide(&(user.to_uppercase() + domain))]);
    let theirs = server_time(c.info);
    let mut blob = vec![1, 1, 0, 0, 0, 0, 0, 0];
    blob.extend(theirs.unwrap_or(now));
    blob.extend(ours);
    blob.extend([0; 4]);
    blob.extend(c.info);
    blob.extend([0; 4]);
    let mut nt = mac(&key, &[c.nonce, &blob]).to_vec();
    nt.extend(blob);
    let lm = match theirs {
        Some(_) => vec![0; 24],
        None => [&mac(&key, &[c.nonce, &ours])[..], &ours].concat(),
    };
    (nt, lm)
}

/// The final message, or None if the challenge makes no sense. `account` may be `DOMAIN\name`.
pub fn answer(challenge: &[u8], account: &str, password: &str) -> Option<Vec<u8>> {
    let c = read(challenge)?;
    let (domain, user) = account.split_once('\\').unwrap_or(("", account));
    let mut ours = [0; 8];
    getrandom::fill(&mut ours).ok()?;
    let since = std::time::UNIX_EPOCH.elapsed().ok()?.as_nanos() / 100;
    // Windows counts from 1601.
    let now = (since as u64 + 116_444_736_000_000_000).to_le_bytes();
    let (nt, lm) = respond(&c, user, domain, password, ours, now);
    let mut m = b"NTLMSSP\0\x03\0\0\0".to_vec();
    let mut body = Vec::new();
    for part in [lm, nt, wide(domain), wide(user), wide("PC"), Vec::new()] {
        let len = u16::try_from(part.len()).ok()?.to_le_bytes();
        m.extend(len);
        m.extend(len);
        m.extend((64 + body.len() as u32).to_le_bytes());
        body.extend(part);
    }
    m.extend((c.flags & FLAGS).to_le_bytes());
    m.extend(body);
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The worked example in MS-NLMP 4.2.4.
    #[test]
    fn matches_the_published_example() {
        let mut info = vec![2, 0, 12, 0];
        info.extend(wide("Domain"));
        info.extend([1, 0, 12, 0]);
        info.extend(wide("Server"));
        info.extend([0; 4]);
        let nonce = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let c = Challenge { flags: FLAGS, nonce: &nonce, info: &info };
        let (nt, lm) = respond(&c, "User", "Domain", "Password", [0xaa; 8], [0; 8]);
        assert_eq!(hex(&nt[..16]), "68cd0ab851e51c96aabc927bebef6a1c");
        assert_eq!(hex(&lm), "86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa");
    }

    #[test]
    fn survives_nonsense() {
        assert!(answer(b"NTLMSSP\0\x02\0\0\0", "a", "b").is_none());
        let mut m = b"NTLMSSP\0\x02\0\0\0".to_vec();
        m.extend([0xff; 60]);
        assert!(answer(&m, "a", "b").is_none());
    }
}
