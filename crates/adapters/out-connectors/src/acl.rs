//! The Anti-Corruption Layer: translate `reqwest::Error` into a domain `FetchUnavailableReason`.
//! Uses FIXED category strings (not `e.to_string()`, which embeds URLs/varies) so outcomes are
//! deterministic and golden-safe. No infra type ever crosses inward.

use domain::FetchUnavailableReason;

/// Classify a transport error. Order matters: a connect can time out, so check `is_timeout` first.
pub(crate) fn classify(e: &reqwest::Error) -> FetchUnavailableReason {
    if e.is_timeout() {
        FetchUnavailableReason::Timeout
    } else if e.is_connect() {
        FetchUnavailableReason::Transport {
            detail: "connect".into(),
        }
    } else if e.is_redirect() {
        FetchUnavailableReason::Transport {
            detail: "redirect_limit".into(),
        }
    } else if e.is_body() || e.is_decode() {
        FetchUnavailableReason::Transport {
            detail: "body".into(),
        }
    } else {
        FetchUnavailableReason::Transport {
            detail: "request".into(),
        }
    }
}
