//! The communication log of each site, shown in the site manager (통신 로그): connections and
//! logins, every command sent and every answer, data connection modes and addresses, the
//! encoding, failures, reconnections and mode changes. Passwords never reach it: `PASS` and
//! `ACCT` are written with stars by the code that sends them, and `redact` is a last guard.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

/// Lines kept per site; older ones drop off.
const KEPT: usize = 3000;

fn logs() -> &'static Mutex<HashMap<String, VecDeque<String>>> {
    static LOGS: OnceLock<Mutex<HashMap<String, VecDeque<String>>>> = OnceLock::new();
    LOGS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Writes a line for a site, with the time.
pub fn add(site: &str, line: impl AsRef<str>) {
    let now = chrono::Local::now().format("%H:%M:%S%.3f");
    let line = format!("{now}  {}", redact(line.as_ref()));
    let mut all = logs().lock().unwrap();
    let lines = all.entry(site.to_string()).or_default();
    lines.push_back(line);
    while lines.len() > KEPT {
        lines.pop_front();
    }
}

pub fn lines(site: &str) -> Vec<String> {
    logs().lock().unwrap().get(site).map(|l| l.iter().cloned().collect()).unwrap_or_default()
}

pub fn clear(site: &str) {
    logs().lock().unwrap().remove(site);
}

/// A command line as it may be shown: what follows PASS / ACCT is never written.
pub fn redact(line: &str) -> String {
    for secret in ["PASS ", "ACCT "] {
        if let Some(i) = line.find(secret) {
            return format!("{}{secret}****", &line[..i]);
        }
    }
    line.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_never_written() {
        add("log-test", "> PASS 비밀번호123");
        add("log-test", "> USER me");
        let got = lines("log-test");
        assert!(got[0].ends_with("> PASS ****") && !got[0].contains("비밀번호"));
        assert!(got[1].ends_with("> USER me"));
        clear("log-test");
        assert!(lines("log-test").is_empty());
    }
}
