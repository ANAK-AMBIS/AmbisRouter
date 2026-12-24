//! Engine routing: registry provider, format, translator, dan executor.
//!
//! Engine sengaja **tidak** bergantung ke framework aplikasi. Semua perilaku routing
//! 9router diport di sini sebagai fungsi murni supaya bisa diuji tanpa boot server dan
//! tanpa jaringan. Aplikasi Laravel hanya memanggil engine dari handler HTTP.

pub mod capabilities;
pub mod chat_core;
pub mod config;
pub mod data;
pub mod executor;
pub mod executor_specialized;
pub mod fallback;
mod live;
pub mod modality;
pub mod pricing;
pub mod registry;
pub mod ssrf;
pub mod stream;
pub mod transport;
pub mod translator;
pub mod wire;

pub use config::runtime;
pub use registry::{Provider, Registry};
pub use wire::{Format, WireFormat, FORMATS};

/// Nama engine untuk log dan header diagnostik.
pub const ENGINE_NAME: &str = "ambis-engine";
