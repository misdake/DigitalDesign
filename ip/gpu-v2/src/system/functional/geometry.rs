//! Selected V96/F16 -> N27 -> h30 arithmetic. No clipping or floating vertices.
use super::{scratch, shading, Report};
use rayon::prelude::*;
use std::sync::OnceLock;

#[cfg(feature = "functional-batch")]
#[path = "geometry/batch.rs"]
pub(super) mod batch;

/// The matrix calendar retains the low F16 window after each complete dot.
/// The derived uniform keeps material color separate from its matrix storage.
pub(super) fn compose_view_world(view: &[u32; 32], world: &[u32; 32]) -> Result<[u32; 32], String> {
    if view[21] != 65536 {
        return Err("View128 constant/reserved words".into());
    }
    if world[12] != 65536 || world[15] != 0 || world[25] != 0 {
        return Err("World128 constant/reserved words".into());
    }
    let mut result = [0u32; 32];
    for row in 0..3 {
        for column in 0..4 {
            let mut dot = (0..3)
                .map(|k| {
                    i128::from(view[4 * row + k] as i32) * i128::from(world[4 * k + column] as i32)
                })
                .sum::<i128>();
            if column == 3 {
                dot += i128::from(view[4 * row + 3] as i32) * 65536;
            }
            result[4 * row + column] = (dot >> 16) as u32;
        }
        for column in 0..3 {
            let dot = (0..3)
                .map(|k| {
                    i128::from(view[12 + 3 * row + k] as i32)
                        * i128::from(world[16 + 3 * k + column] as i32)
                })
                .sum::<i128>();
            result[12 + 3 * row + column] = (dot >> 16) as u32;
        }
    }
    result[21] = 65536;
    result[22] = world[30];
    for i in 0..2 {
        let product = i128::from(view[28 + i] as i32) * i128::from(world[13 + i] as i32);
        // Match fix32 multiply followed by positive half-up Q8 quantization.
        let q8 = (product + (1 << 23)) >> 24;
        if !(0..=256).contains(&q8) {
            return Err("World light response outside Q8 range".into());
        }
        result[24 + i] = ((product + (1 << 23)) >> 16) as u32;
    }
    Ok(result)
}

