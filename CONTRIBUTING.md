# Contributing

You need Windows 10 or 11 and [Rust](https://rustup.rs) with the MSVC toolchain.

```
cargo test
cargo run --profile fast
```

Run the tests from an admin terminal to include the ones that need it. They only start, change and end
processes of their own.

`bouncer --dump` prints what the app sees as text, which helps in bug reports. Check it for anything
private first: it includes process names, and `--dump startup` includes paths.

Before adding a feature, consider what it costs while the window is hidden. The answer should be nothing.
