//! A small HTTP client over `ureq`, shared by every cloud reader and by the
//! lab's sweep. Each caller's endpoints are its own constants, and the tests
//! move them with an environment variable the caller names.

use std::time::Duration;

/// The most of an answer this reads.
pub const MAX_BODY: u64 = 8 * 1024 * 1024;

const TIMEOUT: Duration = Duration::from_secs(120);

/// An agent that hands back every status as an answer, not an error: a
/// cloud's error body is part of what it said.
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .timeout_connect(Some(Duration::from_secs(20)))
        .user_agent(concat!("meridian/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// [`agent`] that never goes through a proxy, whatever the environment says:
/// for the instance metadata service, which a proxy cannot reach, and for an
/// endpoint a test moved to this machine, which must not leave it.
pub fn direct_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .timeout_connect(Some(Duration::from_secs(20)))
        .user_agent(concat!("meridian/", env!("CARGO_PKG_VERSION")))
        .proxy(None)
        .build()
        .into()
}

/// Sends one request and returns its status and its body as text, whatever
/// the status.
pub fn call(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Result<(u16, String), String> {
    call_with_headers(agent, method, url, headers, body).map(|answer| (answer.status, answer.text))
}

/// One answer: its status, its body as text, and its headers, named in
/// lower case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub text: String,
    pub headers: Vec<(String, String)>,
}

impl Answer {
    /// A header's value, by its name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// [`call`], keeping the answer's headers. `GET`, `POST` and `DELETE` are
/// the only methods sent.
pub fn call_with_headers(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Result<Answer, String> {
    let response = match (method, body) {
        ("GET", None) => {
            let mut request = agent.get(url);
            for (name, value) in headers {
                request = request.header(name.as_str(), value.as_str());
            }
            request.call()
        }
        ("DELETE", None) => {
            let mut request = agent.delete(url);
            for (name, value) in headers {
                request = request.header(name.as_str(), value.as_str());
            }
            request.call()
        }
        ("POST", Some(body)) => {
            let mut request = agent.post(url);
            for (name, value) in headers {
                request = request.header(name.as_str(), value.as_str());
            }
            request.send(body)
        }
        ("POST", None) => {
            let mut request = agent.post(url);
            for (name, value) in headers {
                request = request.header(name.as_str(), value.as_str());
            }
            request.send_empty()
        }
        (other, _) => return Err(format!("{other} is not a method Meridian sends")),
    };
    let response = response.map_err(|e| format!("{url}: {e}"))?;
    let status = response.status().as_u16();
    let answer_headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((
                name.as_str().to_ascii_lowercase(),
                value.to_str().ok()?.to_owned(),
            ))
        })
        .collect();
    let text = response
        .into_body()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(|e| format!("{url}: {e}"))?;
    Ok(Answer {
        status,
        text,
        headers: answer_headers,
    })
}

/// The first line of an error body, capped, for a report line.
pub fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let capped: String = line.chars().take(300).collect();
    if capped.is_empty() {
        "no message".to_owned()
    } else {
        capped
    }
}

/// A form field or a query value, escaped as
/// `application/x-www-form-urlencoded` says: only the unreserved characters
/// stand for themselves.
pub fn encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_escaped_for_the_form() {
        assert_eq!(encode("aB0-._~"), "aB0-._~");
        assert_eq!(encode("a+b/c="), "a%2Bb%2Fc%3D");
        assert_eq!(
            encode("https://management.azure.com/.default"),
            "https%3A%2F%2Fmanagement.azure.com%2F.default"
        );
    }

    #[test]
    fn an_error_body_is_cut_to_its_first_line() {
        assert_eq!(first_line("one\ntwo"), "one");
        assert_eq!(first_line(""), "no message");
        assert_eq!(first_line(&"x".repeat(400)).len(), 300);
    }
}
