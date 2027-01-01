//! Phase 2 mobile Remote Control seam (Phase 1 stub).

/// Reserved command enum for the Phase 2 mobile Remote Control seam.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RemoteCommand {}

/// Handles a `POST /api/remote` request.
///
/// Phase 1 stub returning `501 Not Implemented` with a JSON `coming_soon` payload.
pub fn handle_remote_request(_body: &[u8]) -> (u16, &'static str) {
    (501, r#"{"status":"coming_soon"}"#)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_stub_returns_501_coming_soon() {
        assert_eq!(
            handle_remote_request(b"{}"),
            (501, r#"{"status":"coming_soon"}"#)
        );
    }
}
