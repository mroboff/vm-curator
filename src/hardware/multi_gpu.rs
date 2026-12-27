//! Multi-GPU Passthrough Support
//!
//! Provides utilities for Looking Glass integration in multi-GPU passthrough scenarios.

use std::path::PathBuf;

/// Looking Glass configuration utilities
pub struct LookingGlassConfig;

impl LookingGlassConfig {
    /// [`find_client`](Self::find_client) for panels drawn every frame: the
    /// lookup (which can spawn `which`) runs at most once per interval.
    pub fn find_client_cached() -> Option<PathBuf> {
        static CACHE: super::cache::TtlCache<Option<PathBuf>> = super::cache::TtlCache::new();
        (*CACHE.get_or(super::cache::STATUS_TTL, Self::find_client)).clone()
    }

    /// Find Looking Glass client in common locations
    pub fn find_client() -> Option<PathBuf> {
        let candidates = [
            "/usr/bin/looking-glass-client",
            "/usr/local/bin/looking-glass-client",
            "/opt/looking-glass/bin/looking-glass-client",
        ];

        for path in candidates {
            let p = PathBuf::from(path);
            if p.exists() {
                return Some(p);
            }
        }

        // Otherwise look on PATH
        if let Some(path) = crate::fs::find_in_path("looking-glass-client") {
            return Some(path);
        }

        None
    }
}
