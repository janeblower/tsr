What and why:

Checked with:

- [ ] `cargo test --workspace --locked` and `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `pnpm check` and `pnpm build` in `app/ui` (if the interface changed)
- [ ] a test that fails without the change (for a fix)
