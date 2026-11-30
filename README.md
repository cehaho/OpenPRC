# OpenPRC

**Read and display the 3D model embedded in a PDF — PRC or U3D — entirely in the browser.**

OpenPRC decodes the 3D artwork (ISO 14739 *PRC* or ECMA-363 *U3D*) stored in a
PDF and renders its mesh in WebGL, the way Adobe Acrobat shows a 3D PDF. It is a
Rust library compiled to WebAssembly, so decoding happens **client-side** — no
server, no upload.

> Clean-room decoders, written from the public specifications. See
> [`NOTICE`](NOTICE) for provenance and third-party credits.

## What it does

Like Adobe Acrobat's 3D view, OpenPRC displays the 3D model stored in a PDF —
the tessellation of a PRC or U3D stream — with its part tree, named views,
cross-sections, render modes and per-part colours. Decoding runs entirely in
the browser via WebAssembly: no server, no upload.

## Live demo

A static demo (upload a 3D PDF, view it) is published with GitHub Pages:
**https://cehaho.github.io/OpenPRC/** *(live after the first Pages deploy)*.

The demo is also the integration reference: the same WASM module and renderer
are what a host app (e.g. a PDF toolkit) embeds.

## Build

```bash
# one-time
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130

# build the WASM module + JS glue into web/pkg/
scripts/build-wasm.sh

# serve the demo locally
python3 -m http.server -d web 8000   # then open http://localhost:8000
```

Deployment note: the module is built **without threads** (no
`wasm-bindgen-rayon`), so it runs on static hosts that do **not** send
COOP/COEP headers (GitHub Pages included).

## JavaScript API

```js
import init, { decode, has_3d } from './pkg/openprc_wasm.js';
await init();

has_3d(bytes);              // bool — does this PDF contain a PRC/U3D stream?
const model = decode(bytes, 0);   // decode annotation #0 → model object
// model.meshes[].positions / .indices / .colors, model.nodes[], model.views[], ...
```

## Workspace layout

```
crates/
  core-pdf/      PDF objects + 3D stream extraction
  core-3d/       PRC & U3D decoders (geometry, tessellation)
  pdf3d-load/    PDF → Pdf3dModel (nodes, meshes, views, sections)
  openprc-wasm/  #[wasm_bindgen] bridge → the browser
web/             static demo (GitHub Pages)
```

## License

openPRC is free software under the GNU Affero General Public License v3.0 only
(AGPL-3.0-only); see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
