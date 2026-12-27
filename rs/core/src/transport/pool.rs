//! Client creation reads the system trust store. Share pools for identical transport policies.
//! Authorization and MCP session headers remain request-local.
use reqwest::Client;
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

struct Entry<K> {
    key: K,
    client: Client,
    created: Instant,
}

pub(crate) struct Pool<K>(Mutex<VecDeque<Entry<K>>>);

impl<K: Eq> Pool<K> {
    pub const fn new() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }

    pub fn get<E>(&self, key: K, build: impl FnOnce() -> Result<Client, E>) -> Result<Client, E> {
        let mut entries = self.0.lock().unwrap_or_else(|err| err.into_inner());
        // Bound retention when a proxy is edited or servers negotiate different versions.
        entries.retain(|entry| entry.created.elapsed() < Duration::from_secs(300));
        if let Some(entry) = entries.iter().find(|e| e.key == key) {
            return Ok(entry.client.clone());
        }
        let client = build()?;
        if entries.len() == 8 {
            entries.pop_front();
        }
        entries.push_back(Entry {
            key,
            client: client.clone(),
            created: Instant::now(),
        });
        Ok(client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_build_per_policy_and_no_reuse_after_a_build_error_or_expiry() {
        let pool = Pool::new();
        let client = Client::builder().build().unwrap();
        let build = || Ok::<_, ()>(client.clone());
        assert!(pool.get(1, || Err(())).is_err());
        pool.get(1, build).unwrap();
        pool.get(1, || -> Result<Client, ()> {
            panic!("rebuilt identical policy")
        })
        .unwrap();
        assert!(pool.get(2, || Err(())).is_err());
        pool.0.lock().unwrap()[0].created -= Duration::from_secs(301);
        assert!(pool.get(1, || Err(())).is_err());
        for k in 0..16 {
            pool.get(k, build).unwrap();
        }
        assert_eq!(pool.0.lock().unwrap().len(), 8);
    }
}
