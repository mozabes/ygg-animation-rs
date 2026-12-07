# Contributing

`ygg-animation-rs` is a private repo. If you can read this, you're either me or someone I asked in.

This is the Rust runtime for [ygg-animation](https://github.com/mozabes/ygg-animation). The TypeScript player is the reference.

## Making changes

1. **Commit to `master`.** Small, focused commits.
2. **Match the TypeScript player.** If the two disagree on a frame, this one is wrong until shown otherwise.
3. **Don't hand-edit generated types.** They come from `../ygg-animation/schema/animation.fbs` via `scripts/generate.sh`.
4. **One WGSL shader set.** It has to stay acceptable to WebGPU as well as native.

## Checks

```bash
scripts/generate.sh --check
cargo test --release
```

## Expectations

The golden tests skip quietly if `../ygg-animation` is missing or there is no GPU adapter, so make sure a pass actually ran them.
