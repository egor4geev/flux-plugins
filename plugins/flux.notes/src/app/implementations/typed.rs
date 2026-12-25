use zeroize::Zeroizing;

use crate::app::Typed;

/// Letters a password has at least.
const SHORTEST: usize = 4;

impl Typed {
    /// The field's text changed; false — it isn't a field of these.
    pub(in crate::app) fn change(&mut self, field: &str, text: &str) -> bool {
        let field = match field {
            "current" => &mut self.current,
            "password" => &mut self.password,
            "again" => &mut self.again,
            "code" => &mut self.code,
            _ => return false,
        };
        *field = Zeroizing::new(text.to_string());
        true
    }

    /// The new password typed twice, or what is wrong with it and which field to go to.
    pub(in crate::app) fn new_password(
        &self,
    ) -> Result<Zeroizing<String>, (&'static str, &'static str)> {
        if self.password.chars().count() < SHORTEST {
            return Err(("The password needs at least 4 characters.", "password"));
        }
        if self.password != self.again {
            return Err(("The passwords don't match.", "again"));
        }
        Ok(self.password.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_password_is_typed_twice() {
        let mut typed = Typed::default();
        let field = |typed: &Typed| typed.new_password().err().map(|(_, field)| field);
        typed.change("password", "ёёё");
        assert_eq!(field(&typed), Some("password"));
        typed.change("password", "ёёёё");
        assert_eq!(field(&typed), Some("again"));
        typed.change("again", "ёёёё");
        assert_eq!(field(&typed), None);
        assert!(!typed.change("search", "a"));
    }
}
