use std::fmt;

pub type Result<T> = std::result::Result<T, DocketError>;

/// A typed error: a short code plus a dBASE-shaped sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocketError {
    pub code: &'static str,
    pub message: String,
    pub detail: Option<String>,
}

impl DocketError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }

    pub fn unsupported(what: impl Into<String>) -> Self {
        Self::new(
            "unsupported",
            format!("{} is not available yet.", what.into()),
        )
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl fmt::Display for DocketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(detail) = &self.detail {
            write!(f, " [{}]", detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for DocketError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_has_code_and_message() {
        let error = DocketError::unsupported("row delete");
        assert_eq!(error.code, "unsupported");
        assert!(error.message.contains("row delete"));
    }

    #[test]
    fn detail_is_rendered() {
        let error = DocketError::new("io", "cannot read").with_detail("line 2");
        assert_eq!(error.to_string(), "cannot read [line 2]");
    }
}
