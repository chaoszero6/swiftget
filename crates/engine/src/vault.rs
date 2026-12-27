//! Encrypts passwords and cookies in the database. The key itself belongs in the system's keychain.
use base64::{prelude::BASE64_STANDARD as B64, Engine};
use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit};

const MARK: &str = "sealed:";
const NONCE: usize = 12;

#[derive(Default)]
pub struct Vault(Option<ChaCha20Poly1305>);

impl Vault {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(Some(ChaCha20Poly1305::new(key.into())))
    }

    /// Without a key, or if encryption fails, the text stays as it is.
    pub fn seal(&self, text: &str) -> String {
        let mut nonce = [0u8; NONCE];
        let sealed = self.0.as_ref().filter(|_| !text.is_empty()).and_then(|c| {
            getrandom::fill(&mut nonce).ok()?;
            c.encrypt(&nonce.into(), text.as_bytes()).ok()
        });
        match sealed {
            Some(data) => format!("{MARK}{}", B64.encode([&nonce[..], &data].concat())),
            None => text.into(),
        }
    }

    /// None if it was sealed with a key we do not have.
    pub fn open(&self, text: &str) -> Option<String> {
        let Some(data) = text.strip_prefix(MARK) else { return Some(text.into()) };
        let data = B64.decode(data).ok()?;
        let (nonce, data) = data.split_at_checked(NONCE)?;
        let nonce: [u8; NONCE] = nonce.try_into().ok()?;
        String::from_utf8(self.0.as_ref()?.decrypt(&nonce.into(), data).ok()?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_with_the_same_key() {
        let v = Vault::new(&[7; 32]);
        let sealed = v.seal("pass\u{e9}");
        assert!(sealed.starts_with(MARK) && !sealed.contains("pass"));
        assert_ne!(sealed, v.seal("pass\u{e9}"));
        assert_eq!(v.open(&sealed).as_deref(), Some("pass\u{e9}"));
        assert_eq!(Vault::new(&[8; 32]).open(&sealed), None);
        assert_eq!(Vault::default().open(&sealed), None);
        assert_eq!(v.open("from before").as_deref(), Some("from before"));
    }
}