pub(super) fn signed(value: i128, bits: u32) -> i128 {
    let shift = 128 - bits;
    (value << shift) >> shift
}
pub(super) fn rne(value: i128, divisor: i128) -> i128 {
    let magnitude = value.abs();
    let (q, r) = (magnitude / divisor, magnitude % divisor);
    let rounded = q + i128::from(r * 2 > divisor || r * 2 == divisor && q & 1 != 0);
    if value < 0 {
        -rounded
    } else {
        rounded
    }
}
fn bits(value: i128) -> i32 {
    128 - value.unsigned_abs().leading_zeros() as i32
}
fn floor_scale(value: i128, right: i32) -> i128 {
    if right >= 0 {
        value >> right
    } else {
        value << -right
    }
}
fn trunc_scale(value: i128, right: i32) -> i128 {
    if value < 0 {
        -floor_scale(-value, right)
    } else {
        floor_scale(value, right)
    }
}
fn cross(a: [i128; 3], b: [i128; 3]) -> [i128; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn word(data: &[u16], index: usize) -> u32 {
    u32::from(data[index * 2]) | (u32::from(data[index * 2 + 1]) << 16)
}
fn qword(data: &[u16], index: usize) -> u64 {
    u64::from(word(data, index * 2)) | (u64::from(word(data, index * 2 + 1)) << 32)
}

#[derive(Clone)]
pub(super) struct Meshlet {
    projected: Option<Vec<Vertex>>,
    pub(super) raw: Option<Vec<[u32; 4]>>,
    pub(super) particles: Option<Vec<[i32; 10]>>,
    vertices: Vec<[u32; 3]>,
    triangles: Vec<[usize; 3]>,
    origin: [i128; 3],
    shift: u32,
    normal18: bool,
    billboard: bool,
    pub uniform_selector: u8,
    pub(super) rgb: bool,
    cull: bool,
}
impl Meshlet {
    pub(super) fn is_billboard(&self) -> bool {
        self.billboard
    }

    pub(super) fn vertex_count(&self) -> usize {
        if let Some(raw) = &self.raw {
            return raw.len();
        }
        self.particles
            .as_ref()
            .map_or(self.vertices.len(), |p| p.len() * 4)
    }

    #[cfg(test)]
    pub fn decode(header: &[u16], payload: &[u16]) -> Result<Self, String> {
        Self::decode_profile(false, false, header, payload)
    }
    #[cfg(test)]
    pub(super) fn decode_profile(
        resident: bool,
        raw_vertex: bool,
        header: &[u16],
        payload: &[u16],
    ) -> Result<Self, String> {
        Self::decode_stream(false, resident, raw_vertex, header, payload)
    }

    pub(super) fn decode_stream(
        custom: bool,
        resident: bool,
        raw_vertex: bool,
        header: &[u16],
        payload: &[u16],
    ) -> Result<Self, String> {
        let h: [u32; 8] = std::array::from_fn(|i| word(header, i));
        let vertices = (h[0] & 127) as usize;
        let triangles = ((h[0] >> 8) & 127) as usize;
        let uniform_selector = ((h[0] >> 16) & 63) as u8;
        let offset = ((h[0] >> 24) & 127) as usize;
        if h[0] & !0xff3f7f7f != 0
            || h[1] != 0
            || h[2] & !0xfff1 != 0
            || h[3] != 0
            || h[7] & !0x11f != 0
            || vertices > 64
            || triangles > 96
            || !scratch::valid_block(uniform_selector)
            || scratch::embedded_sector(uniform_selector)
                .is_some_and(|sector| sector >= payload.len() / scratch::BLOCK_WORDS)
            || (triangles != 0 && vertices == 0)
            || offset < (vertices * 3).div_ceil(2)
            || offset + triangles.div_ceil(3) > payload.len() / 4
        {
            return Err("native meshlet metadata/count/extent".into());
        }
        let rgb = h[2] & 16 != 0;
        let billboard = h[2] & 1 != 0;
        let mut source = Vec::with_capacity(vertices);
        let particles = if resident && h[2] == 0xffe0 {
            if !(1..=16).contains(&vertices)
                || triangles != 2 * vertices
                || offset != 5 * vertices
                || payload.len() < 20 * (vertices + 1)
            {
                return Err("particle count or speculative read extent".into());
            }
            Some(
                (0..vertices)
                    .map(|i| std::array::from_fn(|j| word(payload, i * 10 + j) as i32))
                    .collect(),
            )
        } else {
            None
        };
        // The raw program fetches the following XYZA before LAST drains.
        // Its two speculative rows may overlap the initialized triangle list.
        let raw = if raw_vertex && matches!(h[2], 0xffc0 | 0xffd0) {
            if vertices == 0 || offset != 2 * vertices || payload.len() < 8 * (vertices + 1) {
                return Err("raw vertex extent".into());
            }
            Some(
                (0..vertices)
                    .map(|i| std::array::from_fn(|j| word(payload, i * 4 + j)))
                    .collect(),
            )
        } else {
            None
        };
        let standard_vertices = if particles.is_some() || raw.is_some() {
            0
        } else {
            vertices
        };
        let published = if particles.is_some() {
            4 * vertices
        } else {
            vertices
        };
        for i in 0..standard_vertices {
            if custom {
                source.push([0; 3]);
                continue;
            }
            let v = std::array::from_fn(|j| word(payload, i * 3 + j));
            if v[0] >> 30 != 0 || v[1] >> 30 != 0 || (rgb && v[2] >> 24 != 0) {
                return Err("V96 reserved bits".into());
            }
            source.push(v);
        }
        let mut indices = Vec::with_capacity(triangles);
        for group in 0..triangles.div_ceil(3) {
            let raw = qword(payload, offset + group);
            let live = (triangles - group * 3).min(3);
            if raw >> (live * 18) != 0 {
                return Err("native triangle padding".into());
            }
            for lane in 0..live {
                let triangle =
                    std::array::from_fn(|j| ((raw >> (lane * 18 + j * 6)) & 63) as usize);
                if triangle.iter().any(|&v| v >= published) {
                    return Err("native triangle reference".into());
                }
                indices.push(triangle);
            }
        }
        Ok(Self {
            projected: None,
            raw,
            particles,
            vertices: source,
            triangles: indices,
            origin: [h[4], h[5], h[6]].map(|v| i128::from(v as i32)),
            shift: h[7] & 31,
            normal18: h[7] & 256 != 0,
            billboard,
            uniform_selector,
            rgb,
            cull: h[0] >> 31 != 0,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Vertex {
    position: [i128; 3],
    normal: [i128; 3],
    attribute: u32,
}
impl Meshlet {
    fn transform(&self, uniform: &[u32; 32]) -> Result<Vec<Vertex>, String> {
        if let Some(out) = &self.projected {
            return Ok(out.clone());
        }
        if let Some(batch) = &self.particles {
            let mut out = Vec::with_capacity(4 * batch.len());
            let mul = |a: i32, b: i32| ((i64::from(a) * i64::from(b)) >> 16) as i32;
            let u = uniform.map(|v| v as i32);
            for &[size, k, w, x, h, y, c, s, uv, d] in batch {
                let (w, x, h, y) = (mul(size, w), mul(k, x), mul(size, h), mul(k, y));
                let (cw, sw, ch, sh) = (mul(c, w), mul(s, w), mul(c, h), mul(s, h));
                for (right, bottom) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
                    let a = u[4].wrapping_add(right * u[8]);
                    let b = u[6].wrapping_add(bottom * u[10]);
                    let axis = |o: i32, l: i32, r: i32| {
                        i128::from(
                            ((i128::from(o) * i128::from(u[2])
                                + i128::from(l) * i128::from(a)
                                + i128::from(r) * i128::from(b))
                                >> 16) as i32,
                        )
                    };
                    out.push(Vertex {
                        position: [axis(x, cw, sh), axis(y, sw, ch.wrapping_neg()), d.into()],
                        normal: [0; 3],
                        attribute: (uv as u32)
                            .wrapping_add(right as u32 * uniform[18])
                            .wrapping_add(bottom as u32 * uniform[20]),
                    });
                }
            }
            return Ok(out);
        }
        if uniform[21] != 65536
            || uniform[23] != 0
            || uniform[30..].iter().any(|&v| v != 0)
            || (!self.billboard && uniform[24..30].iter().any(|&v| v != 0))
        {
            return Err("Instance128 constant/reserved words".into());
        }
        (0..self.vertex_count())
            .map(|i| {
                let (p, n, attribute) = if let Some(raw) = &self.raw {
                    let [x, y, z, attr] = raw[i];
                    ([x, y, z].map(|v| i128::from(v as i32)), [0; 3], attr)
                } else {
                    let v = self.vertices[i];
                    let p: [i128; 3] = std::array::from_fn(|k| {
                        signed(
                            self.origin[k] + (i128::from((v[0] >> (10 * k)) & 1023) << self.shift),
                            32,
                        )
                    });
                    let n: [i128; 3] =
                        std::array::from_fn(|k| signed(i128::from(v[1] >> (10 * k)), 10) * 128);
                    (p, n, v[2])
                };
                let position = std::array::from_fn(|j| {
                    let offset = if self.billboard {
                        n[2] * i128::from(uniform[24 + j] as i32)
                            + if j < 2 {
                                n[j] * i128::from(uniform[27] as i32)
                            } else {
                                0
                            }
                    } else {
                        0
                    };
                    signed(
                        (p.iter()
                            .enumerate()
                            .map(|(k, p)| p * i128::from(uniform[4 * j + k] as i32))
                            .sum::<i128>()
                            + 65536 * i128::from(uniform[4 * j + 3] as i32)
                            + offset)
                            >> 16,
                        32,
                    )
                });
                if position
                    .iter()
                    .any(|&p| !(-(1 << 25)..(1 << 25)).contains(&p))
                {
                    return Err("transformed position outside signed26".into());
                }
                let normal = std::array::from_fn(|j| {
                    if self.billboard {
                        return 0;
                    }
                    let raw = signed(
                        n.iter()
                            .enumerate()
                            .map(|(k, n)| n * i128::from(uniform[12 + 3 * j + k] as i32))
                            .sum::<i128>()
                            >> 16,
                        32,
                    );
                    let q = if self.normal18 {
                        signed(raw, 18)
                    } else {
                        4 * signed(raw >> 2, 16)
                    };
                    rne(q, 64).clamp(-2048, 2047)
                });
                Ok(Vertex {
                    position,
                    normal,
                    attribute,
                })
            })
            .collect()
    }
}

struct Triangle {
    vertices: [Vertex; 3],
    edges: [[i128; 3]; 3],
    exponents: [i32; 3],
    common_exponent: i32,
    depth_mantissa: i128,
    depth_shift: i32,
}
impl Triangle {
    fn new(vertices: [Vertex; 3], cull: bool) -> Result<Option<Self>, String> {
        if vertices.iter().all(|v| v.position[2] <= 0) {
            return Ok(None);
        }
        let p = vertices.map(|v| v.position);
        let mut normals = [cross(p[1], p[2]), cross(p[2], p[0]), cross(p[0], p[1])];
        let mut exponents = [0; 3];
        for (normal, exponent) in normals.iter_mut().zip(&mut exponents) {
            *exponent = normal
                .iter()
                .map(|&v| bits(if v < 0 { !v } else { v }) - 26)
                .max()
                .unwrap()
                .max(0);
            *normal = normal.map(|v| trunc_scale(v, *exponent));
        }
        let determinant = p[0]
            .iter()
            .zip(normals[0])
            .map(|(a, b)| a * b)
            .sum::<i128>()
            << exponents[0];
        if determinant == 0 || (determinant < 0 && cull) {
            return Ok(None);
        }
        let mut edges = [[0; 3]; 3];
        for i in 0..3 {
            let [nx, ny, nz] = normals[i];
            let coefficients = [nx, ny, -399 * nx - 239 * ny + 512 * nz];
            let shift = (bits(nx) - 17)
                .max(bits(ny) - 17)
                .max(bits(coefficients[2]) - 27)
                .max(0);
            if shift > 11 {
                return Err("triangle coefficient exceeds N27/C38 transport".into());
            }
            edges[i] = coefficients.map(|v| determinant.signum() * trunc_scale(v, shift));
            exponents[i] += shift;
        }
        let common_exponent = *exponents.iter().max().unwrap();
        let determinant = determinant.abs();
        let depth_exponent = bits(determinant) - 1;
        Ok(Some(Self {
            vertices,
            edges,
            exponents,
            common_exponent,
            depth_mantissa: floor_scale(determinant, depth_exponent - 30),
            depth_shift: common_exponent + 38 - depth_exponent,
        }))
    }

    fn span(&self, y: usize) -> Option<(usize, usize)> {
        let (mut lo, mut hi) = (0i128, 399i128);
        for &[nx, ny, c] in &self.edges {
            let a = 2 * nx;
            let tau = i128::from(!(a > 0 || a == 0 && ny > 0));
            let need = tau - c - 2 * ny * y as i128;
            if a > 0 {
                lo = lo.max(-(-need).div_euclid(a));
            } else if a < 0 {
                hi = hi.min((-need).div_euclid(-a));
            } else if need > 0 {
                return None;
            }
        }
        if lo > hi {
            None
        } else {
            Some((lo as usize, hi as usize))
        }
    }

    fn rows(&self) -> Option<std::ops::Range<usize>> {
        // Eliminate x between each lower/upper half-plane constraint. Every
        // covered integer pixel satisfies these continuous bounds; fractional
        // intersections may retain extra rows but can never remove coverage.
        let mut lower = [(0, 0, 1); 4];
        let mut upper = [(399, 0, 1); 4];
        let (mut lower_count, mut upper_count) = (1, 1);
        let (mut lo, mut hi) = (0i128, 239i128);
        let constrain = |a: i128, b: i128, lo: &mut i128, hi: &mut i128| {
            if a > 0 {
                *hi = (*hi).min(b.div_euclid(a));
            } else if a < 0 {
                *lo = (*lo).max(-b.div_euclid(-a));
            } else if b < 0 {
                *hi = -1;
            }
        };
        for &[nx, ny, c] in &self.edges {
            let a = 2 * nx;
            let tau = i128::from(!(a > 0 || a == 0 && ny > 0));
            if a > 0 {
                lower[lower_count] = (tau - c, -2 * ny, a);
                lower_count += 1;
            } else if a < 0 {
                upper[upper_count] = (c - tau, 2 * ny, -a);
                upper_count += 1;
            } else {
                constrain(-2 * ny, c - tau, &mut lo, &mut hi);
            }
        }
        for &(a, b, d) in &lower[..lower_count] {
            for &(c, e, f) in &upper[..upper_count] {
                constrain(b * f - e * d, c * d - a * f, &mut lo, &mut hi);
            }
        }
        (lo <= hi).then_some(lo as usize / 2..hi as usize / 2 + 1)
    }

    fn fragment(&self, x: usize, y: usize, far: u32) -> Result<Fragment, String> {
        let common = self.common_exponent;
        let mut h = [0; 3];
        for (i, value) in h.iter_mut().enumerate() {
            let [nx, ny, c] = self.edges[i];
            let raw = 2 * nx * x as i128 + 2 * ny * y as i128 + c;
            if !(0..(1 << 29)).contains(&raw) {
                return Err("covered h30 outside admitted domain".into());
            }
            *value = raw >> (common - self.exponents[i]);
        }
        let d: i128 = h.iter().sum();
        let e = bits(d.max(1)) - 1;
        let mantissa = floor_scale(d.max(1), e - 17);
        let table = constants()[((mantissa >> 9) & 255) as usize];
        let r = i128::from((table >> 9) & 0x3ffff)
            - rne((mantissa & 511) * i128::from(table & 511), 512);
        let w0 = if d == 0 {
            0
        } else {
            ((r * floor_scale(h[0], e - 16)) >> 17).min(65536)
        };
        let w1 = if d == 0 {
            0
        } else {
            ((r * floor_scale(h[1], e - 16)) >> 17).min(65536 - w0)
        };
        let interpolate = |values: [i128; 3]| {
            (values[2] * 65536
                + (values[0] - values[2]) * w0
                + (values[1] - values[2]) * w1
                + 32768)
                >> 16
        };
        let uv = std::array::from_fn(|c| {
            interpolate(
                self.vertices
                    .map(|v| i128::from((v.attribute >> (c * 16)) & 65535)),
            )
        });
        let rgb = std::array::from_fn(|c| {
            interpolate(
                self.vertices
                    .map(|v| i128::from((v.attribute >> (c * 8)) & 255)),
            ) as u8
        });
        let normal =
            std::array::from_fn(|c| interpolate(self.vertices.map(|v| v.normal[c])) as i16);
        let depth_full = floor_scale(r * self.depth_mantissa, e + self.depth_shift);
        Ok(Fragment {
            uv,
            rgb,
            normal,
            depth: ((depth_full >> 8) & 65535) as u16,
            valid: d != 0
                && depth_full > 0
                && depth_full < (1 << 24)
                && depth_full >> 8 <= i128::from(far >> 8),
            denominator: d,
        })
    }

    fn lod(&self, anchor: &Fragment, state: shading::RenderState) -> u8 {
        (self.lod_raw(anchor, state).clamp(
            0,
            i32::from(state.texture.size_log2 - state.texture.min_size_log2) * 256,
        ) >> 5) as u8
    }
    fn lod_raw(&self, anchor: &Fragment, state: shading::RenderState) -> i32 {
        if !state.texture.full_mip {
            return 0;
        }
        let common = self.common_exponent;
        let mut maximum = None;
        for channel in 0..2 {
            for axis in 0..2 {
                let derivative: i128 = (0..3)
                    .map(|i| {
                        let n = trunc_scale(self.edges[i][axis], common - self.exponents[i]);
                        (i128::from((self.vertices[i].attribute >> (channel * 16)) & 65535)
                            - anchor.uv[channel])
                            * n
                    })
                    .sum();
                if derivative != 0 {
                    let log = log_q8(derivative.abs()) + i32::from(state.texture.size_log2) * 256;
                    maximum = Some(maximum.map_or(log, |old: i32| old.max(log)));
                }
            }
        }
        maximum.map_or(0, |log| {
            log - log_q8(anchor.denominator.max(1)) - 3712 + 16 * i32::from(state.lod_bias)
        })
    }
}

fn constants() -> &'static [u64; 256] {
    static TABLE: OnceLock<[u64; 256]> = OnceLock::new();
    TABLE.get_or_init(crate::frontend::interpolation_constants)
}
fn log_q8(value: i128) -> i32 {
    let e = bits(value) - 1;
    let mantissa = floor_scale(value, e - 6);
    e * 256 + ((constants()[((mantissa - 64) * 4) as usize] >> 27) & 255) as i32
}

pub(super) struct Fragment {
    pub uv: [i128; 2],
    pub rgb: [u8; 3],
    pub normal: [i16; 3],
    pub depth: u16,
    valid: bool,
    denominator: i128,
}

#[derive(Clone, Copy)]
struct Quad {
    x: usize,
    y: usize,
    mask: u8,
}
impl Quad {
    fn new(x: usize, y: usize, spans: [Option<(usize, usize)>; 2]) -> Self {
        let mut mask = 0;
        for lane in 0..4 {
            if spans[lane >> 1].is_some_and(|(lo, hi)| (lo..=hi).contains(&(x + (lane & 1)))) {
                mask |= 1 << lane;
            }
        }
        Self { x, y, mask }
    }
    fn xy(self, lane: usize) -> [usize; 2] {
        [self.x + (lane & 1), self.y + (lane >> 1)]
    }
    fn fragments(self, triangle: &Triangle, far: u32) -> Result<[Option<Fragment>; 4], String> {
        let mut result = std::array::from_fn(|_| None);
        for (lane, slot) in result.iter_mut().enumerate() {
            if self.mask & (1 << lane) != 0 {
                let [x, y] = self.xy(lane);
                *slot = Some(triangle.fragment(x, y, far)?);
            }
        }
        Ok(result)
    }
}
type Spans = [Option<(usize, usize)>; 2];
type PreparedQuad = Result<[Option<shading::PreparedFragment>; 4], String>;

fn span_range(spans: Spans) -> Option<std::ops::RangeInclusive<usize>> {
    let lo = spans.iter().flatten().map(|span| span.0).min()?;
    let hi = spans.iter().flatten().map(|span| span.1).max().unwrap();
    Some((lo & !1)..=hi)
}
fn prepare_quad(
    memory: &super::Memory<'_>,
    triangle: &Triangle,
    quad: Quad,
    state: shading::DrawState,
) -> PreparedQuad {
    let fragments = quad.fragments(triangle, state.global.far)?;
    let lod = fragments.iter().flatten().next().map_or(0, |first| {
        if state.rgb {
            0
        } else {
            triangle.lod(first, state.render)
        }
    });
    let mut prepared = std::array::from_fn(|_| None);
    for (lane, fragment) in fragments.into_iter().enumerate() {
        if let Some(fragment) = fragment.filter(|f| f.valid) {
            prepared[lane] = Some(shading::prepare(
                memory,
                quad.xy(lane),
                fragment,
                &state,
                lod,
            ));
        }
    }
    Ok(prepared)
}

pub(super) fn draw(
    memory: &mut super::Memory<'_>,
    mesh: &Meshlet,
    uniform: &[u32; 32],
    state: shading::DrawState,
    report: &mut Report,
    maximum: usize,
) -> Result<(), String> {
    report.charge(mesh.vertex_count(), maximum)?;
    let vertices = mesh.transform(uniform)?;
    let independent = mesh.rgb || !state.render.texture.overlaps_target(state.target);
    for indices in &mesh.triangles {
        report.charge(1, maximum)?;
        let Some(triangle) = Triangle::new(indices.map(|i| vertices[i]), mesh.cull)? else {
            continue;
        };
        let Some(active_rows) = triangle.rows() else {
            report.charge(240, maximum)?;
            continue;
        };
        report.charge(active_rows.start * 2, maximum)?;
        let rows: [Spans; 120] = std::array::from_fn(|row| {
            if active_rows.contains(&row) {
                [triangle.span(row * 2), triangle.span(row * 2 + 1)]
            } else {
                [None, None]
            }
        });
        let mut prepared = (independent && report.textures.is_none())
            .then(|| {
                let count: usize = rows
                    .iter()
                    .filter_map(|&spans| span_range(spans))
                    .map(|range| (*range.end() - *range.start()) / 2 + 1)
                    .sum();
                // Four fragments and at most eight nonzero texture taps per quad.
                // Small remaining budgets stay serial to retain the failure prefix.
                if count < 256
                    || count * 40 + 240 > maximum.saturating_sub(report.work)
                    || rayon::current_num_threads() == 1
                {
                    return None;
                }
                let mut jobs = Vec::with_capacity(count);
                for (row, &spans) in rows.iter().enumerate() {
                    if let Some(range) = span_range(spans) {
                        jobs.extend(range.step_by(2).map(|x| Quad::new(x, row * 2, spans)));
                    }
                }
                let shared = &*memory;
                let result: Vec<_> = jobs
                    .par_iter()
                    .with_min_len(64)
                    .map(|&quad| prepare_quad(shared, &triangle, quad, state))
                    .collect();
                Some(result.into_iter())
            })
            .flatten();
        for y in (active_rows.start * 2..active_rows.end * 2).step_by(2) {
            report.charge(2, maximum)?;
            let spans = rows[y / 2];
            let Some(range) = span_range(spans) else {
                continue;
            };
            for x in range.step_by(2) {
                report.charge(4, maximum)?;
                let quad = Quad::new(x, y, spans);
                if let Some(prepared) = &mut prepared {
                    for (lane, fragment) in prepared.next().unwrap()?.into_iter().enumerate() {
                        if let Some(fragment) = fragment {
                            shading::commit(
                                memory,
                                quad.xy(lane),
                                fragment,
                                &state,
                                report,
                                maximum,
                            )?;
                        }
                    }
                    continue;
                }
                let fragments = quad.fragments(&triangle, state.global.far)?;
                let Some(first) = fragments.iter().flatten().next() else {
                    continue;
                };
                let lod = if mesh.rgb {
                    0
                } else {
                    triangle.lod(first, state.render)
                };
                if !mesh.rgb && fragments.iter().flatten().any(|f| f.valid) {
                    if let Some(probe) = &mut report.textures {
                        probe
                            .entry((state.render.texture.descriptor(), report.probe_meshlet))
                            .or_default()
                            .quad(triangle.lod_raw(first, state.render));
                    }
                }
                for (lane, fragment) in fragments.into_iter().enumerate() {
                    if let Some(fragment) = fragment.filter(|f| f.valid) {
                        shading::fragment(
                            memory,
                            quad.xy(lane),
                            fragment,
                            &state,
                            lod,
                            report,
                            maximum,
                        )?;
                    }
                }
            }
        }
        report.charge((120 - active_rows.end) * 2, maximum)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "geometry_tests.rs"]
mod tests;

#[cfg(feature = "geometry-control-upload")]
pub(super) use crate::system::vliw_cycle::vertex::Core as VertexKernel;

#[cfg(feature = "geometry-control-upload")]
pub(super) fn row_value(row: &[u16; 4]) -> u64 {
    row.iter().rev().fold(0, |a, &b| (a << 16) | u64::from(b))
}

#[cfg(feature = "geometry-control-upload")]
impl Meshlet {
    // Hybrid replay keeps triangle setup and rasterization functional. Vertex
    // instructions execute on the cycle core against a snapshot of DMA rows.
    pub(super) fn execute_vertex(
        &mut self,
        core: &mut VertexKernel,
        local: &mut [u16; 2048],
        loaded: &[bool; 128],
        slot: usize,
        block: usize,
        entry: u16,
    ) -> Result<(), String> {
        use crate::system::vliw_cycle::vertex::{CoreInput, RamPorts};
        let count = self.vertex_count();
        if count == 0 {
            return Ok(());
        }
        for (row, data) in local.as_chunks::<4>().0.iter().enumerate() {
            if loaded[row / 4] {
                core.input
                    .clock(RamPorts {
                        dma_write: true,
                        dma_address: row as u16,
                        dma_data: row_value(data),
                        ..Default::default()
                    })
                    .map_err(|e| e.to_string())?;
            }
        }
        let mut i = CoreInput {
            ce: true,
            meshlet_reset: true,
            vertex_count: count as u8,
            vertex_entry: Some(entry),
            vertex_base: (slot * 128) as u16,
            config_base: (129 + 2 * slot) as u16,
            uniform_base: block as u8,
            output_ready: true,
            ..Default::default()
        };
        core.clock(i).map_err(|e| e.to_string())?;
        i.meshlet_reset = false;
        i.start_v = true;
        core.clock(i).map_err(|e| e.to_string())?;
        i.start_v = false;
        let mut out = Vec::with_capacity(count);
        let mut values = [0u64; 5];
        let mut field = 0;
        for _ in 0..65536 {
            let o = core.outputs(i);
            if let Some((index, value)) = o.scratch_store {
                let at = usize::from(index) * 2;
                if !(slot * 512..slot * 512 + 512).contains(&at) && !(1056..1856).contains(&at) {
                    return Err("GP store to another page or CP scratch".into());
                }
                local[at] = value as u16;
                local[at + 1] = (value >> 16) as u16;
            }
            if o.emit_valid {
                values[field] = o.emit_data.value;
                field += 1;
                if field == 5 {
                    field = 0;
                    out.push(Vertex {
                        position: std::array::from_fn(|n| signed(values[n] as i128, 26)),
                        normal: std::array::from_fn(|n| {
                            signed((values[3] >> (n * 12)) as i128, 12)
                        }),
                        attribute: values[4] as u32,
                    });
                }
            }
            core.clock(i).map_err(|e| e.to_string())?;
            if o.done_v {
                if field != 0
                    || (out.len() != count && !(self.triangles.is_empty() && out.is_empty()))
                {
                    return Err("custom Vertex must emit one five-word result per input".into());
                }
                self.projected = Some(out);
                return Ok(());
            }
        }
        Err("custom Vertex exceeded meshlet cycle budget".into())
    }
}
