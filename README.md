# GreenCam

GreenCam turns a webcam feed into a composited video you can send to OBS, Zoom, Discord and
friends: capture → neural matting → GPU compositing → virtual camera.

**v2** is the Rust desktop rewrite, in progress on the `v2` branch. The v1 web app is frozen in
[`boneyard/`](boneyard/) and still publishes at <https://greencam.netlify.app> (bug fixes only).

| Where the knowledge lives | |
| :--- | :--- |
| Architecture, decisions, research verification | [`greencam_architecture_design_document.md`](greencam_architecture_design_document.md) |
| How contributors and coding agents work here | [`AGENTS.md`](AGENTS.md) |
| Frozen v1 app (zero-build JS + BodyPix) | [`boneyard/README.md`](boneyard/README.md) |

## Status

`crates/greencam-core` (frame geometry, pixel formats) is the only crate that exists. Capture,
matting, compositing, plugins and the virtual-camera outputs are specified in the design doc, not
implemented.

## Working on v2

Rust 1.88 or newer:

```sh
cargo test --workspace
cargo clippy --locked --all-targets --all-features -- -D warnings
```

## Running the frozen v1 app

From `boneyard/`: `npm install`, then serve it — `python3 -m http.server 3000` — and open
`http://localhost:3000/index.html` in Chrome. There is no `npm start` script.
