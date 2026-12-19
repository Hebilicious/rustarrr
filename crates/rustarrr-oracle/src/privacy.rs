use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyViolation {
    pub rule: &'static str,
    pub line: usize,
}

impl fmt::Display for PrivacyViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {} [{}]", self.line, self.rule)
    }
}

const FORBIDDEN_SUBSTRINGS: &[(&str, &str)] = &[
    ("tailnet_domain", ".ts.net"),
    ("local_domain", ".local"),
    ("internal_domain", ".internal"),
    ("cluster_svc", ".svc"),
    ("cluster_domain", ".cluster"),
    ("localhost", "localhost"),
    ("http_url", "http://"),
    ("https_url", "https://"),
    ("linux_home_path", "/home/"),
    ("media_path", "/media/"),
    ("mnt_path", "/mnt/"),
    ("macos_users_path", "/users/"),
    ("windows_drive_path", "c:\\"),
    ("etc_path", "/etc/"),
    ("var_path", "/var/"),
    ("api_key_header", "x-api-key"),
    ("api_key_param", "apikey="),
    ("api_key_field", "api_key"),
    ("bearer_token", "bearer "),
    ("password_param", "password="),
    ("secret_param", "secret="),
];

pub fn scan_text(text: &str, forbidden_literals: &[&str]) -> Vec<PrivacyViolation> {
    let mut violations = Vec::new();
    let active_literals: Vec<&str> = forbidden_literals
        .iter()
        .copied()
        .filter(|s| s.len() >= 4)
        .collect();

    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let lower = line.to_ascii_lowercase();

        for &(rule, pattern) in FORBIDDEN_SUBSTRINGS {
            if lower.contains(pattern) {
                violations.push(PrivacyViolation {
                    rule,
                    line: line_no,
                });
            }
        }

        if contains_private_ipv4(line) {
            violations.push(PrivacyViolation {
                rule: "private_ipv4",
                line: line_no,
            });
        }

        for literal in &active_literals {
            if line.contains(literal) {
                violations.push(PrivacyViolation {
                    rule: "runtime_secret_or_host",
                    line: line_no,
                });
            }
        }
    }

    violations
}

pub fn is_safe_release_title(title: &str, forbidden_literals: &[&str]) -> bool {
    let trimmed = title.trim();
    !trimmed.is_empty() && scan_text(trimmed, forbidden_literals).is_empty()
}

fn contains_private_ipv4(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let segments: Vec<&str> = line[start..i]
                .trim_matches('.')
                .split('.')
                .filter(|s| !s.is_empty())
                .collect();
            for window in segments.windows(4) {
                if let (Ok(a), Ok(b), Ok(c), Ok(d)) = (
                    window[0].parse::<u8>(),
                    window[1].parse::<u8>(),
                    window[2].parse::<u8>(),
                    window[3].parse::<u8>(),
                ) && is_private_ipv4([a, b, c, d])
                {
                    return true;
                }
            }
        } else {
            i += 1;
        }
    }
    false
}

fn is_private_ipv4([a, b, _, _]: [u8; 4]) -> bool {
    a == 10
        || a == 127
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
}
