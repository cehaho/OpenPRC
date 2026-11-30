//! Generates a small, freely-licensed sample 3D PDF (a coloured cube with a
//! PRC model) for the demo's "no file? try this" button. Output is our own
//! content — no third-party data. Usage: `make-sample web/examples/sample.pdf`.

use core_3d::{write_prc, PrcBody};
use core_pdf::embed3d::{pdf_with_3d, Embed3d};

fn main() -> Result<(), String> {
    // Cube [-1,1]^3: 8 corners.
    #[rustfmt::skip]
    let pos: [f32; 24] = [
        -1.0,-1.0,-1.0,  1.0,-1.0,-1.0,  1.0,1.0,-1.0, -1.0,1.0,-1.0,
        -1.0,-1.0, 1.0,  1.0,-1.0, 1.0,  1.0,1.0, 1.0, -1.0,1.0, 1.0,
    ];
    // Six faces, each a quad (a,b,c,d) with its outward normal.
    let faces: [([u32; 4], [f32; 3]); 6] = [
        ([4, 5, 6, 7], [0.0, 0.0, 1.0]),
        ([1, 0, 3, 2], [0.0, 0.0, -1.0]),
        ([5, 1, 2, 6], [1.0, 0.0, 0.0]),
        ([0, 4, 7, 3], [-1.0, 0.0, 0.0]),
        ([3, 2, 6, 7], [0.0, 1.0, 0.0]),
        ([0, 1, 5, 4], [0.0, -1.0, 0.0]),
    ];
    let mut indices: Vec<u32> = Vec::new();
    let mut normals: Vec<f32> = Vec::new();
    for (q, n) in faces {
        for tri in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
            indices.extend_from_slice(&tri);
            for _ in 0..3 {
                normals.extend_from_slice(&n);
            }
        }
    }
    let colors = [Some([0.42f32, 0.55, 0.69, 1.0])];
    let body = PrcBody {
        name: "Sample cube",
        positions: &pos,
        indices: &indices,
        normals: &normals,
        colors: &colors,
        triangle_colors: &[],
        visible: true,
        closed: true,
    };
    let prc = write_prc(&[body], 1.0)?;
    let pdf = pdf_with_3d(&Embed3d {
        prc: &prc,
        title: "OpenPRC sample",
        label: "OpenPRC - free sample 3D PDF (public domain)",
        center: [0.0, 0.0, 0.0],
        diagonal: 2.0 * 3.0_f64.sqrt(),
        eye: [1.0, 0.8, 1.0],
        up: [0.0, 1.0, 0.0],
    })?;

    // Self-check: the model we just wrote must decode.
    let model = pdf3d_load::decode_pdf3d(&pdf)?;
    let tris: usize = model.meshes.iter().map(|m| m.indices.len() / 3).sum();
    eprintln!("sample.pdf: {} bytes, {} triangles decoded", pdf.len(), tris);

    let out = std::env::args().nth(1).ok_or("usage: make-sample <out.pdf>")?;
    std::fs::write(&out, &pdf).map_err(|e| e.to_string())?;
    eprintln!("written to {out}");
    Ok(())
}
