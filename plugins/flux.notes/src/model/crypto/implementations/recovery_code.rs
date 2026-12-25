use zeroize::Zeroizing;

use crate::model::crypto::random;
use crate::model::vault::VaultError;

/// No letters and digits that look alike: 0 and O, 1, I and L, U and V.
const LETTERS: &[u8; 30] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";

const PREFIX: &str = "FLUX";

/// Letters of a code without its prefix: 78 random bits.
const LENGTH: usize = 16;

/// A new code: "FLUX-7K2M-Q9RT-4XDH-W3NB".
pub(crate) fn new_code() -> Result<Zeroizing<String>, VaultError> {
    let mut letters = Zeroizing::new(String::with_capacity(LENGTH));
    while letters.len() < LENGTH {
        let bytes: Zeroizing<[u8; 32]> = Zeroizing::new(random()?);
        // The bytes over the last whole run of the letters would make some of them more likely.
        let even = bytes.iter().filter(|&&byte| byte < 240);
        for byte in even.take(LENGTH - letters.len()) {
            letters.push(char::from(LETTERS[usize::from(byte % 30)]));
        }
    }
    Ok(with_dashes(&letters))
}

/// A code as [`new_code`] writes it, from what a person typed: any case, with dashes and spaces or
/// without, with the prefix or without; none — it can't be a code.
pub(crate) fn read_code(typed: &str) -> Option<Zeroizing<String>> {
    let mut letters = Zeroizing::new(String::with_capacity(typed.len()));
    letters.extend(
        typed
            .chars()
            .filter(|letter| !letter.is_whitespace() && !matches!(letter, '-' | '–' | '—'))
            .map(|letter| letter.to_ascii_uppercase()),
    );
    let code = letters.strip_prefix(PREFIX).unwrap_or(&letters);
    let whole = code.len() == LENGTH && code.bytes().all(|letter| LETTERS.contains(&letter));
    whole.then(|| with_dashes(code))
}

fn with_dashes(letters: &str) -> Zeroizing<String> {
    let mut code = Zeroizing::new(String::with_capacity(LENGTH + 8));
    code.push_str(PREFIX);
    for (at, letter) in letters.chars().enumerate() {
        if at % 4 == 0 {
            code.push('-');
        }
        code.push(letter);
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_code_reads_back() {
        let code = new_code().unwrap();
        assert_eq!(code.len(), "FLUX-0000-0000-0000-0000".len());
        assert_eq!(read_code(&code).as_deref(), Some(&*code));
        assert_ne!(*new_code().unwrap(), *code);
    }

    #[test]
    fn reads_what_a_person_types() {
        let whole = "FLUX-7K2M-Q9RT-4XDH-W3NB";
        for typed in [
            " flux 7k2m q9rt 4xdh w3nb ",
            "7K2MQ9RT4XDHW3NB",
            "FLUX–7K2M–Q9RT–4XDH–W3NB",
        ] {
            assert_eq!(read_code(typed).unwrap().as_str(), whole);
        }
        for typed in [
            "",
            "FLUX",
            "FLUX-7K2M-Q9RT-4XDH-W3N",
            "FLUX-7K2M-Q9RT-4XDH-W3N0",
            "ключ",
        ] {
            assert!(read_code(typed).is_none(), "{typed}");
        }
    }
}
