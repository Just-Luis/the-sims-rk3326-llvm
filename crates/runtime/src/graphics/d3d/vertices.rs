//! FVF decoding and world/view/projection conversion from the original renderer.
use super::*;
pub(super) fn stride(fvf: u32) -> usize {
    (if fvf & 14 == 4 { 16 } else { 12 })
        + if fvf & 16 != 0 { 12 } else { 0 }
        + if fvf & 64 != 0 { 4 } else { 0 }
        + if fvf & 128 != 0 { 4 } else { 0 }
        + if fvf & 256 != 0 { 8 } else { 0 }
}
pub(super) struct DrawTransform {
    world: [f32; 16],
    view_proj: [f32; 16],
    world_translation: [f64; 3],
    normal_cofactors: [f32; 9],
    normal_inv_det: f32,
    normalize_normals: bool,
    ambient: u32,
}

#[inline(always)]
fn read_f32(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(resources::word(bytes, offset))
}

#[inline(always)]
fn transform_f32(v: [f32; 4], m: &[f32; 16]) -> [f32; 4] {
    [
        v[0] * m[0] + v[1] * m[4] + v[2] * m[8] + v[3] * m[12],
        v[0] * m[1] + v[1] * m[5] + v[2] * m[9] + v[3] * m[13],
        v[0] * m[2] + v[1] * m[6] + v[2] * m[10] + v[3] * m[14],
        v[0] * m[3] + v[1] * m[7] + v[2] * m[11] + v[3] * m[15],
    ]
}

impl DrawTransform {
    pub(super) fn new(device: &device::Device) -> Self {
        let world: [f32; 16] = std::array::from_fn(|k| device.matrices[0][k] as f32);
        let v = &device.matrices[1];
        let p = &device.matrices[2];
        let mut view_proj = [0.0f32; 16];
        for row in 0..4 {
            for col in 0..4 {
                view_proj[row * 4 + col] = (v[row * 4] * p[col]
                    + v[row * 4 + 1] * p[4 + col]
                    + v[row * 4 + 2] * p[8 + col]
                    + v[row * 4 + 3] * p[12 + col]) as f32;
            }
        }
        let [a, b, c, d, e, f, g, h, i] = [
            world[0], world[1], world[2], world[4], world[5], world[6], world[8], world[9],
            world[10],
        ];
        let normal_cofactors = [
            e * i - f * h,
            f * g - d * i,
            d * h - e * g,
            c * h - b * i,
            a * i - c * g,
            b * g - a * h,
            b * f - c * e,
            c * d - a * f,
            a * e - b * d,
        ];
        let det = a * normal_cofactors[0] + b * normal_cofactors[1] + c * normal_cofactors[2];
        let normal_inv_det = if det == 0.0 { 0.0 } else { 1.0 / det };
        Self {
            world,
            view_proj,
            world_translation: [device.matrices[0][12], device.matrices[0][13], device.matrices[0][14]],
            normal_cofactors,
            normal_inv_det,
            normalize_normals: device.render.get(139).unwrap_or(0) != 0,
            ambient: device.light_states.get(2).unwrap_or(0),
        }
    }

    #[inline(always)]
    fn transform_normal(&self, vector: [f32; 3]) -> [f64; 3] {
        let mut r = if self.normal_inv_det == 0.0 {
            [0.0f32; 3]
        } else {
            let c = &self.normal_cofactors;
            let inv = self.normal_inv_det;
            [
                (vector[0] * c[0] + vector[1] * c[3] + vector[2] * c[6]) * inv,
                (vector[0] * c[1] + vector[1] * c[4] + vector[2] * c[7]) * inv,
                (vector[0] * c[2] + vector[1] * c[5] + vector[2] * c[8]) * inv,
            ]
        };
        if self.normalize_normals {
            let len = (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt();
            if len != 0.0 {
                let inv_len = 1.0 / len;
                r = [r[0] * inv_len, r[1] * inv_len, r[2] * inv_len];
            } else {
                r = [0.0; 3];
            }
        }
        [f64::from(r[0]), f64::from(r[1]), f64::from(r[2])]
    }
}

pub(super) fn decode(
    bytes: &[u8],
    fvf: u32,
    xform: &DrawTransform,
    viewport: &Viewport,
    material: Option<&math::Material>,
    lights: &[math::Light],
) -> [f64; 10] {
    let transformed = fvf & 14 == 4;
    let mut offset = if transformed { 16 } else { 12 };
    let normal = if fvf & 16 != 0 {
        let value = [
            read_f32(bytes, offset),
            read_f32(bytes, offset + 4),
            read_f32(bytes, offset + 8),
        ];
        offset += 12;
        value
    } else {
        [0.0f32; 3]
    };
    let color = if fvf & 64 != 0 {
        let value = resources::word(bytes, offset);
        offset += 4;
        value
    } else {
        u32::MAX
    };
    if fvf & 128 != 0 {
        offset += 4;
    }
    let uv = if fvf & 256 != 0 {
        [
            f64::from(read_f32(bytes, offset)),
            f64::from(read_f32(bytes, offset + 4)),
        ]
    } else {
        [0.; 2]
    };
    let px = read_f32(bytes, 0);
    let py = read_f32(bytes, 4);
    let pz = read_f32(bytes, 8);
    if transformed {
        return [
            f64::from(px),
            f64::from(py),
            f64::from(pz),
            f64::from(read_f32(bytes, 12)),
            color as f64,
            uv[0],
            uv[1],
            0.,
            0.,
            0.,
        ];
    }
    let world = transform_f32([px, py, pz, 1.0], &xform.world);
    let clip = transform_f32(world, &xform.view_proj);
    let cx = clip[0] * (viewport.scale[0] as f32) + (viewport.offset[0] as f32) * clip[3];
    let cy = clip[1] * (viewport.scale[1] as f32) + (viewport.offset[1] as f32) * clip[3];
    let cz = clip[2] * (viewport.scale[2] as f32) + (viewport.offset[2] as f32) * clip[3];
    let rgba = if fvf & 16 != 0 {
        math::light(
            [f64::from(world[0]), f64::from(world[1]), f64::from(world[2])],
            xform.world_translation,
            xform.transform_normal(normal),
            material,
            xform.ambient,
            lights,
        )
    } else {
        [
            (color >> 16 & 255) as f64,
            (color >> 8 & 255) as f64,
            (color & 255) as f64,
            (color >> 24) as f64,
        ]
    };
    [
        f64::from(cx),
        f64::from(cy),
        f64::from(cz),
        f64::from(clip[3]),
        rgba[0],
        rgba[1],
        rgba[2],
        rgba[3],
        uv[0],
        uv[1],
    ]
}
pub(super) fn material(m: &Material) -> math::Material {
    let v = |o| resources::float(&m.bytes, o);
    math::Material {
        diffuse: std::array::from_fn(|i| v(4 + i * 4)),
        ambient: std::array::from_fn(|i| v(20 + i * 4)),
        emissive: std::array::from_fn(|i| v(52 + i * 4)),
    }
}
pub(super) fn light(l: &Light) -> math::Light {
    let v = |o| resources::float(&l.bytes, o);
    math::Light {
        kind: resources::word(&l.bytes, 4),
        color: std::array::from_fn(|i| v(8 + i * 4)),
        position: std::array::from_fn(|i| v(24 + i * 4)),
        direction: std::array::from_fn(|i| v(36 + i * 4)),
        range: v(48),
        falloff: v(52),
        attenuation: std::array::from_fn(|i| v(56 + i * 4)),
        theta: v(68),
        phi: v(72),
        enabled: resources::word(&l.bytes, 76) & 1 != 0,
    }
}
