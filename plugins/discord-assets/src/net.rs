//! Downloads from Discord's origin only: https, no cookies (ureq keeps none), no redirects, no account, timeouts and a size
//! cap per file. A body is read in pieces, so switching the plugin off stops a large download quickly.
use crate::extract::ORIGIN;
use crate::import::Fetch;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct Net(ureq::Agent);

impl Net {
    pub fn new() -> Net {
        Net(ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(30))
            .timeout_write(Duration::from_secs(15))
            .redirects(0)
            .user_agent(concat!("Webox-Discord-Assets-Importer/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .build())
    }
}

/// Whether `url` is a plain https URL on Discord's origin.
pub fn allowed(url: &str) -> bool {
    url.strip_prefix(ORIGIN).is_some_and(|p| p.starts_with('/') && !p.contains(['\\', '@', ' ', '#']) && !p.contains("//"))
}

impl Fetch for Net {
    fn get(&self, url: &str, max: usize, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        if !allowed(url) { return Err("only https://discord.com/ is allowed".into()) }
        let r = self.0.get(url).call().map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("HTTP {code}"),
            e => e.to_string(),
        })?;
        if r.status() != 200 { return Err(format!("HTTP {}", r.status())) }
        if r.header("content-length").and_then(|v| v.parse::<usize>().ok()).is_some_and(|n| n > max) { return Err(format!("larger than {} MB", (max >> 20).max(1))) }
        let mut body = vec![];
        let mut rd = r.into_reader().take(max as u64 + 1);
        let mut buf = vec![0u8; 64 << 10];
        loop {
            if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()) }
            let n = rd.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 { break }
            body.extend_from_slice(&buf[..n]);
        }
        if body.len() > max { return Err(format!("larger than {} MB", (max >> 20).max(1))) }
        Ok(body)
    }
}
