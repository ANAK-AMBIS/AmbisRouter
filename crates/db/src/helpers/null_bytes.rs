//! Nilai yang di-bind ke SQLite harus bebas NUL.
//!
//! SQLite menyimpan TEXT sebagai string C berterminasi NUL: driver menolak string dengan NUL
//! di dalamnya, atau diam-diam memotong sisanya. Payload telemetri (id model, endpoint, output
//! tool, diff) bisa mengandung byte apa pun, jadi pembersihan dilakukan di batas binding —
//! satu tempat, bukan di setiap pemanggil.

/// Buang semua byte NUL dari string; nilai non-string lewat apa adanya.
pub fn strip_null_bytes(value: &str) -> std::borrow::Cow<'_, str> {
    if value.contains('\0') {
        std::borrow::Cow::Owned(value.replace('\0', ""))
    } else {
        std::borrow::Cow::Borrowed(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_embedded_nul() {
        assert_eq!(strip_null_bytes("a\0b\0c"), "abc");
        assert_eq!(strip_null_bytes("tanpa-nul"), "tanpa-nul");
        assert_eq!(strip_null_bytes("\0"), "");
    }

    #[test]
    fn borrows_when_clean() {
        let owned = String::from("bersih");
        assert!(matches!(strip_null_bytes(&owned), std::borrow::Cow::Borrowed(_)));
    }
}
