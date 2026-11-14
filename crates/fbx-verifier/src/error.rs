use std::fmt;

/// Why the verifier could not do its work: an unusable configuration, or a checkpoint file it
/// could not write.
#[derive(Debug)]
pub struct VerifierError {
    detail: String,
}

impl VerifierError {
    pub(crate) fn config(detail: impl fmt::Display) -> Self {
        Self {
            detail: format!("configuration: {detail}"),
        }
    }

    pub(crate) fn checkpoint(detail: impl fmt::Display) -> Self {
        Self {
            detail: format!("checkpoint: {detail}"),
        }
    }
}

impl fmt::Display for VerifierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for VerifierError {}
