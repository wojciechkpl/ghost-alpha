//! Masking of API keys and tokens in text that is stored or logged.

const MASK: &str = "***";

/// Values after these `name=` pairs are masked, up to the next `&`, whitespace, quote or `)`.
const KEYS: [&str; 4] = ["api_key=", "apikey=", "token=", "key="];
const BEARER: &str = "authorization: bearer ";

fn is_value_end(b: u8, bearer: bool) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'"' | b'\'') || (!bearer && matches!(b, b'&' | b')'))
}

/// Mask the value of `token=`, `apikey=`, `api_key=`, `key=` pairs and of
/// `Authorization: Bearer <value>`. Everything else is returned unchanged.
pub fn redact_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let lb = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0; // bytes of `text` already emitted
    let mut i = 0;
    while i < bytes.len() {
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let mut hit: Option<(usize, bool)> = None; // (end of the name part, bearer?)
        if boundary {
            if lb[i..].starts_with(BEARER.as_bytes()) {
                hit = Some((i + BEARER.len(), true));
            } else if let Some(k) = KEYS.iter().find(|k| lb[i..].starts_with(k.as_bytes())) {
                hit = Some((i + k.len(), false));
            }
        }
        match hit {
            Some((value_start, bearer)) => {
                let mut end = value_start;
                while end < bytes.len() && !is_value_end(bytes[end], bearer) {
                    end += 1;
                }
                if end > value_start {
                    out.push_str(&text[copied..value_start]);
                    out.push_str(MASK);
                    copied = end;
                }
                i = end.max(value_start);
            }
            None => i += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}
