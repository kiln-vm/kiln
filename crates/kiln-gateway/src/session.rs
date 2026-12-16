//! Browser sessions, held in memory: restarting the gateway logs everyone out.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::token::random_secret;

/// Name of the session cookie.
pub const COOKIE: &str = "kiln_session";

/// Most sessions kept at once; the oldest is dropped beyond this.
const MAX_SESSIONS: usize = 64;

pub struct Sessions {
    ttl: Duration,
    live: Mutex<HashMap<String, Instant>>,
}

impl Sessions {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            live: Mutex::new(HashMap::new()),
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Starts a session and returns its id.
    pub fn create(&self) -> String {
        let id = random_secret();
        let now = Instant::now();
        let mut live = self.live.lock().unwrap();
        live.retain(|_, expires| *expires > now);
        if live.len() >= MAX_SESSIONS
            && let Some(oldest) = live.iter().min_by_key(|(_, e)| **e).map(|(k, _)| k.clone())
        {
            live.remove(&oldest);
        }
        live.insert(id.clone(), now + self.ttl);
        id
    }

    pub fn is_valid(&self, id: &str) -> bool {
        let live = self.live.lock().unwrap();
        live.get(id)
            .is_some_and(|expires| *expires > Instant::now())
    }

    pub fn revoke(&self, id: &str) {
        self.live.lock().unwrap().remove(id);
    }
}

/// Finds the session id in a `Cookie` header value.
pub fn from_cookie_header(header: &str) -> Option<&str> {
    header
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_expire_and_can_be_revoked() {
        let s = Sessions::new(Duration::from_secs(60));
        let id = s.create();
        assert!(s.is_valid(&id));
        assert!(!s.is_valid("nope"));
        s.revoke(&id);
        assert!(!s.is_valid(&id));

        let short = Sessions::new(Duration::ZERO);
        let id = short.create();
        assert!(!short.is_valid(&id));
    }

    #[test]
    fn keeps_at_most_max_sessions() {
        let s = Sessions::new(Duration::from_secs(60));
        let first = s.create();
        for _ in 0..MAX_SESSIONS {
            s.create();
        }
        assert!(!s.is_valid(&first));
        assert_eq!(s.live.lock().unwrap().len(), MAX_SESSIONS);
    }

    #[test]
    fn reads_the_cookie() {
        assert_eq!(
            from_cookie_header("a=1; kiln_session=abc; b=2"),
            Some("abc")
        );
        assert_eq!(from_cookie_header("kiln_session_x=abc"), None);
        assert_eq!(from_cookie_header(""), None);
    }
}
