Changed
- Dependencies that more than one crate uses (`criterion`, `proptest`, `rayon`, `serde_json`, `sha2`, `thiserror`) are now named once, in a `[workspace.dependencies]` table in the root `Cargo.toml`. The published crates and `Cargo.lock` are unchanged. (#523, #537)
