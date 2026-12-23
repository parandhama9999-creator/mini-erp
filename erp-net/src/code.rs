//! The connection code that an administrator passes on to the other PCs: 24 letters and digits.
//!
//! The first 16 name the main PC's key, so no other machine can pose as the main PC and collect
//! passwords. The last 8 are known only to PCs that were given the code, so a stranger on the
//! same network cannot even try to sign in.

use std::fmt;

use aws_lc_rs::digest::{digest, SHA256};

/// No I, L, O or U, which are easily misread.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The part of the code that belongs to a public key.
pub fn name_of(public_key: &[u8]) -> [u8; 10] {
    let mut name = [0; 10];
    name.copy_from_slice(&digest(&SHA256, public_key).as_ref()[..10]);
    name
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Code {
    pub main_pc: [u8; 10],
    pub pass: [u8; 5],
}

impl Code {
    /// Forgives small letters, missing dashes and mixed-up O, 0, I, L and 1.
    pub fn parse(typed: &str) -> Option<Self> {
        let (mut bits, mut letters) = (0u128, 0);
        for c in typed.chars().filter(|c| c.is_alphanumeric()) {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            bits = bits << 5 | LETTERS.iter().position(|l| *l as char == c)? as u128;
            letters += 1;
        }
        // 24 letters of 5 bits are 120 bits, the last 15 of the 16 bytes.
        let bytes = bits.to_be_bytes();
        (letters == 24).then(|| Code { main_pc: bytes[1..11].try_into().unwrap(), pass: bytes[11..].try_into().unwrap() })
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut bytes = [0; 16];
        bytes[1..11].copy_from_slice(&self.main_pc);
        bytes[11..].copy_from_slice(&self.pass);
        let bits = u128::from_be_bytes(bytes);
        for i in 0..24 {
            let dash = if i > 0 && i % 4 == 0 { "-" } else { "" };
            write!(f, "{dash}{}", LETTERS[(bits >> (5 * (23 - i)) & 31) as usize] as char)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_survives_being_typed_by_a_person() {
        let code = Code { main_pc: name_of(b"some key"), pass: [0, 255, 1, 128, 77] };
        let text = code.to_string();
        assert_eq!((text.len(), text.matches('-').count()), (29, 5));
        assert_eq!(Code::parse(&text), Some(code));
        assert_eq!(Code::parse(&format!(" {} ", text.to_lowercase().replace('-', " "))), Some(code));
        assert_eq!(Code::parse(&text.replace('-', "").replace('0', "o").replace('1', "l")), Some(code));
        assert_eq!(Code::parse(&text[1..]), None, "one letter missing");
        assert_eq!(Code::parse(&format!("{text}7")), None, "one letter too many");
        assert_eq!(Code::parse(&text.replacen(|c: char| c.is_alphanumeric(), "U", 1)), None, "a letter that is never used");
        assert_eq!(Code::parse(""), None);
        assert_eq!(Code::parse("क".repeat(24).as_str()), None);
        for n in [0u8, 1, 127, 255] {
            let c = Code { main_pc: [n; 10], pass: [255 - n; 5] };
            assert_eq!(Code::parse(&c.to_string()), Some(c));
        }
    }
}
