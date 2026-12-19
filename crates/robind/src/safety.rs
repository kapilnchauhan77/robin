//! Risk classes per action kind. v1: low and medium run, anything else is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Low,
    Medium,
    High,
}

pub fn risk_of(kind: &str) -> Risk {
    match kind {
        "open_app" | "open_url" => Risk::Low,
        "quit_app" | "restart_app" => Risk::Medium,
        _ => Risk::High,
    }
}

pub fn permit(kind: &str) -> Result<(), String> {
    match risk_of(kind) {
        Risk::Low | Risk::Medium => Ok(()),
        Risk::High => Err(format!("refused: {kind} needs approval")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classes() {
        assert_eq!(risk_of("open_app"), Risk::Low);
        assert_eq!(risk_of("open_url"), Risk::Low);
        assert_eq!(risk_of("quit_app"), Risk::Medium);
        assert_eq!(risk_of("restart_app"), Risk::Medium);
        assert!(permit("quit_app").is_ok());
        assert!(permit("delete_file").is_err());
    }
}
