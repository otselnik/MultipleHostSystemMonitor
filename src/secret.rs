use std::{
    io::{Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const APPLICATION: &str = "multihost-monitor";

pub fn lookup(account: &str, kind: &str) -> Option<String> {
    let mut child = Command::new("secret-tool")
        .args([
            "lookup",
            "application",
            APPLICATION,
            "account",
            account,
            "kind",
            kind,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if !wait_with_timeout(&mut child, Duration::from_secs(5))
        .ok()?
        .success()
    {
        return None;
    }
    let mut output = Vec::new();
    child.stdout.take()?.read_to_end(&mut output).ok()?;
    let value = String::from_utf8(output).ok()?;
    decode_secret(value.trim_end_matches(['\r', '\n']))
}

pub fn lookup_unlocked(account: &str, kind: &str) -> Option<String> {
    let mut child = Command::new("secret-tool")
        .args([
            "search",
            "application",
            APPLICATION,
            "account",
            account,
            "kind",
            kind,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if !wait_with_timeout(&mut child, Duration::from_secs(5))
        .ok()?
        .success()
    {
        return None;
    }
    let mut output = String::new();
    child.stdout.take()?.read_to_string(&mut output).ok()?;
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix("secret = "))
        .and_then(decode_secret)
}

pub fn store(account: &str, kind: &str, value: &str) -> Result<(), String> {
    let mut child = Command::new("secret-tool")
        .args([
            "store",
            "--label=MultiHost Monitor",
            "application",
            APPLICATION,
            "account",
            account,
            "kind",
            kind,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Linux Secret Service is unavailable: {error}"))?;
    let encoded = encode_secret(value);
    child
        .stdin
        .take()
        .ok_or_else(|| "failed to open secret-tool input".to_owned())?
        .write_all(encoded.as_bytes())
        .map_err(|error| format!("failed to send secret to Secret Service: {error}"))?;
    let status = wait_with_timeout(&mut child, Duration::from_secs(10))?;
    let mut error = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut error);
    }
    if status.success() {
        Ok(())
    } else {
        let error = error.trim();
        Err(if error.is_empty() {
            "Linux Secret Service rejected the secret".to_owned()
        } else {
            format!("Linux Secret Service rejected the secret: {error}")
        })
    }
}

fn encode_secret(value: &str) -> String {
    let mut encoded = String::with_capacity(4 + value.len() * 2);
    encoded.push_str("hex:");
    for byte in value.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

fn decode_secret(value: &str) -> Option<String> {
    let Some(encoded) = value.strip_prefix("hex:") else {
        return (!value.is_empty()).then(|| value.to_owned());
    };
    if encoded.len() % 2 != 0 {
        return None;
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&encoded[index..index + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Linux Secret Service timed out".to_owned());
            }
            Err(error) => return Err(format!("failed to wait for Secret Service: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_encoding_round_trips_without_output_format_ambiguity() {
        let secret = "spaces and unicode: пароль";
        let encoded = encode_secret(secret);
        assert!(!encoded.contains(secret));
        assert_eq!(decode_secret(&encoded).as_deref(), Some(secret));
        assert!(decode_secret("hex:not-hex").is_none());
    }
}
