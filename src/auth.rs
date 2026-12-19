//! Password, session cookies and sign-in lockouts.

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

pub const COOKIE: &str = "workshop_session";
pub const SESSION_DAYS: u64 = 30;

pub fn hash_password(pw: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("Couldn't save the password: {e}"))
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

pub fn password_problem(pw: &str) -> Option<&'static str> {
    if pw.chars().count() < 10 {
        Some("Use at least 10 characters. This app can change your code, so it needs a strong password.")
    } else if pw.len() > 512 {
        Some("That password is too long.")
    } else {
        None
    }
}

fn sign(secret: &str, payload: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length works");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// `<expires ms>.<random>.<hmac>`
pub fn new_session(secret: &str, now_ms: u64) -> String {
    let payload = format!("{}.{}", now_ms + SESSION_DAYS * 86_400_000, crate::store::random_hex(16));
    let sig = sign(secret, &payload);
    format!("{payload}.{sig}")
}

pub fn valid_session(secret: &str, value: &str, now_ms: u64) -> bool {
    let Some((payload, sig)) = value.rsplit_once('.') else { return false };
    let expected = sign(secret, payload);
    if !bool::from(expected.as_bytes().ct_eq(sig.as_bytes())) {
        return false;
    }
    payload.split('.').next().and_then(|e| e.parse::<u64>().ok()).is_some_and(|exp| exp > now_ms)
}

pub fn cookie_value(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| kv.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string))
}

pub fn set_cookie(value: &str, secure: bool, max_age_secs: u64) -> String {
    format!(
        "{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}{}",
        if secure { "; Secure" } else { "" }
    )
}

/// Wrong-password lockouts per address: 5 → 1 min, 10 → 15 min, 20+ → 1 h.
#[derive(Default)]
pub struct Lockouts {
    map: HashMap<IpAddr, (u32, Instant)>,
}

impl Lockouts {
    pub fn wait(&self, ip: IpAddr) -> Option<Duration> {
        let (fails, at) = *self.map.get(&ip)?;
        let pause = match fails {
            0..5 => return None,
            5..10 => Duration::from_secs(60),
            10..20 => Duration::from_secs(15 * 60),
            _ => Duration::from_secs(3600),
        };
        pause.checked_sub(at.elapsed())
    }

    pub fn failed(&mut self, ip: IpAddr) {
        if self.map.len() > 10_000 {
            self.map.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(3600));
        }
        let e = self.map.entry(ip).or_insert((0, Instant::now()));
        e.0 += 1;
        e.1 = Instant::now();
    }

    pub fn succeeded(&mut self, ip: IpAddr) {
        self.map.remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords() {
        let h = hash_password("correct horse battery").unwrap();
        assert!(verify_password("correct horse battery", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "not a hash"));
    }

    #[test]
    fn sessions() {
        let s = new_session("secret", 1000);
        assert!(valid_session("secret", &s, 2000));
        assert!(!valid_session("other", &s, 2000));
        assert!(!valid_session("secret", &s, 1000 + SESSION_DAYS * 86_400_000 + 1));
        let tampered = s.replacen('1', "9", 1);
        assert!(!valid_session("secret", &tampered, 2000));
    }

    #[test]
    fn lockouts() {
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let mut l = Lockouts::default();
        for _ in 0..4 {
            l.failed(ip);
        }
        assert!(l.wait(ip).is_none());
        l.failed(ip);
        assert!(l.wait(ip).is_some());
        l.succeeded(ip);
        assert!(l.wait(ip).is_none());
    }
}
