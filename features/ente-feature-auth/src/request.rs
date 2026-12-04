//! One-shot app-bound requests for the boot/resume slice. The interactive command outbox
//! (with zeroizing payloads) arrives with the next slice.

/// App actions the view cannot perform itself.
pub enum AuthRequest {
    /// The dead engine worker must be replaced; the app replays boot/resume.
    RestartEngine,
}
