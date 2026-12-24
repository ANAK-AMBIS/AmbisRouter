//! Tabel data yang bisa diganti saat program berjalan.

use std::sync::RwLock;

/// Isi lama sengaja tidak dibebaskan: request yang sedang jalan masih memegangnya, dan
/// pergantiannya jarang (sekali per pembaruan data).
pub(crate) struct Live<T: 'static>(RwLock<Option<&'static T>>);

impl<T> Live<T> {
    pub(crate) const fn new() -> Self {
        Self(RwLock::new(None))
    }

    /// Isi sekarang; `built_in` dipakai kalau belum ada yang dipasang.
    pub(crate) fn get(&self, built_in: impl FnOnce() -> T) -> &'static T {
        if let Some(value) = *self.0.read().unwrap_or_else(|e| e.into_inner()) {
            return value;
        }
        let mut current = self.0.write().unwrap_or_else(|e| e.into_inner());
        *current.get_or_insert_with(|| Box::leak(Box::new(built_in())))
    }

    pub(crate) fn set(&self, value: T) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Some(Box::leak(Box::new(value)));
    }
}
