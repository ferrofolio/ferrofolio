//! The rule for new passwords that clients can check while typing. The server
//! also rejects passwords that are easy to guess (`weak_password`).

/// The CIS Password Policy Guide asks for 14 where a password is the only
/// factor. Password managers generate at least that many by default.
pub const MIN_LENGTH: usize = 14;

pub fn is_long_enough(password: &str) -> bool {
    password.chars().count() >= MIN_LENGTH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_counts_characters_not_bytes() {
        assert!(!is_long_enough(&"ä".repeat(MIN_LENGTH - 1)));
        assert!(is_long_enough(&"ä".repeat(MIN_LENGTH)));
    }
}
